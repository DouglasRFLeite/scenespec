use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{anyhow, bail, Result};
use scenespec::render::{self, VideoOpts};
use scenespec::{gif, spec, video};

const USAGE: &str = "scenespec (SceneSpec v1)

  scenespec video     --spec S.json --out O.mp4 [--scale 1|0.5] [--fps 30|12] [--encoder auto|nvenc|x264|null]
                          [--threads N] [--quality N] [--no-audio] [--no-cache] [--batch N]
  scenespec stills    --spec S.json --out-dir D [--times 1.5,5,...] [--sheet D/sheet.png] [--scale 0.25] [--threads N]
  scenespec cover     --spec S.json --out O.png [--at T] [--scale 1]
  scenespec gif       --spec S.json --out O.gif [--fps 12] [--scale 1] [--threads N] [--max-colors 256]
  scenespec preflight --spec S.json
  scenespec version

Every command prints one JSON line on stdout. Threads default to RAYON_NUM_THREADS or min(10, cpus/2).";

struct Args {
    cmd: String,
    kv: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse() -> Result<Args> {
        let mut it = std::env::args().skip(1);
        let cmd = it.next().unwrap_or_default();
        let mut kv = Vec::new();
        let rest: Vec<String> = it.collect();
        let mut i = 0;
        while i < rest.len() {
            let k = rest[i].strip_prefix("--").ok_or_else(|| anyhow!("unexpected argument '{}'", rest[i]))?.to_string();
            let v = rest.get(i + 1).filter(|v| !v.starts_with("--")).cloned();
            i += if v.is_some() { 2 } else { 1 };
            kv.push((k, v));
        }
        Ok(Args { cmd, kv })
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.kv.iter().find(|(a, _)| a == k).and_then(|(_, v)| v.as_deref())
    }
    fn flag(&self, k: &str) -> bool {
        self.kv.iter().any(|(a, _)| a == k)
    }
    fn need(&self, k: &str) -> Result<&str> {
        self.get(k).ok_or_else(|| anyhow!("--{k} is required\n\n{USAGE}"))
    }
    fn num<T: std::str::FromStr>(&self, k: &str) -> Result<Option<T>> {
        self.get(k).map(|v| v.parse::<T>().map_err(|_| anyhow!("--{k}: bad number '{v}'"))).transpose()
    }
    fn check(&self, allowed: &[&str]) -> Result<()> {
        for (k, _) in &self.kv {
            if !allowed.contains(&k.as_str()) {
                bail!("unknown option --{k} for '{}'\n\n{USAGE}", self.cmd);
            }
        }
        Ok(())
    }
}

fn run() -> Result<()> {
    let a = Args::parse()?;
    let threads = a.num::<usize>("threads")?.unwrap_or_else(render::default_threads).max(1);
    match a.cmd.as_str() {
        "video" => {
            a.check(&["spec", "out", "scale", "fps", "encoder", "threads", "quality", "no-audio", "no-cache", "batch"])?;
            let scene = spec::load(&PathBuf::from(a.need("spec")?))?;
            let encoder = match a.get("encoder").unwrap_or("auto") {
                "auto" => None,
                "nvenc" => Some(video::Encoder::Nvenc),
                "x264" => Some(video::Encoder::X264),
                "null" => Some(video::Encoder::Null),
                e => bail!("--encoder {e}: auto, nvenc, x264 or null (render only, no file)"),
            };
            let opts = VideoOpts { scale: a.num("scale")?.unwrap_or(1.0), fps: a.num("fps")?, encoder, threads, quality: a.num("quality")?, audio: !a.flag("no-audio"), no_cache: a.flag("no-cache"), batch: a.num("batch")? };
            let stats = render::render_video(&scene, &PathBuf::from(a.need("out")?), &opts)?;
            println!("{}", serde_json::to_string(&stats)?);
        }
        "stills" => {
            a.check(&["spec", "out-dir", "times", "sheet", "scale", "threads"])?;
            let scene = spec::load(&PathBuf::from(a.need("spec")?))?;
            let times: Vec<f64> = match a.get("times") {
                Some(s) => s.split(',').map(|x| x.trim().parse::<f64>().map_err(|_| anyhow!("--times: bad number '{x}'"))).collect::<Result<_>>()?,
                None => render::default_times(&scene),
            };
            if times.is_empty() {
                bail!("no still times (pass --times or give the spec scenes)");
            }
            let dir = PathBuf::from(a.need("out-dir")?);
            let sheet = a.get("sheet").map(PathBuf::from);
            let stats = render::render_stills(&scene, &times, &dir, sheet.as_deref(), a.num("scale")?.unwrap_or(0.25), threads)?;
            println!("{}", serde_json::to_string(&stats)?);
        }
        "cover" | "frame" => {
            a.check(&["spec", "out", "at", "scale", "threads"])?;
            let started = std::time::Instant::now();
            let scene = spec::load(&PathBuf::from(a.need("spec")?))?;
            let t = a.num("at")?.unwrap_or(scene.cover_at);
            let pm = render::render_frame(&scene, t, a.num("scale")?.unwrap_or(1.0))?;
            let out = PathBuf::from(a.need("out")?);
            render::save_png(&pm, &out)?;
            println!("{}", serde_json::json!({"out": out, "width": pm.width(), "height": pm.height(), "at": t, "seconds": (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0}));
        }
        "gif" => {
            a.check(&["spec", "out", "fps", "scale", "threads", "max-colors"])?;
            let scene = spec::load(&PathBuf::from(a.need("spec")?))?;
            let opts = gif::GifOpts { fps: a.num("fps")?.unwrap_or(12.0), scale: a.num("scale")?.unwrap_or(1.0), threads, max_colors: a.num("max-colors")?.unwrap_or(256) };
            let stats = gif::render_gif(&scene, &PathBuf::from(a.need("out")?), &opts)?;
            println!("{}", serde_json::to_string(&stats)?);
        }
        "preflight" => {
            a.check(&["spec", "threads"])?;
            let scene = spec::load(&PathBuf::from(a.need("spec")?))?;
            let r = render::preflight(&scene)?;
            println!("{}", serde_json::to_string(&r)?);
            if !r.ok {
                std::process::exit(1);
            }
        }
        "version" | "--version" => println!("{}", serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "spec": scenespec::SPEC_VERSION})),
        "" | "help" | "--help" | "-h" => println!("{USAGE}"),
        c => bail!("unknown command '{c}'\n\n{USAGE}"),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("scenespec: {e:#}");
            ExitCode::from(2)
        }
    }
}
