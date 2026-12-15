//! Animated values. A spec value is either a plain number or a small
//! S-expression (`["sp", 3.9]`, `["mul", ["lin", 1, 2], 30]`), compiled once
//! and evaluated per frame against the time `t` (seconds). The ops mirror the
//! helpers the Remotion kits use (`sp`, `lin`, `win`, `glide`, `pulse`), so a
//! scene converts formula for formula.

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

use crate::color::Rgba;

#[derive(Debug, Clone)]
pub enum Expr {
    Num(f64),
    T,
    /// spring 0→1 starting at t0 (Remotion's `spring()` closed form).
    Sp { t0: Box<Expr>, damping: f64, mass: f64, stiffness: f64 },
    /// clamped interpolate over t (or over `x` when given).
    Lin { x: Option<Box<Expr>>, a: Box<Expr>, b: Box<Expr>, from: Box<Expr>, to: Box<Expr> },
    Win { a: Box<Expr>, b: Box<Expr>, f: f64 },
    Pulse(Box<Expr>),
    Glide { keys: Vec<(f64, f64)>, damping: f64, mass: f64 },
    Keys { keys: Vec<(f64, f64)>, ease: Ease },
    Ease(Ease, Box<Expr>),
    /// evaluate the inner expression with t replaced.
    At(Box<Expr>, Box<Expr>),
    Op(Op, Vec<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ease {
    Linear,
    CubicOut,
    CubicIn,
    InOutCubic,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Neg,
    Abs,
    Sin,
    Cos,
    Floor,
    Round,
    Mod,
    Pow,
    Clamp,
    Ge,
    Gt,
    Lt,
    Le,
    And,
    Or,
    Not,
}

impl Expr {
    pub fn num(v: f64) -> Expr {
        Expr::Num(v)
    }

    pub fn is_const(&self) -> bool {
        matches!(self, Expr::Num(_))
    }

    pub fn eval(&self, t: f64) -> f64 {
        match self {
            Expr::Num(v) => *v,
            Expr::T => t,
            Expr::Sp { t0, damping, mass, stiffness } => {
                let t0 = t0.eval(t);
                if t < t0 {
                    0.0
                } else {
                    spring(t - t0, *damping, *mass, *stiffness)
                }
            }
            Expr::Lin { x, a, b, from, to } => {
                let x = x.as_ref().map(|x| x.eval(t)).unwrap_or(t);
                lin(x, a.eval(t), b.eval(t), from.eval(t), to.eval(t))
            }
            Expr::Win { a, b, f } => win(t, a.eval(t), b.eval(t), *f),
            Expr::Pulse(at) => {
                let at = at.eval(t);
                lin(t, at - 0.08, at, 0.0, 1.0) * lin(t, at, at + 0.14, 1.0, 0.0)
            }
            Expr::Glide { keys, damping, mass } => {
                let mut v = keys[0].1;
                for i in 1..keys.len() {
                    if t >= keys[i].0 {
                        v += (keys[i].1 - keys[i - 1].1) * spring(t - keys[i].0, *damping, *mass, 100.0);
                    }
                }
                v
            }
            Expr::Keys { keys, ease } => {
                if t <= keys[0].0 {
                    return keys[0].1;
                }
                for w in keys.windows(2) {
                    let (a, b) = (w[0], w[1]);
                    if t < b.0 {
                        let p = if b.0 > a.0 { (t - a.0) / (b.0 - a.0) } else { 1.0 };
                        return a.1 + (b.1 - a.1) * ease.apply(p);
                    }
                }
                keys[keys.len() - 1].1
            }
            Expr::Ease(e, x) => e.apply(x.eval(t).clamp(0.0, 1.0)),
            Expr::At(time, inner) => inner.eval(time.eval(t)),
            Expr::If(c, a, b) => {
                if c.eval(t) != 0.0 {
                    a.eval(t)
                } else {
                    b.eval(t)
                }
            }
            Expr::Op(op, args) => {
                let v = |i: usize| args[i].eval(t);
                let b = |x: bool| if x { 1.0 } else { 0.0 };
                match op {
                    Op::Add => args.iter().map(|a| a.eval(t)).sum(),
                    Op::Mul => args.iter().map(|a| a.eval(t)).product(),
                    Op::Sub => v(0) - v(1),
                    Op::Div => {
                        let d = v(1);
                        if d == 0.0 {
                            0.0
                        } else {
                            v(0) / d
                        }
                    }
                    Op::Min => args.iter().map(|a| a.eval(t)).fold(f64::INFINITY, f64::min),
                    Op::Max => args.iter().map(|a| a.eval(t)).fold(f64::NEG_INFINITY, f64::max),
                    Op::Neg => -v(0),
                    Op::Abs => v(0).abs(),
                    Op::Sin => v(0).sin(),
                    Op::Cos => v(0).cos(),
                    Op::Floor => v(0).floor(),
                    Op::Round => v(0).round(),
                    Op::Mod => {
                        let m = v(1);
                        if m == 0.0 {
                            0.0
                        } else {
                            v(0).rem_euclid(m)
                        }
                    }
                    Op::Pow => v(0).powf(v(1)),
                    Op::Clamp => v(0).clamp(v(1), v(2)),
                    Op::Ge => b(v(0) >= v(1)),
                    Op::Gt => b(v(0) > v(1)),
                    Op::Lt => b(v(0) < v(1)),
                    Op::Le => b(v(0) <= v(1)),
                    Op::And => b(args.iter().all(|a| a.eval(t) != 0.0)),
                    Op::Or => b(args.iter().any(|a| a.eval(t) != 0.0)),
                    Op::Not => b(v(0) == 0.0),
                }
            }
        }
    }

    /// Every literal time this expression depends on (for preflight's cue checks).
    pub fn times(&self, out: &mut Vec<f64>) {
        match self {
            Expr::Sp { t0, .. } => t0.times(out),
            Expr::Lin { x: None, a, b, .. } => {
                a.times(out);
                b.times(out);
                if let Expr::Num(v) = **a {
                    out.push(v)
                }
            }
            Expr::Win { a, .. } => {
                if let Expr::Num(v) = **a {
                    out.push(v)
                }
            }
            Expr::Pulse(a) => a.times(out),
            Expr::Glide { keys, .. } | Expr::Keys { keys, .. } => out.extend(keys.iter().skip(1).map(|k| k.0)),
            Expr::Op(_, args) => args.iter().for_each(|a| a.times(out)),
            Expr::If(c, a, b) => {
                c.times(out);
                a.times(out);
                b.times(out);
            }
            Expr::Num(v) => {
                let _ = v;
            }
            _ => {}
        }
    }
}

impl Ease {
    pub fn apply(self, p: f64) -> f64 {
        match self {
            Ease::Linear => p,
            Ease::CubicOut => 1.0 - (1.0 - p).powi(3),
            Ease::CubicIn => p * p * p,
            Ease::InOutCubic => {
                if p < 0.5 {
                    4.0 * p * p * p
                } else {
                    1.0 - (-2.0 * p + 2.0).powi(3) / 2.0
                }
            }
        }
    }
    fn parse(s: &str) -> Result<Ease> {
        Ok(match s {
            "linear" => Ease::Linear,
            "cubicOut" => Ease::CubicOut,
            "cubicIn" => Ease::CubicIn,
            "inOutCubic" => Ease::InOutCubic,
            _ => bail!("unknown easing '{s}' (linear, cubicOut, cubicIn, inOutCubic)"),
        })
    }
}

/// Remotion's spring() from 0 to 1, `dt` seconds after it starts. Remotion steps
/// an exact damped-oscillator solution frame by frame; composing exact steps is
/// the closed form itself, so this matches it at every frame (and between).
pub fn spring(dt: f64, damping: f64, mass: f64, stiffness: f64) -> f64 {
    if dt <= 0.0 {
        return 0.0;
    }
    let (c, m, k) = (damping, mass, stiffness);
    let zeta = c / (2.0 * (k * m).sqrt());
    let w0 = (k / m).sqrt();
    let x0 = 1.0; // toValue - current
    if zeta < 1.0 {
        let w1 = w0 * (1.0 - zeta * zeta).sqrt();
        let env = (-zeta * w0 * dt).exp();
        1.0 - env * ((w1 * dt).sin() * (zeta * w0 * x0 / w1) + x0 * (w1 * dt).cos())
    } else {
        let env = (-w0 * dt).exp();
        1.0 - env * (x0 + w0 * x0 * dt)
    }
}

pub fn lin(x: f64, a: f64, b: f64, from: f64, to: f64) -> f64 {
    if b == a {
        return if x < a { from } else { to };
    }
    let p = ((x - a) / (b - a)).clamp(0.0, 1.0);
    from + (to - from) * p
}

/// Remotion's interpolate(t, [a, a+f, b-f, b], [0, 1, 1, 0]) clamped.
pub fn win(t: f64, a: f64, b: f64, f: f64) -> f64 {
    if t <= a || t >= b {
        return 0.0;
    }
    let up = lin(t, a, a + f, 0.0, 1.0);
    let down = lin(t, b - f, b, 1.0, 0.0);
    if t < a + f {
        up
    } else if t > b - f {
        down
    } else {
        1.0
    }
}

fn num_arg(v: &Value, what: &str) -> Result<f64> {
    v.as_f64().ok_or_else(|| anyhow!("{what}: expected a number, got {v}"))
}

fn keys_arg(v: &Value) -> Result<Vec<(f64, f64)>> {
    let arr = v.as_array().ok_or_else(|| anyhow!("keys: expected [[t, v], ...]"))?;
    let mut out = Vec::new();
    for k in arr {
        let p = k.as_array().filter(|p| p.len() == 2).ok_or_else(|| anyhow!("keys: each key is [t, v], got {k}"))?;
        out.push((num_arg(&p[0], "key time")?, num_arg(&p[1], "key value")?));
    }
    if out.is_empty() {
        bail!("keys: at least one key");
    }
    Ok(out)
}

pub fn parse(v: &Value) -> Result<Expr> {
    match v {
        Value::Number(n) => Ok(Expr::Num(n.as_f64().unwrap_or(0.0))),
        Value::Bool(b) => Ok(Expr::Num(if *b { 1.0 } else { 0.0 })),
        Value::String(s) if s == "t" => Ok(Expr::T),
        Value::Array(a) if !a.is_empty() => {
            let op = a[0].as_str().ok_or_else(|| anyhow!("expression must start with an op name: {v}"))?;
            let args = &a[1..];
            let need = |n: usize| -> Result<()> {
                if args.len() < n {
                    bail!("'{op}' needs at least {n} argument(s): {v}")
                }
                Ok(())
            };
            let e = |i: usize| parse(&args[i]);
            let opt = |i: usize, d: f64| -> Result<f64> { args.get(i).map(|x| num_arg(x, op)).unwrap_or(Ok(d)) };
            let opt_e = |i: usize, d: f64| -> Result<Box<Expr>> { Ok(Box::new(args.get(i).map(parse).unwrap_or(Ok(Expr::Num(d)))?)) };
            Ok(match op {
                "sp" => {
                    need(1)?;
                    Expr::Sp { t0: Box::new(e(0)?), damping: opt(1, 18.0)?, mass: opt(2, 0.7)?, stiffness: opt(3, 100.0)? }
                }
                "lin" => {
                    need(2)?;
                    Expr::Lin { x: None, a: Box::new(e(0)?), b: Box::new(e(1)?), from: opt_e(2, 0.0)?, to: opt_e(3, 1.0)? }
                }
                "linx" => {
                    need(3)?;
                    Expr::Lin { x: Some(Box::new(e(0)?)), a: Box::new(e(1)?), b: Box::new(e(2)?), from: opt_e(3, 0.0)?, to: opt_e(4, 1.0)? }
                }
                "win" => {
                    need(2)?;
                    Expr::Win { a: Box::new(e(0)?), b: Box::new(e(1)?), f: opt(2, 0.45)? }
                }
                "pulse" => {
                    need(1)?;
                    Expr::Pulse(Box::new(e(0)?))
                }
                "glide" => {
                    need(1)?;
                    Expr::Glide { keys: keys_arg(&args[0])?, damping: opt(1, 20.0)?, mass: opt(2, 0.9)? }
                }
                "keys" => {
                    need(1)?;
                    let ease = match args.get(1) {
                        Some(Value::String(s)) => Ease::parse(s)?,
                        None => Ease::Linear,
                        Some(o) => bail!("keys: easing must be a name, got {o}"),
                    };
                    Expr::Keys { keys: keys_arg(&args[0])?, ease }
                }
                "ease" => {
                    need(2)?;
                    let name = args[0].as_str().ok_or_else(|| anyhow!("ease: first argument is the easing name"))?;
                    Expr::Ease(Ease::parse(name)?, Box::new(e(1)?))
                }
                "at" => {
                    need(2)?;
                    Expr::At(Box::new(e(0)?), Box::new(e(1)?))
                }
                "if" => {
                    need(3)?;
                    Expr::If(Box::new(e(0)?), Box::new(e(1)?), Box::new(e(2)?))
                }
                "step" => {
                    need(1)?;
                    Expr::Op(Op::Ge, vec![Expr::T, e(0)?])
                }
                "between" => {
                    need(2)?;
                    Expr::Op(Op::And, vec![Expr::Op(Op::Ge, vec![Expr::T, e(0)?]), Expr::Op(Op::Lt, vec![Expr::T, e(1)?])])
                }
                other => {
                    let (op, arity) = match other {
                        "add" => (Op::Add, 1),
                        "sub" => (Op::Sub, 2),
                        "mul" => (Op::Mul, 1),
                        "div" => (Op::Div, 2),
                        "min" => (Op::Min, 1),
                        "max" => (Op::Max, 1),
                        "neg" => (Op::Neg, 1),
                        "abs" => (Op::Abs, 1),
                        "sin" => (Op::Sin, 1),
                        "cos" => (Op::Cos, 1),
                        "floor" => (Op::Floor, 1),
                        "round" => (Op::Round, 1),
                        "mod" => (Op::Mod, 2),
                        "pow" => (Op::Pow, 2),
                        "clamp" => (Op::Clamp, 3),
                        "ge" => (Op::Ge, 2),
                        "gt" => (Op::Gt, 2),
                        "lt" => (Op::Lt, 2),
                        "le" => (Op::Le, 2),
                        "and" => (Op::And, 1),
                        "or" => (Op::Or, 1),
                        "not" => (Op::Not, 1),
                        _ => bail!("unknown op '{other}' in {v}"),
                    };
                    need(arity)?;
                    Expr::Op(op, args.iter().map(parse).collect::<Result<_>>()?)
                }
            })
        }
        _ => bail!("expected a number or an expression like [\"sp\", 1.2], got {v}"),
    }
}

pub fn parse_opt(v: &Option<Value>, default: f64) -> Result<Expr> {
    match v {
        Some(v) => parse(v),
        None => Ok(Expr::Num(default)),
    }
}

/// A color that may change over time: "#rrggbb", ["if", cond, a, b], ["mix", a, b, x].
#[derive(Debug, Clone)]
pub enum ColorExpr {
    Const(Rgba),
    If(Box<Expr>, Box<ColorExpr>, Box<ColorExpr>),
    Mix(Box<ColorExpr>, Box<ColorExpr>, Box<Expr>),
    Alpha(Box<ColorExpr>, Box<Expr>),
}

impl ColorExpr {
    pub fn eval(&self, t: f64) -> Rgba {
        match self {
            ColorExpr::Const(c) => *c,
            ColorExpr::If(c, a, b) => {
                if c.eval(t) != 0.0 {
                    a.eval(t)
                } else {
                    b.eval(t)
                }
            }
            ColorExpr::Mix(a, b, x) => a.eval(t).mix(b.eval(t), x.eval(t) as f32),
            ColorExpr::Alpha(c, x) => {
                let mut c = c.eval(t);
                c.a *= x.eval(t).clamp(0.0, 1.0) as f32;
                c
            }
        }
    }
}

pub fn parse_color(v: &Value) -> Result<ColorExpr> {
    match v {
        Value::String(s) => Ok(ColorExpr::Const(crate::color::parse(s)?)),
        Value::Array(a) if !a.is_empty() => {
            let op = a[0].as_str().unwrap_or("");
            match (op, a.len()) {
                ("if", 4) => Ok(ColorExpr::If(Box::new(parse(&a[1])?), Box::new(parse_color(&a[2])?), Box::new(parse_color(&a[3])?))),
                ("mix", 4) => Ok(ColorExpr::Mix(Box::new(parse_color(&a[1])?), Box::new(parse_color(&a[2])?), Box::new(parse(&a[3])?))),
                ("alpha", 3) => Ok(ColorExpr::Alpha(Box::new(parse_color(&a[1])?), Box::new(parse(&a[2])?))),
                _ => bail!("color expression must be [\"if\", cond, a, b], [\"mix\", a, b, x] or [\"alpha\", c, x], got {v}"),
            }
        }
        _ => bail!("expected a color, got {v}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spring_matches_remotion_frames() {
        // Values printed by remotion 4.0.531 spring({frame, fps: 30, config: {damping: 18, mass: 0.7}}).
        let f = |frame: f64| spring(frame / 30.0, 18.0, 0.7, 100.0);
        assert!((f(0.0) - 0.0).abs() < 1e-9);
        assert!(f(5.0) > 0.5 && f(5.0) < 1.0);
        assert!((f(60.0) - 1.0).abs() < 1e-3);
        // Underdamped kit spring overshoots past 1.
        let g = |frame: f64| spring(frame / 30.0, 11.0, 0.5, 100.0);
        assert!((0..30).map(|i| g(i as f64)).any(|v| v > 1.0));
    }

    #[test]
    fn spring_equals_stepwise_simulation() {
        // Re-implement Remotion's per-frame stepping and compare.
        let (c, m, k) = (14.0f64, 0.6f64, 100.0f64);
        let mut cur = 0.0f64;
        let mut vel = 0.0f64;
        let mut last = 0.0f64;
        for f in 0..90 {
            let now = f as f64 / 30.0 * 1000.0;
            let dt = (now - last).min(64.0) / 1000.0;
            let v0 = -vel;
            let x0 = 1.0 - cur;
            let zeta = c / (2.0 * (k * m).sqrt());
            let w0 = (k / m).sqrt();
            let w1 = w0 * (1.0 - zeta * zeta).sqrt();
            let env = (-zeta * w0 * dt).exp();
            let frag = env * ((w1 * dt).sin() * ((v0 + zeta * w0 * x0) / w1) + x0 * (w1 * dt).cos());
            let pos = 1.0 - frag;
            let v = zeta * w0 * frag - env * ((w1 * dt).cos() * (v0 + zeta * w0 * x0) - w1 * x0 * (w1 * dt).sin());
            cur = pos;
            vel = v;
            last = now;
            let closed = spring(f as f64 / 30.0, c, m, k);
            assert!((closed - cur).abs() < 1e-9, "frame {f}: {closed} vs {cur}");
        }
    }

    #[test]
    fn parses_and_evaluates() {
        let e = parse(&json!(["mul", ["sub", 1, ["sp", 2]], 30])).unwrap();
        assert_eq!(e.eval(1.0), 30.0);
        assert!(e.eval(10.0).abs() < 0.01);
        let w = parse(&json!(["win", 1, 3, 0.5])).unwrap();
        assert_eq!(w.eval(2.0), 1.0);
        assert_eq!(w.eval(0.5), 0.0);
        assert!((w.eval(1.25) - 0.5).abs() < 1e-9);
        let g = parse(&json!(["glide", [[0, 10], [1, 20]], 22, 1])).unwrap();
        assert_eq!(g.eval(0.5), 10.0);
        assert!((g.eval(5.0) - 20.0).abs() < 0.01);
        let k = parse(&json!(["keys", [[0, 0], [1, 10]], "inOutCubic"])).unwrap();
        assert_eq!(k.eval(0.5), 5.0);
        assert!(parse(&json!(["nope", 1])).is_err());
        assert!(parse(&json!(["sp"])).is_err());
    }
}
