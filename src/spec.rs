//! SceneSpec v1: the JSON a job's direction compiles to. `RawSpec` is the wire
//! format (unknown keys are errors, so a typo never renders silently);
//! `compile` turns it into `Scene`, with every animated value parsed once.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::color::Rgba;
use crate::expr::{self, ColorExpr, Expr};

fn d_fps() -> f64 {
    30.0
}
fn d_one() -> f64 {
    1.0
}
fn d_true() -> bool {
    true
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RawSpec {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default = "d_fps")]
    pub fps: f64,
    pub duration: f64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
    /// Where relative `src` paths resolve (default: the spec file's folder).
    #[serde(default)]
    pub base_dir: Option<String>,
    #[serde(default)]
    pub safe: Option<Safe>,
    #[serde(default)]
    pub audio: Option<AudioSpec>,
    /// Named scenes (for stills at their midpoints and for preflight).
    #[serde(default)]
    pub scenes: Vec<SceneMark>,
    /// The time a `cover` render takes (default 0).
    #[serde(default)]
    pub cover_at: Option<f64>,
    pub root: RawNode,
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Safe {
    pub top: f64,
    pub bottom: f64,
    pub side: f64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SceneMark {
    pub name: String,
    pub from: f64,
    pub to: f64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AudioSpec {
    /// The voice track (audio.m4a). Optional: a cover or a silent reel has none.
    #[serde(default)]
    pub src: Option<String>,
    /// Folder with the effects (`<name>.ogg`).
    #[serde(default)]
    pub sfx_dir: Option<String>,
    #[serde(default)]
    pub sfx: Vec<SfxEvent>,
    /// Two-pass loudnorm to −14 LUFS (I=-14, TP=-1.5, LRA=11), linear.
    #[serde(default = "d_true")]
    pub loudnorm: bool,
    /// High-pass cutoff in Hz (0 disables).
    #[serde(default)]
    pub highpass: Option<f64>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SfxEvent {
    pub at: f64,
    pub name: String,
    /// Final linear gain (the kit's SFX[name] * GAIN * volume).
    #[serde(default = "d_one")]
    pub volume: f64,
    #[serde(default = "d_one")]
    pub rate: f64,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ShadowSpec {
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub blur: f64,
    #[serde(default)]
    pub spread: f64,
    pub color: String,
    #[serde(default)]
    pub inset: bool,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BorderSpec {
    pub w: f64,
    pub color: Value,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SpanSpec {
    pub text: String,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub weight: Option<f64>,
    #[serde(default)]
    pub italic: Option<bool>,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub color: Option<Value>,
    #[serde(default)]
    pub letter_spacing: Option<f64>,
    #[serde(default)]
    pub upper: Option<bool>,
    /// Shown while this is non-zero (a blinking caret); hidden spans take no room.
    #[serde(default)]
    pub when: Option<Value>,
}

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct RectSpec {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ShapeSpec {
    #[serde(default)]
    pub d: Option<String>,
    #[serde(default)]
    pub circle: Option<[f64; 3]>,
    /// [x, y, w, h, rx]
    #[serde(default)]
    pub rect: Option<Vec<f64>>,
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default)]
    pub stroke: Option<String>,
    #[serde(default)]
    pub stroke_width: Option<f64>,
    #[serde(default)]
    pub cap: Option<String>,
    #[serde(default)]
    pub join: Option<String>,
    #[serde(default)]
    pub opacity: Option<f64>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CaretSpec {
    pub size: f64,
    pub color: String,
    #[serde(default)]
    pub gap: f64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Word {
    pub w: String,
    pub s: f64,
    pub e: f64,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CaptionBg {
    pub color: String,
    #[serde(default)]
    pub radius: f64,
    #[serde(default)]
    pub pad_x: f64,
    #[serde(default)]
    pub pad_y: f64,
}

/// Word-highlight captions: pages of up to `maxWords`, the word being said in
/// `active`, the words to come dimmed.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CaptionSpec {
    /// Box top and height; the page is centered in it, across the frame.
    pub y: f64,
    pub h: f64,
    pub max_w: f64,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub weight: Option<f64>,
    pub size: f64,
    pub color: String,
    pub active: String,
    #[serde(default)]
    pub inactive_opacity: Option<f64>,
    #[serde(default)]
    pub active_scale: Option<f64>,
    #[serde(default)]
    pub active_lift: Option<f64>,
    #[serde(default)]
    pub gap_x: Option<f64>,
    #[serde(default)]
    pub line_height: Option<f64>,
    #[serde(default)]
    pub shadow: Vec<ShadowSpec>,
    #[serde(default)]
    pub bg: Option<CaptionBg>,
    /// Characters stripped from the end of each word (",." by default).
    #[serde(default)]
    pub strip: Option<String>,
    #[serde(default)]
    pub max_words: Option<usize>,
    /// A page breaks before it would pass this many characters (0: no limit).
    #[serde(default)]
    pub max_chars: Option<usize>,
    /// A pause longer than this starts a new page.
    #[serde(default)]
    pub gap: Option<f64>,
    /// A page shows this long before its first word (0.05 on the LinkedIn kit).
    #[serde(default)]
    pub lead: Option<f64>,
    /// ...and at most this long after its last word.
    #[serde(default)]
    pub hold: Option<f64>,
    /// The last page ends this long after its last word (None: `hold`).
    #[serde(default)]
    pub last_hold: Option<f64>,
    /// A word stays active this long after it ends.
    #[serde(default)]
    pub active_pad: Option<f64>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PatternSpec {
    /// "grid" (lines) or "dots".
    pub kind: String,
    pub cell: f64,
    /// Row spacing when it differs from `cell` (grid).
    #[serde(default)]
    pub cell_y: Option<f64>,
    /// Line width (grid) or dot radius (dots).
    pub size: f64,
    pub color: String,
    #[serde(default)]
    pub ox: Option<Value>,
    #[serde(default)]
    pub oy: Option<Value>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RawNode {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub show: Option<[f64; 2]>,
    #[serde(default)]
    pub when: Option<Value>,
    // layout
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub gap: Option<f64>,
    #[serde(default)]
    pub row_gap: Option<f64>,
    #[serde(default)]
    pub cols: Option<u32>,
    #[serde(default)]
    pub align: Option<String>,
    #[serde(default)]
    pub justify: Option<String>,
    #[serde(default)]
    pub align_self: Option<String>,
    #[serde(default)]
    pub pad: Option<Value>,
    #[serde(default)]
    pub margin: Option<Value>,
    #[serde(default)]
    pub x: Option<Value>,
    #[serde(default)]
    pub y: Option<Value>,
    #[serde(default)]
    pub x_frac: Option<f64>,
    #[serde(default)]
    pub y_frac: Option<f64>,
    #[serde(default)]
    pub right: Option<f64>,
    #[serde(default)]
    pub bottom: Option<f64>,
    #[serde(default)]
    pub w: Option<Value>,
    #[serde(default)]
    pub h: Option<Value>,
    #[serde(default)]
    pub w_frac: Option<Value>,
    #[serde(default)]
    pub min_w: Option<f64>,
    #[serde(default)]
    pub min_h: Option<f64>,
    /// flex-grow inside a row or col.
    #[serde(default)]
    pub grow: Option<f64>,
    #[serde(default)]
    pub max_w: Option<f64>,
    #[serde(default)]
    pub abs: Option<bool>,
    #[serde(default)]
    pub hcenter: Option<bool>,
    #[serde(default)]
    pub vcenter: Option<bool>,
    #[serde(default)]
    pub border_box: Option<bool>,
    // paint
    #[serde(default)]
    pub fill: Option<Value>,
    #[serde(default)]
    pub radius: Option<Value>,
    #[serde(default)]
    pub border: Option<BorderSpec>,
    #[serde(default)]
    pub shadow: Vec<ShadowSpec>,
    #[serde(default)]
    pub clip: Option<bool>,
    // animation
    #[serde(default)]
    pub opacity: Option<Value>,
    #[serde(default)]
    pub tx: Option<Value>,
    #[serde(default)]
    pub ty: Option<Value>,
    #[serde(default)]
    pub scale: Option<Value>,
    #[serde(default)]
    pub sx: Option<Value>,
    #[serde(default)]
    pub sy: Option<Value>,
    #[serde(default)]
    pub rotate: Option<Value>,
    #[serde(default)]
    pub blur: Option<Value>,
    #[serde(default)]
    pub origin: Option<[f64; 2]>,
    #[serde(default)]
    pub children: Vec<RawNode>,
    /// Preflight: check this node against the safe area (text defaults to yes).
    #[serde(default)]
    pub safe: Option<bool>,
    // text
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub spans: Vec<SpanSpec>,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub weight: Option<f64>,
    #[serde(default)]
    pub italic: Option<bool>,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub color: Option<Value>,
    #[serde(default)]
    pub line_height: Option<f64>,
    #[serde(default)]
    pub letter_spacing: Option<f64>,
    #[serde(default)]
    pub text_align: Option<String>,
    #[serde(default)]
    pub valign: Option<String>,
    #[serde(default)]
    pub upper: Option<bool>,
    #[serde(default)]
    pub nowrap: Option<bool>,
    #[serde(default)]
    pub balance: Option<bool>,
    #[serde(default)]
    pub text_shadow: Vec<ShadowSpec>,
    #[serde(default)]
    pub reveal: Option<Value>,
    #[serde(default)]
    pub caret_dot: Option<CaretSpec>,
    // image / video
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub crop: Option<RectSpec>,
    /// "cover": without a crop, crop the image's center to the box's shape (CSS object-fit: cover).
    #[serde(default)]
    pub fit: Option<String>,
    #[serde(default)]
    pub alpha: Option<bool>,
    #[serde(default)]
    pub src_w: Option<f64>,
    #[serde(default)]
    pub src_h: Option<f64>,
    #[serde(default)]
    pub vs: Option<Value>,
    #[serde(default)]
    pub vx: Option<Value>,
    #[serde(default)]
    pub vy: Option<Value>,
    #[serde(default)]
    pub start: Option<f64>,
    // path
    #[serde(default)]
    pub view_box: Option<[f64; 4]>,
    #[serde(default)]
    pub shapes: Vec<ShapeSpec>,
    // captions
    #[serde(default)]
    pub words: Option<Vec<Word>>,
    #[serde(default)]
    pub words_src: Option<String>,
    #[serde(default)]
    pub captions: Option<CaptionSpec>,
    // pattern
    #[serde(default)]
    pub pattern: Option<PatternSpec>,
}

/* ── Compiled form ─────────────────────────────────────────────────────── */

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layout {
    Abs,
    Col,
    Row,
    Grid,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Justify {
    Start,
    Center,
    End,
    Between,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Rgba,
    pub inset: bool,
}

#[derive(Debug, Clone)]
pub enum Paint {
    Color(ColorExpr),
    Linear { angle: f32, stops: Vec<(f32, Rgba)> },
    /// Ellipse centered at (cx, cy) fractions of the box, radii fractions of its width/height.
    Radial { cx: f32, cy: f32, rx: f32, ry: f32, stops: Vec<(f32, Rgba)> },
}

#[derive(Debug, Clone)]
pub struct Span {
    pub text: String,
    pub style: crate::text::SpanStyle,
    pub color: ColorExpr,
    pub when: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct TextSpec {
    pub spans: Vec<Span>,
    pub line_height: Option<f32>,
    pub align: TextAlign,
    pub valign: Align,
    pub nowrap: bool,
    pub balance: bool,
    pub shadows: Vec<Shadow>,
    pub reveal: Option<Expr>,
    pub caret: Option<(f32, f32, Rgba)>,
}

#[derive(Debug, Clone)]
pub struct Shape {
    pub path: tiny_skia::Path,
    pub fill: Option<Rgba>,
    pub stroke: Option<(Rgba, f32, tiny_skia::LineCap, tiny_skia::LineJoin)>,
}

#[derive(Debug, Clone)]
pub struct VideoSpec {
    pub src: PathBuf,
    pub alpha: bool,
    pub src_w: f32,
    pub src_h: f32,
    pub vs: Expr,
    pub vx: Expr,
    pub vy: Expr,
    pub start: f64,
    pub slot: usize,
}

#[derive(Debug, Clone)]
pub struct Captions {
    pub words: Vec<Word>,
    pub pages: Vec<(usize, usize)>,
    pub spec: CaptionSpec,
    pub style: crate::text::SpanStyle,
    pub shadows: Vec<Shadow>,
    pub color: Rgba,
    pub active: Rgba,
}

#[derive(Debug, Clone)]
pub enum Content {
    None,
    Text(TextSpec),
    Image { src: PathBuf, crop: Option<RectSpec>, cover: bool },
    Path { view_box: [f32; 4], shapes: std::sync::Arc<Vec<Shape>>, key: u64 },
    Video(VideoSpec),
    Captions(Box<Captions>),
    Pattern { grid: bool, cell: (f32, f32), size: f32, color: Rgba, ox: Expr, oy: Expr },
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: String,
    pub content: Content,
    pub show: Option<(f64, f64)>,
    pub when: Option<Expr>,
    pub layout: Layout,
    pub gap: f32,
    pub row_gap: f32,
    pub cols: u32,
    pub align: Align,
    pub justify: Justify,
    pub align_self: Option<Align>,
    pub pad: [f32; 4],
    pub margin: [f32; 4],
    pub x: Expr,
    pub y: Expr,
    pub x_frac: f32,
    pub y_frac: f32,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub w: Option<Expr>,
    pub h: Option<Expr>,
    pub w_frac: Option<Expr>,
    pub min_w: Option<f32>,
    pub min_h: Option<f32>,
    pub max_w: Option<f32>,
    pub grow: f32,
    pub abs: bool,
    pub hcenter: bool,
    pub vcenter: bool,
    pub border_box: bool,
    pub fill: Option<Paint>,
    pub radius: [f32; 4],
    pub border: Option<(f32, ColorExpr)>,
    pub shadows: Vec<Shadow>,
    pub clip: bool,
    pub opacity: Expr,
    pub tx: Expr,
    pub ty: Expr,
    pub scale: Expr,
    pub sx: Expr,
    pub sy: Expr,
    pub rotate: Expr,
    pub blur: Expr,
    pub origin: (f32, f32),
    pub children: Vec<Node>,
    pub safe: bool,
}

#[derive(Debug)]
pub struct Scene {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub title: Option<String>,
    pub background: Rgba,
    pub safe: Safe,
    pub audio: Option<AudioSpec>,
    pub base_dir: PathBuf,
    pub scenes: Vec<SceneMark>,
    pub cover_at: f64,
    pub root: Node,
    pub videos: Vec<VideoSpec>,
}

impl Scene {
    pub fn frames(&self, fps: f64) -> usize {
        (self.duration * fps + 1e-6).floor() as usize
    }
}

pub fn load(path: &Path) -> Result<Scene> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let base = path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    from_str(&text, &base)
}

pub fn from_str(text: &str, spec_dir: &Path) -> Result<Scene> {
    let raw: RawSpec = serde_json::from_str(text).map_err(|e| anyhow!("SceneSpec JSON: {e}"))?;
    compile(raw, spec_dir)
}

pub fn compile(raw: RawSpec, spec_dir: &Path) -> Result<Scene> {
    if raw.version != 1 {
        bail!("SceneSpec version {} is not supported (this renderer reads version 1)", raw.version);
    }
    if raw.width == 0 || raw.height == 0 || raw.width % 2 == 1 || raw.height % 2 == 1 {
        bail!("width and height must be even and non-zero (got {}x{})", raw.width, raw.height);
    }
    if !(raw.duration >= 0.0) || raw.fps <= 0.0 {
        bail!("duration must be >= 0 and fps > 0");
    }
    let base_dir = match &raw.base_dir {
        Some(b) => {
            let p = PathBuf::from(b);
            if p.is_absolute() {
                p
            } else {
                spec_dir.join(p)
            }
        }
        None => spec_dir.to_path_buf(),
    };
    let mut ctx = Ctx { base: base_dir.clone(), videos: Vec::new() };
    let root = compile_node(&raw.root, "root", &mut ctx)?;
    let mut audio = raw.audio.clone();
    if let Some(a) = audio.as_mut() {
        if let Some(src) = &a.src {
            a.src = Some(ctx.resolve(src).to_string_lossy().into_owned());
        }
        if let Some(d) = &a.sfx_dir {
            a.sfx_dir = Some(ctx.resolve(d).to_string_lossy().into_owned());
        }
        for e in &a.sfx {
            if !(e.volume >= 0.0) || !(e.rate > 0.0) {
                bail!("sfx '{}' at {}: volume must be >= 0 and rate > 0", e.name, e.at);
            }
        }
    }
    Ok(Scene {
        width: raw.width,
        height: raw.height,
        fps: raw.fps,
        duration: raw.duration,
        title: raw.title.clone(),
        background: match &raw.background {
            Some(c) => crate::color::parse(c)?,
            None => Rgba::rgb(0, 0, 0),
        },
        safe: raw.safe.unwrap_or(Safe { top: 230.0, bottom: 400.0, side: 110.0 }),
        audio,
        base_dir,
        scenes: raw.scenes.clone(),
        cover_at: raw.cover_at.unwrap_or(0.0),
        root,
        videos: ctx.videos,
    })
}

struct Ctx {
    base: PathBuf,
    videos: Vec<VideoSpec>,
}

impl Ctx {
    fn resolve(&self, p: &str) -> PathBuf {
        let p = PathBuf::from(p);
        if p.is_absolute() {
            p
        } else {
            self.base.join(p)
        }
    }
}

fn sides(v: &Option<Value>, what: &str) -> Result<[f32; 4]> {
    let Some(v) = v else { return Ok([0.0; 4]) };
    let nums: Vec<f32> = match v {
        Value::Number(n) => vec![n.as_f64().unwrap_or(0.0) as f32],
        Value::Array(a) => a.iter().map(|x| x.as_f64().map(|f| f as f32).ok_or_else(|| anyhow!("{what}: numbers only"))).collect::<Result<_>>()?,
        _ => bail!("{what}: a number or [v, h] or [t, r, b, l]"),
    };
    Ok(match nums.len() {
        1 => [nums[0]; 4],
        2 => [nums[0], nums[1], nums[0], nums[1]],
        3 => [nums[0], nums[1], nums[2], nums[1]],
        4 => [nums[0], nums[1], nums[2], nums[3]],
        _ => bail!("{what}: 1 to 4 numbers"),
    })
}

fn radius(v: &Option<Value>) -> Result<[f32; 4]> {
    sides(v, "radius")
}

pub fn shadow(s: &ShadowSpec) -> Result<Shadow> {
    Ok(Shadow { x: s.x as f32, y: s.y as f32, blur: s.blur.max(0.0) as f32, spread: s.spread as f32, color: crate::color::parse(&s.color)?, inset: s.inset })
}

fn stops(v: &Value) -> Result<Vec<(f32, Rgba)>> {
    let arr = v.as_array().ok_or_else(|| anyhow!("gradient stops: [[pos, color], ...]"))?;
    let mut out = Vec::new();
    for s in arr {
        let p = s.as_array().filter(|p| p.len() == 2).ok_or_else(|| anyhow!("gradient stop: [pos, color], got {s}"))?;
        let pos = p[0].as_f64().ok_or_else(|| anyhow!("gradient stop position must be a number"))? as f32;
        let col = crate::color::parse(p[1].as_str().ok_or_else(|| anyhow!("gradient stop color must be a string"))?)?;
        out.push((pos, col));
    }
    if out.len() < 2 {
        bail!("a gradient needs at least two stops");
    }
    Ok(out)
}

fn paint(v: &Value) -> Result<Paint> {
    if let Value::Object(o) = v {
        let get = |k: &str, d: f64| o.get(k).and_then(|x| x.as_f64()).unwrap_or(d) as f32;
        let st = stops(o.get("stops").ok_or_else(|| anyhow!("gradient needs stops"))?)?;
        for k in o.keys() {
            if !["type", "angle", "stops", "cx", "cy", "rx", "ry"].contains(&k.as_str()) {
                bail!("unknown gradient key '{k}'");
            }
        }
        return match o.get("type").and_then(|t| t.as_str()) {
            Some("linear") => Ok(Paint::Linear { angle: get("angle", 180.0), stops: st }),
            Some("radial") => Ok(Paint::Radial { cx: get("cx", 0.5), cy: get("cy", 0.5), rx: get("rx", 0.5), ry: get("ry", 0.5), stops: st }),
            _ => bail!("gradient type must be 'linear' or 'radial'"),
        };
    }
    Ok(Paint::Color(expr::parse_color(v)?))
}

fn parse_path(d: &str) -> Result<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    for seg in svgtypes::SimplifyingPathParser::from(d) {
        match seg.map_err(|e| anyhow!("bad SVG path '{d}': {e}"))? {
            svgtypes::SimplePathSegment::MoveTo { x, y } => pb.move_to(x as f32, y as f32),
            svgtypes::SimplePathSegment::LineTo { x, y } => pb.line_to(x as f32, y as f32),
            svgtypes::SimplePathSegment::Quadratic { x1, y1, x, y } => pb.quad_to(x1 as f32, y1 as f32, x as f32, y as f32),
            svgtypes::SimplePathSegment::CurveTo { x1, y1, x2, y2, x, y } => pb.cubic_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32),
            svgtypes::SimplePathSegment::ClosePath => pb.close(),
        }
    }
    pb.finish().ok_or_else(|| anyhow!("empty SVG path '{d}'"))
}

fn shape(s: &ShapeSpec) -> Result<Shape> {
    let path = if let Some(d) = &s.d {
        parse_path(d)?
    } else if let Some([cx, cy, r]) = s.circle {
        tiny_skia::PathBuilder::from_circle(cx as f32, cy as f32, r as f32).ok_or_else(|| anyhow!("bad circle"))?
    } else if let Some(r) = &s.rect {
        if r.len() < 4 {
            bail!("rect is [x, y, w, h, rx?]");
        }
        crate::raster::rrect_path(r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32, [*r.get(4).unwrap_or(&0.0) as f32; 4]).ok_or_else(|| anyhow!("bad rect"))?
    } else {
        bail!("a shape needs d, circle or rect");
    };
    let fill = s.fill.as_deref().filter(|f| *f != "none").map(crate::color::parse).transpose()?;
    let stroke = match s.stroke.as_deref().filter(|f| *f != "none") {
        Some(c) => {
            let cap = match s.cap.as_deref() {
                Some("round") => tiny_skia::LineCap::Round,
                Some("square") => tiny_skia::LineCap::Square,
                _ => tiny_skia::LineCap::Butt,
            };
            let join = match s.join.as_deref() {
                Some("round") => tiny_skia::LineJoin::Round,
                Some("bevel") => tiny_skia::LineJoin::Bevel,
                _ => tiny_skia::LineJoin::Miter,
            };
            Some((crate::color::parse(c)?, s.stroke_width.unwrap_or(1.0) as f32, cap, join))
        }
        None => None,
    };
    let op = s.opacity.unwrap_or(1.0) as f32;
    Ok(Shape { path, fill: fill.map(|c| c.with_alpha(op)), stroke: stroke.map(|(c, w, a, b)| (c.with_alpha(op), w, a, b)) })
}

fn enum_of<T: Copy>(v: &Option<String>, what: &str, table: &[(&str, T)], d: T) -> Result<T> {
    match v {
        None => Ok(d),
        Some(s) => table.iter().find(|(k, _)| k == s).map(|(_, v)| *v).ok_or_else(|| anyhow!("{what}: '{s}' is not one of {}", table.iter().map(|x| x.0).collect::<Vec<_>>().join(", "))),
    }
}

const ALIGNS: &[(&str, Align)] = &[("start", Align::Start), ("center", Align::Center), ("end", Align::End), ("stretch", Align::Stretch)];

pub fn caption_pages(words: &[Word], c: &CaptionSpec) -> Vec<(usize, usize)> {
    let max_words = c.max_words.unwrap_or(4);
    let max_chars = c.max_chars.unwrap_or(0);
    let gap = c.gap.unwrap_or(0.6);
    let mut out = Vec::new();
    let mut start = 0;
    for i in 0..words.len() {
        if i > start {
            let prev = &words[i - 1];
            let n = i - start;
            let chars: usize = words[start..=i].iter().map(|w| w.w.chars().count()).sum::<usize>() + n;
            let punct = prev.w.ends_with(['.', ',', '!', '?']);
            if n >= max_words || (max_chars > 0 && chars > max_chars) || words[i].s - prev.e > gap || punct {
                out.push((start, i));
                start = i;
            }
        }
    }
    if start < words.len() {
        out.push((start, words.len()));
    }
    out
}

fn compile_node(r: &RawNode, path: &str, ctx: &mut Ctx) -> Result<Node> {
    let id = r.id.clone().unwrap_or_else(|| path.to_string());
    let here = |e: anyhow::Error| e.context(format!("in node {id}"));
    let ex = |v: &Option<Value>, d: f64| expr::parse_opt(v, d);
    let kind = r.kind.as_deref().unwrap_or(if r.text.is_some() || !r.spans.is_empty() { "text" } else { "box" });
    let style_of = |font: &Option<String>, weight: Option<f64>, italic: Option<bool>, size: Option<f64>, ls: Option<f64>, upper: Option<bool>| -> Result<crate::text::SpanStyle> {
        let font = font.clone().or_else(|| r.font.clone()).unwrap_or_else(|| "Outfit".into());
        crate::text::check_family(&font)?;
        Ok(crate::text::SpanStyle {
            font: font.to_lowercase(),
            weight: weight.or(r.weight).unwrap_or(400.0) as f32,
            italic: italic.or(r.italic).unwrap_or(false),
            size: size.or(r.size).unwrap_or(16.0) as f32,
            letter_spacing: ls.or(r.letter_spacing).unwrap_or(0.0) as f32,
            upper: upper.or(r.upper).unwrap_or(false),
        })
    };
    let content = match kind {
        "box" => Content::None,
        "text" => {
            let default_color = r.color.clone().unwrap_or(Value::String("#ffffff".into()));
            let mut spans = Vec::new();
            if let Some(t) = &r.text {
                spans.push(Span { text: t.clone(), style: style_of(&None, None, None, None, None, None)?, color: expr::parse_color(&default_color)?, when: None });
            }
            for s in &r.spans {
                spans.push(Span {
                    text: s.text.clone(),
                    style: style_of(&s.font, s.weight, s.italic, s.size, s.letter_spacing, s.upper)?,
                    color: expr::parse_color(s.color.as_ref().unwrap_or(&default_color))?,
                    when: s.when.as_ref().map(expr::parse).transpose()?,
                });
            }
            if spans.is_empty() {
                bail!("text node {id} has no text or spans");
            }
            Content::Text(TextSpec {
                spans,
                line_height: r.line_height.map(|v| v as f32),
                align: enum_of(&r.text_align, "textAlign", &[("left", TextAlign::Left), ("center", TextAlign::Center), ("right", TextAlign::Right)], TextAlign::Left)?,
                valign: enum_of(&r.valign, "valign", ALIGNS, Align::Start)?,
                nowrap: r.nowrap.unwrap_or(false),
                balance: r.balance.unwrap_or(false),
                shadows: r.text_shadow.iter().map(shadow).collect::<Result<_>>()?,
                reveal: r.reveal.as_ref().map(expr::parse).transpose()?,
                caret: r.caret_dot.as_ref().map(|c| -> Result<_> { Ok((c.gap as f32, c.size as f32, crate::color::parse(&c.color)?)) }).transpose()?,
            })
        }
        "image" => {
            let src = r.src.as_ref().ok_or_else(|| anyhow!("image node {id} needs src"))?;
            let p = ctx.resolve(src);
            if !p.exists() {
                bail!("image {} not found (node {id})", p.display());
            }
            let cover = match r.fit.as_deref() {
                None | Some("fill") => false,
                Some("cover") => true,
                Some(f) => bail!("image fit '{f}' (fill or cover) on node {id}"),
            };
            Content::Image { src: p, crop: r.crop, cover }
        }
        "path" => {
            let shapes: Vec<Shape> = r.shapes.iter().map(shape).collect::<Result<_>>().map_err(here)?;
            let key = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{:?}", r.shapes).hash(&mut h);
                h.finish()
            };
            let vb = r.view_box.unwrap_or([0.0, 0.0, 48.0, 48.0]);
            Content::Path { view_box: [vb[0] as f32, vb[1] as f32, vb[2] as f32, vb[3] as f32], shapes: std::sync::Arc::new(shapes), key }
        }
        "video" => {
            let src = r.src.as_ref().ok_or_else(|| anyhow!("video node {id} needs src"))?;
            let p = ctx.resolve(src);
            if !p.exists() {
                bail!("video {} not found (node {id})", p.display());
            }
            let (sw, sh) = match (r.src_w, r.src_h) {
                (Some(w), Some(h)) => (w as f32, h as f32),
                _ => crate::video::probe_size(&p)?,
            };
            let v = VideoSpec { src: p, alpha: r.alpha.unwrap_or(false), src_w: sw, src_h: sh, vs: ex(&r.vs, 1.0)?, vx: ex(&r.vx, 0.0)?, vy: ex(&r.vy, 0.0)?, start: r.start.unwrap_or(0.0), slot: ctx.videos.len() };
            ctx.videos.push(v.clone());
            Content::Video(v)
        }
        "captions" => {
            let spec = r.captions.clone().ok_or_else(|| anyhow!("captions node {id} needs `captions` style"))?;
            let words: Vec<Word> = match (&r.words, &r.words_src) {
                (Some(w), _) => w.clone(),
                (None, Some(src)) => {
                    let p = ctx.resolve(src);
                    serde_json::from_str(&std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?)?
                }
                _ => bail!("captions node {id} needs words or wordsSrc"),
            };
            let style = style_of(&spec.font, spec.weight, None, Some(spec.size), None, None)?;
            let pages = caption_pages(&words, &spec);
            Content::Captions(Box::new(Captions {
                shadows: spec.shadow.iter().map(shadow).collect::<Result<_>>()?,
                color: crate::color::parse(&spec.color)?,
                active: crate::color::parse(&spec.active)?,
                words,
                pages,
                spec,
                style,
            }))
        }
        "pattern" => {
            let p = r.pattern.as_ref().ok_or_else(|| anyhow!("pattern node {id} needs `pattern`"))?;
            Content::Pattern {
                grid: match p.kind.as_str() {
                    "grid" => true,
                    "dots" => false,
                    k => bail!("pattern kind '{k}' (grid or dots)"),
                },
                cell: (p.cell as f32, p.cell_y.unwrap_or(p.cell) as f32),
                size: p.size as f32,
                color: crate::color::parse(&p.color)?,
                ox: ex(&p.ox, 0.0)?,
                oy: ex(&p.oy, 0.0)?,
            }
        }
        k => bail!("node {id}: unknown type '{k}' (box, text, image, path, video, captions, pattern)"),
    };
    let children = r.children.iter().enumerate().map(|(i, c)| compile_node(c, &format!("{path}.{i}"), ctx)).collect::<Result<Vec<_>>>()?;
    Ok(Node {
        safe: r.safe.unwrap_or(matches!(content, Content::Text(_))),
        content,
        show: r.show.map(|[a, b]| (a, b)),
        when: r.when.as_ref().map(expr::parse).transpose().map_err(here)?,
        layout: enum_of(&r.layout, "layout", &[("abs", Layout::Abs), ("col", Layout::Col), ("row", Layout::Row), ("grid", Layout::Grid)], Layout::Abs)?,
        gap: r.gap.unwrap_or(0.0) as f32,
        row_gap: r.row_gap.or(r.gap).unwrap_or(0.0) as f32,
        cols: r.cols.unwrap_or(1).max(1),
        align: enum_of(&r.align, "align", ALIGNS, Align::Stretch)?,
        justify: enum_of(&r.justify, "justify", &[("start", Justify::Start), ("center", Justify::Center), ("end", Justify::End), ("between", Justify::Between)], Justify::Start)?,
        align_self: r.align_self.as_ref().map(|_| enum_of(&r.align_self, "alignSelf", ALIGNS, Align::Start)).transpose()?,
        pad: sides(&r.pad, "pad")?,
        margin: sides(&r.margin, "margin")?,
        x: ex(&r.x, 0.0).map_err(here)?,
        y: ex(&r.y, 0.0).map_err(here)?,
        x_frac: r.x_frac.unwrap_or(0.0) as f32,
        y_frac: r.y_frac.unwrap_or(0.0) as f32,
        right: r.right.map(|v| v as f32),
        bottom: r.bottom.map(|v| v as f32),
        w: r.w.as_ref().map(expr::parse).transpose().map_err(here)?,
        h: r.h.as_ref().map(expr::parse).transpose().map_err(here)?,
        w_frac: r.w_frac.as_ref().map(expr::parse).transpose().map_err(here)?,
        min_w: r.min_w.map(|v| v as f32),
        min_h: r.min_h.map(|v| v as f32),
        max_w: r.max_w.map(|v| v as f32),
        grow: r.grow.unwrap_or(0.0).max(0.0) as f32,
        abs: r.abs.unwrap_or(false),
        hcenter: r.hcenter.unwrap_or(false),
        vcenter: r.vcenter.unwrap_or(false),
        border_box: r.border_box.unwrap_or(false),
        fill: r.fill.as_ref().map(paint).transpose().map_err(here)?,
        radius: radius(&r.radius)?,
        border: r.border.as_ref().map(|b| -> Result<_> { Ok((b.w as f32, expr::parse_color(&b.color)?)) }).transpose().map_err(here)?,
        shadows: r.shadow.iter().map(shadow).collect::<Result<_>>().map_err(here)?,
        clip: r.clip.unwrap_or(false),
        opacity: ex(&r.opacity, 1.0).map_err(here)?,
        tx: ex(&r.tx, 0.0).map_err(here)?,
        ty: ex(&r.ty, 0.0).map_err(here)?,
        scale: ex(&r.scale, 1.0).map_err(here)?,
        sx: ex(&r.sx, 1.0).map_err(here)?,
        sy: ex(&r.sy, 1.0).map_err(here)?,
        rotate: ex(&r.rotate, 0.0).map_err(here)?,
        blur: ex(&r.blur, 0.0).map_err(here)?,
        origin: r.origin.map(|[a, b]| (a as f32, b as f32)).unwrap_or((0.5, 0.5)),
        children,
        id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(s: &str, a: f64, b: f64) -> Word {
        Word { w: s.into(), s: a, e: b }
    }
    #[test]
    fn pages_follow_the_kit_rules() {
        let words = vec![w("O", 0.0, 0.2), w("problema", 0.2, 0.5), w("das", 0.5, 0.6), w("suas", 0.6, 0.8), w("metas.", 0.8, 1.0), w("Hoje", 1.0, 1.2), w("é", 2.0, 2.1)];
        let spec: CaptionSpec = serde_json::from_value(serde_json::json!({"y": 0, "h": 80, "maxW": 900, "size": 54, "color": "#fff", "active": "#ff0", "maxWords": 4, "maxChars": 28, "gap": 0.6})).unwrap();
        let p = caption_pages(&words, &spec);
        assert_eq!(p, vec![(0, 4), (4, 5), (5, 6), (6, 7)]);
    }
    #[test]
    fn rejects_unknown_keys_and_versions() {
        let bad = r#"{"version":1,"width":100,"height":100,"duration":1,"root":{"tpye":"box"}}"#;
        assert!(from_str(bad, Path::new(".")).is_err());
        let v2 = r#"{"version":2,"width":100,"height":100,"duration":1,"root":{}}"#;
        assert!(from_str(v2, Path::new(".")).unwrap_err().to_string().contains("version"));
        let ok = r##"{"version":1,"width":100,"height":100,"duration":1,"root":{"children":[{"type":"text","text":"Olá","size":20,"color":"#fff"}]}}"##;
        assert!(from_str(ok, Path::new(".")).is_ok());
    }
}
