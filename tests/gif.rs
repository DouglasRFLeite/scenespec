//! The `gif` subcommand: a looping GIF89a of the expected size, from the library and the binary.
use std::path::{Path, PathBuf};
use std::process::Command;

use scenespec::{gif, spec};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("scenespec-gif-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 200x120, 1 s: a card slides in and a counter bar grows (frames differ).
const CARD: &str = r##"{
  "version": 1, "width": 200, "height": 120, "fps": 30, "duration": 1.0, "background": "#0a0b10",
  "safe": {"top": 0, "bottom": 0, "side": 0},
  "root": {"w": 200, "h": 120, "children": [
    {"x": 16, "y": 20, "w": 168, "h": 40, "radius": 8, "fill": "#151821", "tx": ["lin", 0, 0.5, -200, 0],
     "children": [{"type": "text", "text": "Ação 42%", "font": "Inter", "weight": 700, "size": 18, "color": "#ffd60a", "x": 10, "y": 8}]},
    {"x": 16, "y": 80, "h": 12, "radius": 6, "fill": "#0a66c2", "w": ["lin", 0.2, 0.9, 4, 168]}
  ]}
}"##;

fn header(p: &Path) -> (String, u16, u16, Vec<u8>) {
    let b = std::fs::read(p).unwrap();
    assert!(b.len() > 13, "gif too small: {} bytes", b.len());
    (String::from_utf8_lossy(&b[..6]).into_owned(), u16::from_le_bytes([b[6], b[7]]), u16::from_le_bytes([b[8], b[9]]), b)
}

#[test]
fn library_writes_a_looping_gif89a() {
    let d = tmp("lib");
    let out = d.join("card.gif");
    let s = spec::from_str(CARD, Path::new(".")).unwrap();
    let st = gif::render_gif(&s, &out, &gif::GifOpts { fps: 10.0, scale: 1.0, threads: 2, max_colors: 128 }).unwrap();
    assert_eq!((st.width, st.height, st.frames), (200, 120, 10));
    let (magic, w, h, bytes) = header(&out);
    assert_eq!((magic.as_str(), w, h), ("GIF89a", 200, 120));
    assert_eq!(st.size_bytes as usize, bytes.len());
    // -loop 0: the NETSCAPE2.0 extension that makes it loop forever.
    assert!(bytes.windows(11).any(|x| x == b"NETSCAPE2.0"), "no loop extension");
    assert!(!d.join("card.palette.png").exists(), "the palette is cleaned up");
    let probe = Command::new("ffprobe").args(["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames,width,height", "-of", "csv=p=0"]).arg(&out).output().unwrap();
    let line = String::from_utf8_lossy(&probe.stdout);
    assert!(line.trim().starts_with("200,120,"), "ffprobe: {line}");
    let n: usize = line.trim().rsplit(',').next().unwrap().parse().unwrap();
    // ffmpeg's GIF muxer may merge identical frames; there are several distinct ones.
    assert!((2..=10).contains(&n), "frames {n}");
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn binary_prints_one_json_line_and_scales() {
    let d = tmp("bin");
    let spec_path = d.join("card.json");
    std::fs::write(&spec_path, CARD).unwrap();
    let out = d.join("half.gif");
    let res = Command::new(env!("CARGO_BIN_EXE_scenespec"))
        .args(["gif", "--spec"])
        .arg(&spec_path)
        .arg("--out")
        .arg(&out)
        .args(["--fps", "8", "--scale", "0.5", "--threads", "2"])
        .output()
        .unwrap();
    assert!(res.status.success(), "stderr: {}", String::from_utf8_lossy(&res.stderr));
    let stdout = String::from_utf8_lossy(&res.stdout);
    assert_eq!(stdout.trim().lines().count(), 1);
    let j: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!((j["width"].as_u64(), j["height"].as_u64(), j["frames"].as_u64(), j["fps"].as_f64()), (Some(100), Some(60), Some(8), Some(8.0)));
    assert!(j["sizeBytes"].as_u64().unwrap() > 0 && j["seconds"].as_f64().is_some() && j["out"].is_string());
    let (magic, w, h, _) = header(&out);
    assert_eq!((magic.as_str(), w, h), ("GIF89a", 100, 60));
    // Unknown options are refused, like every other command.
    let bad = Command::new(env!("CARGO_BIN_EXE_scenespec")).args(["gif", "--spec"]).arg(&spec_path).args(["--out", "x.gif", "--audio"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    std::fs::remove_dir_all(&d).ok();
}
