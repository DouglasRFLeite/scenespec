//! The display list a frame resolves to, and how it is painted with tiny-skia.
//! Ops carry device-space transforms quantized to 1/64 px, so two frames that
//! look the same produce the same list, which is what the frame cache keys on.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, IntRect, LinearGradient, Paint, PathBuilder, Pattern, Pixmap, PixmapMut, PixmapPaint, Point, RadialGradient, Rect, Shader,
    SpreadMode, Stroke, Transform,
};

use crate::color::Rgba;
use crate::spec::{Shadow, Shape};
use crate::text::TextLayout;

/// A transform quantized for hashing: [sx, ky, kx, sy, tx, ty].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tq(pub [f32; 6]);

impl Tq {
    pub fn from(t: Transform) -> Tq {
        let q = |v: f32, s: f32| (v * s).round() / s;
        Tq([q(t.sx, 4096.0), q(t.ky, 4096.0), q(t.kx, 4096.0), q(t.sy, 4096.0), q(t.tx, 64.0), q(t.ty, 64.0)])
    }
    pub fn ts(self) -> Transform {
        let [sx, ky, kx, sy, tx, ty] = self.0;
        Transform::from_row(sx, ky, kx, sy, tx, ty)
    }
    /// The transform's scale (geometric mean of the axes).
    pub fn scale(self) -> f32 {
        let t = self.ts();
        ((t.sx * t.sy - t.kx * t.ky).abs()).sqrt().max(1e-3)
    }
}

pub fn qa(a: f32) -> f32 {
    (a.clamp(0.0, 1.0) * 255.0).round() / 255.0
}
pub fn qv(v: f32) -> f32 {
    (v * 64.0).round() / 64.0
}

#[derive(Clone)]
pub struct Img(pub Arc<Pixmap>, pub String);
impl std::fmt::Debug for Img {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Img({})", self.1)
    }
}

#[derive(Clone)]
pub struct Shapes(pub Arc<Vec<Shape>>, pub u64);
impl std::fmt::Debug for Shapes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shapes({:x})", self.1)
    }
}

#[derive(Debug, Clone)]
pub enum PaintQ {
    Color(u32),
    Linear { angle: f32, stops: Vec<(f32, u32)> },
    Radial { cx: f32, cy: f32, rx: f32, ry: f32, stops: Vec<(f32, u32)> },
}

#[derive(Debug, Clone)]
pub struct ShadowQ {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: u32,
    pub inset: bool,
}

impl ShadowQ {
    pub fn from(s: &Shadow) -> ShadowQ {
        ShadowQ { x: s.x, y: s.y, blur: s.blur, spread: s.spread, color: s.color.key(), inset: s.inset }
    }
    fn extent(&self) -> f32 {
        self.blur * 1.5 + self.spread.max(0.0) + self.x.abs().max(self.y.abs())
    }
}

#[derive(Debug, Clone)]
pub enum Op {
    Shadow { w: f32, h: f32, r: [f32; 4], s: ShadowQ, ts: Tq, a: f32 },
    Fill { w: f32, h: f32, r: [f32; 4], paint: PaintQ, ts: Tq, a: f32 },
    Border { w: f32, h: f32, r: [f32; 4], bw: f32, color: u32, ts: Tq, a: f32 },
    Text { layout: Arc<TextLayout>, ox: f32, oy: f32, aligns: Vec<f32>, colors: Vec<u32>, shadows: Vec<ShadowQ>, caret: Option<(f32, f32, f32, u32)>, ts: Tq, a: f32 },
    Image { img: Img, crop: [f32; 4], w: f32, h: f32, r: [f32; 4], ts: Tq, a: f32 },
    Path { shapes: Shapes, vb: [f32; 4], w: f32, h: f32, ts: Tq, a: f32 },
    Video { slot: usize, w: f32, h: f32, r: [f32; 4], vs: f32, vx: f32, vy: f32, ts: Tq, a: f32 },
    Pattern { grid: bool, cell: (f32, f32), size: f32, color: u32, ox: f32, oy: f32, w: f32, h: f32, ts: Tq, a: f32 },
    Layer { ops: Vec<Op>, a: f32, blur: f32, clip: Option<(f32, f32, [f32; 4], Tq)> },
}

fn color_of(key: u32) -> tiny_skia::Color {
    let c = |s: u32| ((key >> s) & 255) as u8;
    tiny_skia::Color::from_rgba8(c(24), c(16), c(8), c(0))
}

fn rgba_of(key: u32) -> Rgba {
    let c = |s: u32| ((key >> s) & 255) as f32 / 255.0;
    Rgba { r: c(24), g: c(16), b: c(8), a: c(0) }
}

pub fn rrect_path(x: f32, y: f32, w: f32, h: f32, r: [f32; 4]) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let max = (w.min(h)) / 2.0;
    let [tl, tr, br, bl] = r.map(|v| v.clamp(0.0, max));
    if tl + tr + br + bl < 0.01 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(x, y, w, h)?));
    }
    // Cubic approximation of each corner (kappa).
    const K: f32 = 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + tl, y);
    pb.line_to(x + w - tr, y);
    pb.cubic_to(x + w - tr + tr * K, y, x + w, y + tr - tr * K, x + w, y + tr);
    pb.line_to(x + w, y + h - br);
    pb.cubic_to(x + w, y + h - br + br * K, x + w - br + br * K, y + h, x + w - br, y + h);
    pb.line_to(x + bl, y + h);
    pb.cubic_to(x + bl - bl * K, y + h, x, y + h - bl + bl * K, x, y + h - bl);
    pb.line_to(x, y + tl);
    pb.cubic_to(x, y + tl - tl * K, x + tl - tl * K, y, x + tl, y);
    pb.close();
    pb.finish()
}

fn push_rrect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: [f32; 4]) {
    if let Some(p) = rrect_path(x, y, w, h, r) {
        pb.push_path(&p);
    }
}

fn ring_path(w: f32, h: f32, r: [f32; 4], inset: f32, width: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let ro = r.map(|v| (v - inset).max(0.0));
    push_rrect(&mut pb, inset, inset, w - 2.0 * inset, h - 2.0 * inset, ro);
    let ri = r.map(|v| (v - inset - width).max(0.0));
    push_rrect(&mut pb, inset + width, inset + width, w - 2.0 * (inset + width), h - 2.0 * (inset + width), ri);
    pb.finish()
}

fn bbox(ts: Transform, x: f32, y: f32, w: f32, h: f32) -> Option<Rect> {
    let mut pts = [Point::from_xy(x, y), Point::from_xy(x + w, y), Point::from_xy(x, y + h), Point::from_xy(x + w, y + h)];
    ts.map_points(&mut pts);
    Rect::from_ltrb(
        pts.iter().map(|p| p.x).fold(f32::MAX, f32::min),
        pts.iter().map(|p| p.y).fold(f32::MAX, f32::min),
        pts.iter().map(|p| p.x).fold(f32::MIN, f32::max),
        pts.iter().map(|p| p.y).fold(f32::MIN, f32::max),
    )
}

fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Rect::from_ltrb(a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom())),
        (a, None) => a,
        (None, b) => b,
    }
}

fn layer_bounds(ops: &[Op], blur: f32, clip: Option<&(f32, f32, [f32; 4], Tq)>) -> Option<Rect> {
    let mut b = None;
    for o in ops {
        b = union(b, o.bounds());
    }
    if let Some((w, h, _, ts)) = clip {
        let c = bbox(ts.ts(), 0.0, 0.0, *w, *h)?;
        let bb = b?;
        b = Rect::from_ltrb(bb.left().max(c.left()), bb.top().max(c.top()), bb.right().min(c.right()), bb.bottom().min(c.bottom()));
    }
    let e = blur * 3.0;
    b.and_then(|r| Rect::from_ltrb(r.left() - e, r.top() - e, r.right() + e, r.bottom() + e))
}

/// An axis-aligned transform (scale and translate only): rects stay rects.
fn axis_aligned(t: Transform) -> bool {
    t.kx == 0.0 && t.ky == 0.0 && t.sx > 0.0 && t.sy > 0.0
}

fn map_rect(t: Transform, r: Rect) -> Option<Rect> {
    Rect::from_xywh(r.x() * t.sx + t.tx, r.y() * t.sy + t.ty, r.width() * t.sx, r.height() * t.sy)
}

impl Op {
    /// Device-space bounds, generous enough to hold shadows and blur.
    pub fn bounds(&self) -> Option<Rect> {
        match self {
            Op::Shadow { w, h, s, ts, .. } => {
                let e = s.extent();
                bbox(ts.ts(), -e, -e, w + 2.0 * e, h + 2.0 * e)
            }
            Op::Fill { w, h, ts, .. } | Op::Border { w, h, ts, .. } | Op::Image { w, h, ts, .. } | Op::Path { w, h, ts, .. } | Op::Video { w, h, ts, .. } | Op::Pattern { w, h, ts, .. } => {
                // Paths may stroke a little past their box.
                let e = if matches!(self, Op::Path { .. }) { w.max(*h) * 0.1 } else { 0.0 };
                bbox(ts.ts(), -e, -e, w + 2.0 * e, h + 2.0 * e)
            }
            Op::Text { layout, ox, oy, shadows, ts, .. } => {
                let e = shadows.iter().map(|s| s.extent()).fold(0.0, f32::max) + layout.height * 0.3;
                bbox(ts.ts(), ox - e, oy - e, layout.width.max(layout.ink_width) + 2.0 * e, layout.height + 2.0 * e)
            }
            Op::Layer { ops, blur, clip, .. } => layer_bounds(ops, *blur, clip.as_ref()),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Op::Shadow { .. } => "shadow",
            Op::Fill { paint: PaintQ::Color(_), .. } => "fill",
            Op::Fill { .. } => "gradient",
            Op::Border { .. } => "border",
            Op::Text { .. } => "text",
            Op::Image { .. } => "image",
            Op::Path { .. } => "path",
            Op::Video { .. } => "video",
            Op::Pattern { .. } => "pattern",
            Op::Layer { blur, clip, .. } if *blur > 0.05 => if clip.is_some() { "layer-blur-clip" } else { "layer-blur" },
            Op::Layer { clip: Some(_), .. } => "layer-clip",
            Op::Layer { .. } => "layer",
        }
    }

    fn kind_in(&self) -> &'static str {
        match self.kind() {
            "shadow" => "  in: shadow",
            "fill" => "  in: fill",
            "gradient" => "  in: gradient",
            "border" => "  in: border",
            "text" => "  in: text",
            "image" => "  in: image",
            "path" => "  in: path",
            "video" => "  in: video",
            "pattern" => "  in: pattern",
            _ => "  in: layer",
        }
    }

    pub fn has_video(&self) -> bool {
        match self {
            Op::Video { .. } => true,
            Op::Layer { ops, .. } => ops.iter().any(|o| o.has_video()),
            _ => false,
        }
    }
}

/* ── Caches ───────────────────────────────────────────────────────────── */

#[derive(Default)]
struct Caches {
    images: RwLock<HashMap<String, Arc<Pixmap>>>,
    shadows: RwLock<HashMap<String, Arc<(Pixmap, f32, f32)>>>,
    fills: RwLock<HashMap<String, Arc<Pixmap>>>,
    masks: RwLock<HashMap<String, Arc<tiny_skia::Mask>>>,
}

fn caches() -> &'static Caches {
    static C: OnceLock<Caches> = OnceLock::new();
    C.get_or_init(Caches::default)
}

pub fn load_image(path: &std::path::Path) -> anyhow::Result<Img> {
    let key = path.to_string_lossy().into_owned();
    if let Some(p) = caches().images.read().unwrap().get(&key) {
        return Ok(Img(p.clone(), key));
    }
    let data = std::fs::read(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
    let pm = if data.starts_with(b"\x89PNG") {
        Pixmap::decode_png(&data).map_err(|e| anyhow::anyhow!("decoding {}: {e}", path.display()))?
    } else {
        // JPEG, WebP and the rest: through ffmpeg.
        crate::video::decode_image(path)?
    };
    let arc = Arc::new(pm);
    caches().images.write().unwrap().insert(key.clone(), arc.clone());
    Ok(Img(arc, key))
}

fn cached_mask(key: String, make: impl FnOnce() -> Option<tiny_skia::Mask>) -> Option<Arc<tiny_skia::Mask>> {
    if let Some(m) = caches().masks.read().unwrap().get(&key) {
        return Some(m.clone());
    }
    let v = Arc::new(make()?);
    let mut m = caches().masks.write().unwrap();
    if m.len() > 32 {
        m.clear();
    }
    m.insert(key, v.clone());
    Some(v)
}

fn cached_fill(key: String, make: impl FnOnce() -> Option<Pixmap>) -> Option<Arc<Pixmap>> {
    if let Some(p) = caches().fills.read().unwrap().get(&key) {
        return Some(p.clone());
    }
    let v = Arc::new(make()?);
    let mut m = caches().fills.write().unwrap();
    if m.len() > 24 {
        m.clear();
    }
    m.insert(key, v.clone());
    Some(v)
}

fn is_int_translate(t: Transform) -> bool {
    t.sx == 1.0 && t.sy == 1.0 && t.kx == 0.0 && t.ky == 0.0 && t.tx.fract() == 0.0 && t.ty.fract() == 0.0
}

/// Premultiplied source-over of `src` at (x, y), times `a`, clipped to `dst`.
pub fn blit_over(dst: &mut PixmapMut, src: &Pixmap, x: i32, y: i32, a: f32) {
    let (dw, dh) = (dst.width() as i32, dst.height() as i32);
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    let (x0, y0, x1, y1) = (x.max(0), y.max(0), (x + sw).min(dw), (y + sh).min(dh));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let k = (a.clamp(0.0, 1.0) * 256.0) as u32;
    let d = dst.data_mut();
    let s = src.data();
    for row in y0..y1 {
        let dr = &mut d[((row * dw + x0) * 4) as usize..((row * dw + x1) * 4) as usize];
        let sr = &s[(((row - y) * sw + (x0 - x)) * 4) as usize..(((row - y) * sw + (x1 - x)) * 4) as usize];
        for (dp, sp) in dr.chunks_exact_mut(4).zip(sr.chunks_exact(4)) {
            let sa = (sp[3] as u32 * k) >> 8;
            if sa == 0 {
                continue;
            }
            let inv = 255 - sa;
            for c in 0..4 {
                let sc = (sp[c] as u32 * k) >> 8;
                dp[c] = (sc + (dp[c] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

fn cached_shadow(key: String, make: impl FnOnce() -> Option<(Pixmap, f32, f32)>) -> Option<Arc<(Pixmap, f32, f32)>> {
    if let Some(p) = caches().shadows.read().unwrap().get(&key) {
        return Some(p.clone());
    }
    let v = Arc::new(make()?);
    let mut m = caches().shadows.write().unwrap();
    if m.len() > 4000 {
        m.clear();
    }
    m.insert(key, v.clone());
    Some(v)
}

/* ── Blur ─────────────────────────────────────────────────────────────── */

fn boxes(sigma: f32) -> [usize; 3] {
    // Three box blurs approximate a Gaussian (W3C filter effects).
    let d = ((sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0) + 0.5).floor().max(1.0) as usize;
    [d, d, d]
}

fn box_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, ch: usize, d: usize, horizontal: bool) {
    // A box of width d centered (offset for even d, as browsers do).
    let (len, lines) = if horizontal { (w, h) } else { (h, w) };
    let left = d / 2;
    let right = d - left - 1;
    let div = d as u32;
    for line in 0..lines {
        let idx = |i: usize| if horizontal { (line * w + i) * ch } else { (i * w + line) * ch };
        for c in 0..ch {
            let mut sum: u32 = 0;
            for i in 0..=right.min(len - 1) {
                sum += src[idx(i) + c] as u32;
            }
            for i in 0..len {
                dst[idx(i) + c] = ((sum + div / 2) / div) as u8;
                let add = i + right + 1;
                if add < len {
                    sum += src[idx(add) + c] as u32;
                }
                if i >= left {
                    sum -= src[idx(i - left) + c] as u32;
                }
            }
        }
    }
}

/// Gaussian-like blur of an interleaved buffer with `ch` channels.
pub fn blur(buf: &mut [u8], w: usize, h: usize, ch: usize, sigma: f32) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![0u8; buf.len()];
    for d in boxes(sigma) {
        box_pass(buf, &mut tmp, w, h, ch, d, true);
        box_pass(&tmp, buf, w, h, ch, d, false);
    }
}

fn blur_alpha_pixmap(pm: &mut Pixmap, sigma: f32, color: Rgba) {
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let mut a: Vec<u8> = pm.data().chunks_exact(4).map(|p| p[3]).collect();
    blur(&mut a, w, h, 1, sigma);
    let (r, g, b, ca) = (color.r, color.g, color.b, color.a);
    for (px, av) in pm.data_mut().chunks_exact_mut(4).zip(a) {
        let al = av as f32 / 255.0 * ca;
        px[0] = (r * al * 255.0 + 0.5) as u8;
        px[1] = (g * al * 255.0 + 0.5) as u8;
        px[2] = (b * al * 255.0 + 0.5) as u8;
        px[3] = (al * 255.0 + 0.5) as u8;
    }
}

/// Resolution for a blurred mask: blurry things don't need full resolution.
fn mask_scale(k: f32, sigma_local: f32) -> f32 {
    let sd = sigma_local * k;
    let k = if sd > 4.0 { k * 4.0 / sd } else { k };
    ((k * 8.0).round() / 8.0).max(0.125)
}

/* ── Painting ─────────────────────────────────────────────────────────── */

pub struct Frames<'a> {
    /// Decoded video frames by slot, with the scale they were decoded at.
    pub video: &'a [Option<(&'a Pixmap, f32)>],
}

fn paint_color(c: u32, a: f32) -> Paint<'static> {
    let mut p = Paint::default();
    let mut col = color_of(c);
    col.apply_opacity(a);
    p.set_color(col);
    p.anti_alias = true;
    p
}

fn stops_of(stops: &[(f32, u32)], a: f32) -> Vec<GradientStop> {
    stops
        .iter()
        .map(|(p, c)| {
            let mut col = color_of(*c);
            col.apply_opacity(a);
            GradientStop::new(*p, col)
        })
        .collect()
}

fn shader_for(p: &PaintQ, w: f32, h: f32, a: f32) -> Option<Shader<'static>> {
    match p {
        PaintQ::Color(c) => {
            let mut col = color_of(*c);
            col.apply_opacity(a);
            Some(Shader::SolidColor(col))
        }
        PaintQ::Linear { angle, stops } => {
            // CSS gradient line: through the center, long enough to reach the corners.
            let th = angle.to_radians();
            let (dx, dy) = (th.sin(), -th.cos());
            let len = (w * th.sin()).abs() + (h * th.cos()).abs();
            let (cx, cy) = (w / 2.0, h / 2.0);
            LinearGradient::new(
                Point::from_xy(cx - dx * len / 2.0, cy - dy * len / 2.0),
                Point::from_xy(cx + dx * len / 2.0, cy + dy * len / 2.0),
                stops_of(stops, a),
                SpreadMode::Pad,
                Transform::identity(),
            )
        }
        PaintQ::Radial { cx, cy, rx, ry, stops } => {
            let (cx, cy, rx, ry) = (cx * w, cy * h, (rx * w).max(0.01), (ry * h).max(0.01));
            let c = Point::from_xy(cx, cy);
            RadialGradient::new(c, c, rx, stops_of(stops, a), SpreadMode::Pad, Transform::from_row(1.0, 0.0, 0.0, ry / rx, 0.0, cy - cy * ry / rx))
        }
    }
}

fn draw_text_glyphs(pm: &mut PixmapMut, layout: &TextLayout, ox: f32, oy: f32, aligns: &[f32], colors: &[u32], base: Transform, a: f32, solid: Option<u32>) {
    for (li, line) in layout.lines.iter().enumerate() {
        let lx = aligns.get(li).copied().unwrap_or(0.0);
        for g in &line.glyphs {
            let Some(path) = crate::text::glyph_path(&g.inst, g.gid) else { continue };
            let c = solid.unwrap_or_else(|| colors.get(g.span as usize).copied().unwrap_or(0xffffffff));
            let paint = paint_color(c, a);
            let ts = base.pre_concat(Transform::from_row(g.scale, 0.0, 0.0, -g.scale, ox + lx + g.x, oy + g.y));
            pm.fill_path(&path, &paint, FillRule::Winding, ts, None);
        }
    }
}

fn text_shadow(layout: &TextLayout, aligns: &[f32], s: &ShadowQ, k: f32) -> Option<Arc<(Pixmap, f32, f32)>> {
    let sigma = s.blur / 2.0;
    let k = mask_scale(k, sigma);
    let m = s.blur * 1.5 + 2.0;
    let key = format!("t{:x}|{:?}|{}|{}|{}|{}", layout.key, aligns.iter().map(|v| (v * 4.0) as i32).collect::<Vec<_>>(), s.blur, s.spread, s.color, k);
    cached_shadow(key, || {
        let w = ((layout.width.max(layout.ink_width) + 2.0 * m) * k).ceil() as u32 + 1;
        let h = ((layout.height + 2.0 * m) * k).ceil() as u32 + 1;
        let mut pm = Pixmap::new(w, h)?;
        draw_text_glyphs(&mut pm.as_mut(), layout, m, m, aligns, &[], Transform::from_scale(k, k), 1.0, Some(0x000000ff));
        blur_alpha_pixmap(&mut pm, sigma * k, rgba_of(s.color));
        Some((pm, m, k))
    })
}

fn box_shadow(w: f32, h: f32, r: [f32; 4], s: &ShadowQ, k: f32) -> Option<Arc<(Pixmap, f32, f32)>> {
    let sigma = s.blur / 2.0;
    let k = mask_scale(k, sigma.max(0.5));
    let m = s.blur * 1.5 + s.spread.max(0.0) + 2.0;
    let key = format!("b{}|{}|{:?}|{}|{}|{}|{}|{}|{}", w, h, r, s.blur, s.spread, s.x, s.y, s.color, k);
    cached_shadow(key, || {
        let pw = ((w + 2.0 * m) * k).ceil() as u32 + 1;
        let ph = ((h + 2.0 * m) * k).ceil() as u32 + 1;
        let mut pm = Pixmap::new(pw, ph)?;
        let sp = s.spread;
        let rr = r.map(|v| if v > 0.0 { (v + sp).max(0.0) } else { 0.0 });
        let path = rrect_path(m - sp, m - sp, w + 2.0 * sp, h + 2.0 * sp, rr)?;
        pm.fill_path(&path, &paint_color(0x000000ff, 1.0), FillRule::Winding, Transform::from_scale(k, k), None);
        blur_alpha_pixmap(&mut pm, sigma * k, rgba_of(s.color));
        // CSS draws an outer shadow only outside the box.
        let mut cut = Paint::default();
        cut.blend_mode = BlendMode::DestinationOut;
        cut.anti_alias = true;
        cut.set_color(tiny_skia::Color::BLACK);
        if let Some(bp) = rrect_path(m - s.x, m - s.y, w, h, r) {
            pm.fill_path(&bp, &cut, FillRule::Winding, Transform::from_scale(k, k), None);
        }
        Some((pm, m, k))
    })
}

fn draw_cached(pm: &mut PixmapMut, img: &Pixmap, place: Transform, a: f32) {
    let paint = PixmapPaint { opacity: a, blend_mode: BlendMode::SourceOver, quality: FilterQuality::Bilinear };
    pm.draw_pixmap(0, 0, img.as_ref(), &paint, place, None);
}

fn image_quality(ts: Transform, sx: f32, sy: f32) -> FilterQuality {
    let ex = (ts.sx * sx - 1.0).abs() < 1e-3 && (ts.sy * sy - 1.0).abs() < 1e-3 && ts.kx == 0.0 && ts.ky == 0.0;
    if ex && (ts.tx.fract() == 0.0) && (ts.ty.fract() == 0.0) {
        FilterQuality::Nearest
    } else if (ts.sx * sx).hypot(ts.ky * sx) >= 0.98 && (ts.sy * sy).hypot(ts.kx * sy) >= 0.98 {
        // Enlarging: bilinear looks the same as bicubic here and costs a third.
        FilterQuality::Bilinear
    } else {
        FilterQuality::Bicubic
    }
}

pub fn draw_ops(pm: &mut PixmapMut, ops: &[Op], base: Transform, frames: &Frames) {
    for op in ops {
        draw_op(pm, op, base, frames);
    }
}

fn draw_op(pm: &mut PixmapMut, op: &Op, base: Transform, frames: &Frames) {
    match op {
        Op::Shadow { w, h, r, s, ts, a } => {
            let t = base.pre_concat(ts.ts());
            if s.inset {
                // An inset spread ring along the inside of the box (blur ignored).
                if let Some(p) = ring_path(*w, *h, *r, 0.0, s.spread) {
                    pm.fill_path(&p, &paint_color(s.color, *a), FillRule::EvenOdd, t, None);
                }
                return;
            }
            if s.blur < 0.01 {
                let sp = s.spread;
                let mut pb = PathBuilder::new();
                push_rrect(&mut pb, s.x - sp, s.y - sp, w + 2.0 * sp, h + 2.0 * sp, r.map(|v| if v > 0.0 { (v + sp).max(0.0) } else { 0.0 }));
                push_rrect(&mut pb, 0.0, 0.0, *w, *h, *r);
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &paint_color(s.color, *a), FillRule::EvenOdd, t, None);
                }
                return;
            }
            let k = Tq::from(t).scale();
            if let Some(c) = box_shadow(*w, *h, *r, s, k) {
                let kk = c.2;
                let place = t.pre_concat(Transform::from_row(1.0 / kk, 0.0, 0.0, 1.0 / kk, s.x - c.1, s.y - c.1));
                draw_cached(pm, &c.0, place, *a);
            }
        }
        Op::Fill { w, h, r, paint, ts, a } => {
            let t = base.pre_concat(ts.ts());
            // A gradient on an unscaled box (a vignette, a shade) is drawn once and then copied.
            if !matches!(paint, PaintQ::Color(_)) && is_int_translate(t) {
                let key = format!("{w}x{h}:{r:?}:{paint:?}");
                if let Some(img) = cached_fill(key, || {
                    let mut img = Pixmap::new(w.ceil() as u32, h.ceil() as u32)?;
                    let path = rrect_path(0.0, 0.0, *w, *h, *r)?;
                    let shader = shader_for(paint, *w, *h, 1.0)?;
                    img.fill_path(&path, &Paint { shader, anti_alias: true, ..Paint::default() }, FillRule::Winding, Transform::identity(), None);
                    Some(img)
                }) {
                    blit_over(pm, &img, t.tx as i32, t.ty as i32, *a);
                    return;
                }
            }
            if let PaintQ::Color(c) = paint {
                if r.iter().all(|v| *v <= 0.0) && axis_aligned(t) {
                    if let Some(d) = Rect::from_xywh(0.0, 0.0, *w, *h).and_then(|rc| map_rect(t, rc)) {
                        pm.fill_rect(d, &paint_color(*c, *a), Transform::identity(), None);
                    }
                    return;
                }
            }
            let Some(path) = rrect_path(0.0, 0.0, *w, *h, *r) else { return };
            let Some(shader) = shader_for(paint, *w, *h, *a) else { return };
            let p = Paint { shader, anti_alias: true, ..Paint::default() };
            pm.fill_path(&path, &p, FillRule::Winding, base.pre_concat(ts.ts()), None);
        }
        Op::Border { w, h, r, bw, color, ts, a } => {
            if let Some(p) = ring_path(*w, *h, *r, 0.0, *bw) {
                pm.fill_path(&p, &paint_color(*color, *a), FillRule::EvenOdd, base.pre_concat(ts.ts()), None);
            }
        }
        Op::Text { layout, ox, oy, aligns, colors, shadows, caret, ts, a } => {
            let t = base.pre_concat(ts.ts());
            let k = Tq::from(t).scale();
            for s in shadows.iter().rev() {
                if let Some(c) = text_shadow(layout, aligns, s, k) {
                    let kk = c.2;
                    let place = t.pre_concat(Transform::from_row(1.0 / kk, 0.0, 0.0, 1.0 / kk, ox + s.x - c.1, oy + s.y - c.1));
                    draw_cached(pm, &c.0, place, *a);
                }
            }
            draw_text_glyphs(pm, layout, *ox, *oy, aligns, colors, t, *a, None);
            if let (Some((cx, cy, size, color)), Some(_)) = (caret, layout.caret) {
                if let Some(p) = PathBuilder::from_circle(ox + cx, oy + cy, size / 2.0) {
                    pm.fill_path(&p, &paint_color(*color, *a), FillRule::Winding, t, None);
                }
            }
        }
        Op::Image { img, crop, w, h, r, ts, a } => {
            let Some(path) = rrect_path(0.0, 0.0, *w, *h, *r) else { return };
            let (sx, sy) = (w / crop[2].max(1e-3), h / crop[3].max(1e-3));
            let t = base.pre_concat(ts.ts());
            let pat = Pattern::new(img.0.as_ref().as_ref(), SpreadMode::Pad, image_quality(t, sx, sy), *a, Transform::from_row(sx, 0.0, 0.0, sy, -crop[0] * sx, -crop[1] * sy));
            let p = Paint { shader: pat, anti_alias: true, ..Paint::default() };
            pm.fill_path(&path, &p, FillRule::Winding, t, None);
        }
        Op::Path { shapes, vb, w, h, ts, a } => {
            let t = base.pre_concat(ts.ts()).pre_concat(Transform::from_row(w / vb[2], 0.0, 0.0, h / vb[3], -vb[0] * w / vb[2], -vb[1] * h / vb[3]));
            for s in shapes.0.iter() {
                if let Some(f) = s.fill {
                    pm.fill_path(&s.path, &paint_color(f.key(), *a), FillRule::Winding, t, None);
                }
                if let Some((c, sw, cap, join)) = s.stroke {
                    let stroke = Stroke { width: sw, line_cap: cap, line_join: join, ..Stroke::default() };
                    pm.stroke_path(&s.path, &paint_color(c.key(), *a), &stroke, t, None);
                }
            }
        }
        Op::Video { slot, w, h, r, vs, vx, vy, ts, a } => {
            let Some(Some((frame, fscale))) = frames.video.get(*slot) else { return };
            let t = base.pre_concat(ts.ts());
            let s = vs / fscale;
            // Fast path: an opaque frame exactly covering the target, unscaled.
            let ft = t.pre_concat(Transform::from_row(s, 0.0, 0.0, s, *vx, *vy));
            let exact = (ft.sx - 1.0).abs() < 1e-4 && (ft.sy - 1.0).abs() < 1e-4 && ft.kx == 0.0 && ft.ky == 0.0 && ft.tx == 0.0 && ft.ty == 0.0;
            let covers = r.iter().all(|v| *v == 0.0) && *a >= 0.999 && frame.width() == pm.width() && frame.height() == pm.height();
            if exact && covers {
                if let Some(bb) = bbox(t, 0.0, 0.0, *w, *h) {
                    if bb.left() <= 0.0 && bb.top() <= 0.0 && bb.right() >= pm.width() as f32 && bb.bottom() >= pm.height() as f32 {
                        pm.data_mut().copy_from_slice(frame.data());
                        return;
                    }
                }
            }
            let Some(path) = rrect_path(0.0, 0.0, *w, *h, *r) else { return };
            let pat = Pattern::new(frame.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, *a, Transform::from_row(s, 0.0, 0.0, s, *vx, *vy));
            let p = Paint { shader: pat, anti_alias: true, ..Paint::default() };
            pm.fill_path(&path, &p, FillRule::Winding, t, None);
        }
        Op::Pattern { grid, cell, size, color, ox, oy, w, h, ts, a } => {
            let t = base.pre_concat(ts.ts());
            let paint = paint_color(*color, *a);
            let (cx, cy) = (cell.0.max(1.0), cell.1.max(1.0));
            let start = |o: f32, c: f32| o.rem_euclid(c) - c;
            if *grid {
                let mut rects = Vec::new();
                let mut x = start(*ox, cx);
                while x < *w {
                    rects.extend(Rect::from_xywh(x.max(0.0), 0.0, (x + size).min(*w) - x.max(0.0), *h));
                    x += cx;
                }
                let split = rects.len();
                let mut y = start(*oy, cy);
                while y < *h {
                    rects.extend(Rect::from_xywh(0.0, y.max(0.0), *w, (y + size).min(*h) - y.max(0.0)));
                    y += cy;
                }
                if axis_aligned(t) {
                    // Axis-aligned: each line is a device rect, far faster than one big path.
                    for rc in &rects {
                        if let Some(d) = map_rect(t, *rc) {
                            pm.fill_rect(d, &paint, Transform::identity(), None);
                        }
                    }
                } else {
                    for part in [&rects[..split], &rects[split..]] {
                        let mut pb = PathBuilder::new();
                        for rc in part {
                            pb.push_rect(*rc);
                        }
                        if let Some(p) = pb.finish() {
                            pm.fill_path(&p, &paint, FillRule::Winding, t, None);
                        }
                    }
                }
            } else {
                let mut pb = PathBuilder::new();
                let mut y = start(*oy, cy) + cy / 2.0;
                while y < *h + cy {
                    let mut x = start(*ox, cx) + cx / 2.0;
                    while x < *w + cx {
                        pb.push_circle(x, y, *size);
                        x += cx;
                    }
                    y += cy;
                }
                if let Some(p) = pb.finish() {
                    pm.fill_path(&p, &paint, FillRule::Winding, t, None);
                }
            }
        }
        Op::Layer { ops, a, blur: bl, clip } => draw_layer(pm, ops, *a, *bl, clip.as_ref(), base, frames),
    }
}

fn draw_layer(pm: &mut PixmapMut, ops: &[Op], a: f32, bl: f32, clip: Option<&(f32, f32, [f32; 4], Tq)>, base: Transform, frames: &Frames) {
    let bounds = layer_bounds(ops, bl, clip);
    let Some(b) = bounds else { return };
    let b = match bbox(base, b.left(), b.top(), b.width(), b.height()) {
        Some(b) => b,
        None => return,
    };
    let (cw, ch) = (pm.width() as f32, pm.height() as f32);
    let l = b.left().floor().max(0.0);
    let tp = b.top().floor().max(0.0);
    let r = b.right().ceil().min(cw);
    let bt = b.bottom().ceil().min(ch);
    if r <= l || bt <= tp {
        return;
    }
    // Blurred layers render at reduced resolution: the blur hides it.
    let sigma = bl / 2.0;
    let f = if sigma > 3.0 { (sigma / 3.0).min(4.0) } else { 1.0 };
    let lw = ((r - l) / f).ceil() as u32;
    let lh = ((bt - tp) / f).ceil() as u32;
    let prof = profiling();
    let c0 = std::time::Instant::now();
    let Some(mut layer) = Pixmap::new(lw.max(1), lh.max(1)) else { return };
    let lbase = Transform::from_row(1.0 / f, 0.0, 0.0, 1.0 / f, -l / f, -tp / f).pre_concat(base);
    if prof {
        profile_add("  layer: alloc", c0.elapsed().as_secs_f64());
        for op in ops {
            let c = std::time::Instant::now();
            draw_op(&mut layer.as_mut(), op, lbase, frames);
            profile_add(op.kind_in(), c.elapsed().as_secs_f64());
        }
    } else {
        draw_ops(&mut layer.as_mut(), ops, lbase, frames);
    }
    let c1 = std::time::Instant::now();
    if let Some((w, h, rad, ts)) = clip {
        let mt = lbase.pre_concat(ts.ts());
        let key = format!("{}x{}|{w}x{h}|{rad:?}|{:?}", layer.width(), layer.height(), Tq::from(mt));
        let (lw, lh) = (layer.width(), layer.height());
        let mask = cached_mask(key, || {
            let path = rrect_path(0.0, 0.0, *w, *h, *rad)?;
            let mut mask = tiny_skia::Mask::new(lw, lh)?;
            mask.fill_path(&path, FillRule::Winding, true, mt);
            Some(mask)
        });
        if let Some(mask) = mask {
            layer.apply_mask(&mask);
        }
    }
    if sigma >= 0.3 {
        let (w, h) = (layer.width() as usize, layer.height() as usize);
        blur(layer.data_mut(), w, h, 4, sigma / f);
    }
    if prof {
        profile_add("  layer: mask+blur", c1.elapsed().as_secs_f64());
    }
    let c2 = std::time::Instant::now();
    let paint = PixmapPaint { opacity: a, blend_mode: BlendMode::SourceOver, quality: if f > 1.0 { FilterQuality::Bilinear } else { FilterQuality::Nearest } };
    if f > 1.0 {
        pm.draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::from_row(f, 0.0, 0.0, f, l, tp), None);
    } else {
        pm.draw_pixmap(l as i32, tp as i32, layer.as_ref(), &paint, Transform::identity(), None);
    }
    if prof {
        profile_add("  layer: composite", c2.elapsed().as_secs_f64());
    }
}

/// Paint `ops` (an overlay) into a transparent pixmap covering `rect`.
pub fn render_overlay(ops: &[Op], rect: IntRect, frames: &Frames) -> Option<Pixmap> {
    let mut pm = Pixmap::new(rect.width(), rect.height())?;
    let base = Transform::from_translate(-(rect.x() as f32), -(rect.y() as f32));
    if profiling() {
        for op in ops {
            let c = std::time::Instant::now();
            draw_op(&mut pm.as_mut(), op, base, frames);
            profile_add(op.kind(), c.elapsed().as_secs_f64());
        }
    } else {
        draw_ops(&mut pm.as_mut(), ops, base, frames);
    }
    Some(pm)
}

/* ── Profiling (SCENESPEC_PROFILE=1): time per top-level op kind ──── */

pub fn profiling() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SCENESPEC_PROFILE").is_some())
}

static PROFILE: std::sync::Mutex<Vec<(&'static str, f64, usize)>> = std::sync::Mutex::new(Vec::new());

pub fn profile_add(kind: &'static str, secs: f64) {
    let mut p = PROFILE.lock().unwrap();
    match p.iter_mut().find(|e| e.0 == kind) {
        Some(e) => {
            e.1 += secs;
            e.2 += 1;
        }
        None => p.push((kind, secs, 1)),
    }
}

pub fn profile_report() -> String {
    let mut p = PROFILE.lock().unwrap().clone();
    p.sort_by(|a, b| b.1.total_cmp(&a.1));
    p.iter().map(|(k, s, n)| format!("{k} {s:.2}s/{n}")).collect::<Vec<_>>().join(", ")
}

/// What an op list visibly covers, without shadows or blur: for checks (preflight).
pub fn content_rect(ops: &[Op]) -> Option<Rect> {
    let mut b = None;
    for o in ops {
        let r = match o {
            Op::Shadow { .. } => None,
            Op::Text { layout, ox, oy, aligns, ts, .. } => {
                let left = aligns.iter().cloned().fold(f32::INFINITY, f32::min);
                let left = if left.is_finite() { left } else { 0.0 };
                let width = layout.lines.iter().zip(aligns).map(|(l, a)| a + l.width).fold(0.0, f32::max) - left;
                bbox(ts.ts(), ox + left, *oy, width.max(1.0), layout.height)
            }
            Op::Layer { ops, .. } => content_rect(ops),
            other => other.bounds(),
        };
        b = union(b, r);
    }
    b
}

/// The device rect an op list covers, clamped to the canvas.
pub fn ops_rect(ops: &[Op], w: u32, h: u32) -> Option<IntRect> {
    let mut b = None;
    for o in ops {
        b = union(b, o.bounds());
    }
    let b = b?;
    let l = b.left().floor().max(0.0) as i32;
    let t = b.top().floor().max(0.0) as i32;
    let r = (b.right().ceil() as i32).min(w as i32);
    let bt = (b.bottom().ceil() as i32).min(h as i32);
    if r <= l || bt <= t {
        return None;
    }
    IntRect::from_ltrb(l, t, r, bt)
}

/// Source-over an overlay (premultiplied) onto the canvas at its rect.
pub fn composite(canvas: &mut Pixmap, overlay: &Pixmap, rect: IntRect) {
    let cw = canvas.width() as usize;
    let ow = overlay.width() as usize;
    let dst = canvas.data_mut();
    let src = overlay.data();
    for row in 0..overlay.height() as usize {
        let y = rect.y() as usize + row;
        let d = &mut dst[(y * cw + rect.x() as usize) * 4..(y * cw + rect.x() as usize + ow) * 4];
        let s = &src[row * ow * 4..(row + 1) * ow * 4];
        for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
            let sa = sp[3] as u32;
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dp.copy_from_slice(sp);
                continue;
            }
            let inv = 255 - sa;
            for c in 0..4 {
                dp[c] = (sp[c] as u32 + (dp[c] as u32 * inv + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blur_keeps_mass_and_spreads() {
        let (w, h) = (41, 41);
        let mut a = vec![0u8; w * h];
        for y in 15..26 {
            for x in 15..26 {
                a[y * w + x] = 255;
            }
        }
        let before: u32 = a.iter().map(|v| *v as u32).sum();
        blur(&mut a, w, h, 1, 3.0);
        let after: u32 = a.iter().map(|v| *v as u32).sum();
        assert!((before as f32 - after as f32).abs() / (before as f32) < 0.03);
        assert!(a[20 * w + 10] > 0);
        assert!(a[20 * w + 20] < 255);
    }
    #[test]
    fn composite_source_over() {
        let mut c = Pixmap::new(2, 1).unwrap();
        c.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        let mut o = Pixmap::new(1, 1).unwrap();
        o.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 128));
        composite(&mut c, &o, IntRect::from_xywh(1, 0, 1, 1).unwrap());
        let d = c.data();
        assert_eq!(&d[0..4], &[0, 0, 255, 255]);
        assert!(d[4] > 120 && d[6] > 120 && d[7] == 255);
    }
}
