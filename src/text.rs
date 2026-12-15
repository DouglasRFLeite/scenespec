//! Fonts and text layout. The fonts ship inside the binary (fonts/, OFL and
//! Bitstream Vera licences), so a render never touches the network or the
//! system's font config. Variable fonts get their weight through `wght`.
//! Characters a font lacks (✓, ❯) fall back to Inter, then DejaVu Sans, as
//! Chrome falls back on Linux.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, RwLock};

use anyhow::{bail, Result};
use tiny_skia::{Path, PathBuilder};

struct FaceData {
    family: &'static str,
    italic: bool,
    weight: f32,
    variable: bool,
    data: &'static [u8],
}

const FACES: &[FaceData] = &[
    FaceData { family: "outfit", italic: false, weight: 400.0, variable: true, data: include_bytes!("../fonts/Outfit-Variable.ttf") },
    FaceData { family: "instrument serif", italic: false, weight: 400.0, variable: false, data: include_bytes!("../fonts/InstrumentSerif-Regular.ttf") },
    FaceData { family: "instrument serif", italic: true, weight: 400.0, variable: false, data: include_bytes!("../fonts/InstrumentSerif-Italic.ttf") },
    FaceData { family: "jetbrains mono", italic: false, weight: 400.0, variable: true, data: include_bytes!("../fonts/JetBrainsMono-Variable.ttf") },
    FaceData { family: "inter", italic: false, weight: 400.0, variable: true, data: include_bytes!("../fonts/Inter-Variable.ttf") },
    FaceData { family: "dejavu sans", italic: false, weight: 400.0, variable: false, data: include_bytes!("../fonts/DejaVuSans.ttf") },
    FaceData { family: "dejavu sans", italic: false, weight: 700.0, variable: false, data: include_bytes!("../fonts/DejaVuSans-Bold.ttf") },
];

pub const FAMILIES: &[&str] = &["Outfit", "Instrument Serif", "JetBrains Mono", "Inter", "DejaVu Sans"];

pub struct Inst {
    pub id: u32,
    pub face: rustybuzz::Face<'static>,
    pub upem: f32,
    pub asc: f32,
    pub desc: f32,
    pub gap: f32,
}

#[derive(Default)]
struct Db {
    inst: RwLock<HashMap<(usize, u16), Arc<Inst>>>,
    glyphs: RwLock<HashMap<(u32, u16), Option<Arc<Path>>>>,
    layouts: RwLock<HashMap<u64, Arc<TextLayout>>>,
}

fn db() -> &'static Db {
    static DB: OnceLock<Db> = OnceLock::new();
    DB.get_or_init(Db::default)
}

pub fn check_family(family: &str) -> Result<()> {
    let f = family.to_lowercase();
    if FACES.iter().any(|x| x.family == f) {
        Ok(())
    } else {
        bail!("unknown font family '{family}' (bundled: {})", FAMILIES.join(", "))
    }
}

fn face_index(family: &str, weight: f32, italic: bool) -> usize {
    let f = family.to_lowercase();
    let mut best = None;
    let mut best_score = f32::MAX;
    for (i, fd) in FACES.iter().enumerate() {
        if fd.family != f {
            continue;
        }
        let w = if fd.variable { 0.0 } else { (fd.weight - weight).abs() };
        let score = w + if fd.italic != italic { 1000.0 } else { 0.0 };
        if score < best_score {
            best_score = score;
            best = Some(i);
        }
    }
    best.unwrap_or(0)
}

pub fn instance(family: &str, weight: f32, italic: bool) -> Arc<Inst> {
    let idx = face_index(family, weight, italic);
    let fd = &FACES[idx];
    let wq = if fd.variable { weight.round() as u16 } else { 0 };
    if let Some(i) = db().inst.read().unwrap().get(&(idx, wq)) {
        return i.clone();
    }
    let mut face = rustybuzz::Face::from_slice(fd.data, 0).expect("bundled font parses");
    if fd.variable {
        face.set_variations(&[rustybuzz::Variation { tag: ttf_parser::Tag::from_bytes(b"wght"), value: weight }]);
    }
    let upem = face.units_per_em() as f32;
    let asc = face.ascender() as f32;
    let desc = -(face.descender() as f32);
    let gap = face.line_gap() as f32;
    let mut map = db().inst.write().unwrap();
    let inst = Arc::new(Inst { id: (idx as u32) << 16 | wq as u32, face, upem, asc, desc, gap });
    map.entry((idx, wq)).or_insert(inst).clone()
}

struct OutlineSink(PathBuilder);
impl ttf_parser::OutlineBuilder for OutlineSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// The glyph's outline in font units (y up), cached.
pub fn glyph_path(inst: &Inst, gid: u16) -> Option<Arc<Path>> {
    let key = (inst.id, gid);
    if let Some(p) = db().glyphs.read().unwrap().get(&key) {
        return p.clone();
    }
    let mut sink = OutlineSink(PathBuilder::new());
    let path = inst.face.outline_glyph(ttf_parser::GlyphId(gid), &mut sink).and_then(|_| sink.0.finish()).map(Arc::new);
    db().glyphs.write().unwrap().insert(key, path.clone());
    path
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpanStyle {
    pub font: String,
    pub weight: f32,
    pub italic: bool,
    pub size: f32,
    pub letter_spacing: f32,
    pub upper: bool,
}

#[derive(Debug, Clone)]
pub struct Glyph {
    pub inst: Arc<Inst>,
    pub gid: u16,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub span: u16,
}

impl std::fmt::Debug for Inst {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Inst({})", self.id)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Line {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
    pub baseline: f32,
}

/// A laid-out paragraph: lines with glyphs relative to its top-left.
pub struct TextLayout {
    pub key: u64,
    pub lines: Vec<Line>,
    pub width: f32,
    pub height: f32,
    /// The widest line (the ink width, without wrap slack).
    pub ink_width: f32,
    pub wrapped: bool,
    /// Where an inline caret dot sits (x, y center), when asked for.
    pub caret: Option<(f32, f32)>,
}

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TextLayout({:x})", self.key)
    }
}

pub struct TextRequest<'a> {
    pub spans: &'a [(String, SpanStyle)],
    pub wrap: Option<f32>,
    pub line_height: Option<f32>,
    pub balance: bool,
    /// Characters shown (a streaming or typing reveal); None is all.
    pub reveal: Option<usize>,
    /// An inline dot after the last character: (gap, size).
    pub caret: Option<(f32, f32)>,
}

fn hash_request(r: &TextRequest) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (text, s) in r.spans {
        text.hash(&mut h);
        s.font.hash(&mut h);
        s.weight.to_bits().hash(&mut h);
        s.italic.hash(&mut h);
        s.size.to_bits().hash(&mut h);
        s.letter_spacing.to_bits().hash(&mut h);
        s.upper.hash(&mut h);
    }
    r.wrap.map(|w| (w * 4.0).round() as i64).hash(&mut h);
    r.line_height.map(|v| v.to_bits()).hash(&mut h);
    r.balance.hash(&mut h);
    r.reveal.hash(&mut h);
    r.caret.map(|(a, b)| (a.to_bits(), b.to_bits())).hash(&mut h);
    h.finish()
}

/// A shaped run of one span between break opportunities.
struct Piece {
    glyphs: Vec<Glyph>, // x relative to the piece start, y 0
    width: f32,
    space: bool,
    newline: bool,
}

fn fallback_chain(style: &SpanStyle) -> [Arc<Inst>; 3] {
    [
        instance(&style.font, style.weight, style.italic),
        instance("inter", style.weight, false),
        instance("dejavu sans", style.weight, false),
    ]
}

fn shape_piece(text: &str, style: &SpanStyle, span: u16) -> Piece {
    let chain = fallback_chain(style);
    let mut glyphs = Vec::new();
    let mut x = 0.0f32;
    // Split into runs by the first font in the chain that has each character.
    let mut runs: Vec<(usize, String)> = Vec::new();
    for c in text.chars() {
        let fi = if c.is_whitespace() { 0 } else { (0..chain.len()).find(|&i| chain[i].face.glyph_index(c).is_some()).unwrap_or(0) };
        match runs.last_mut() {
            Some((f, s)) if *f == fi => s.push(c),
            _ => runs.push((fi, c.to_string())),
        }
    }
    for (fi, run) in runs {
        let inst = &chain[fi];
        let scale = style.size / inst.upem;
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(&run);
        buf.guess_segment_properties();
        let out = rustybuzz::shape(&inst.face, &[], buf);
        let infos = out.glyph_infos();
        let pos = out.glyph_positions();
        let mut last_cluster = u32::MAX;
        for (gi, gp) in infos.iter().zip(pos) {
            if gi.cluster != last_cluster && last_cluster != u32::MAX {
                x += style.letter_spacing;
            }
            last_cluster = gi.cluster;
            glyphs.push(Glyph { inst: inst.clone(), gid: gi.glyph_id as u16, x: x + gp.x_offset as f32 * scale, y: -(gp.y_offset as f32) * scale, scale, span });
            x += gp.x_advance as f32 * scale;
        }
        if !run.is_empty() {
            x += style.letter_spacing; // CSS adds letter-spacing after every character
        }
    }
    let space = !text.is_empty() && text.chars().all(|c| c == ' ');
    Piece { glyphs, width: x, space, newline: false }
}

fn pieces(req: &TextRequest) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut left = req.reveal.unwrap_or(usize::MAX);
    for (si, (text, style)) in req.spans.iter().enumerate() {
        if left == 0 {
            break;
        }
        let mut text: String = if style.upper { text.to_uppercase() } else { text.clone() };
        let n = text.chars().count();
        if n > left {
            text = text.chars().take(left).collect();
        }
        left = left.saturating_sub(n);
        let mut cur = String::new();
        let mut cur_space = false;
        let flush = |cur: &mut String, out: &mut Vec<Piece>| {
            if !cur.is_empty() {
                out.push(shape_piece(cur, style, si as u16));
                cur.clear();
            }
        };
        for c in text.chars() {
            if c == '\n' {
                flush(&mut cur, &mut out);
                out.push(Piece { glyphs: vec![], width: 0.0, space: false, newline: true });
                continue;
            }
            let sp = c == ' ';
            if sp != cur_space {
                flush(&mut cur, &mut out);
                cur_space = sp;
            }
            cur.push(c);
        }
        flush(&mut cur, &mut out);
    }
    out
}

/// Greedy line breaking at spaces. Returns per line: piece index ranges.
fn break_lines(ps: &[Piece], wrap: Option<f32>, caret_w: f32) -> Vec<(usize, usize, f32)> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut width = 0.0f32; // committed width (excluding trailing spaces)
    let mut pending_space = 0.0f32;
    let mut i = 0;
    while i < ps.len() {
        let p = &ps[i];
        if p.newline {
            lines.push((start, i, width));
            start = i + 1;
            width = 0.0;
            pending_space = 0.0;
            i += 1;
            continue;
        }
        if p.space {
            pending_space += p.width;
            i += 1;
            continue;
        }
        // A word: consecutive non-space pieces (spans can change inside a word).
        let mut j = i;
        let mut ww = 0.0;
        while j < ps.len() && !ps[j].space && !ps[j].newline {
            ww += ps[j].width;
            j += 1;
        }
        let extra = if j == ps.len() { caret_w } else { 0.0 };
        let fits = match wrap {
            None => true,
            Some(w) => width + pending_space + ww + extra <= w + 0.5,
        };
        if !fits && i > start && width > 0.0 {
            lines.push((start, i, width));
            start = i;
            width = ww;
        } else {
            width += pending_space + ww;
        }
        pending_space = 0.0;
        i = j;
    }
    lines.push((start, ps.len(), width));
    lines
}

pub fn layout(req: &TextRequest) -> Arc<TextLayout> {
    let key = hash_request(req);
    if let Some(l) = db().layouts.read().unwrap().get(&key) {
        return l.clone();
    }
    let l = Arc::new(build(req, key));
    let mut map = db().layouts.write().unwrap();
    if map.len() > 20_000 {
        map.clear();
    }
    map.insert(key, l.clone());
    l
}

fn build(req: &TextRequest, key: u64) -> TextLayout {
    let base = req.spans.first().map(|s| s.1.clone()).unwrap_or(SpanStyle { font: "outfit".into(), weight: 400.0, italic: false, size: 16.0, letter_spacing: 0.0, upper: false });
    let inst = instance(&base.font, base.weight, base.italic);
    let scale = base.size / inst.upem;
    let lh = req.line_height.map(|l| l * base.size).unwrap_or((inst.asc + inst.desc + inst.gap) * scale);
    let ps = pieces(req);
    let caret_w = req.caret.map(|(g, s)| g + s).unwrap_or(0.0);
    let mut ranges = break_lines(&ps, req.wrap, caret_w);
    let wrapped = ranges.len() > 1 && !ps.iter().any(|p| p.newline);
    if req.balance && wrapped {
        // text-wrap: balance: the narrowest width that keeps the line count.
        let n = ranges.len();
        let (mut lo, mut hi) = (ranges.iter().map(|r| r.2).fold(0.0, f32::max) / n as f32, req.wrap.unwrap_or(f32::MAX));
        for _ in 0..14 {
            let mid = (lo + hi) / 2.0;
            if break_lines(&ps, Some(mid), caret_w).len() <= n {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        ranges = break_lines(&ps, Some(hi), caret_w);
    }
    let half_leading = (lh - (inst.asc + inst.desc) * scale) / 2.0;
    let mut lines = Vec::new();
    let mut ink: f32 = 0.0;
    let mut caret = None;
    for (li, (a, b, _)) in ranges.iter().enumerate() {
        let baseline = li as f32 * lh + half_leading + inst.asc * scale;
        let mut glyphs = Vec::new();
        let mut x = 0.0f32;
        // Skip leading spaces on wrapped lines; trailing spaces don't count in width.
        let mut k = *a;
        while li > 0 && k < *b && ps[k].space {
            k += 1;
        }
        let mut width = 0.0f32;
        for p in &ps[k..*b] {
            if p.newline {
                continue;
            }
            for g in &p.glyphs {
                let mut g = g.clone();
                g.x += x;
                g.y += baseline;
                glyphs.push(g);
            }
            x += p.width;
            if !p.space {
                width = x;
            }
        }
        if li == ranges.len() - 1 {
            if let Some((gap, size)) = req.caret {
                caret = Some((width + gap + size / 2.0, baseline - size / 2.0));
                width += gap + size;
            }
        }
        ink = ink.max(width);
        lines.push(Line { glyphs, width, baseline });
    }
    let width = if wrapped { req.wrap.unwrap_or(ink).max(ink) } else { ink };
    TextLayout { key, height: lh * lines.len() as f32, lines, width, ink_width: ink, wrapped, caret }
}

/// Width and height of a single line of text, for quick measuring.
pub fn measure(text: &str, style: &SpanStyle) -> (f32, f32) {
    let spans = [(text.to_string(), style.clone())];
    let l = layout(&TextRequest { spans: &spans, wrap: None, line_height: None, balance: false, reveal: None, caret: None });
    (l.width, l.height)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn st(size: f32) -> SpanStyle {
        SpanStyle { font: "Outfit".into(), weight: 800.0, italic: false, size, letter_spacing: 0.0, upper: false }
    }
    #[test]
    fn shapes_portuguese_with_all_glyphs() {
        let spans = vec![("Ação é ótima: coração, terça-feira".to_string(), st(54.0))];
        let l = layout(&TextRequest { spans: &spans, wrap: None, line_height: Some(1.1), balance: false, reveal: None, caret: None });
        assert_eq!(l.lines.len(), 1);
        assert!(l.width > 300.0);
        for g in &l.lines[0].glyphs {
            assert!(g.gid != 0, "missing glyph in Outfit");
        }
    }
    #[test]
    fn wraps_and_balances() {
        let spans = vec![("pra uma terça cansada que nunca acaba de verdade".to_string(), st(60.0))];
        let l = layout(&TextRequest { spans: &spans, wrap: Some(600.0), line_height: Some(1.0), balance: false, reveal: None, caret: None });
        assert!(l.lines.len() >= 2);
        assert!(l.lines.iter().all(|x| x.width <= 601.0));
        let b = layout(&TextRequest { spans: &spans, wrap: Some(600.0), line_height: Some(1.0), balance: true, reveal: None, caret: None });
        assert_eq!(b.lines.len(), l.lines.len());
        let spread = |l: &TextLayout| l.lines.iter().map(|x| x.width).fold(0.0, f32::max) - l.lines.iter().map(|x| x.width).fold(f32::MAX, f32::min);
        assert!(spread(&b) <= spread(&l) + 1.0);
    }
    #[test]
    fn falls_back_for_check_mark() {
        let spans = vec![("✓ ok".to_string(), st(40.0))];
        let l = layout(&TextRequest { spans: &spans, wrap: None, line_height: None, balance: false, reveal: None, caret: None });
        assert!(l.lines[0].glyphs.iter().all(|g| g.gid != 0));
    }
    #[test]
    fn reveal_truncates() {
        let spans = vec![("PROMPT".to_string(), st(80.0))];
        let full = layout(&TextRequest { spans: &spans, wrap: None, line_height: None, balance: false, reveal: None, caret: None });
        let half = layout(&TextRequest { spans: &spans, wrap: None, line_height: None, balance: false, reveal: Some(3), caret: None });
        assert!(half.width < full.width * 0.7);
        assert_eq!(half.lines[0].glyphs.len(), 3);
    }
}
