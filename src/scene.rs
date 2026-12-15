//! One frame: evaluate the tree at time t, lay it out (a small flexbox:
//! abs / col / row / grid, CSS content-box sizes), and emit the display list.

use std::sync::Arc;

use tiny_skia::Transform;

use crate::raster::{qa, qv, Img, Op, PaintQ, ShadowQ, Shapes, Tq};
use crate::spec::{Align, Captions, Content, Justify, Layout, Node, Paint, Scene, TextAlign};
use crate::text::{self, TextLayout, TextRequest};

struct L<'a> {
    n: &'a Node,
    kids: Vec<L<'a>>,
    fw: Option<f32>,
    fh: Option<f32>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text: Option<Arc<TextLayout>>,
    img: Option<Img>,
}

fn visible(n: &Node, t: f64) -> bool {
    if let Some((a, b)) = n.show {
        if t < a || t >= b {
            return false;
        }
    }
    match &n.when {
        Some(w) => w.eval(t) != 0.0,
        None => true,
    }
}

fn ext(n: &Node) -> (f32, f32) {
    let bw = n.border.as_ref().map(|b| b.0).unwrap_or(0.0);
    (n.pad[1] + n.pad[3] + 2.0 * bw, n.pad[0] + n.pad[2] + 2.0 * bw)
}

fn bw(n: &Node) -> f32 {
    n.border.as_ref().map(|b| b.0).unwrap_or(0.0)
}

fn build<'a>(n: &'a Node, t: f64, pw: Option<f32>) -> anyhow::Result<L<'a>> {
    let (ew, eh) = ext(n);
    let add = |v: f32, e: f32| if n.border_box { v } else { v + e };
    let mut fw = n.w.as_ref().map(|w| add(w.eval(t) as f32, ew));
    if let (Some(f), Some(pw)) = (&n.w_frac, pw) {
        fw = Some(add(f.eval(t) as f32 * pw + n.w.as_ref().map(|w| w.eval(t) as f32).unwrap_or(0.0), ew));
    }
    let fh = n.h.as_ref().map(|h| add(h.eval(t) as f32, eh));
    let inner = fw.map(|w| w - ew).or(pw);
    let mut kids = Vec::new();
    for c in &n.children {
        if visible(c, t) {
            kids.push(build(c, t, inner)?);
        }
    }
    let img = match &n.content {
        Content::Image { src, .. } => Some(crate::raster::load_image(src)?),
        _ => None,
    };
    Ok(L { n, kids, fw, fh, x: 0.0, y: 0.0, w: 0.0, h: 0.0, text: None, img })
}

fn text_layout(n: &Node, t: f64, wrap: Option<f32>) -> Option<Arc<TextLayout>> {
    let Content::Text(ts) = &n.content else { return None };
    let spans: Vec<(String, text::SpanStyle)> = ts.spans.iter().filter(|s| s.when.as_ref().map(|w| w.eval(t) != 0.0).unwrap_or(true)).map(|s| (s.text.clone(), s.style.clone())).collect();
    let reveal = ts.reveal.as_ref().map(|r| r.eval(t).max(0.0).floor() as usize);
    let total: usize = spans.iter().map(|s| s.0.chars().count()).sum();
    let caret = ts.caret.filter(|_| reveal.map(|r| r < total).unwrap_or(false)).map(|(g, s, _)| (g, s));
    let wrap = if ts.nowrap { None } else { wrap.map(|w| n.max_w.map(|m| m.min(w)).unwrap_or(w)).or(n.max_w) };
    Some(text::layout(&TextRequest { spans: &spans, wrap, line_height: ts.line_height, balance: ts.balance, reveal, caret }))
}

/// Lay out `l`: returns its border-box size. `avail` is the room its parent
/// offers (border-box), `force_*` a size the parent imposes (stretch).
fn lay(l: &mut L, t: f64, avail: Option<f32>, force_w: Option<f32>, force_h: Option<f32>) -> (f32, f32) {
    let n = l.n;
    let (ew, eh) = ext(n);
    let b = bw(n);
    let fixed_w = force_w.or(l.fw);
    let fixed_h = force_h.or(l.fh);
    let mut inner_avail = fixed_w.map(|w| (w - ew).max(0.0)).or(avail.map(|a| (a - ew).max(0.0)));
    if let (Some(m), Some(a)) = (n.max_w, inner_avail) {
        if !matches!(n.content, Content::Text(_)) {
            inner_avail = Some(m.min(a));
        }
    }
    // Content size (inside padding).
    let (mut cw, mut ch) = match &n.content {
        Content::Text(_) => {
            let tl = text_layout(n, t, inner_avail);
            let s = tl.as_ref().map(|x| (x.width, x.height)).unwrap_or((0.0, 0.0));
            l.text = tl;
            s
        }
        Content::Image { crop, .. } => match (crop, &l.img) {
            (Some(c), _) => (c.w as f32, c.h as f32),
            (None, Some(i)) => (i.0.width() as f32, i.0.height() as f32),
            _ => (0.0, 0.0),
        },
        _ => (0.0, 0.0),
    };
    let pl = b + n.pad[3];
    let pt = b + n.pad[0];
    match n.layout {
        Layout::Col | Layout::Row => {
            let col = n.layout == Layout::Col;
            let mut sizes = Vec::new();
            let inner_known = fixed_w.map(|w| w - ew);
            let inner_known_h = fixed_h.map(|h| h - eh);
            for k in l.kids.iter_mut() {
                if k.n.abs {
                    sizes.push((0.0, 0.0));
                    continue;
                }
                let m = k.n.margin;
                let al = k.n.align_self.unwrap_or(n.align);
                let stretch = al == Align::Stretch;
                let a = inner_avail.map(|a| (a - m[1] - m[3]).max(0.0));
                let fw = if col && stretch && k.fw.is_none() { inner_known.map(|w| (w - m[1] - m[3]).max(0.0)) } else { None };
                let fh = if !col && stretch && k.fh.is_none() { inner_known_h.map(|h| (h - m[0] - m[2]).max(0.0)) } else { None };
                sizes.push(lay(k, t, a, fw, fh));
            }
            let flow: Vec<usize> = (0..l.kids.len()).filter(|&i| !l.kids[i].n.abs).collect();
            let main = |s: (f32, f32), m: [f32; 4]| if col { s.1 + m[0] + m[2] } else { s.0 + m[1] + m[3] };
            let cross = |s: (f32, f32), m: [f32; 4]| if col { s.0 + m[1] + m[3] } else { s.1 + m[0] + m[2] };
            let gap = n.gap;
            let mut total: f32 = flow.iter().map(|&i| main(sizes[i], l.kids[i].n.margin)).sum::<f32>() + gap * (flow.len().saturating_sub(1)) as f32;
            let mut cross_max: f32 = flow.iter().map(|&i| cross(sizes[i], l.kids[i].n.margin)).fold(0.0, f32::max);
            let inner_w = fixed_w.map(|w| w - ew).unwrap_or(if col { cross_max } else { total });
            let inner_h = fixed_h.map(|h| h - eh).unwrap_or(if col { total } else { cross_max }).max(n.min_h.map(|m| m - eh).unwrap_or(0.0));
            // Stretch on the cross axis now that its size is known.
            for &i in &flow {
                let k = &mut l.kids[i];
                let m = k.n.margin;
                let al = k.n.align_self.unwrap_or(n.align);
                if al != Align::Stretch {
                    continue;
                }
                if col && k.fw.is_none() {
                    let want = (inner_w - m[1] - m[3]).max(0.0);
                    if (sizes[i].0 - want).abs() > 0.01 {
                        sizes[i] = lay(k, t, Some(want), Some(want), None);
                    }
                } else if !col && k.fh.is_none() {
                    let want = (inner_h - m[0] - m[2]).max(0.0);
                    if (sizes[i].1 - want).abs() > 0.01 {
                        sizes[i] = lay(k, t, Some(sizes[i].0), Some(sizes[i].0), Some(want));
                    }
                }
            }
            total = flow.iter().map(|&i| main(sizes[i], l.kids[i].n.margin)).sum::<f32>() + gap * (flow.len().saturating_sub(1)) as f32;
            let main_len = if col { inner_h } else { inner_w };
            // flex-grow: share the free room.
            let grow_sum: f32 = flow.iter().map(|&i| l.kids[i].n.grow).sum();
            if grow_sum > 0.0 && main_len > total {
                let free = main_len - total;
                for &i in &flow {
                    let g = l.kids[i].n.grow;
                    if g <= 0.0 {
                        continue;
                    }
                    let k = &mut l.kids[i];
                    let add = free * g / grow_sum;
                    sizes[i] = if col { lay(k, t, Some(sizes[i].0), Some(sizes[i].0), Some(sizes[i].1 + add)) } else { lay(k, t, Some(sizes[i].0 + add), Some(sizes[i].0 + add), Some(sizes[i].1)) };
                }
                total = flow.iter().map(|&i| main(sizes[i], l.kids[i].n.margin)).sum::<f32>() + gap * (flow.len().saturating_sub(1)) as f32;
            }
            cross_max = flow.iter().map(|&i| cross(sizes[i], l.kids[i].n.margin)).fold(0.0, f32::max);
            let _ = cross_max;
            let free = main_len - total;
            let (mut pos, extra) = match n.justify {
                Justify::Start => (0.0, 0.0),
                Justify::Center => (free / 2.0, 0.0),
                Justify::End => (free, 0.0),
                Justify::Between => (0.0, if flow.len() > 1 { free.max(0.0) / (flow.len() - 1) as f32 } else { 0.0 }),
            };
            for &i in &flow {
                let k = &mut l.kids[i];
                let m = k.n.margin;
                let s = sizes[i];
                let al = k.n.align_self.unwrap_or(n.align);
                let cross_len = if col { inner_w } else { inner_h };
                let csz = if col { s.0 + m[1] + m[3] } else { s.1 + m[0] + m[2] };
                let coff = match al {
                    Align::Start | Align::Stretch => 0.0,
                    Align::Center => (cross_len - csz) / 2.0,
                    Align::End => cross_len - csz,
                };
                if col {
                    k.x = pl + coff + m[3];
                    k.y = pt + pos + m[0];
                } else {
                    k.x = pl + pos + m[3];
                    k.y = pt + coff + m[0];
                }
                pos += main(s, m) + gap + extra;
            }
            cw = inner_w;
            ch = inner_h;
        }
        Layout::Grid => {
            let cols = n.cols.max(1) as usize;
            let inner_w = fixed_w.map(|w| w - ew).or(inner_avail).unwrap_or(0.0);
            let colw = ((inner_w - n.gap * (cols - 1) as f32) / cols as f32).max(0.0);
            let flow: Vec<usize> = (0..l.kids.len()).filter(|&i| !l.kids[i].n.abs).collect();
            let mut y = 0.0;
            for row in flow.chunks(cols) {
                let mut sizes = Vec::new();
                for &i in row {
                    let k = &mut l.kids[i];
                    let fw = if k.fw.is_none() { Some(colw) } else { None };
                    sizes.push(lay(k, t, Some(colw), fw, None));
                }
                let rh = sizes.iter().map(|s| s.1).fold(0.0, f32::max);
                for (j, &i) in row.iter().enumerate() {
                    let k = &mut l.kids[i];
                    if n.align == Align::Stretch && k.fh.is_none() && (sizes[j].1 - rh).abs() > 0.01 {
                        let fw = if k.fw.is_none() { Some(colw) } else { None };
                        sizes[j] = lay(k, t, Some(colw), fw, Some(rh));
                    }
                    let voff = match n.align {
                        Align::Center => (rh - sizes[j].1) / 2.0,
                        Align::End => rh - sizes[j].1,
                        _ => 0.0,
                    };
                    k.x = pl + j as f32 * (colw + n.gap);
                    k.y = pt + y + voff;
                }
                y += rh + n.row_gap;
            }
            cw = inner_w;
            ch = if flow.is_empty() { 0.0 } else { y - n.row_gap };
        }
        Layout::Abs => {
            let a = fixed_w.map(|w| w - ew).or(inner_avail);
            let mut ext_w: f32 = 0.0;
            let mut ext_h: f32 = 0.0;
            for k in l.kids.iter_mut() {
                let (w, h) = lay(k, t, a, None, None);
                ext_w = ext_w.max(k.n.x.eval(t) as f32 + w);
                ext_h = ext_h.max(k.n.y.eval(t) as f32 + h);
            }
            if l.kids.is_empty() {
                // leaf: content size from above
            } else if matches!(n.content, Content::None) {
                cw = ext_w;
                ch = ext_h;
            }
        }
    }
    let w = fixed_w.unwrap_or(cw + ew).max(n.min_w.unwrap_or(0.0));
    let h = fixed_h.unwrap_or(ch + eh).max(n.min_h.unwrap_or(0.0));
    l.w = w;
    l.h = h;
    // Absolutely placed children, against the padding box.
    let (pbw, pbh) = (w - 2.0 * b, h - 2.0 * b);
    for k in l.kids.iter_mut() {
        if n.layout != Layout::Abs && !k.n.abs {
            continue;
        }
        let kn = k.n;
        if n.layout != Layout::Abs {
            lay(k, t, Some(pbw), None, None);
        }
        let x0 = kn.x.eval(t) as f32 + kn.x_frac * pbw;
        let y0 = kn.y.eval(t) as f32 + kn.y_frac * pbh;
        if let (Some(r), None) = (kn.right, k.fw) {
            let want = (pbw - x0 - r).max(0.0);
            lay(k, t, Some(want), Some(want), None);
        }
        if let (Some(bt), None) = (kn.bottom, k.fh) {
            let want = (pbh - y0 - bt).max(0.0);
            lay(k, t, Some(k.w), Some(k.w), Some(want));
        }
        k.x = b + if kn.hcenter { (pbw - k.w) / 2.0 + x0 } else if kn.right.is_some() && k.fw.is_some() { pbw - kn.right.unwrap() - k.w } else { x0 };
        k.y = b + if kn.vcenter { (pbh - k.h) / 2.0 + y0 } else if kn.bottom.is_some() && k.fh.is_some() { pbh - kn.bottom.unwrap() - k.h } else { y0 };
    }
    (w, h)
}

fn paint_q(p: &Paint, t: f64) -> PaintQ {
    match p {
        Paint::Color(c) => PaintQ::Color(c.eval(t).key()),
        Paint::Linear { angle, stops } => PaintQ::Linear { angle: *angle, stops: stops.iter().map(|(p, c)| (*p, c.key())).collect() },
        Paint::Radial { cx, cy, rx, ry, stops } => PaintQ::Radial { cx: *cx, cy: *cy, rx: *rx, ry: *ry, stops: stops.iter().map(|(p, c)| (*p, c.key())).collect() },
    }
}

fn local_transform(n: &Node, t: f64, x: f32, y: f32, w: f32, h: f32) -> Transform {
    let tx = n.tx.eval(t) as f32;
    let ty = n.ty.eval(t) as f32;
    let s = n.scale.eval(t) as f32;
    let sx = n.sx.eval(t) as f32 * s;
    let sy = n.sy.eval(t) as f32 * s;
    let rot = n.rotate.eval(t) as f32;
    let (ox, oy) = (n.origin.0 * w, n.origin.1 * h);
    let mut m = Transform::from_translate(x + ox + tx, y + oy + ty);
    if rot != 0.0 {
        m = m.pre_concat(Transform::from_rotate(rot));
    }
    m.pre_concat(Transform::from_row(sx, 0.0, 0.0, sy, -ox * sx, -oy * sy))
}

fn emit(l: &L, t: f64, parent: Transform, out: &mut Vec<Op>) {
    let n = l.n;
    let a = qa(n.opacity.eval(t) as f32);
    if a <= 0.0 {
        return;
    }
    let ts = parent.pre_concat(local_transform(n, t, l.x, l.y, l.w, l.h));
    let tq = Tq::from(ts);
    let (w, h) = (qv(l.w), qv(l.h));
    let blur = n.blur.eval(t).max(0.0) as f32;
    let has_paint = n.fill.is_some() || n.border.is_some() || !n.shadows.is_empty();
    let complex = !l.kids.is_empty() || (has_paint && !matches!(n.content, Content::None)) || matches!(n.content, Content::Captions(_));
    let layer = blur > 0.05 || n.clip || (a < 1.0 && complex);
    let la = if layer { 1.0 } else { a };
    let mut ops = Vec::new();
    for s in n.shadows.iter().filter(|s| !s.inset) {
        ops.push(Op::Shadow { w, h, r: n.radius, s: ShadowQ::from(s), ts: tq, a: la });
    }
    if let Some(p) = &n.fill {
        ops.push(Op::Fill { w, h, r: n.radius, paint: paint_q(p, t), ts: tq, a: la });
    }
    if let Some((bwid, c)) = &n.border {
        ops.push(Op::Border { w, h, r: n.radius, bw: *bwid, color: c.eval(t).key(), ts: tq, a: la });
    }
    for s in n.shadows.iter().filter(|s| s.inset) {
        let b = bw(n);
        let inner = Tq::from(ts.pre_concat(Transform::from_translate(b, b)));
        ops.push(Op::Shadow { w: w - 2.0 * b, h: h - 2.0 * b, r: n.radius.map(|r| (r - b).max(0.0)), s: ShadowQ::from(s), ts: inner, a: la });
    }
    let b = bw(n);
    let (cx, cy) = (b + n.pad[3], b + n.pad[0]);
    let (cw, ch) = (l.w - 2.0 * b - n.pad[1] - n.pad[3], l.h - 2.0 * b - n.pad[0] - n.pad[2]);
    match &n.content {
        Content::Text(ts_) => {
            if let Some(tl) = &l.text {
                let aligns: Vec<f32> = tl
                    .lines
                    .iter()
                    .map(|line| match ts_.align {
                        TextAlign::Left => 0.0,
                        TextAlign::Center => qv((cw - line.width) / 2.0),
                        TextAlign::Right => qv(cw - line.width),
                    })
                    .collect();
                let oy = cy + match ts_.valign {
                    Align::Center => (ch - tl.height) / 2.0,
                    Align::End => ch - tl.height,
                    _ => 0.0,
                };
                let visible: Vec<&crate::spec::Span> = ts_.spans.iter().filter(|s| s.when.as_ref().map(|w| w.eval(t) != 0.0).unwrap_or(true)).collect();
                let colors = visible.iter().map(|s| s.color.eval(t).key()).collect();
                let caret = match (ts_.caret, tl.caret) {
                    (Some((_, size, c)), Some((x, y))) => Some((x, y, size, c.key())),
                    _ => None,
                };
                ops.push(Op::Text { layout: tl.clone(), ox: qv(cx), oy: qv(oy), aligns, colors, shadows: ts_.shadows.iter().map(ShadowQ::from).collect(), caret, ts: tq, a: la });
            }
        }
        Content::Image { crop, cover, .. } => {
            if let Some(img) = &l.img {
                let (iw, ih) = (img.0.width() as f32, img.0.height() as f32);
                let c = match crop {
                    Some(c) => [c.x as f32, c.y as f32, c.w as f32, c.h as f32],
                    None if *cover && cw > 0.0 && ch > 0.0 => {
                        let k = (cw / iw).max(ch / ih);
                        let (sw, sh) = (cw / k, ch / k);
                        [(iw - sw) / 2.0, (ih - sh) / 2.0, sw, sh]
                    }
                    None => [0.0, 0.0, iw, ih],
                };
                let its = Tq::from(ts.pre_concat(Transform::from_translate(cx, cy)));
                ops.push(Op::Image { img: img.clone(), crop: c, w: qv(cw), h: qv(ch), r: n.radius, ts: its, a: la });
            }
        }
        Content::Path { view_box, shapes, key } => {
            let pts = Tq::from(ts.pre_concat(Transform::from_translate(cx, cy)));
            ops.push(Op::Path { shapes: Shapes(shapes.clone(), *key), vb: *view_box, w: qv(cw), h: qv(ch), ts: pts, a: la });
        }
        Content::Video(v) => {
            ops.push(Op::Video { slot: v.slot, w, h, r: n.radius, vs: v.vs.eval(t) as f32, vx: qv(v.vx.eval(t) as f32), vy: qv(v.vy.eval(t) as f32), ts: tq, a: la });
        }
        Content::Pattern { grid, cell, size, color, ox, oy } => {
            ops.push(Op::Pattern { grid: *grid, cell: *cell, size: *size, color: color.key(), ox: qv(ox.eval(t) as f32), oy: qv(oy.eval(t) as f32), w, h, ts: tq, a: la });
        }
        Content::Captions(c) => captions(c, t, ts, l.w, &mut ops),
        Content::None => {}
    }
    for k in &l.kids {
        emit(k, t, ts, &mut ops);
    }
    if layer {
        let clip = if n.clip { Some((w, h, n.radius, tq)) } else { None };
        if !ops.is_empty() {
            out.push(Op::Layer { ops, a, blur, clip });
        }
    } else {
        out.extend(ops);
    }
}

fn captions(c: &Captions, t: f64, ts: Transform, width: f32, out: &mut Vec<Op>) {
    let sp = &c.spec;
    let lead = sp.lead.unwrap_or(0.0);
    let hold = sp.hold.unwrap_or(0.8);
    let last_hold = sp.last_hold.unwrap_or(f64::INFINITY);
    let pad = sp.active_pad.unwrap_or(0.05);
    let page = c.pages.iter().enumerate().find(|(i, (a, b))| {
        let first = &c.words[*a];
        let last = &c.words[*b - 1];
        let next = c.pages.get(i + 1).map(|p| c.words[p.0].s).unwrap_or(last.e + last_hold);
        t >= first.s - lead && t < next && t < last.e + hold
    });
    let Some((_, &(a, b))) = page else { return };
    let strip = sp.strip.clone().unwrap_or_else(|| ",.".into());
    let words: Vec<String> = c.words[a..b].iter().map(|w| w.w.trim_end_matches(|ch: char| strip.contains(ch)).to_string()).collect();
    let layouts: Vec<Arc<TextLayout>> = words
        .iter()
        .map(|w| {
            let spans = [(w.clone(), c.style.clone())];
            text::layout(&TextRequest { spans: &spans, wrap: None, line_height: sp.line_height.map(|v| v as f32), balance: false, reveal: None, caret: None })
        })
        .collect();
    let gap = sp.gap_x.unwrap_or(24.0) as f32;
    let (bpx, bpy) = sp.bg.as_ref().map(|b| (b.pad_x as f32, b.pad_y as f32)).unwrap_or((0.0, 0.0));
    let maxw = sp.max_w as f32 - 2.0 * bpx;
    // flex-wrap rows, each centered.
    let mut rows: Vec<Vec<usize>> = vec![vec![]];
    let mut rw = 0.0;
    for (i, l) in layouts.iter().enumerate() {
        let need = if rows.last().unwrap().is_empty() { l.width } else { rw + gap + l.width };
        if need > maxw + 0.5 && !rows.last().unwrap().is_empty() {
            rows.push(vec![i]);
            rw = l.width;
        } else {
            rows.last_mut().unwrap().push(i);
            rw = need;
        }
    }
    let row_w = |r: &Vec<usize>| r.iter().map(|&i| layouts[i].width).sum::<f32>() + gap * (r.len().saturating_sub(1)) as f32;
    let lh = layouts.iter().map(|l| l.height).fold(0.0, f32::max);
    let inner_w = rows.iter().map(row_w).fold(0.0, f32::max).min(maxw);
    let inner_h = lh * rows.len() as f32;
    let box_w = inner_w + 2.0 * bpx;
    let box_h = inner_h + 2.0 * bpy;
    let bx = (width - box_w) / 2.0;
    let by = sp.y as f32 + (sp.h as f32 - box_h) / 2.0;
    if let Some(bg) = &sp.bg {
        if let Ok(col) = crate::color::parse(&bg.color) {
            out.push(Op::Fill { w: qv(box_w), h: qv(box_h), r: [bg.radius as f32; 4], paint: PaintQ::Color(col.key()), ts: Tq::from(ts.pre_concat(Transform::from_translate(bx, by))), a: 1.0 });
        }
    }
    let inactive = sp.inactive_opacity.unwrap_or(0.55) as f32;
    let ascale = sp.active_scale.unwrap_or(1.0) as f32;
    let lift = sp.active_lift.unwrap_or(0.0) as f32;
    let shadows: Vec<ShadowQ> = c.shadows.iter().map(ShadowQ::from).collect();
    for (ri, r) in rows.iter().enumerate() {
        let mut x = bx + bpx + (inner_w - row_w(r)) / 2.0;
        let y = by + bpy + ri as f32 * lh;
        for &i in r {
            let wd = &c.words[a + i];
            let l = &layouts[i];
            let on = t >= wd.s;
            let active = on && t < wd.e + pad;
            let s = if active { ascale } else { 1.0 };
            let (ox, oy) = (l.width / 2.0, l.height / 2.0);
            let wt = ts.pre_concat(Transform::from_translate(x + ox, y + oy + if active { -lift } else { 0.0 })).pre_concat(Transform::from_row(s, 0.0, 0.0, s, -ox * s, -oy * s));
            let color = if active { c.active } else { c.color };
            out.push(Op::Text { layout: l.clone(), ox: 0.0, oy: 0.0, aligns: vec![0.0], colors: vec![color.key()], shadows: shadows.clone(), caret: None, ts: Tq::from(wt), a: if on { 1.0 } else { qa(inactive) } });
            x += l.width + gap;
        }
    }
}

/// A frame's display list, in device pixels at `scale`.
pub fn frame_ops(scene: &Scene, t: f64, scale: f32) -> anyhow::Result<Vec<Op>> {
    let mut root = build(&scene.root, t, Some(scene.width as f32))?;
    lay(&mut root, t, Some(scene.width as f32), Some(scene.width as f32), Some(scene.height as f32));
    let mut ops = Vec::new();
    emit(&root, t, Transform::from_scale(scale, scale), &mut ops);
    Ok(ops)
}

/// Every laid-out box at t (for preflight): (node, device rect, opacity).
pub struct Placed {
    pub id: String,
    pub kind: &'static str,
    pub safe: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text_overflow: bool,
}

pub fn placed(scene: &Scene, t: f64) -> anyhow::Result<Vec<Placed>> {
    let mut root = build(&scene.root, t, Some(scene.width as f32))?;
    lay(&mut root, t, Some(scene.width as f32), Some(scene.width as f32), Some(scene.height as f32));
    let mut out = Vec::new();
    fn walk(l: &L, t: f64, parent: Transform, out: &mut Vec<Placed>) {
        let n = l.n;
        if n.opacity.eval(t) <= 0.01 {
            return;
        }
        let ts = parent.pre_concat(local_transform(n, t, l.x, l.y, l.w, l.h));
        let mut pts = [tiny_skia::Point::from_xy(0.0, 0.0), tiny_skia::Point::from_xy(l.w, l.h)];
        ts.map_points(&mut pts);
        let kind = match n.content {
            Content::Text(_) => "text",
            Content::Image { .. } => "image",
            Content::Path { .. } => "path",
            Content::Video(_) => "video",
            Content::Captions(_) => "captions",
            Content::Pattern { .. } => "pattern",
            Content::None => "box",
        };
        let overflow = match (&l.text, n.w.is_some()) {
            (Some(tl), true) => {
                let (ew, _) = ext(n);
                tl.ink_width > l.w - ew + 1.0
            }
            _ => false,
        };
        out.push(Placed { id: n.id.clone(), kind, safe: n.safe, x: pts[0].x.min(pts[1].x), y: pts[0].y.min(pts[1].y), w: (pts[1].x - pts[0].x).abs(), h: (pts[1].y - pts[0].y).abs(), text_overflow: overflow });
        for k in &l.kids {
            walk(k, t, ts, out);
        }
    }
    walk(&root, t, Transform::identity(), &mut out);
    Ok(out)
}

/// The caption box shown at t, if any (preflight).
pub fn caption_box(scene: &Scene, t: f64) -> Option<(f32, f32, f32, f32)> {
    fn find(n: &Node) -> Option<&Captions> {
        if let Content::Captions(c) = &n.content {
            return Some(c);
        }
        n.children.iter().find_map(find)
    }
    let c = find(&scene.root)?;
    let mut ops = Vec::new();
    captions(c, t, Transform::identity(), scene.width as f32, &mut ops);
    let r = crate::raster::content_rect(&ops)?;
    Some((r.x(), r.y(), r.width(), r.height()))
}
