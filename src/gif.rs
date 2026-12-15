//! Looping GIFs: the frames are rendered twice (the renderer is far faster
//! than ffmpeg's GIF encoder, and nothing is held in memory), once into
//! ffmpeg's `palettegen` and once through `paletteuse` with that palette.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::render;
use crate::spec::Scene;
use crate::video::ffmpeg;

pub struct GifOpts {
    pub fps: f64,
    pub scale: f32,
    pub threads: usize,
    /// Palette size, 2 to 256.
    pub max_colors: u32,
}

impl Default for GifOpts {
    fn default() -> Self {
        GifOpts { fps: 12.0, scale: 1.0, threads: render::default_threads(), max_colors: 256 }
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GifStats {
    pub out: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frames: usize,
    pub size_bytes: u64,
    pub seconds: f64,
}

fn raw_input(w: u32, h: u32, fps: f64) -> Vec<String> {
    ["-v", "error", "-nostdin", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"].iter().map(|s| s.to_string()).chain([format!("{w}x{h}"), "-r".into(), format!("{fps}"), "-i".into(), "-".into()]).collect()
}

/// Streams every frame into one ffmpeg run with `args` after the raw input.
fn pass(scene: &Scene, o: &GifOpts, args: &[String]) -> Result<(usize, u32, u32)> {
    let w = crate::video::decoded_size(scene.width as f32, 1.0, o.scale).0;
    let h = crate::video::decoded_size(scene.height as f32, 1.0, o.scale).0;
    let mut a = raw_input(w, h, o.fps);
    a.extend(args.iter().cloned());
    let mut child = Command::new(ffmpeg()).args(&a).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().with_context(|| "starting ffmpeg (install ffmpeg)")?;
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("ffmpeg has no stdin"))?;
    let rendered = render::render_rgba_frames(scene, o.fps, o.scale, o.threads, |rgba| stdin.write_all(rgba).map_err(|e| anyhow!("ffmpeg stopped taking frames: {e}")));
    drop(stdin);
    let out = child.wait_with_output()?;
    let (n, rw, rh, _) = rendered?;
    if !out.status.success() {
        bail!("ffmpeg failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok((n, rw, rh))
}

pub fn render_gif(scene: &Scene, out: &Path, o: &GifOpts) -> Result<GifStats> {
    let started = Instant::now();
    if !(o.fps > 0.0 && o.fps <= 60.0) {
        bail!("--fps must be above 0 and at most 60");
    }
    if !(2..=256).contains(&o.max_colors) {
        bail!("--max-colors must be 2 to 256");
    }
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    let palette = out.with_extension("palette.png");
    // Pass 1: the palette, weighted toward what moves (stats_mode=diff).
    let gen = vec!["-vf".into(), format!("palettegen=max_colors={}:stats_mode=diff:reserve_transparent=0", o.max_colors), "-frames:v".into(), "1".into(), "-update".into(), "1".into(), palette.to_string_lossy().into_owned()];
    let first = pass(scene, o, &gen);
    if let Err(e) = first {
        let _ = std::fs::remove_file(&palette);
        return Err(e);
    }
    // Pass 2: the frames through that palette, only the changed rectangle re-dithered.
    let usep = vec![
        "-i".into(),
        palette.to_string_lossy().into_owned(),
        "-lavfi".into(),
        "[0:v][1:v]paletteuse=dither=sierra2_4a:diff_mode=rectangle".into(),
        "-loop".into(),
        "0".into(),
        "-f".into(),
        "gif".into(),
        out.to_string_lossy().into_owned(),
    ];
    let second = pass(scene, o, &usep);
    let _ = std::fs::remove_file(&palette);
    let (frames, width, height) = second?;
    let size_bytes = std::fs::metadata(out).with_context(|| format!("reading {}", out.display()))?.len();
    Ok(GifStats { out: out.to_string_lossy().into_owned(), width, height, fps: o.fps, frames, size_bytes, seconds: (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0 })
}
