//! Colours. Stored as straight (not premultiplied) linear RGBA in f32.
//!
//! Scene files use sRGB hex strings (`"#rrggbb"` / `"#rrggbbaa"`) because that
//! is what people type; the engine converts to linear once at load time.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    /// Linear RGB, straight alpha.
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for Color {
    fn default() -> Self {
        Color::BLACK
    }
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

impl Color {
    pub const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    pub const WHITE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
    pub const TRANSPARENT: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

    pub fn linear(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_srgb8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: srgb_to_linear(r as f32 / 255.0),
            g: srgb_to_linear(g as f32 / 255.0),
            b: srgb_to_linear(b as f32 / 255.0),
            a: a as f32 / 255.0,
        }
    }

    pub fn to_srgb8(self) -> [u8; 4] {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        [q(linear_to_srgb(self.r)), q(linear_to_srgb(self.g)), q(linear_to_srgb(self.b)), q(self.a)]
    }

    /// Parses `#rgb`, `#rrggbb` or `#rrggbbaa` (sRGB).
    pub fn parse_hex(s: &str) -> Option<Self> {
        let h = s.strip_prefix('#')?;
        let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        match h.len() {
            3 => {
                let n = |i: usize| u8::from_str_radix(h.get(i..i + 1)?, 16).ok().map(|v| v * 17);
                Some(Self::from_srgb8(n(0)?, n(1)?, n(2)?, 255))
            }
            6 => Some(Self::from_srgb8(byte(0)?, byte(2)?, byte(4)?, 255)),
            8 => Some(Self::from_srgb8(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        let [r, g, b, a] = self.to_srgb8();
        if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") }
    }

    /// Premultiplied linear RGBA, ready for the GPU.
    pub fn premultiplied(self) -> [f32; 4] {
        [self.r * self.a, self.g * self.a, self.b * self.a, self.a]
    }

    pub fn lerp(self, other: Color, t: f32) -> Color {
        Color {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() { s.serialize_str(&self.to_hex()) } else { [self.r, self.g, self.b, self.a].serialize(s) }
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let s = String::deserialize(d)?;
            Color::parse_hex(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid colour {s:?}, expected #rrggbb or #rrggbbaa")))
        } else {
            let [r, g, b, a] = <[f32; 4]>::deserialize(d)?;
            Ok(Color { r, g, b, a })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        for s in ["#000000", "#ffffff", "#1e90ff", "#ff000080"] {
            assert_eq!(Color::parse_hex(s).unwrap().to_hex(), s);
        }
        assert_eq!(Color::parse_hex("#fff").unwrap().to_hex(), "#ffffff");
        assert!(Color::parse_hex("ffffff").is_none());
        assert!(Color::parse_hex("#ggg").is_none());
    }

    #[test]
    fn srgb_mid_grey_is_about_0_214_linear() {
        let c = Color::from_srgb8(128, 128, 128, 255);
        assert!((c.r - 0.2158).abs() < 1e-3);
    }
}
