//! End-to-end checks: small specs through layout, raster, the frame cache, ffmpeg and preflight.
use std::path::{Path, PathBuf};
use std::process::Command;

use scenespec::render::{self, VideoOpts};
use scenespec::{spec, video};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("scenespec-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn scene(json: &str) -> spec::Scene {
    spec::from_str(json, Path::new(".")).unwrap()
}

/// A 180x320 spec: a dark background, a card that pops in at 0.2 s, pt-BR text, a grid.
const SMALL: &str = r##"{
  "version": 1, "width": 180, "height": 320, "fps": 10, "duration": 1.0, "background": "#0a0b10",
  "safe": {"top": 20, "bottom": 40, "side": 10},
  "scenes": [{"name": "a", "from": 0, "to": 0.5}, {"name": "b", "from": 0.5, "to": 1.0}],
  "root": {"w": 180, "h": 320, "children": [
    {"type": "pattern", "w": 180, "h": 320, "pattern": {"kind": "grid", "cell": 20, "size": 1, "color": "#ffffff22"}},
    {"x": 20, "y": 100, "w": 140, "h": 80, "radius": 12, "fill": "#151821", "border": {"w": 2, "color": "#ffd60a"},
     "opacity": ["lin", 0.2, 0.3], "layout": "col", "align": "center", "justify": "center",
     "children": [{"type": "text", "text": "Ação mínima", "font": "Outfit", "weight": 800, "size": 20, "color": "#f5f3ee"}]}
  ]}
}"##;

#[test]
fn renders_a_video_and_reuses_still_frames() {
    let d = tmp("video");
    let out = d.join("small.mp4");
    let s = scene(SMALL);
    let stats = render::render_video(&s, &out, &VideoOpts { scale: 1.0, fps: None, encoder: Some(video::Encoder::X264), threads: 2, quality: None, audio: false, no_cache: false, batch: None }).unwrap();
    assert_eq!(stats.frames, 10);
    // Frames 0-1 are equal (card hidden), and 3-9 are equal (card shown): only a few are drawn.
    assert!(stats.reused >= 6, "reused {}", stats.reused);
    let probe = Command::new("ffprobe").args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames,width,height,pix_fmt", "-of", "csv=p=0"]).arg(&out).output().unwrap();
    let line = String::from_utf8_lossy(&probe.stdout);
    assert!(line.contains("180,320,yuv420p,10"), "ffprobe: {line}");
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn null_encoder_renders_without_a_file() {
    let d = tmp("null");
    let out = d.join("none.mp4");
    let stats = render::render_video(&scene(SMALL), &out, &VideoOpts { scale: 0.5, fps: Some(5.0), encoder: Some(video::Encoder::Null), threads: 2, quality: None, audio: false, no_cache: true, batch: Some(3) }).unwrap();
    assert_eq!((stats.frames, stats.width, stats.height, stats.reused), (5, 90, 160, 0));
    assert!(!out.exists());
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn frame_pixels_follow_the_spec() {
    let s = scene(SMALL);
    let before = render::render_frame(&s, 0.0, 1.0).unwrap();
    let after = render::render_frame(&s, 0.9, 1.0).unwrap();
    let px = |pm: &tiny_skia::Pixmap, x: u32, y: u32| pm.pixel(x, y).unwrap().demultiply();
    // Inside the card's border (yellow) only once it has popped in.
    let border_after = px(&after, 21, 140);
    assert!(border_after.red() > 200 && border_after.green() > 180 && border_after.blue() < 80, "{border_after:?}");
    let border_before = px(&before, 21, 140);
    assert!(border_before.red() < 60, "{border_before:?}");
    // The text drew light pixels in the middle of the card.
    let lit = (40..140).flat_map(|x| (125..155).map(move |y| (x, y))).filter(|&(x, y)| px(&after, x, y).red() > 200).count();
    assert!(lit > 50, "text pixels {lit}");
}

#[test]
fn stills_and_sheet() {
    let d = tmp("stills");
    let s = scene(SMALL);
    let st = render::render_stills(&s, &[0.1, 0.9], &d, Some(&d.join("sheet.png")), 1.0, 2).unwrap();
    assert_eq!(st.stills.len(), 2);
    assert!(st.stills.iter().all(|p| Path::new(p).exists()));
    assert!(d.join("sheet.png").exists());
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn preflight_flags_text_outside_the_safe_area_and_late_sounds() {
    // One long scene: entrances (the first 0.35 s of a scene) are not checked for the safe area.
    let json = SMALL
        .replace(r#""x": 20, "y": 100"#, r#""x": 20, "y": 290"#)
        .replace(r#"[{"name": "a", "from": 0, "to": 0.5}, {"name": "b", "from": 0.5, "to": 1.0}]"#, r#"[{"name": "a", "from": 0, "to": 1.0}]"#)
        .replace(r#""scenes""#, r#""audio": {"sfx": [{"at": 3.0, "name": "pop"}]}, "scenes""#);
    let r = render::preflight(&scene(&json)).unwrap();
    let kinds: Vec<&str> = r.issues.iter().map(|i| i.kind).collect();
    assert!(kinds.contains(&"safe-area"), "{kinds:?}");
    assert!(kinds.contains(&"sfx"), "{kinds:?}");
    let ok = render::preflight(&scene(SMALL)).unwrap();
    assert!(ok.ok && ok.issues.is_empty(), "{:?}", ok.issues.iter().map(|i| &i.msg).collect::<Vec<_>>());
}

#[test]
fn rejects_unknown_keys_and_versions() {
    let bad = SMALL.replace(r#""radius": 12"#, r#""radiuss": 12"#);
    assert!(spec::from_str(&bad, Path::new(".")).is_err());
    let v2 = SMALL.replace(r#""version": 1"#, r#""version": 2"#);
    assert!(spec::from_str(&v2, Path::new(".")).is_err());
}

#[test]
fn image_fit_cover_crops_the_center() {
    let d = tmp("cover");
    // A 40x20 PNG: red left half, blue right half... and a green middle band.
    let mut img = tiny_skia::Pixmap::new(40, 20).unwrap();
    img.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(0, 255, 0, 255);
    img.fill_rect(tiny_skia::Rect::from_xywh(10.0, 0.0, 20.0, 20.0).unwrap(), &paint, tiny_skia::Transform::identity(), None);
    img.save_png(d.join("img.png")).unwrap();
    let json = format!(
        r##"{{"version": 1, "width": 20, "height": 20, "duration": 0, "baseDir": "{}",
           "root": {{"w": 20, "h": 20, "children": [{{"type": "image", "src": "img.png", "fit": "cover", "w": 20, "h": 20}}]}}}}"##,
        d.display()
    );
    let pm = render::render_frame(&scene(&json), 0.0, 1.0).unwrap();
    // Cover keeps the middle 20x20 (all green); a stretch would show red at the edges.
    for x in [0, 10, 19] {
        let p = pm.pixel(x, 10).unwrap();
        assert!(p.green() > 200 && p.red() < 40, "x {x}: {p:?}");
    }
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn example_fixtures_compile() {
    for f in ["examples/card.json", "examples/spring-gif.json"] {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join(f);
        let s = spec::load(&p).unwrap();
        assert!(s.frames(s.fps) >= 30, "{f}");
    }
}
