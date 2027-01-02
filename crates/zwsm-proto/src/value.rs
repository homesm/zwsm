//! Values: what a node reports and what can be set on it, identified as zwave-js-ui identifies
//! them (command class, endpoint, property, property key), so that MQTT topics and the
//! WebSocket API of an installation that moves from zwave-js-ui keep their names.

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};

/// A property or property key: a name or a number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Prop {
    Num(u32),
    Str(Cow<'static, str>),
}

impl Prop {
    pub const fn name(s: &'static str) -> Prop {
        Prop::Str(Cow::Borrowed(s))
    }

    pub fn owned(s: String) -> Prop {
        Prop::Str(Cow::Owned(s))
    }

    pub fn as_num(&self) -> Option<u32> {
        match self {
            Prop::Num(n) => Some(*n),
            Prop::Str(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Prop::Str(s) => Some(s),
            Prop::Num(_) => None,
        }
    }
}

impl fmt::Display for Prop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Prop::Num(n) => write!(f, "{n}"),
            Prop::Str(s) => f.write_str(s),
        }
    }
}

impl From<u32> for Prop {
    fn from(n: u32) -> Self {
        Prop::Num(n)
    }
}

impl From<&'static str> for Prop {
    fn from(s: &'static str) -> Self {
        Prop::name(s)
    }
}

/// A value's identity on a node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValueId {
    pub command_class: u16,
    pub endpoint: u8,
    pub property: Prop,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property_key: Option<Prop>,
}

impl ValueId {
    pub fn new(cc: u16, endpoint: u8, property: impl Into<Prop>) -> Self {
        ValueId {
            command_class: cc,
            endpoint,
            property: property.into(),
            property_key: None,
        }
    }

    pub fn with_key(cc: u16, endpoint: u8, property: impl Into<Prop>, key: impl Into<Prop>) -> Self {
        ValueId {
            command_class: cc,
            endpoint,
            property: property.into(),
            property_key: Some(key.into()),
        }
    }

    /// `cc-endpoint-property[-key]`, the form zwave-js-ui's logs and MQTT use.
    pub fn short(&self) -> String {
        match &self.property_key {
            Some(k) => format!("{}-{}-{}-{}", self.command_class, self.endpoint, self.property, k),
            None => format!("{}-{}-{}", self.command_class, self.endpoint, self.property),
        }
    }
}

/// The kind of a value, as its metadata states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ValueType {
    Number,
    Boolean,
    String,
    Duration,
    Color,
    Buffer,
    Any,
    #[serde(rename = "number[]")]
    NumberArray,
    #[serde(rename = "string[]")]
    StringArray,
    #[serde(rename = "boolean[]")]
    BooleanArray,
}

/// What is known about a value: whether it can be read and written, its range, unit and
/// named states.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    #[serde(rename = "type")]
    pub value_type: ValueType,
    pub readable: bool,
    pub writeable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Cow<'static, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<Cow<'static, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Cow<'static, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    /// Named states of a number: value → label.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "states")]
    pub states: Vec<(i64, Cow<'static, str>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc_specific: Option<serde_json::Value>,
    /// Options a write of this value takes (`transitionDuration`, `volume`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_change_options: Vec<Cow<'static, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_manual_entry: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_size: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_advanced: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_re_inclusion: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_from_config: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<bool>,
}

mod states {
    use std::borrow::Cow;
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &[(i64, Cow<'static, str>)], s: S) -> Result<S::Ok, S::Error> {
        let m: BTreeMap<String, &str> = v.iter().map(|(k, l)| (k.to_string(), l.as_ref())).collect();
        m.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(i64, Cow<'static, str>)>, D::Error> {
        let m: BTreeMap<String, String> = BTreeMap::deserialize(d)?;
        Ok(m.into_iter()
            .filter_map(|(k, v)| k.parse().ok().map(|k| (k, Cow::Owned(v))))
            .collect())
    }
}

impl Metadata {
    fn base(value_type: ValueType, readable: bool, writeable: bool) -> Self {
        Metadata {
            value_type,
            readable,
            writeable,
            label: None,
            description: None,
            min: None,
            max: None,
            steps: None,
            unit: None,
            default: None,
            states: Vec::new(),
            cc_specific: None,
            value_change_options: Vec::new(),
            allow_manual_entry: None,
            value_size: None,
            format: None,
            is_advanced: None,
            requires_re_inclusion: None,
            is_from_config: None,
            secret: None,
        }
    }

    pub fn any() -> Self {
        Self::base(ValueType::Any, true, true)
    }
    pub fn read_only_any() -> Self {
        Self::base(ValueType::Any, true, false)
    }
    pub fn boolean() -> Self {
        Self::base(ValueType::Boolean, true, true)
    }
    pub fn read_only_boolean() -> Self {
        Self::base(ValueType::Boolean, true, false)
    }
    pub fn write_only_boolean() -> Self {
        Self::base(ValueType::Boolean, false, true)
    }
    pub fn number() -> Self {
        Self::base(ValueType::Number, true, true)
    }
    pub fn read_only_number() -> Self {
        Self::base(ValueType::Number, true, false)
    }
    pub fn write_only_number() -> Self {
        Self::base(ValueType::Number, false, true)
    }
    pub fn string() -> Self {
        Self::base(ValueType::String, true, true)
    }
    pub fn read_only_string() -> Self {
        Self::base(ValueType::String, true, false)
    }
    pub fn duration() -> Self {
        Self::base(ValueType::Duration, true, true)
    }
    pub fn read_only_duration() -> Self {
        Self::base(ValueType::Duration, true, false)
    }
    pub fn buffer() -> Self {
        Self::base(ValueType::Buffer, true, false)
    }
    pub fn color() -> Self {
        Self::base(ValueType::Color, true, true)
    }

    pub fn label(mut self, l: impl Into<Cow<'static, str>>) -> Self {
        self.label = Some(l.into());
        self
    }
    pub fn description(mut self, d: impl Into<Cow<'static, str>>) -> Self {
        self.description = Some(d.into());
        self
    }
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self
    }
    pub fn unit(mut self, u: impl Into<Cow<'static, str>>) -> Self {
        self.unit = Some(u.into());
        self
    }
    pub fn states<I, L>(mut self, s: I) -> Self
    where
        I: IntoIterator<Item = (i64, L)>,
        L: Into<Cow<'static, str>>,
    {
        self.states = s.into_iter().map(|(k, l)| (k, l.into())).collect();
        self
    }
    pub fn cc_specific(mut self, v: serde_json::Value) -> Self {
        self.cc_specific = Some(v);
        self
    }
    pub fn change_options(mut self, o: &[&'static str]) -> Self {
        self.value_change_options = o.iter().map(|s| Cow::Borrowed(*s)).collect();
        self
    }
    pub fn default_value(mut self, v: serde_json::Value) -> Self {
        self.default = Some(v);
        self
    }
    /// A one-byte level 0–99, as Basic and Multilevel Switch use.
    pub fn level() -> Self {
        Self::number().range(0.0, 99.0)
    }
    pub fn read_only_level() -> Self {
        Self::read_only_number().range(0.0, 99.0)
    }
    pub fn uint8() -> Self {
        Self::number().range(0.0, 255.0)
    }
    pub fn read_only_uint8() -> Self {
        Self::read_only_number().range(0.0, 255.0)
    }
    pub fn read_only_uint16() -> Self {
        Self::read_only_number().range(0.0, 65535.0)
    }
}

/// A duration as Z-Wave encodes it in one byte: 0 instantly, 1–127 seconds, 128–254 minutes
/// (1 to 127), 254 unknown in reports, 255 the device's default in commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "unit", rename_all = "lowercase")]
pub enum Duration {
    Seconds { value: u32 },
    Minutes { value: u32 },
    Unknown,
    Default,
}

impl Duration {
    pub fn from_report(b: u8) -> Duration {
        match b {
            0x00..=0x7F => Duration::Seconds { value: u32::from(b) },
            0x80..=0xFD => Duration::Minutes {
                value: u32::from(b - 0x7F),
            },
            0xFE => Duration::Unknown,
            0xFF => Duration::Default,
        }
    }

    /// The byte for a Set command: seconds up to 127, whole minutes up to 126 above that.
    pub fn to_set_byte(self) -> u8 {
        match self {
            Duration::Seconds { value } if value <= 127 => value as u8,
            Duration::Seconds { value } => 0x7F + (value.div_ceil(60)).clamp(1, 126) as u8,
            Duration::Minutes { value } => 0x7F + value.clamp(1, 126) as u8,
            Duration::Unknown | Duration::Default => 0xFF,
        }
    }

    /// The duration in seconds (0 for unknown and default).
    pub fn seconds(self) -> u32 {
        match self {
            Duration::Seconds { value } => value,
            Duration::Minutes { value } => value.saturating_mul(60),
            Duration::Unknown | Duration::Default => 0,
        }
    }

    pub fn as_json(self) -> serde_json::Value {
        match self {
            Duration::Seconds { value } => serde_json::json!({"value": value, "unit": "seconds"}),
            Duration::Minutes { value } => serde_json::json!({"value": value, "unit": "minutes"}),
            Duration::Unknown => serde_json::json!({"unit": "unknown"}),
            Duration::Default => serde_json::json!({"unit": "default"}),
        }
    }

    /// From a JSON duration (`{"value": 5, "unit": "seconds"}`), a number of seconds, or a
    /// string such as `"5s"`, `"2m"`, `"default"`.
    pub fn from_json(v: &serde_json::Value) -> Option<Duration> {
        match v {
            serde_json::Value::Number(n) => n.as_f64().map(|s| Duration::Seconds {
                value: s.max(0.0) as u32,
            }),
            serde_json::Value::String(s) => {
                let s = s.trim();
                if s.eq_ignore_ascii_case("default") {
                    return Some(Duration::Default);
                }
                let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
                let n: u32 = num.parse().ok()?;
                match unit.trim() {
                    "" | "s" => Some(Duration::Seconds { value: n }),
                    "m" => Some(Duration::Minutes { value: n }),
                    _ => None,
                }
            }
            serde_json::Value::Object(o) => {
                let unit = o.get("unit")?.as_str()?;
                let value = o.get("value").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                match unit {
                    "seconds" => Some(Duration::Seconds { value }),
                    "minutes" => Some(Duration::Minutes { value }),
                    "default" => Some(Duration::Default),
                    "unknown" => Some(Duration::Unknown),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// A signed number with precision and scale as many reports encode it: one byte of
/// precision (3 bits), scale (2 bits) and size (3 bits), then 1, 2 or 4 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scaled {
    pub value: f64,
    pub scale: u8,
    pub precision: u8,
    pub size: u8,
}

impl Scaled {
    /// Reads `pss value...` from `p`; returns the value and the bytes used.
    pub fn parse(p: &[u8]) -> Option<(Scaled, usize)> {
        let pss = *p.first()?;
        let precision = pss >> 5;
        let scale = (pss >> 3) & 0x03;
        let size = pss & 0x07;
        let raw = p.get(1..1 + size as usize)?;
        let v = parse_signed(raw)?;
        Some((
            Scaled {
                value: v as f64 / 10f64.powi(i32::from(precision)),
                scale,
                precision,
                size,
            },
            1 + size as usize,
        ))
    }

    /// Encodes a value with the fewest bytes that hold it at the given precision.
    pub fn encode(value: f64, scale: u8, precision: u8) -> Vec<u8> {
        let raw = (value * 10f64.powi(i32::from(precision))).round() as i64;
        let (size, bytes): (u8, Vec<u8>) = if (-128..=127).contains(&raw) {
            (1, vec![raw as i8 as u8])
        } else if (-32768..=32767).contains(&raw) {
            (2, (raw as i16).to_be_bytes().to_vec())
        } else {
            (4, (raw as i32).to_be_bytes().to_vec())
        };
        let mut out = vec![(precision << 5) | ((scale & 0x03) << 3) | size];
        out.extend_from_slice(&bytes);
        out
    }

    /// The decimals a value needs (at most 7).
    pub fn precision_of(value: f64) -> u8 {
        let mut p = 0u8;
        let mut v = value;
        while p < 7 && (v - v.round()).abs() > 1e-9 {
            v *= 10.0;
            p += 1;
        }
        p
    }
}

/// A big-endian signed integer of 1, 2, 3 or 4 bytes.
pub fn parse_signed(b: &[u8]) -> Option<i64> {
    Some(match b.len() {
        1 => i64::from(b[0] as i8),
        2 => i64::from(i16::from_be_bytes([b[0], b[1]])),
        3 => {
            let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            if v & 0x80_0000 != 0 {
                i64::from(v) - 0x100_0000
            } else {
                i64::from(v)
            }
        }
        4 => i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        _ => return None,
    })
}

/// A big-endian unsigned integer of 1 to 4 bytes.
pub fn parse_unsigned(b: &[u8]) -> Option<u64> {
    if b.is_empty() || b.len() > 8 {
        return None;
    }
    Some(b.iter().fold(0u64, |acc, x| (acc << 8) | u64::from(*x)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_ids_serialize_as_zwave_js_ui_does() {
        let id = ValueId::with_key(0x32, 0, "value", 65537u32);
        assert_eq!(
            serde_json::to_string(&id).unwrap(),
            r#"{"commandClass":50,"endpoint":0,"property":"value","propertyKey":65537}"#
        );
        assert_eq!(id.short(), "50-0-value-65537");
        let back: ValueId =
            serde_json::from_str(r#"{"commandClass":37,"endpoint":1,"property":"targetValue"}"#).unwrap();
        assert_eq!(back, ValueId::new(0x25, 1, "targetValue"));
    }

    #[test]
    fn durations_round_trip_their_bytes() {
        assert_eq!(Duration::from_report(0x05), Duration::Seconds { value: 5 });
        assert_eq!(Duration::from_report(0x80), Duration::Minutes { value: 1 });
        assert_eq!(Duration::from_report(0xFE), Duration::Unknown);
        assert_eq!(Duration::Seconds { value: 90 }.to_set_byte(), 0x5A);
        assert_eq!(Duration::Seconds { value: 200 }.to_set_byte(), 0x83);
        assert_eq!(Duration::Minutes { value: 3 }.to_set_byte(), 0x82);
        assert_eq!(Duration::Default.to_set_byte(), 0xFF);
        assert_eq!(
            Duration::from_json(&serde_json::json!("2m")),
            Some(Duration::Minutes { value: 2 })
        );
        assert_eq!(
            Duration::from_json(&serde_json::json!(3)),
            Some(Duration::Seconds { value: 3 })
        );
    }

    #[test]
    fn scaled_values_parse_and_encode() {
        // 21.5 °C: precision 1, scale 0, size 2, 215.
        let (v, n) = Scaled::parse(&[0x22, 0x00, 0xD7]).unwrap();
        assert_eq!(n, 3);
        assert!((v.value - 21.5).abs() < 1e-9);
        assert_eq!(v.scale, 0);
        assert_eq!(Scaled::encode(21.5, 0, 1), vec![0x22, 0x00, 0xD7]);
        // −5 with one byte.
        assert_eq!(Scaled::encode(-5.0, 1, 0), vec![0x09, 0xFB]);
        assert_eq!(Scaled::precision_of(21.25), 2);
    }

    #[test]
    fn metadata_serializes_states_as_an_object() {
        let m = Metadata::read_only_number()
            .label("Door state")
            .states([(22, "Window/door is open"), (23, "closed")]);
        let j = serde_json::to_value(&m).unwrap();
        assert_eq!(j["states"]["22"], "Window/door is open");
        assert_eq!(j["type"], "number");
        let back: Metadata = serde_json::from_value(j).unwrap();
        assert_eq!(back.states.len(), 2);
    }
}
