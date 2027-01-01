//! Binary Sensor, Multilevel Sensor and Meter.

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::registry;
use zwsm_proto::serialapi::parse_node_mask;
use zwsm_proto::value::{Metadata, Prop, Scaled, ValueId, parse_signed};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_bool};
use crate::driver::DriverError;

fn binary_meta(t: u8) -> Metadata {
    Metadata::read_only_boolean()
        .label(format!("Sensor state ({})", registry::binary_sensor_name(t)))
        .cc_specific(json!({ "sensorType": t }))
}

fn multilevel_meta(t: u8, scale: u8) -> Metadata {
    let mut m = Metadata::read_only_number()
        .label(registry::sensor_name(t))
        .cc_specific(json!({ "sensorType": t, "scale": scale }));
    if let Some(u) = registry::sensor_scale(t, scale).and_then(|s| s.unit) {
        m = m.unit(u);
    }
    m
}

fn meter_name(t: u8) -> String {
    registry::meter(t)
        .map(|m| m.name.to_string())
        .unwrap_or_else(|| format!("Unknown (0x{t:02x})"))
}

fn meter_scale_label(t: u8, scale: u8) -> String {
    registry::meter_scale(t, scale)
        .map(|s| s.label.to_string())
        .unwrap_or_else(|| format!("Unknown (0x{scale:02x})"))
}

/// zwave-js's meter value label: "Electric Consumption [kWh]".
fn meter_label(t: u8, scale: u8, rate: u8) -> String {
    let s = meter_scale_label(t, scale);
    match rate {
        1 => format!("{} Consumption [{s}]", meter_name(t)),
        2 => format!("{} Production [{s}]", meter_name(t)),
        _ => format!("{} [{s}]", meter_name(t)),
    }
}

/// A meter value's property key, as zwave-js packs it: meter type, scale and rate type, so that
/// every meter of an endpoint (an electric and a heat meter, import and export) has a value of
/// its own.
fn meter_key(t: u8, rate: u8, scale: u8) -> u32 {
    (u32::from(t) << 16) | (u32::from(scale) << 8) | u32::from(rate)
}

/// The meter type, scale and rate type of a meter value's property key.
pub fn meter_of(key: u32) -> (u8, u8, u8) {
    (
        ((key >> 16) & 0xFF) as u8,
        ((key >> 8) & 0xFF) as u8,
        (key & 0xFF) as u8,
    )
}

/// A Meter Report (its parameters, after the command) of a Meter command class of `version`, as
/// the value it sets: its property key, its value at the report's precision and its metadata.
/// `None` when the report is shorter than its own size says. A rate type the report leaves
/// unspecified (0) is kept as import (1).
pub fn meter_report(p: &[u8], version: u8) -> Option<(u32, Value, Metadata)> {
    let (b0, pss) = (*p.first()?, *p.get(1)?);
    let t = b0 & 0x1F;
    let rate = (b0 >> 5) & 0x03;
    let precision = pss >> 5;
    let size = (pss & 0x07) as usize;
    let mut scale = (pss >> 3) & 0x03;
    if version >= 3 {
        scale |= (b0 & 0x80) >> 5;
    }
    let raw = p.get(2..2 + size).and_then(parse_signed)?;
    let value = raw as f64 / 10f64.powi(i32::from(precision));
    let mut tail = 2 + size;
    if p.len() >= tail + 2 {
        let delta = u16::from_be_bytes([p[tail], p[tail + 1]]);
        tail += 2;
        if delta > 0 {
            tail += size;
        }
    }
    if scale == 7
        && let Some(s2) = p.get(tail)
    {
        scale = 7u8.saturating_add(*s2);
    }
    let rate = if rate == 0 { 1 } else { rate };
    Some((
        meter_key(t, rate, scale),
        json!(round(value, precision)),
        meter_meta(t, scale, rate),
    ))
}

fn meter_meta(t: u8, scale: u8, rate: u8) -> Metadata {
    let mut m = Metadata::read_only_number()
        .label(meter_label(t, scale, rate))
        .cc_specific(json!({ "meterType": t, "rateType": rate, "scale": scale }));
    if let Some(u) = registry::meter_scale(t, scale).and_then(|s| s.unit) {
        m = m.unit(u);
    }
    m
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match (rx.cc, cmd) {
        // Binary Sensor Report: value, [type].
        (id::BINARY_SENSOR, 0x03) => {
            let Some(v) = p.first() else { return };
            let t = p.get(1).copied().filter(|t| *t != 0).unwrap_or(0xFF);
            rx.update(
                rx.vid(Prop::name(registry::binary_sensor_name(t))),
                json!(*v != 0),
                Some(binary_meta(t)),
            );
        }
        // Binary Sensor Supported Sensor Report.
        (id::BINARY_SENSOR, 0x04) => {
            let types: Vec<u16> = parse_node_mask(p, 0).into_iter().filter(|t| *t != 0).collect();
            rx.store_internal("supportedSensorTypes", json!(types));
        }
        // Multilevel Sensor Report: type, pss, value.
        (id::MULTILEVEL_SENSOR, 0x05) => {
            let Some(t) = p.first().copied() else { return };
            let Some((v, _)) = p.get(1..).and_then(Scaled::parse) else {
                return;
            };
            rx.update(
                rx.vid(Prop::owned(registry::sensor_name(t))),
                json!(round(v.value, v.precision)),
                Some(multilevel_meta(t, v.scale)),
            );
        }
        // Supported Sensor Report.
        (id::MULTILEVEL_SENSOR, 0x02) => {
            let types: Vec<u16> = parse_node_mask(p, 1);
            rx.store_internal("supportedSensorTypes", json!(types));
        }
        // Supported Scale Report: type, scale bitmask (low 4 bits).
        (id::MULTILEVEL_SENSOR, 0x06) => {}
        // Meter Report.
        (id::METER, 0x02) => {
            if let Some((key, value, meta)) = meter_report(p, rx.version()) {
                rx.update(rx.vid_key("value", key), value, Some(meta));
            }
        }
        // Meter Supported Report.
        (id::METER, 0x04) => {
            if p.len() < 2 {
                return;
            }
            let reset = p[0] & 0x80 != 0;
            let t = p[0] & 0x1F;
            let rate_bits = (p[0] >> 5) & 0x03;
            let mut scales: Vec<u16> =
                parse_node_mask(&[p[1] & if rx.version() >= 4 { 0x7F } else { 0xFF }], 0);
            if rx.version() >= 4
                && p[1] & 0x80 != 0
                && let Some(n) = p.get(2)
            {
                let more = parse_node_mask(p.get(3..3 + *n as usize).unwrap_or(&[]), 8);
                scales.extend(more);
            }
            rx.store_internal("type", json!(t));
            rx.store_internal("supportsReset", json!(reset));
            rx.store_internal("supportedScales", json!(scales));
            let rates: Vec<u8> = match rate_bits {
                1 => vec![1],
                2 => vec![2],
                3 => vec![1, 2],
                _ => vec![1],
            };
            rx.store_internal("supportedRateTypes", json!(rates));
        }
        _ => {}
    }
}

/// Rounds away float noise to the report's precision.
fn round(v: f64, precision: u8) -> f64 {
    let f = 10f64.powi(i32::from(precision));
    (v * f).round() / f
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::BINARY_SENSOR => {
            if c.version() >= 2
                && let Ok(p) = c.get(vec![0x30, 0x01], 0x04).await
            {
                let types: Vec<u8> = parse_node_mask(&p, 0)
                    .into_iter()
                    .filter(|t| *t != 0)
                    .map(|t| t as u8)
                    .collect();
                for t in &types {
                    c.define(
                        c.vid(Prop::name(registry::binary_sensor_name(*t))),
                        binary_meta(*t),
                    );
                }
            }
            refresh(c).await
        }
        id::MULTILEVEL_SENSOR => {
            if c.version() >= 5
                && let Ok(p) = c.get(vec![0x31, 0x01], 0x02).await
            {
                let types: Vec<u8> = parse_node_mask(&p, 1).into_iter().map(|t| t as u8).collect();
                for t in types {
                    let target = t;
                    if let Ok(s) = c
                        .get_where(vec![0x31, 0x03, t], 0x06, move |p| p.first() == Some(&target))
                        .await
                    {
                        let scales = parse_node_mask(&[s.get(1).copied().unwrap_or(0) & 0x0F], 0);
                        c.store_internal("supportedScales", json!({ "type": t, "scales": scales }));
                        let first = scales.first().copied().unwrap_or(0) as u8;
                        c.define(
                            c.vid(Prop::owned(registry::sensor_name(t))),
                            multilevel_meta(t, first),
                        );
                    }
                }
            }
            refresh(c).await
        }
        id::METER => {
            if c.version() >= 2
                && let Ok(p) = c.get(vec![0x32, 0x03], 0x04).await
                && p.first().is_some_and(|b| b & 0x80 != 0)
            {
                c.define(
                    c.vid("reset"),
                    Metadata::write_only_boolean()
                        .label("Reset accumulated values")
                        .states([(1, "Reset")]),
                );
            }
            refresh(c).await
        }
        _ => Ok(()),
    }
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::BINARY_SENSOR => {
            let types: Vec<u8> = c
                .internal("supportedSensorTypes")
                .and_then(|v| {
                    v.as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
                })
                .unwrap_or_default();
            if types.is_empty() || c.version() < 2 {
                c.get(vec![0x30, 0x02], 0x03).await?;
            } else {
                for t in types {
                    let target = t;
                    let _ = c
                        .get_where(vec![0x30, 0x02, t], 0x03, move |p| {
                            p.get(1).is_none_or(|x| *x == target)
                        })
                        .await;
                }
            }
            Ok(())
        }
        id::MULTILEVEL_SENSOR => {
            let types: Vec<u8> = c
                .internal("supportedSensorTypes")
                .and_then(|v| {
                    v.as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
                })
                .unwrap_or_default();
            if types.is_empty() || c.version() < 5 {
                c.get(vec![0x31, 0x04], 0x05).await?;
            } else {
                for t in types {
                    let target = t;
                    let _ = c
                        .get_where(vec![0x31, 0x04, t, 0x00], 0x05, move |p| {
                            p.first() == Some(&target)
                        })
                        .await;
                }
            }
            Ok(())
        }
        id::METER => {
            let v = c.version();
            if v == 1 {
                c.get(vec![0x32, 0x01], 0x02).await?;
                return Ok(());
            }
            let scales: Vec<u8> = c
                .internal("supportedScales")
                .and_then(|v| {
                    v.as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
                })
                .unwrap_or_else(|| vec![0]);
            let rates: Vec<u8> = c
                .internal("supportedRateTypes")
                .and_then(|v| {
                    v.as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
                })
                .unwrap_or_else(|| vec![1]);
            for scale in scales {
                for rate in &rates {
                    let (s1, s2) = if scale >= 7 { (7u8, scale - 7) } else { (scale, 0) };
                    let mut cmd = vec![0x32, 0x01, ((s1 & 0x07) << 3)];
                    if v >= 4 {
                        cmd[2] |= (rate & 0x03) << 6;
                        cmd.push(s2);
                    }
                    let _ = c.get(cmd, 0x02).await;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub async fn set(
    c: &Ctx<'_>,
    vid: &ValueId,
    value: &Value,
    _opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    match (c.cc, vid.property.as_str()) {
        (id::METER, Some("reset")) => {
            if as_bool(value) != Some(true) {
                return Err(DriverError::InvalidArgument("true resets".into()));
            }
            let sent = c.set(vec![0x32, 0x05]).await?;
            super::verify_later(c.d, c.node, c.ep, c.cc, std::time::Duration::from_secs(1));
            Ok(SetOutcome::from_sent(&sent))
        }
        _ => Err(DriverError::InvalidArgument(format!(
            "{} cannot be set",
            vid.short()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_labels_and_keys_follow_zwave_js_ui() {
        assert_eq!(meter_label(1, 0, 1), "Electric Consumption [kWh]");
        assert_eq!(meter_label(1, 2, 0), "Electric [W]");
        assert_eq!(meter_key(1, 1, 2), 0x01_02_01);
    }

    /// Meter Reports as the Meter command class lays them out (version 4 and later): the first
    /// byte holds the scale's bit 2, the rate type (bits 6-5) and the meter type (bits 4-0);
    /// the second the precision (bits 7-5), the scale's bits 1-0 (bits 4-3) and the size of the
    /// value (bits 2-0); then the value, the delta time and, after a delta time other than 0,
    /// the previous value; a scale of 7 has its second scale byte last.
    #[test]
    fn meter_reports_key_every_meter_by_type_scale_and_rate() {
        let report = |p: &[u8]| meter_report(p, 4).unwrap();
        // Electric, import, kWh, 2 decimals, 4 bytes, no delta time: 123.45 kWh.
        let (k, v, m) = report(&[0x21, 0x44, 0x00, 0x00, 0x30, 0x39]);
        assert_eq!((meter_of(k), v), ((1, 0, 1), json!(123.45)));
        assert_eq!(m.unit.as_deref(), Some("kWh"));
        assert_eq!(m.label.as_deref(), Some("Electric Consumption [kWh]"));
        let electric = k;
        // Electric, export, kWh, with a delta time of 60 s and the previous value: 12.34 kWh.
        let (k, v, m) = report(&[
            0x41, 0x44, 0x00, 0x00, 0x04, 0xd2, 0x00, 0x3c, 0x00, 0x00, 0x04, 0xb0,
        ]);
        assert_eq!((meter_of(k), v), ((1, 0, 2), json!(12.34)));
        assert_eq!(m.label.as_deref(), Some("Electric Production [kWh]"));
        // Electric, rate type unspecified, W, 1 decimal, 2 bytes: 123.4 W, kept as import.
        let (k, v, m) = report(&[0x01, 0x32, 0x04, 0xd2]);
        assert_eq!((meter_of(k), v), ((1, 2, 1), json!(123.4)));
        assert_eq!(m.unit.as_deref(), Some("W"));
        // Electric, export, W, negative values as they come: −5 W.
        let (k, v, _) = report(&[0x41, 0x11, 0xfb]);
        assert_eq!((meter_of(k), v), ((1, 2, 2), json!(-5.0)));
        // Gas, m³, 3 decimals: 1,234.567 m³.
        let (k, v, m) = report(&[0x22, 0x64, 0x00, 0x12, 0xd6, 0x87]);
        assert_eq!((meter_of(k), v), ((2, 0, 1), json!(1234.567)));
        assert_eq!(m.unit.as_deref(), Some("m³"));
        // Water, US gallons (scale 2), 1 decimal: 1,234.5 gal.
        let (k, v, m) = report(&[0x23, 0x34, 0x00, 0x00, 0x30, 0x39]);
        assert_eq!((meter_of(k), v), ((3, 2, 1), json!(1234.5)));
        assert_eq!(m.unit.as_deref(), Some("gal"));
        // Heating, kWh: 1,234.56 kWh, on a key of its own beside the electric meter's.
        let (k, v, m) = report(&[0x24, 0x44, 0x00, 0x01, 0xe2, 0x40]);
        assert_eq!((meter_of(k), v), ((4, 0, 1), json!(1234.56)));
        assert_eq!(m.label.as_deref(), Some("Heating Consumption [kWh]"));
        assert_ne!(k, electric);
        // Cooling, kWh.
        let (k, _, m) = report(&[0x25, 0x44, 0x00, 0x00, 0x30, 0x39]);
        assert_eq!(meter_of(k), (5, 0, 1));
        assert_eq!(m.label.as_deref(), Some("Cooling Consumption [kWh]"));
        // Electric kVarh: scale 7 with a second scale of 1.
        let (k, v, m) = report(&[0xa1, 0x19, 0x05, 0x00, 0x00, 0x01]);
        assert_eq!((meter_of(k), v), ((1, 8, 1), json!(5.0)));
        assert_eq!(m.unit.as_deref(), Some("kVarh"));
        // Before version 3, bit 7 of the first byte is no scale bit.
        let (k, _, _) = meter_report(&[0xa1, 0x09, 0x05], 2).unwrap();
        assert_eq!(meter_of(k), (1, 1, 1));
        // A report shorter than its size is no value.
        assert!(meter_report(&[0x21, 0x44, 0x00], 4).is_none());
        assert!(meter_report(&[0x21], 4).is_none());
    }
}
