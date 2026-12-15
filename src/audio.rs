//! The soundtrack in one go: the effects are mixed here (each .ogg decoded once,
//! placed at its frame, resampled for its rate), then ffmpeg adds the voice,
//! high-passes at 80 Hz and applies a measured, linear loudnorm to −14 LUFS,
//! the same chain as src/normalize.ts. It runs on its own thread while the
//! frames render.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};

use crate::spec::AudioSpec;
use crate::video::ffmpeg;

pub const RATE: usize = 48_000;

fn decode_pcm(p: &Path) -> Result<Vec<f32>> {
    let out = Command::new(ffmpeg())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(p)
        .args(["-f", "f32le", "-ac", "2", "-ar", &RATE.to_string(), "-"])
        .output()
        .with_context(|| format!("decoding {}", p.display()))?;
    if !out.status.success() {
        bail!("could not decode {}: {}", p.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// The effects track, stereo interleaved at 48 kHz.
pub fn mix_sfx(a: &AudioSpec, duration: f64, fps: f64) -> Result<Vec<f32>> {
    let n = ((duration * RATE as f64).ceil() as usize + RATE) * 2;
    let mut buf = vec![0f32; n];
    if a.sfx.is_empty() {
        return Ok(buf);
    }
    let dir = PathBuf::from(a.sfx_dir.clone().ok_or_else(|| anyhow!("audio.sfx needs audio.sfxDir"))?);
    let mut cache: HashMap<String, Vec<f32>> = HashMap::new();
    for e in &a.sfx {
        if !cache.contains_key(&e.name) {
            let p = ["ogg", "wav", "mp3"].iter().map(|x| dir.join(format!("{}.{x}", e.name))).find(|p| p.exists()).ok_or_else(|| anyhow!("sound effect '{}' not found in {}", e.name, dir.display()))?;
            cache.insert(e.name.clone(), decode_pcm(&p)?);
        }
    }
    for e in &a.sfx {
        let src = &cache[&e.name];
        // Remotion starts a <Sequence> on a whole frame.
        let at = (e.at * fps).round().max(0.0) / fps;
        let start = (at * RATE as f64).round() as usize * 2;
        let frames_in = src.len() / 2;
        let rate = e.rate;
        let out_frames = (frames_in as f64 / rate) as usize;
        let g = e.volume as f32;
        for i in 0..out_frames {
            let pos = i as f64 * rate;
            let j = pos.floor() as usize;
            if j + 1 >= frames_in {
                break;
            }
            let f = (pos - j as f64) as f32;
            for c in 0..2 {
                let s = src[j * 2 + c] * (1.0 - f) + src[(j + 1) * 2 + c] * f;
                let k = start + i * 2 + c;
                if k < buf.len() {
                    buf[k] += s * g;
                }
            }
        }
    }
    Ok(buf)
}

pub fn write_wav(p: &Path, samples: &[f32]) -> Result<()> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(p)?);
    let data_len = (samples.len() * 4) as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&3u16.to_le_bytes())?; // IEEE float
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&(RATE as u32).to_le_bytes())?;
    f.write_all(&((RATE * 8) as u32).to_le_bytes())?;
    f.write_all(&8u16.to_le_bytes())?;
    f.write_all(&32u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    Ok(())
}

pub struct Loudness {
    pub i: f64,
    pub tp: f64,
    pub lra: f64,
    pub thresh: f64,
    pub offset: f64,
}

pub fn parse_loudnorm(stderr: &str) -> Result<Loudness> {
    let start = stderr.rfind('{').ok_or_else(|| anyhow!("loudnorm printed no measurement"))?;
    let end = stderr.rfind('}').ok_or_else(|| anyhow!("loudnorm printed no measurement"))?;
    let v: serde_json::Value = serde_json::from_str(&stderr[start..=end])?;
    let num = |k: &str| -> Result<f64> {
        v.get(k).and_then(|x| x.as_str()).and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite()).ok_or_else(|| anyhow!("loudnorm measured no {k} (is the audio silent?)"))
    };
    Ok(Loudness { i: num("input_i")?, tp: num("input_tp")?, lra: num("input_lra")?, thresh: num("input_thresh")?, offset: num("target_offset")? })
}

fn chain(a: &AudioSpec, measured: Option<&Loudness>) -> String {
    let mut parts = Vec::new();
    let hp = a.highpass.unwrap_or(80.0);
    if hp > 0.0 {
        parts.push(format!("highpass=f={hp}"));
    }
    if a.loudnorm {
        let base = "loudnorm=I=-14:TP=-1.5:LRA=11:print_format=json".to_string();
        parts.push(match measured {
            None => base,
            Some(m) => format!("{base}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true", m.i, m.tp, m.lra, m.thresh, m.offset),
        });
    }
    if parts.is_empty() {
        "anull".into()
    } else {
        parts.join(",")
    }
}

fn inputs(a: &AudioSpec, sfx: &Path) -> (Vec<String>, String) {
    let mut args = Vec::new();
    match &a.src {
        Some(src) => {
            args.extend(["-i".to_string(), src.clone(), "-i".to_string(), sfx.to_string_lossy().into_owned()]);
            (args, "[0:a]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[v];[1:a]aformat=sample_fmts=fltp:channel_layouts=stereo[s];[v][s]amix=inputs=2:normalize=0:duration=longest".into())
        }
        None => {
            args.extend(["-i".to_string(), sfx.to_string_lossy().into_owned()]);
            (args, "[0:a]aformat=sample_fmts=fltp:channel_layouts=stereo".into())
        }
    }
}

/// Builds the final AAC track into `out` (duration-trimmed). Returns the mix's integrated loudness before normalising.
pub fn build(a: &AudioSpec, duration: f64, fps: f64, work: &Path, out: &Path) -> Result<Option<f64>> {
    let sfx = mix_sfx(a, duration, fps)?;
    let wav = work.with_extension("sfx.wav");
    write_wav(&wav, &sfx)?;
    let (ins, mix) = inputs(a, &wav);
    let t = format!("{duration:.4}");
    let mut measured = None;
    if a.loudnorm {
        let o = Command::new(ffmpeg())
            .args(["-hide_banner", "-nostats", "-nostdin"])
            .args(&ins)
            .args(["-filter_complex", &format!("{mix},{}", chain(a, None)), "-t", &t, "-f", "null", "-"])
            .stdout(Stdio::null())
            .output()?;
        if !o.status.success() {
            bail!("measuring loudness failed: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or(""));
        }
        measured = Some(parse_loudnorm(&String::from_utf8_lossy(&o.stderr))?);
    }
    let o = Command::new(ffmpeg())
        .args(["-v", "error", "-y", "-nostdin"])
        .args(&ins)
        .args(["-filter_complex", &format!("{mix},{}", chain(a, measured.as_ref())), "-t", &t, "-ar", "48000", "-c:a", "aac", "-b:a", "256k"])
        .arg(out)
        .output()?;
    let _ = std::fs::remove_file(&wav);
    if !o.status.success() {
        bail!("encoding the audio failed: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(measured.map(|m| m.i))
}

/// Integrated loudness of a finished file (for checks).
pub fn measure_file(p: &Path) -> Result<f64> {
    let o = Command::new(ffmpeg()).args(["-hide_banner", "-nostats", "-nostdin", "-i"]).arg(p).args(["-vn", "-af", "loudnorm=I=-14:TP=-1.5:LRA=11:print_format=json", "-f", "null", "-"]).output()?;
    Ok(parse_loudnorm(&String::from_utf8_lossy(&o.stderr))?.i)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_loudnorm_json() {
        let s = "junk\n{\n\t\"input_i\" : \"-26.10\",\n\t\"input_tp\" : \"-5.0\",\n\t\"input_lra\" : \"4.2\",\n\t\"input_thresh\" : \"-36.5\",\n\t\"target_offset\" : \"0.3\"\n}\n";
        let l = parse_loudnorm(s).unwrap();
        assert_eq!(l.i, -26.1);
        assert_eq!(l.offset, 0.3);
    }
}
