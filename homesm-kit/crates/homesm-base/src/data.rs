//! Typed values as they travel in the contracts (`common.schema.json`).

use serde::{Deserialize, Serialize};

/// A colour: exactly one form. Its fields are a closed set (the forms of
/// `common.schema.json`'s colour), so an object with any other field is not
/// a colour, and a value ([`Data`]) that holds one is refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Color {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xy: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hs: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb: Option<String>,
}

impl Color {
    pub fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color {
            xy: None,
            hs: None,
            rgb: Some(format!("#{r:02x}{g:02x}{b:02x}")),
        }
    }

    /// Exactly one form is set, and it is in range.
    pub fn is_valid(&self) -> bool {
        let forms = self.xy.is_some() as u8 + self.hs.is_some() as u8 + self.rgb.is_some() as u8;
        if forms != 1 {
            return false;
        }
        if let Some([x, y]) = self.xy {
            return (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y);
        }
        if let Some([h, s]) = self.hs {
            return (0.0..=360.0).contains(&h) && (0.0..=100.0).contains(&s);
        }
        self.to_rgb().is_some()
    }

    /// The colour as sRGB, 0-255 per channel, at full brightness.
    pub fn to_rgb(&self) -> Option<(u8, u8, u8)> {
        if let Some(hex) = &self.rgb {
            let h = hex.strip_prefix('#')?;
            if h.len() != 6 {
                return None;
            }
            let v = u32::from_str_radix(h, 16).ok()?;
            return Some(((v >> 16) as u8, (v >> 8) as u8, v as u8));
        }
        if let Some([h, s]) = self.hs {
            return Some(hsv_to_rgb(h, s / 100.0, 1.0));
        }
        if let Some([x, y]) = self.xy {
            return Some(xy_to_rgb(x, y));
        }
        None
    }

    /// Hue (0-360) and saturation (0-100) of this colour.
    pub fn to_hs(&self) -> Option<(f64, f64)> {
        if let Some([h, s]) = self.hs {
            return Some((h, s));
        }
        let (r, g, b) = self.to_rgb()?;
        let (h, s, _) = rgb_to_hsv(r, g, b);
        Some((h, s * 100.0))
    }
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let to = |f: f64| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (to(r), to(g), to(b))
}

pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn xy_to_rgb(x: f64, y: f64) -> (u8, u8, u8) {
    if y <= 0.0 {
        return (255, 255, 255);
    }
    let z = 1.0 - x - y;
    let (yy, xx, zz) = (1.0, x / y, z / y);
    let mut r = xx * 3.2406 - yy * 1.5372 - zz * 0.4986;
    let mut g = -xx * 0.9689 + yy * 1.8758 + zz * 0.0415;
    let mut b = xx * 0.0557 - yy * 0.2040 + zz * 1.0570;
    let max = r.max(g).max(b).max(1e-9);
    r /= max;
    g /= max;
    b /= max;
    let gamma = |c: f64| {
        let c = c.max(0.0);
        if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let to = |c: f64| (gamma(c) * 255.0).round().clamp(0.0, 255.0) as u8;
    (to(r), to(g), to(b))
}

/// A typed value. A number is always in the catalogue's unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Data {
    Bool(bool),
    Number(f64),
    Text(String),
    Color(Color),
    Null,
}

impl Data {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Data::Number(n) => Some(*n),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Data::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Data::Text(s) => Some(s),
            _ => None,
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Data::Null)
    }
}

/// How much a value can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Fresh,
    Stale,
    Unknown,
    Unavailable,
}

impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Fresh => "fresh",
            Quality::Stale => "stale",
            Quality::Unknown => "unknown",
            Quality::Unavailable => "unavailable",
        }
    }
}

/// Who or what is behind a change or a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CauseBy {
    Person,
    Rule,
    Routine,
    Scene,
    Module,
    System,
    Device,
}

impl CauseBy {
    pub fn as_str(self) -> &'static str {
        match self {
            CauseBy::Person => "person",
            CauseBy::Rule => "rule",
            CauseBy::Routine => "routine",
            CauseBy::Scene => "scene",
            CauseBy::Module => "module",
            CauseBy::System => "system",
            CauseBy::Device => "device",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "person" => CauseBy::Person,
            "rule" => CauseBy::Rule,
            "routine" => CauseBy::Routine,
            "scene" => CauseBy::Scene,
            "module" => CauseBy::Module,
            "system" => CauseBy::System,
            "device" => CauseBy::Device,
            _ => return None,
        })
    }
}

/// Who or what caused a change or a command. It travels in the module
/// protocol both ways, so a reader ignores a field it does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    pub by: CauseBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The activity that led to this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

impl Cause {
    pub fn new(by: CauseBy, id: impl Into<String>) -> Self {
        Cause {
            by,
            id: Some(id.into()),
            parent: None,
        }
    }
    pub fn system() -> Self {
        Cause {
            by: CauseBy::System,
            id: None,
            parent: None,
        }
    }
    pub fn with_parent(mut self, parent: Option<String>) -> Self {
        self.parent = parent;
        self
    }
}

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Confirmed,
    Sent,
    /// A write its module holds durably and delivers later (a synced
    /// calendar's outbox): a success, which the trace shows as it is.
    Stored,
    Failed,
    Unknown,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Confirmed => "confirmed",
            Outcome::Sent => "sent",
            Outcome::Stored => "stored",
            Outcome::Failed => "failed",
            Outcome::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_round_trips() {
        let v: Vec<Data> = serde_json::from_str(r##"[true, 2.5, "x", {"rgb":"#ff0000"}, null]"##).unwrap();
        assert_eq!(v[0], Data::Bool(true));
        assert_eq!(v[1], Data::Number(2.5));
        assert_eq!(v[2], Data::Text("x".into()));
        assert!(matches!(&v[3], Data::Color(c) if c.to_rgb() == Some((255, 0, 0))));
        assert_eq!(v[4], Data::Null);
    }

    #[test]
    fn colours_convert() {
        let c = Color {
            xy: None,
            hs: Some([120.0, 100.0]),
            rgb: None,
        };
        assert_eq!(c.to_rgb(), Some((0, 255, 0)));
        assert!(c.is_valid());
        let bad = Color {
            xy: Some([0.3, 0.3]),
            hs: Some([1.0, 1.0]),
            rgb: None,
        };
        assert!(!bad.is_valid());
        let (h, s) = Color::rgb(0, 0, 255).to_hs().unwrap();
        assert!((h - 240.0).abs() < 0.01 && (s - 100.0).abs() < 0.01);
    }
}
