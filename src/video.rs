//! ffmpeg at both ends: decoding source videos to RGBA on the CPU (hardware
//! decode through WSL2's /dev/dxg reads back slower than the CPU decodes), and
//! encoding the frames, converted to yuv420p here in parallel, with NVENC when
//! the machine has it, else libx264.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, bail, Context, Result};
use tiny_skia::{IntSize, Pixmap};

pub fn ffmpeg() -> String {
    std::env::var("STUDIO_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}
pub fn ffprobe() -> String {
    std::env::var("STUDIO_FFPROBE").unwrap_or_else(|_| "ffprobe".into())
}

/// WSL2 keeps the NVIDIA driver's libraries (libcuda, libnvidia-encode) in
/// /usr/lib/wsl/lib, which the loader does not search by default.
pub const WSL_LIB: &str = "/usr/lib/wsl/lib";

/// The LD_LIBRARY_PATH an ffmpeg that may use NVENC needs: `current` with the
/// WSL2 driver folder added in front, or None when nothing has to change.
pub fn wsl_ld_library_path(current: Option<&str>, wsl_lib_exists: bool) -> Option<String> {
    if !wsl_lib_exists {
        return None;
    }
    match current {
        Some(cur) if cur.split(':').any(|p| p == WSL_LIB) => None,
        Some(cur) if !cur.is_empty() => Some(format!("{WSL_LIB}:{cur}")),
        _ => Some(WSL_LIB.to_string()),
    }
}

/// Lets a directly run binary find NVENC on WSL2 without exported variables.
fn with_nvenc_env(cmd: &mut Command) -> &mut Command {
    if cfg!(target_os = "linux") {
        let cur = std::env::var("LD_LIBRARY_PATH").ok();
        if let Some(v) = wsl_ld_library_path(cur.as_deref(), Path::new(WSL_LIB).is_dir()) {
            cmd.env("LD_LIBRARY_PATH", v);
        }
    }
    cmd
}

pub fn probe_size(p: &Path) -> Result<(f32, f32)> {
    let out = Command::new(ffprobe())
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
        .arg(p)
        .output()
        .with_context(|| "running ffprobe (install ffmpeg)")?;
    let s = String::from_utf8_lossy(&out.stdout);
    let mut it = s.trim().lines().next().unwrap_or("").split('x');
    let w: f32 = it.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow!("ffprobe gave no size for {}", p.display()))?;
    let h: f32 = it.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow!("ffprobe gave no size for {}", p.display()))?;
    Ok((w, h))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Encoder {
    Nvenc,
    X264,
    /// No encoding: frames are rendered and dropped (to measure the renderer alone).
    Null,
}

impl Encoder {
    pub fn name(self) -> &'static str {
        match self {
            Encoder::Nvenc => "h264_nvenc",
            Encoder::X264 => "libx264",
            Encoder::Null => "null",
        }
    }
}

/// NVENC when a quick test encode works, else libx264.
pub fn detect_encoder() -> Encoder {
    let ok = with_nvenc_env(&mut Command::new(ffmpeg()))
        .args(["-v", "error", "-f", "lavfi", "-i", "color=c=black:s=256x256:d=0.1", "-frames:v", "1", "-c:v", "h264_nvenc", "-f", "null", "-"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        Encoder::Nvenc
    } else {
        Encoder::X264
    }
}

fn even(v: f32) -> u32 {
    let v = v.round().max(2.0) as u32;
    v + (v & 1)
}

pub fn decoded_size(src_w: f32, src_h: f32, scale: f32) -> (u32, u32) {
    (even(src_w * scale), even(src_h * scale))
}

fn premultiply(data: &mut [u8]) {
    for px in data.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 255 {
            continue;
        }
        for c in 0..3 {
            px[c] = ((px[c] as u32 * a + 127) / 255) as u8;
        }
    }
}

fn decode_args(src: &Path, alpha: bool, start: f64, w: u32, h: u32, fps: Option<f64>) -> Vec<String> {
    let mut a: Vec<String> = vec!["-v".into(), "error".into(), "-nostdin".into()];
    if alpha {
        // ffmpeg's native VP9 decoder drops the alpha plane; libvpx keeps it.
        a.extend(["-c:v".into(), "libvpx-vp9".into()]);
    }
    if start > 0.0 {
        a.extend(["-ss".into(), format!("{start:.4}")]);
    }
    a.extend(["-i".into(), src.to_string_lossy().into_owned()]);
    let mut vf = Vec::new();
    if let Some(f) = fps {
        vf.push(format!("fps={f}"));
    }
    vf.push(format!("scale={w}:{h}:flags=bicubic"));
    a.extend(["-vf".into(), vf.join(",")]);
    a.extend(["-an".into(), "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "rgba".into(), "-".into()]);
    a
}

/// A still image that is not a PNG (JPEG, WebP...), decoded by ffmpeg.
pub fn decode_image(path: &Path) -> Result<Pixmap> {
    let (w, h) = probe_size(path)?;
    let (w, h) = (w as u32, h as u32);
    let out = Command::new(ffmpeg())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("decoding {}", path.display()))?;
    let size = (w * h * 4) as usize;
    if out.stdout.len() < size {
        bail!("could not decode {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut buf = out.stdout[..size].to_vec();
    premultiply(&mut buf);
    Pixmap::from_vec(buf, IntSize::from_wh(w, h).ok_or_else(|| anyhow!("bad image size"))?).ok_or_else(|| anyhow!("bad image size"))
}

/// Frames of one source video, decoded ahead on a thread.
pub struct Decoder {
    rx: Receiver<Option<Arc<Pixmap>>>,
    last: Option<Arc<Pixmap>>,
    done: bool,
    child: Child,
    thread: Option<JoinHandle<()>>,
}

impl Decoder {
    pub fn start(src: &Path, alpha: bool, start: f64, w: u32, h: u32, fps: f64, ahead: usize) -> Result<Decoder> {
        let mut child = Command::new(ffmpeg())
            .args(decode_args(src, alpha, start, w, h, Some(fps)))
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| "starting the ffmpeg decoder")?;
        let mut out = child.stdout.take().unwrap();
        let (tx, rx) = sync_channel(ahead.max(1));
        let size = (w * h * 4) as usize;
        let thread = std::thread::spawn(move || loop {
            let mut buf = vec![0u8; size];
            if out.read_exact(&mut buf).is_err() {
                let _ = tx.send(None);
                return;
            }
            if alpha {
                premultiply(&mut buf);
            }
            let pm = Pixmap::from_vec(buf, IntSize::from_wh(w, h).unwrap()).unwrap();
            if tx.send(Some(Arc::new(pm))).is_err() {
                return;
            }
        });
        Ok(Decoder { rx, last: None, done: false, child, thread: Some(thread) })
    }

    /// The next frame; past the end, the last one again.
    pub fn next(&mut self) -> Option<Arc<Pixmap>> {
        if !self.done {
            match self.rx.recv() {
                Ok(Some(f)) => self.last = Some(f),
                _ => self.done = true,
            }
        }
        self.last.clone()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Unblock the reader if it is waiting on a full channel.
        while self.rx.try_recv().is_ok() {}
        if let Some(t) = self.thread.take() {
            drop(t);
        }
    }
}

/// One frame of a video at time `at` (for stills).
pub fn decode_one(src: &Path, alpha: bool, at: f64, w: u32, h: u32) -> Result<Pixmap> {
    let out = Command::new(ffmpeg())
        .args({
            let mut a = decode_args(src, alpha, at.max(0.0), w, h, None);
            let i = a.len() - 1;
            a.splice(i..i, ["-frames:v".to_string(), "1".to_string()]);
            // Stills decode many frames at once, one process each: two threads apiece.
            a.splice(3..3, ["-threads".to_string(), "2".to_string()]);
            a
        })
        .stderr(Stdio::piped())
        .output()
        .with_context(|| "running ffmpeg for a still")?;
    let size = (w * h * 4) as usize;
    if out.stdout.len() < size {
        // Past the end: the last frame.
        if at > 0.1 {
            return decode_last(src, alpha, w, h);
        }
        bail!("could not decode a frame of {} at {at}s: {}", src.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut buf = out.stdout[..size].to_vec();
    if alpha {
        premultiply(&mut buf);
    }
    Pixmap::from_vec(buf, IntSize::from_wh(w, h).unwrap()).ok_or_else(|| anyhow!("bad frame size"))
}

fn decode_last(src: &Path, alpha: bool, w: u32, h: u32) -> Result<Pixmap> {
    let mut a: Vec<String> = vec!["-v".into(), "error".into(), "-nostdin".into(), "-sseof".into(), "-0.5".into()];
    if alpha {
        a.extend(["-c:v".into(), "libvpx-vp9".into()]);
    }
    a.extend(["-i".into(), src.to_string_lossy().into_owned(), "-vf".into(), format!("scale={w}:{h}"), "-update".into(), "1".into(), "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "rgba".into(), "-".into()]);
    let out = Command::new(ffmpeg()).args(a).output()?;
    let size = (w * h * 4) as usize;
    if out.stdout.len() < size {
        bail!("could not decode the last frame of {}", src.display());
    }
    let start = out.stdout.len() - size;
    let mut buf = out.stdout[start..].to_vec();
    if alpha {
        premultiply(&mut buf);
    }
    Pixmap::from_vec(buf, IntSize::from_wh(w, h).unwrap()).ok_or_else(|| anyhow!("bad frame size"))
}

/// BT.709 limited-range yuv420p from an opaque RGBA canvas.
pub fn rgba_to_yuv420(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 3 / 2];
    let (yp, uv) = out.split_at_mut(w * h);
    let (up, vp) = uv.split_at_mut(w * h / 4);
    // Coefficients * 2^16, already scaled to the limited range.
    const YR: i32 = 11966; // 0.2126 * 219/255
    const YG: i32 = 40254; // 0.7152 * 219/255
    const YB: i32 = 4064; // 0.0722 * 219/255
    const UR: i32 = -6596; // -0.1146 * 224/255
    const UG: i32 = -22183; // -0.3854 * 224/255
    const UB: i32 = 28779; // 0.5 * 224/255
    const VR: i32 = 28779;
    const VG: i32 = -26142; // -0.4542 * 224/255
    const VB: i32 = -2636; // -0.0458 * 224/255
    for y in 0..h {
        let row = &rgba[y * w * 4..(y + 1) * w * 4];
        let yrow = &mut yp[y * w..(y + 1) * w];
        for (x, px) in row.chunks_exact(4).enumerate() {
            let (r, g, b) = (px[0] as i32, px[1] as i32, px[2] as i32);
            yrow[x] = (((YR * r + YG * g + YB * b) >> 16) + 16).clamp(0, 255) as u8;
        }
    }
    let cw = w / 2;
    for cy in 0..h / 2 {
        let r0 = &rgba[(2 * cy) * w * 4..(2 * cy + 1) * w * 4];
        let r1 = &rgba[(2 * cy + 1) * w * 4..(2 * cy + 2) * w * 4];
        for cx in 0..cw {
            let i = cx * 8;
            let r = r0[i] as i32 + r0[i + 4] as i32 + r1[i] as i32 + r1[i + 4] as i32;
            let g = r0[i + 1] as i32 + r0[i + 5] as i32 + r1[i + 1] as i32 + r1[i + 5] as i32;
            let b = r0[i + 2] as i32 + r0[i + 6] as i32 + r1[i + 2] as i32 + r1[i + 6] as i32;
            up[cy * cw + cx] = (((UR * r + UG * g + UB * b) >> 18) + 128).clamp(0, 255) as u8;
            vp[cy * cw + cx] = (((VR * r + VG * g + VB * b) >> 18) + 128).clamp(0, 255) as u8;
        }
    }
    out
}

pub struct EncoderProc {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    pub path: PathBuf,
}

impl EncoderProc {
    pub fn start(out: &Path, w: u32, h: u32, fps: f64, enc: Encoder, quality: Option<u32>, threads: usize) -> Result<EncoderProc> {
        if enc == Encoder::Null {
            return Ok(EncoderProc { child: None, stdin: None, path: out.to_path_buf() });
        }
        let mut a: Vec<String> = vec!["-v".into(), "error".into(), "-y".into(), "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "yuv420p".into(), "-s".into(), format!("{w}x{h}"), "-r".into(), format!("{fps}"), "-i".into(), "-".into()];
        match enc {
            Encoder::Nvenc => a.extend(["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq"].iter().map(|s| s.to_string()).chain([quality.unwrap_or(20).to_string(), "-b:v".into(), "0".into()])),
            Encoder::Null => {}
            Encoder::X264 => a.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf"].iter().map(|s| s.to_string()).chain([quality.unwrap_or(18).to_string(), "-threads".into(), threads.to_string()])),
        }
        a.extend(["-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv", "-movflags", "+faststart"].iter().map(|s| s.to_string()));
        a.push(out.to_string_lossy().into_owned());
        let mut child = with_nvenc_env(&mut Command::new(ffmpeg())).args(&a).stdin(Stdio::piped()).stderr(Stdio::inherit()).spawn().with_context(|| "starting the ffmpeg encoder")?;
        let stdin = child.stdin.take();
        Ok(EncoderProc { child: Some(child), stdin, path: out.to_path_buf() })
    }

    pub fn write(&mut self, frame: &[u8]) -> Result<()> {
        match self.stdin.as_mut() {
            Some(s) => s.write_all(frame).map_err(|e| anyhow!("the encoder stopped taking frames: {e}")),
            None => Ok(()),
        }
    }

    pub fn finish(mut self) -> Result<()> {
        drop(self.stdin.take());
        let Some(mut child) = self.child.take() else { return Ok(()) };
        let st = child.wait()?;
        if !st.success() {
            bail!("ffmpeg encoder failed ({st})");
        }
        Ok(())
    }
}

/// Put the video and the finished audio together (stream copy).
pub fn mux(video: &Path, audio: Option<&Path>, out: &Path, duration: f64) -> Result<()> {
    let mut a: Vec<String> = vec!["-v".into(), "error".into(), "-y".into(), "-i".into(), video.to_string_lossy().into_owned()];
    if let Some(au) = audio {
        a.extend(["-i".into(), au.to_string_lossy().into_owned(), "-map".into(), "0:v".into(), "-map".into(), "1:a".into()]);
    }
    a.extend(["-c".into(), "copy".into(), "-t".into(), format!("{duration:.4}"), "-movflags".into(), "+faststart".into(), out.to_string_lossy().into_owned()]);
    let st = Command::new(ffmpeg()).args(&a).status()?;
    if !st.success() {
        bail!("muxing failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wsl_lib_joins_ld_library_path_once() {
        assert_eq!(wsl_ld_library_path(None, false), None);
        assert_eq!(wsl_ld_library_path(Some("/opt/x"), false), None);
        assert_eq!(wsl_ld_library_path(None, true).as_deref(), Some(WSL_LIB));
        assert_eq!(wsl_ld_library_path(Some(""), true).as_deref(), Some(WSL_LIB));
        assert_eq!(wsl_ld_library_path(Some("/opt/x"), true).as_deref(), Some("/usr/lib/wsl/lib:/opt/x"));
        assert_eq!(wsl_ld_library_path(Some("/opt/x:/usr/lib/wsl/lib"), true), None);
    }
    #[test]
    fn yuv_of_known_colors() {
        let white = vec![255u8; 4 * 4 * 4];
        let y = rgba_to_yuv420(&white, 4, 4);
        assert!((y[0] as i32 - 235).abs() <= 1);
        assert!((y[16] as i32 - 128).abs() <= 1);
        let mut black = vec![0u8; 4 * 4 * 4];
        black.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        let y = rgba_to_yuv420(&black, 4, 4);
        assert_eq!(y[0], 16);
        let red: Vec<u8> = (0..16).flat_map(|_| [255u8, 0, 0, 255]).collect();
        let y = rgba_to_yuv420(&red, 4, 4);
        assert!((y[0] as i32 - 63).abs() <= 1, "Y {}", y[0]);
        assert!((y[20] as i32 - 240).abs() <= 1, "V {}", y[20]);
    }
}
