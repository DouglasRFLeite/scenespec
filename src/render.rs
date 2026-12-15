//! The render modes: a whole video, stills (and their contact sheet), one
//! frame (covers, slides) and preflight.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use rayon::prelude::*;
use serde::Serialize;
use tiny_skia::{IntRect, Pixmap, PixmapPaint, Transform};

use crate::raster::{self, Frames, Op};
use crate::scene;
use crate::spec::Scene;
use crate::video::{self, Decoder, Encoder, EncoderProc};

pub fn default_threads() -> usize {
    if let Some(n) = std::env::var("RAYON_NUM_THREADS").ok().and_then(|v| v.parse::<usize>().ok()) {
        return n.max(1);
    }
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    // Leave half the machine to Windows and whatever else is open.
    (cpus / 2).clamp(1, 10)
}

pub struct VideoOpts {
    pub scale: f32,
    pub fps: Option<f64>,
    pub encoder: Option<Encoder>,
    pub threads: usize,
    pub quality: Option<u32>,
    pub audio: bool,
    /// Skip the frame cache (to measure it).
    pub no_cache: bool,
    /// Frames rendered together (default: one per thread).
    pub batch: Option<usize>,
}

#[derive(Serialize, Debug)]
pub struct VideoStats {
    pub out: String,
    pub frames: usize,
    pub rendered: usize,
    pub reused: usize,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub encoder: String,
    pub threads: usize,
    pub seconds: f64,
    pub render_fps: f64,
    pub source_lufs: Option<f64>,
}

fn hash_ops(ops: &[Op]) -> u64 {
    let mut h = DefaultHasher::new();
    format!("{ops:?}").hash(&mut h);
    h.finish()
}

struct Prepared {
    base: Vec<Op>,
    overlay: Vec<Op>,
    hash: u64,
}

fn prepare(scene: &Scene, t: f64, scale: f32) -> Result<Prepared> {
    let ops = scene::frame_ops(scene, t, scale)?;
    let split = ops.iter().rposition(|o| o.has_video()).map(|i| i + 1).unwrap_or(0);
    let mut ops = ops;
    let overlay = ops.split_off(split);
    let hash = hash_ops(&overlay);
    Ok(Prepared { base: ops, overlay, hash })
}

fn canvas(scene: &Scene, w: u32, h: u32) -> Pixmap {
    let mut pm = Pixmap::new(w, h).unwrap();
    pm.fill(scene.background.with_alpha(1.0).to_skia());
    pm
}

type Overlay = Option<Arc<(Pixmap, IntRect)>>;

fn render_overlay(ops: &[Op], w: u32, h: u32) -> Overlay {
    let rect = raster::ops_rect(ops, w, h)?;
    let pm = raster::render_overlay(ops, rect, &Frames { video: &[] })?;
    Some(Arc::new((pm, rect)))
}

fn compose(scene: &Scene, w: u32, h: u32, base: &[Op], overlay: &Overlay, frames: &[Option<(&Pixmap, f32)>]) -> Pixmap {
    let mut pm = canvas(scene, w, h);
    raster::draw_ops(&mut pm.as_mut(), base, Transform::identity(), &Frames { video: frames });
    if let Some(o) = overlay {
        raster::composite(&mut pm, &o.0, o.1);
    }
    pm
}

pub fn render_video(scene: &Scene, out: &Path, o: &VideoOpts) -> Result<VideoStats> {
    let started = Instant::now();
    let fps = o.fps.unwrap_or(scene.fps);
    let w = video::decoded_size(scene.width as f32, 1.0, o.scale).0;
    let h = video::decoded_size(scene.height as f32, 1.0, o.scale).0;
    let n = scene.frames(fps);
    let enc = o.encoder.unwrap_or_else(video::detect_encoder);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(o.threads).build()?;
    let tmp_video = out.with_extension("video.mp4");
    let tmp_audio = out.with_extension("audio.m4a");

    // The soundtrack, alongside.
    let audio = if o.audio { scene.audio.clone() } else { None };
    let audio_job = audio.map(|a| {
        let (dur, sfps, work, ta) = (scene.duration, scene.fps, out.with_extension("work"), tmp_audio.clone());
        std::thread::spawn(move || crate::audio::build(&a, dur, sfps, &work, &ta))
    });

    let mut decoders: Vec<(Decoder, f32)> = Vec::new();
    for v in &scene.videos {
        let (dw, dh) = video::decoded_size(v.src_w, v.src_h, o.scale);
        decoders.push((Decoder::start(&v.src, v.alpha, v.start, dw, dh, fps, 4)?, dw as f32 / v.src_w));
    }

    let mut encp = EncoderProc::start(&tmp_video, w, h, fps, enc, o.quality, o.threads)?;
    let (tx, rx) = sync_channel::<Arc<Vec<u8>>>(4);
    let writer = std::thread::spawn(move || -> Result<EncoderProc> {
        for f in rx {
            encp.write(&f)?;
        }
        Ok(encp)
    });

    // One frame per thread: each frame in flight holds a decoded video frame,
    // an overlay and a canvas (8 MB each at 1080x1920), so the batch sets the memory.
    let batch = o.batch.unwrap_or(o.threads.max(1));
    let mut prev_hash: Option<u64> = None;
    let mut prev_overlay: Overlay = None;
    let mut prev_frame: Option<Arc<Vec<u8>>> = None;
    let mut rendered = 0usize;
    let mut reused = 0usize;
    let has_video = !scene.videos.is_empty();
    let prof = std::env::var_os("SCENESPEC_PROFILE").is_some();
    let mut stages = [0f64; 5];
    let mut i0 = 0;
    while i0 < n {
        let c0 = Instant::now();
        let i1 = (i0 + batch).min(n);
        let vframes: Vec<Vec<Option<Arc<Pixmap>>>> = (i0..i1).map(|_| decoders.iter_mut().map(|(d, _)| d.next()).collect()).collect();
        let c1 = Instant::now();
        let preps: Vec<Prepared> = pool.install(|| (i0..i1).into_par_iter().map(|i| prepare(scene, i as f64 / fps, o.scale)).collect::<Result<Vec<_>>>())?;
        // Which overlays are new: equal to the frame before means reuse.
        let mut need: Vec<bool> = Vec::with_capacity(preps.len());
        let mut last = prev_hash;
        for p in &preps {
            need.push(o.no_cache || Some(p.hash) != last);
            last = Some(p.hash);
        }
        let c2 = Instant::now();
        let fresh: Vec<Overlay> = pool.install(|| preps.par_iter().zip(&need).map(|(p, &nd)| if nd { render_overlay(&p.overlay, w, h) } else { None }).collect());
        let mut overlays: Vec<Overlay> = Vec::with_capacity(preps.len());
        for (k, nd) in need.iter().enumerate() {
            if *nd {
                rendered += 1;
                prev_overlay = fresh[k].clone();
            } else {
                reused += 1;
            }
            overlays.push(prev_overlay.clone());
        }
        let c3 = Instant::now();
        let scales: Vec<f32> = decoders.iter().map(|d| d.1).collect();
        let frames: Vec<Option<Arc<Vec<u8>>>> = pool.install(|| {
            (0..preps.len())
                .into_par_iter()
                .map(|k| {
                    // Without video, a frame equal to the one before is reused whole.
                    if !has_video && !need[k] {
                        return None;
                    }
                    let vf: Vec<Option<(&Pixmap, f32)>> = vframes[k].iter().zip(&scales).map(|(f, s)| f.as_ref().map(|p| (p.as_ref(), *s))).collect();
                    let pm = compose(scene, w, h, &preps[k].base, &overlays[k], &vf);
                    Some(Arc::new(video::rgba_to_yuv420(pm.data(), w as usize, h as usize)))
                })
                .collect()
        });
        let c4 = Instant::now();
        for f in frames {
            let f = match f {
                Some(f) => {
                    prev_frame = Some(f.clone());
                    f
                }
                None => prev_frame.clone().ok_or_else(|| anyhow!("no frame to reuse"))?,
            };
            tx.send(f).map_err(|_| anyhow!("the encoder thread stopped"))?;
        }
        if prof {
            for (k, (a, b)) in [(c0, c1), (c1, c2), (c2, c3), (c3, c4)].iter().enumerate() {
                stages[k] += (*b - *a).as_secs_f64();
            }
            stages[4] += c4.elapsed().as_secs_f64();
        }
        prev_hash = last;
        i0 = i1;
    }
    if prof {
        eprintln!("profile: decode-wait {:.2}s prepare {:.2}s overlays {:.2}s compose+yuv {:.2}s encoder-wait {:.2}s", stages[0], stages[1], stages[2], stages[3], stages[4]);
        eprintln!("profile ops (thread time): {}", raster::profile_report());
    }
    drop(tx);
    drop(decoders);
    let encp = writer.join().map_err(|_| anyhow!("writer thread panicked"))??;
    encp.finish()?;
    let mut source_lufs = None;
    let audio_path = match audio_job {
        Some(j) => {
            source_lufs = j.join().map_err(|_| anyhow!("audio thread panicked"))??;
            Some(tmp_audio.clone())
        }
        None => None,
    };
    if enc != video::Encoder::Null {
        video::mux(&tmp_video, audio_path.as_deref(), out, n as f64 / fps)?;
    }
    let _ = std::fs::remove_file(&tmp_video);
    let _ = std::fs::remove_file(&tmp_audio);
    let secs = started.elapsed().as_secs_f64();
    Ok(VideoStats {
        out: out.to_string_lossy().into_owned(),
        frames: n,
        rendered,
        reused,
        width: w,
        height: h,
        fps,
        encoder: enc.name().into(),
        threads: o.threads,
        seconds: (secs * 100.0).round() / 100.0,
        render_fps: ((n as f64 / secs) * 10.0).round() / 10.0,
        source_lufs,
    })
}

/// One frame at t, as a pixmap at `scale`.
pub fn render_frame(scene: &Scene, t: f64, scale: f32) -> Result<Pixmap> {
    let w = video::decoded_size(scene.width as f32, 1.0, scale).0;
    let h = video::decoded_size(scene.height as f32, 1.0, scale).0;
    let mut decoded = Vec::new();
    for v in &scene.videos {
        let (dw, dh) = video::decoded_size(v.src_w, v.src_h, scale);
        decoded.push((video::decode_one(&v.src, v.alpha, v.start + t, dw, dh)?, dw as f32 / v.src_w));
    }
    let frames: Vec<Option<(&Pixmap, f32)>> = decoded.iter().map(|(p, s)| Some((p, *s))).collect();
    let ops = scene::frame_ops(scene, t, scale)?;
    let mut pm = canvas(scene, w, h);
    raster::draw_ops(&mut pm.as_mut(), &ops, Transform::identity(), &Frames { video: &frames });
    Ok(pm)
}

pub fn save_png(pm: &Pixmap, p: &Path) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    pm.save_png(p).map_err(|e| anyhow!("writing {}: {e}", p.display()))
}

/// Default still times: each scene's midpoint, else every 2.5 s.
pub fn default_times(scene: &Scene) -> Vec<f64> {
    if !scene.scenes.is_empty() {
        return scene.scenes.iter().map(|s| ((s.from.max(0.0) + s.to.min(scene.duration)) / 2.0 * 100.0).round() / 100.0).collect();
    }
    let mut out = Vec::new();
    let mut t = 1.0;
    while t < scene.duration {
        out.push(t);
        t += 2.5;
    }
    out
}

#[derive(Serialize)]
pub struct StillsStats {
    pub stills: Vec<String>,
    pub sheet: Option<String>,
    pub seconds: f64,
}

pub fn render_stills(scene: &Scene, times: &[f64], dir: &Path, sheet: Option<&Path>, scale: f32, threads: usize) -> Result<StillsStats> {
    let started = Instant::now();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // One thread per still (up to 16): most of a still's time is waiting on its ffmpeg seek.
    let has_video = !scene.videos.is_empty();
    let n = if has_video { threads.max(times.len()).min(16) } else { threads };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(n).build()?;
    // Each still is rendered and saved on its own thread; the sheet is built alongside.
    let done: Vec<(Pixmap, String)> = pool.install(|| {
        times
            .par_iter()
            .enumerate()
            .map(|(i, &t)| {
                let pm = render_frame(scene, t, scale)?;
                let p = dir.join(format!("still-{:02}-{:.2}s.png", i + 1, t));
                save_png(&pm, &p)?;
                Ok((pm, p.to_string_lossy().into_owned()))
            })
            .collect::<Result<Vec<_>>>()
    })?;
    let (pms, paths): (Vec<Pixmap>, Vec<String>) = done.into_iter().unzip();
    let sheet_path = match sheet {
        Some(sp) => {
            let s = contact_sheet(&pms, times, scene)?;
            save_png(&s, sp)?;
            Some(sp.to_string_lossy().into_owned())
        }
        None => None,
    };
    Ok(StillsStats { stills: paths, sheet: sheet_path, seconds: (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0 })
}

fn contact_sheet(pms: &[Pixmap], times: &[f64], scene: &Scene) -> Result<Pixmap> {
    let n = pms.len().max(1);
    let cols = if n <= 4 { n } else { n.div_ceil(2).min(7) };
    let rows = n.div_ceil(cols);
    let (tw, th) = (pms[0].width(), pms[0].height());
    // Thumbnails no wider than 360 px.
    let k = (360.0 / tw as f32).min(1.0);
    let (cw, ch) = ((tw as f32 * k).round() as u32, (th as f32 * k).round() as u32);
    let gap = 8;
    let label_h = 34;
    let mut sheet = Pixmap::new(cols as u32 * (cw + gap) + gap, rows as u32 * (ch + label_h + gap) + gap).ok_or_else(|| anyhow!("sheet too big"))?;
    sheet.fill(tiny_skia::Color::from_rgba8(18, 18, 22, 255));
    let names: Vec<String> = times
        .iter()
        .map(|t| {
            let sc = scene.scenes.iter().find(|s| *t >= s.from && *t < s.to).map(|s| format!(" {}", s.name)).unwrap_or_default();
            format!("{t:.2}s{sc}")
        })
        .collect();
    for (i, pm) in pms.iter().enumerate() {
        let (c, r) = ((i % cols) as u32, (i / cols) as u32);
        let x = gap + c * (cw + gap);
        let y = gap + r * (ch + label_h + gap);
        let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..PixmapPaint::default() };
        sheet.draw_pixmap(0, 0, pm.as_ref(), &paint, Transform::from_row(k, 0.0, 0.0, k, x as f32, (y + label_h) as f32), None);
        let style = crate::text::SpanStyle { font: "inter".into(), weight: 600.0, italic: false, size: 20.0, letter_spacing: 0.0, upper: false };
        let spans = [(names[i].clone(), style)];
        let tl = crate::text::layout(&crate::text::TextRequest { spans: &spans, wrap: None, line_height: Some(1.2), balance: false, reveal: None, caret: None });
        let op = Op::Text { layout: tl, ox: 0.0, oy: 0.0, aligns: vec![0.0], colors: vec![0xe8e8e8ff], shadows: vec![], caret: None, ts: raster::Tq::from(Transform::from_translate(x as f32 + 2.0, y as f32 + 5.0)), a: 1.0 };
        raster::draw_ops(&mut sheet.as_mut(), &[op], Transform::identity(), &Frames { video: &[] });
    }
    Ok(sheet)
}

/* ── Preflight ────────────────────────────────────────────────────────── */

#[derive(Serialize, Debug, Clone)]
pub struct Issue {
    pub level: &'static str,
    pub kind: &'static str,
    pub t: Option<f64>,
    pub node: Option<String>,
    pub msg: String,
}

#[derive(Serialize)]
pub struct Report {
    pub ok: bool,
    pub checked: usize,
    pub issues: Vec<Issue>,
}

fn walk_times(n: &crate::spec::Node, out: &mut Vec<(String, f64)>) {
    let mut ts = Vec::new();
    for e in [&n.opacity, &n.tx, &n.ty, &n.scale, &n.sx, &n.sy, &n.rotate, &n.blur] {
        e.times(&mut ts);
    }
    if let Some(w) = &n.when {
        w.times(&mut ts);
    }
    if let Some((a, _)) = n.show {
        ts.push(a);
    }
    out.extend(ts.into_iter().map(|t| (n.id.clone(), t)));
    for c in &n.children {
        walk_times(c, out);
    }
}

pub fn preflight(scene: &Scene) -> Result<Report> {
    let mut issues = Vec::new();
    let (w, h) = (scene.width as f32, scene.height as f32);
    let s = scene.safe;
    // Cue times out of range.
    let mut cues = Vec::new();
    walk_times(&scene.root, &mut cues);
    for (id, t) in cues {
        if t > scene.duration + 0.01 {
            issues.push(Issue { level: "warn", kind: "cue", t: Some(t), node: Some(id), msg: format!("animation cue at {t:.2}s is after the end ({:.2}s)", scene.duration) });
        }
    }
    if let Some(a) = &scene.audio {
        for e in &a.sfx {
            if e.at < 0.0 || e.at > scene.duration {
                issues.push(Issue { level: "warn", kind: "sfx", t: Some(e.at), node: None, msg: format!("sound '{}' at {:.2}s is outside the video", e.name, e.at) });
            }
        }
    }
    for sc in &scene.scenes {
        if sc.to <= sc.from {
            issues.push(Issue { level: "error", kind: "scene", t: Some(sc.from), node: None, msg: format!("scene '{}' ends before it starts", sc.name) });
        }
    }
    // Geometry, sampled every 0.25 s.
    let mut times = Vec::new();
    let mut t = 0.0;
    while t < scene.duration.max(0.01) {
        times.push(t);
        t += 0.25;
    }
    let samples: Vec<(f64, Vec<scene::Placed>, Option<(f32, f32, f32, f32)>)> = times.par_iter().map(|&t| -> Result<_> { Ok((t, scene::placed(scene, t)?, scene::caption_box(scene, t))) }).collect::<Result<Vec<_>>>()?;
    let mut seen = std::collections::HashSet::new();
    for (t, boxes, cap) in &samples {
        // Scene entrances and exits move things through the edges on purpose.
        let moving = scene.scenes.iter().any(|s| (*t >= s.from && *t < s.from + 0.35) || (*t > s.to - 0.15 && *t < s.to));
        for b in boxes {
            if b.w < 1.0 || b.h < 1.0 {
                continue;
            }
            if b.safe && b.kind == "text" && !moving {
                let out = b.x < s.side as f32 - 1.0 || b.x + b.w > w - s.side as f32 + 1.0 || b.y < s.top as f32 - 1.0 || b.y + b.h > h - s.bottom as f32 + 1.0;
                if out && seen.insert(("safe", b.id.clone())) {
                    issues.push(Issue { level: "warn", kind: "safe-area", t: Some(*t), node: Some(b.id.clone()), msg: format!("text box {:.0},{:.0} {:.0}x{:.0} leaves the safe area (top {}, bottom {}, sides {})", b.x, b.y, b.w, b.h, s.top, s.bottom, s.side) });
                }
            }
            if b.text_overflow && seen.insert(("overflow", b.id.clone())) {
                issues.push(Issue { level: "warn", kind: "overflow", t: Some(*t), node: Some(b.id.clone()), msg: "text is wider than its fixed box".into() });
            }
            if let Some((cx, cy, cw, ch)) = cap {
                if b.safe && b.kind == "text" {
                    let ix = (b.x + b.w).min(cx + cw) - b.x.max(*cx);
                    let iy = (b.y + b.h).min(cy + ch) - b.y.max(*cy);
                    if ix > 4.0 && iy > 4.0 && seen.insert(("caption", b.id.clone())) {
                        issues.push(Issue { level: "warn", kind: "caption-overlap", t: Some(*t), node: Some(b.id.clone()), msg: format!("overlaps the captions by {ix:.0}x{iy:.0} px") });
                    }
                }
            }
        }
        if let Some((cx, cy, cw, ch)) = cap {
            if (*cy + *ch > h - s.bottom as f32 + 1.0 || *cx < s.side as f32 - 30.0 || cx + cw > w - s.side as f32 + 30.0) && seen.insert(("capsafe", String::new())) {
                issues.push(Issue { level: "warn", kind: "safe-area", t: Some(*t), node: Some("captions".into()), msg: format!("captions {cx:.0},{cy:.0} {cw:.0}x{ch:.0} reach Instagram's overlay") });
            }
        }
    }
    let ok = !issues.iter().any(|i| i.level == "error");
    Ok(Report { ok, checked: samples.len(), issues })
}

pub fn resolve_out(p: &str) -> PathBuf {
    PathBuf::from(p)
}

/* ── Raw frames (GIF) ──────────────────────────────────────────────────── */

/// Every frame at `fps` as opaque RGBA (w*h*4 bytes), in order, handed to
/// `sink`. Frames render in parallel batches; a frame equal to the one before
/// (same display list, no video) is not drawn again. Returns (frames, width,
/// height, frames drawn).
pub fn render_rgba_frames(scene: &Scene, fps: f64, scale: f32, threads: usize, mut sink: impl FnMut(&[u8]) -> Result<()>) -> Result<(usize, u32, u32, usize)> {
    let w = video::decoded_size(scene.width as f32, 1.0, scale).0;
    let h = video::decoded_size(scene.height as f32, 1.0, scale).0;
    let n = scene.frames(fps).max(1);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads.max(1)).build()?;
    let mut decoders: Vec<(Decoder, f32)> = Vec::new();
    for v in &scene.videos {
        let (dw, dh) = video::decoded_size(v.src_w, v.src_h, scale);
        decoders.push((Decoder::start(&v.src, v.alpha, v.start, dw, dh, fps, 4)?, dw as f32 / v.src_w));
    }
    let has_video = !scene.videos.is_empty();
    let batch = threads.max(1);
    let mut prev_hash: Option<u64> = None;
    let mut prev_frame: Option<Arc<Pixmap>> = None;
    let mut drawn = 0usize;
    let mut i0 = 0;
    while i0 < n {
        let i1 = (i0 + batch).min(n);
        let vframes: Vec<Vec<Option<Arc<Pixmap>>>> = (i0..i1).map(|_| decoders.iter_mut().map(|(d, _)| d.next()).collect()).collect();
        let preps: Vec<Prepared> = pool.install(|| (i0..i1).into_par_iter().map(|i| prepare(scene, i as f64 / fps, scale)).collect::<Result<Vec<_>>>())?;
        let mut need = Vec::with_capacity(preps.len());
        let mut last = prev_hash;
        for p in &preps {
            need.push(has_video || Some(p.hash) != last);
            last = Some(p.hash);
        }
        let scales: Vec<f32> = decoders.iter().map(|d| d.1).collect();
        let frames: Vec<Option<Arc<Pixmap>>> = pool.install(|| {
            (0..preps.len())
                .into_par_iter()
                .map(|k| {
                    if !need[k] {
                        return None;
                    }
                    let overlay = render_overlay(&preps[k].overlay, w, h);
                    let vf: Vec<Option<(&Pixmap, f32)>> = vframes[k].iter().zip(&scales).map(|(f, s)| f.as_ref().map(|p| (p.as_ref(), *s))).collect();
                    Some(Arc::new(compose(scene, w, h, &preps[k].base, &overlay, &vf)))
                })
                .collect()
        });
        for f in frames {
            let f = match f {
                Some(f) => {
                    drawn += 1;
                    prev_frame = Some(f.clone());
                    f
                }
                None => prev_frame.clone().ok_or_else(|| anyhow!("no frame to reuse"))?,
            };
            sink(f.data())?;
        }
        prev_hash = last;
        i0 = i1;
    }
    Ok((n, w, h, drawn))
}
