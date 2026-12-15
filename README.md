# scenespec

[![Rust](https://img.shields.io/badge/rust-2D_renderer-f97316?style=flat-square&logo=rust&logoColor=white)](https://github.com/topics/rust)
[![tiny-skia](https://img.shields.io/badge/tiny--skia-CPU_raster-1e293b?style=flat-square)](https://github.com/topics/tiny-skia)
[![ffmpeg](https://img.shields.io/badge/ffmpeg-H.264_%2F_GIF-1e293b?style=flat-square&logo=ffmpeg&logoColor=white)](https://github.com/topics/ffmpeg)
[![video](https://img.shields.io/badge/output-video_%7C_gif_%7C_png-1e293b?style=flat-square)](https://github.com/topics/video)
[![License: MIT](https://img.shields.io/badge/license-MIT-1e293b?style=flat-square)](LICENSE)

![Replacing Headless Chrome with 4,800 Lines of Rust](docs/assets/cover.png)

**`scenespec`** is a fast, headless-Chrome-free 2D video, GIF, and PNG renderer written in Rust. Feed it a declarative **SceneSpec v1** JSON file and get back an H.264 MP4 (with optional -14 LUFS audio mixing), a looping GIF, a static PNG, or a review contact sheet in seconds.

- **~4,800 lines of Rust**, **8 crates** (`tiny-skia`, `rustybuzz`, `ttf-parser`, `rayon`, `svgtypes`, `serde`, `serde_json`, `anyhow`), zero browser processes.
- **Bundled variable fonts** (`Inter`, `Outfit`, `JetBrains Mono`, `Instrument Serif`, `DejaVu Sans`) — no system font setup required.
- **Strict JSON contract** — every unknown key fails loudly in under 1 ms (`preflight`) before a single frame is rasterized.
- **CPU 2D raster + GPU H.264 encode** — `tiny-skia` + `rayon` draws 1080p frames at ~170 fps in ~340 MB RAM, then pipes BT.709 `yuv420p` into `ffmpeg` (`h264_nvenc` when available, `libx264` fallback).

---

## Benchmarks

Measured on a laptop running WSL2 (i7-13650HX, 15 GB RAM, RTX 3050 6 GB), 1080x1920 @ 30 fps, -14 LUFS:

![Remotion vs. scenespec benchmarks](docs/assets/benchmarks.png)

| Workload | Remotion (Headless Chrome) | `scenespec` (NVENC) | `scenespec` (CPU `libx264`) | Speedup |
|---|---:|---:|---:|---:|
| 34.5 s talking-head Reel (1,035 frames) | 437.6 s | **9.3 s** | 10.9 s | **47.1x** |
| 54.5 s faceless UI walkthrough (1,635 frames) | ~115 s | **15.1 s** | 14.5 s | **~7.5x** |
| 14 review stills + contact sheet (540x960) | 37.9 s | **0.45 s** | 0.50 s | **84x** |
| Static 1080x1920 cover PNG | ~12 s | **0.19 s** | 0.09 s | **~60x** |

*The banner, benchmark chart, diagrams, and all five GIFs in this README were rendered by `scenespec` itself.*

---

## Quickstart

### Prerequisites
- Rust toolchain (`cargo`)
- `ffmpeg` and `ffprobe` on your `PATH`

### Build & test
```sh
cargo build --release
cargo test --release
```

### Run the included examples
```sh
# 1. Validate a spec in <1 ms (checks cues, overflow, safe area, unknown keys)
./target/release/scenespec preflight --spec examples/card.json

# 2. Render a static PNG infographic
./target/release/scenespec cover --spec examples/card.json --out out/card.png

# 3. Render a looping animated GIF (two-pass palettegen/paletteuse)
./target/release/scenespec gif --spec examples/spring-gif.json --out out/spring.gif --fps 15

# 4. Render an H.264 MP4 video (auto-picks NVENC or libx264)
./target/release/scenespec video --spec examples/spring-gif.json --out out/spring.mp4 --no-audio
```

Every command prints a single JSON line to `stdout` with timings and dimensions.

---

## Architecture

Authoring stays in whatever language you like (TypeScript, Python, or an AI agent writing JSON). `scenespec` owns only the pixels and media pipe:

![Architecture: TypeScript SceneSpec to Rust raster and NVENC](docs/assets/architecture.png)

### Six 2D Primitives

Instead of re-implementing HTML and CSS, `scenespec` implements only the six primitives needed for programmatic videos, infographics, and walkthroughs:

![SceneSpec Node Tree](docs/assets/node-tree.png)

### Declarative Motion Expressions

Any numeric property (`x`, `y`, `tx`, `ty`, `scale`, `opacity`, `blur`, `crop`) accepts a literal number, `"t"` (seconds), or an expression array:

| Spring physics (`["sp", ...]`) | Multi-stop camera glide (`["glide", ...]`) |
|---|---|
| ![Spring expression](docs/assets/expr-spring.gif) | ![Glide expression](docs/assets/expr-glide.gif) |

| Crossfade envelope (`["win", ...]`) | Click feedback (`["pulse", at]`) |
|---|---|
| ![Window expression](docs/assets/expr-win.gif) | ![Pulse expression](docs/assets/expr-pulse.gif) |

### Overlay & Static Frame Cache

In talking-head videos, the webcam moves every frame while graphic cards and captions stay still for seconds at a time. `scenespec` splits each frame's display list right after the last `video` op, quantizes transforms to 1/64 px, and hashes the overlay so unchanged layers reuse cached pixmaps in <0.1 ms:

![Overlay cache: Frame 42 miss vs Frame 43-44 hits](docs/assets/for-each-frame.gif)

---

## CLI Reference

```text
scenespec video     --spec S.json --out O.mp4 [--scale 1|0.5] [--fps 30|12]
                    [--encoder auto|nvenc|x264|null] [--threads N] [--quality N]
                    [--no-audio] [--no-cache] [--batch N]
scenespec gif       --spec S.json --out O.gif [--fps 12] [--scale 1]
                    [--threads N] [--max-colors 256]
scenespec stills    --spec S.json --out-dir D [--times 1.5,5,...]
                    [--sheet D/sheet.png] [--scale 0.25] [--threads N]
scenespec cover     --spec S.json --out O.png [--at T] [--scale 1]
scenespec preflight --spec S.json
scenespec version
```

Full format reference: [docs/spec.md](docs/spec.md).

---

## Bundled Fonts & License

Code is released under the [MIT License](LICENSE). Bundled fonts in `fonts/` keep their original open licenses (see [fonts/README.md](fonts/README.md) and `fonts/licenses/`).
