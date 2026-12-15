//! CSS-style colors: #rgb, #rgba, #rrggbb, #rrggbbaa, rgb()/rgba(), transparent, white, black.

use anyhow::{anyhow, bail, Result};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
    }
    pub fn with_alpha(self, a: f32) -> Rgba {
        Rgba { a: self.a * a, ..self }
    }
    pub fn mix(self, o: Rgba, x: f32) -> Rgba {
        let x = x.clamp(0.0, 1.0);
        Rgba { r: self.r + (o.r - self.r) * x, g: self.g + (o.g - self.g) * x, b: self.b + (o.b - self.b) * x, a: self.a + (o.a - self.a) * x }
    }
    pub fn to_skia(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba(self.r.clamp(0.0, 1.0), self.g.clamp(0.0, 1.0), self.b.clamp(0.0, 1.0), self.a.clamp(0.0, 1.0)).unwrap_or(tiny_skia::Color::TRANSPARENT)
    }
    /// Quantized key for caching and hashing.
    pub fn key(self) -> u32 {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        (q(self.r) << 24) | (q(self.g) << 16) | (q(self.b) << 8) | q(self.a)
    }
}

pub fn parse(s: &str) -> Result<Rgba> {
    let s = s.trim();
    match s {
        "transparent" => return Ok(Rgba::TRANSPARENT),
        "white" => return Ok(Rgba::rgb(255, 255, 255)),
        "black" => return Ok(Rgba::rgb(0, 0, 0)),
        _ => {}
    }
    if let Some(hex) = s.strip_prefix('#') {
        let h = |i: usize, n: usize| -> Result<u8> {
            let part = &hex[i..i + n];
            let v = u8::from_str_radix(part, 16).map_err(|_| anyhow!("bad hex color '{s}'"))?;
            Ok(if n == 1 { v * 17 } else { v })
        };
        let (r, g, b, a) = match hex.len() {
            3 => (h(0, 1)?, h(1, 1)?, h(2, 1)?, 255),
            4 => (h(0, 1)?, h(1, 1)?, h(2, 1)?, h(3, 1)?),
            6 => (h(0, 2)?, h(2, 2)?, h(4, 2)?, 255),
            8 => (h(0, 2)?, h(2, 2)?, h(4, 2)?, h(6, 2)?),
            _ => bail!("bad hex color '{s}'"),
        };
        return Ok(Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: a as f32 / 255.0 });
    }
    if let Some(inner) = s.strip_prefix("rgba(").or_else(|| s.strip_prefix("rgb(")).and_then(|x| x.strip_suffix(')')) {
        let parts: Vec<f32> = inner.split(',').map(|p| p.trim().parse::<f32>()).collect::<Result<_, _>>().map_err(|_| anyhow!("bad rgb() color '{s}'"))?;
        if parts.len() < 3 {
            bail!("bad rgb() color '{s}'");
        }
        return Ok(Rgba { r: parts[0] / 255.0, g: parts[1] / 255.0, b: parts[2] / 255.0, a: *parts.get(3).unwrap_or(&1.0) });
    }
    bail!("unknown color '{s}' (use #rrggbb, #rrggbbaa or rgba())")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_css_colors() {
        assert_eq!(parse("#fff").unwrap(), Rgba::rgb(255, 255, 255));
        let c = parse("#0d0f14b3").unwrap();
        assert!((c.a - 0xb3 as f32 / 255.0).abs() < 1e-6);
        let r = parse("rgba(255,255,255,0.03)").unwrap();
        assert!((r.a - 0.03).abs() < 1e-6);
        assert!(parse("nope").is_err());
    }
}
