//! Thermostat Mode, Setpoint, Operating State, Fan Mode, Fan State, and the Humidity Control
//! command classes.

use std::time::Duration;

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::serialapi::parse_node_mask;
use zwsm_proto::value::{Metadata, Scaled, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_bool, as_u8, verify_later};
use crate::driver::DriverError;

const MODES: [(i64, &str); 16] = [
    (0, "Off"),
    (1, "Heat"),
    (2, "Cool"),
    (3, "Auto"),
    (4, "Auxiliary"),
    (5, "Resume (on)"),
    (6, "Fan"),
    (7, "Furnace"),
    (8, "Dry"),
    (9, "Moist"),
    (10, "Auto changeover"),
    (11, "Energy heat"),
    (12, "Energy cool"),
    (13, "Away"),
    (15, "Full power"),
    (31, "Manufacturer specific"),
];

const OPERATING_STATES: [(i64, &str); 12] = [
    (0, "Idle"),
    (1, "Heating"),
    (2, "Cooling"),
    (3, "Fan Only"),
    (4, "Pending Heat"),
    (5, "Pending Cool"),
    (6, "Vent/Economizer"),
    (7, "Aux Heating"),
    (8, "2nd Stage Heating"),
    (9, "2nd Stage Cooling"),
    (10, "2nd Stage Aux Heat"),
    (11, "3rd Stage Aux Heat"),
];

const FAN_MODES: [(i64, &str); 12] = [
    (0, "Auto low"),
    (1, "Low"),
    (2, "Auto high"),
    (3, "High"),
    (4, "Auto medium"),
    (5, "Medium"),
    (6, "Circulation"),
    (7, "Humidity circulation"),
    (8, "Left and right"),
    (9, "Up and down"),
    (10, "Quiet"),
    (11, "External circulation"),
];

const FAN_STATES: [(i64, &str); 9] = [
    (0, "Idle / off"),
    (1, "Running / running low"),
    (2, "Running high"),
    (3, "Running medium"),
    (4, "Circulation mode"),
    (5, "Humidity circulation mode"),
    (6, "Right - left circulation mode"),
    (7, "Up - down circulation mode"),
    (8, "Quiet circulation mode"),
];

/// Setpoint types by the bit of the Supported Report (interpretation A).
const SETPOINT_BITS: [u8; 12] = [
    0x00, 0x01, 0x02, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
];

fn setpoint_name(t: u8) -> &'static str {
    match t {
        0x01 => "Heating",
        0x02 => "Cooling",
        0x07 => "Furnace",
        0x08 => "Dry Air",
        0x09 => "Moist Air",
        0x0A => "Auto Changeover",
        0x0B => "Energy Save Heating",
        0x0C => "Energy Save Cooling",
        0x0D => "Away Heating",
        0x0E => "Away Cooling",
        0x0F => "Full Power",
        _ => "N/A",
    }
}

fn humidity_setpoint_name(t: u8) -> &'static str {
    match t {
        1 => "Humidifier",
        2 => "De-humidifier",
        3 => "Auto",
        _ => "N/A",
    }
}

fn filtered<const N: usize>(all: &[(i64, &'static str); N], supported: &[u16]) -> Vec<(i64, &'static str)> {
    all.iter()
        .filter(|(k, _)| supported.is_empty() || supported.contains(&(*k as u16)))
        .copied()
        .collect()
}

fn supported(rx_or_c: Option<Value>) -> Vec<u16> {
    rx_or_c
        .and_then(|v| {
            v.as_array()
                .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u16).collect())
        })
        .unwrap_or_default()
}

fn setpoint_meta(t: u8, scale: u8, humidity: bool, range: Option<(f64, f64)>) -> Metadata {
    let (label, unit) = if humidity {
        (
            format!("Setpoint ({})", humidity_setpoint_name(t)),
            if scale == 1 { "g/m³" } else { "%" },
        )
    } else {
        (
            format!("Setpoint ({})", setpoint_name(t)),
            if scale == 1 { "°F" } else { "°C" },
        )
    };
    let mut m = Metadata::number()
        .label(label)
        .unit(unit)
        .cc_specific(json!({ "setpointType": t }));
    if let Some((lo, hi)) = range {
        m = m.range(lo, hi);
    }
    m
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    let humidity = rx.cc == id::HUMIDITY_CONTROL_SETPOINT;
    match (rx.cc, cmd) {
        // Mode Report: mode (5 bits), manufacturer data.
        (id::THERMOSTAT_MODE, 0x03) => {
            let Some(b) = p.first() else { return };
            let modes = supported(rx.internal("supportedModes"));
            rx.update(
                rx.vid("mode"),
                json!(b & 0x1F),
                Some(
                    Metadata::uint8()
                        .label("Thermostat mode")
                        .states(filtered(&MODES, &modes)),
                ),
            );
            let len = (b >> 5) as usize;
            if len > 0
                && let Some(data) = p.get(1..1 + len)
            {
                rx.update(
                    rx.vid("manufacturerData"),
                    json!(crate::link::hex(data)),
                    Some(Metadata::buffer().label("Manufacturer data")),
                );
            }
        }
        (id::THERMOSTAT_MODE, 0x05) => {
            let modes: Vec<u16> = parse_node_mask(p, 0);
            rx.store_internal("supportedModes", json!(modes));
            rx.d.define_value(
                rx.meta.node,
                rx.vid("mode"),
                Metadata::uint8()
                    .label("Thermostat mode")
                    .states(filtered(&MODES, &modes)),
            );
        }
        // Setpoint Report: type, pss, value (thermostat and humidity alike).
        (id::THERMOSTAT_SETPOINT, 0x03) | (id::HUMIDITY_CONTROL_SETPOINT, 0x03) => {
            if p.len() < 2 {
                return;
            }
            let t = p[0] & 0x0F;
            let Some((v, _)) = Scaled::parse(&p[1..]) else {
                return;
            };
            let key = u32::from(t);
            let range = rx.internal("ranges").and_then(|r| {
                r.get(t.to_string())
                    .and_then(|x| Some((x.get(0)?.as_f64()?, x.get(1)?.as_f64()?)))
            });
            rx.update(
                rx.vid_key("setpoint", key),
                json!(v.value),
                Some(setpoint_meta(t, v.scale, humidity, range)),
            );
            let scales = rx
                .internal("setpointScale")
                .and_then(|s| s.as_object().cloned())
                .unwrap_or_default();
            let mut scales = scales;
            scales.insert(t.to_string(), json!(v.scale));
            rx.store_internal("setpointScale", Value::Object(scales));
        }
        (id::THERMOSTAT_SETPOINT, 0x05) | (id::HUMIDITY_CONTROL_SETPOINT, 0x05) => {
            let types: Vec<u16> = if humidity {
                parse_node_mask(p, 0).into_iter().filter(|t| *t != 0).collect()
            } else {
                parse_node_mask(p, 0)
                    .into_iter()
                    .filter_map(|b| SETPOINT_BITS.get(b as usize).copied())
                    .filter(|t| *t != 0)
                    .map(u16::from)
                    .collect()
            };
            rx.store_internal("supportedSetpointTypes", json!(types));
        }
        // Capabilities Report: type, min (pss value), max (pss value).
        (id::THERMOSTAT_SETPOINT, 0x0A) | (id::HUMIDITY_CONTROL_SETPOINT, 0x09) => {
            if p.len() < 2 {
                return;
            }
            let t = p[0] & 0x0F;
            let Some((min, used)) = Scaled::parse(&p[1..]) else {
                return;
            };
            let Some((max, _)) = Scaled::parse(&p[1 + used..]) else {
                return;
            };
            let mut ranges = rx
                .internal("ranges")
                .and_then(|r| r.as_object().cloned())
                .unwrap_or_default();
            ranges.insert(t.to_string(), json!([min.value, max.value]));
            rx.store_internal("ranges", Value::Object(ranges));
            rx.d.define_value(
                rx.meta.node,
                rx.vid_key("setpoint", u32::from(t)),
                setpoint_meta(t, min.scale, humidity, Some((min.value, max.value))),
            );
        }
        (id::THERMOSTAT_OPERATING_STATE, 0x03) => {
            if let Some(s) = p.first() {
                rx.update(
                    rx.vid("state"),
                    json!(s),
                    Some(
                        Metadata::read_only_uint8()
                            .label("Operating state")
                            .states(OPERATING_STATES),
                    ),
                );
            }
        }
        (id::THERMOSTAT_FAN_MODE, 0x03) => {
            let Some(b) = p.first() else { return };
            let modes = supported(rx.internal("supportedModes"));
            rx.update(
                rx.vid("mode"),
                json!(b & 0x0F),
                Some(
                    Metadata::uint8()
                        .label("Thermostat fan mode")
                        .states(filtered(&FAN_MODES, &modes)),
                ),
            );
            if rx.version() >= 3 {
                rx.update(
                    rx.vid("off"),
                    json!(b & 0x80 != 0),
                    Some(Metadata::boolean().label("Thermostat fan turned off")),
                );
            }
        }
        (id::THERMOSTAT_FAN_MODE, 0x05) => {
            let modes: Vec<u16> = parse_node_mask(p, 0);
            rx.store_internal("supportedModes", json!(modes));
            rx.d.define_value(
                rx.meta.node,
                rx.vid("mode"),
                Metadata::uint8()
                    .label("Thermostat fan mode")
                    .states(filtered(&FAN_MODES, &modes)),
            );
        }
        (id::THERMOSTAT_FAN_STATE, 0x03) => {
            if let Some(s) = p.first() {
                rx.update(
                    rx.vid("state"),
                    json!(s & 0x0F),
                    Some(
                        Metadata::read_only_uint8()
                            .label("Thermostat fan state")
                            .states(FAN_STATES),
                    ),
                );
            }
        }
        (id::HUMIDITY_CONTROL_MODE, 0x03) => {
            if let Some(m) = p.first() {
                rx.update(
                    rx.vid("mode"),
                    json!(m & 0x0F),
                    Some(Metadata::uint8().label("Humidity control mode").states([
                        (0, "Off"),
                        (1, "Humidify"),
                        (2, "De-humidify"),
                        (3, "Auto"),
                    ])),
                );
            }
        }
        (id::HUMIDITY_CONTROL_MODE, 0x05) => {
            rx.store_internal("supportedModes", json!(parse_node_mask(p, 0)));
        }
        (id::HUMIDITY_CONTROL_OPERATING_STATE, 0x02) => {
            if let Some(s) = p.first() {
                rx.update(
                    rx.vid("state"),
                    json!(s & 0x0F),
                    Some(
                        Metadata::read_only_uint8()
                            .label("Humidity control operating state")
                            .states([(0, "Idle"), (1, "Humidifying"), (2, "De-humidifying")]),
                    ),
                );
            }
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::THERMOSTAT_MODE => {
            let _ = c.get(vec![0x40, 0x04], 0x05).await;
        }
        id::THERMOSTAT_FAN_MODE => {
            let _ = c.get(vec![0x44, 0x04], 0x05).await;
        }
        id::HUMIDITY_CONTROL_MODE => {
            let _ = c.get(vec![0x6D, 0x04], 0x05).await;
        }
        id::THERMOSTAT_SETPOINT | id::HUMIDITY_CONTROL_SETPOINT => {
            let ccb = c.cc as u8;
            let _ = c.get(vec![ccb, 0x04], 0x05).await;
            let types = supported(c.internal("supportedSetpointTypes"));
            let (caps_get, caps_report) = if c.cc == id::THERMOSTAT_SETPOINT {
                (0x09u8, 0x0Au8)
            } else {
                (0x08, 0x09)
            };
            let caps_v = if c.cc == id::THERMOSTAT_SETPOINT { 3 } else { 1 };
            if c.version() >= caps_v {
                for t in &types {
                    let target = *t as u8;
                    let _ = c
                        .get_where(vec![ccb, caps_get, target], caps_report, move |p| {
                            p.first().map(|b| b & 0x0F) == Some(target)
                        })
                        .await;
                }
            }
        }
        _ => {}
    }
    refresh(c).await
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::THERMOSTAT_MODE => c.get(vec![0x40, 0x02], 0x03).await.map(|_| ()),
        id::THERMOSTAT_OPERATING_STATE => c.get(vec![0x42, 0x02], 0x03).await.map(|_| ()),
        id::THERMOSTAT_FAN_MODE => c.get(vec![0x44, 0x02], 0x03).await.map(|_| ()),
        id::THERMOSTAT_FAN_STATE => c.get(vec![0x45, 0x02], 0x03).await.map(|_| ()),
        id::HUMIDITY_CONTROL_MODE => c.get(vec![0x6D, 0x02], 0x03).await.map(|_| ()),
        id::HUMIDITY_CONTROL_OPERATING_STATE => c.get(vec![0x6E, 0x01], 0x02).await.map(|_| ()),
        id::THERMOSTAT_SETPOINT | id::HUMIDITY_CONTROL_SETPOINT => {
            let ccb = c.cc as u8;
            for t in supported(c.internal("supportedSetpointTypes")) {
                let target = t as u8;
                let _ = c
                    .get_where(vec![ccb, 0x02, target], 0x03, move |p| {
                        p.first().map(|b| b & 0x0F) == Some(target)
                    })
                    .await;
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
    let prop = vid.property.as_str().unwrap_or("");
    let sent = match (c.cc, prop) {
        (id::THERMOSTAT_MODE, "mode") => {
            let m = as_u8(value)
                .filter(|m| *m <= 31)
                .ok_or_else(|| DriverError::InvalidArgument("a mode".into()))?;
            let modes = supported(c.internal("supportedModes"));
            if !modes.is_empty() && !modes.contains(&u16::from(m)) {
                return Err(DriverError::InvalidArgument(format!("mode {m} is not supported")));
            }
            c.set(vec![0x40, 0x01, m]).await?
        }
        (id::THERMOSTAT_SETPOINT | id::HUMIDITY_CONTROL_SETPOINT, "setpoint") => {
            let t = vid
                .property_key
                .as_ref()
                .and_then(|k| k.as_num())
                .ok_or_else(|| DriverError::InvalidArgument("a setpoint type".into()))?
                as u8;
            let v = value
                .as_f64()
                .ok_or_else(|| DriverError::InvalidArgument("a number".into()))?;
            let scale = c
                .internal("setpointScale")
                .and_then(|s| s.get(t.to_string()).and_then(|x| x.as_u64()))
                .unwrap_or(0) as u8;
            let mut cmd = vec![c.cc as u8, 0x01, t];
            cmd.extend(Scaled::encode(v, scale, Scaled::precision_of(v).max(1)));
            c.set(cmd).await?
        }
        (id::THERMOSTAT_FAN_MODE, "mode") => {
            let m = as_u8(value)
                .filter(|m| *m <= 15)
                .ok_or_else(|| DriverError::InvalidArgument("a fan mode".into()))?;
            let off = c.value(&c.vid("off")).and_then(|v| v.as_bool()).unwrap_or(false);
            c.set(vec![0x44, 0x01, m | if off { 0x80 } else { 0 }]).await?
        }
        (id::THERMOSTAT_FAN_MODE, "off") => {
            let off = as_bool(value).ok_or_else(|| DriverError::InvalidArgument("true or false".into()))?;
            let m = c.value(&c.vid("mode")).and_then(|v| as_u8(&v)).unwrap_or(0);
            c.set(vec![0x44, 0x01, m | if off { 0x80 } else { 0 }]).await?
        }
        (id::HUMIDITY_CONTROL_MODE, "mode") => {
            let m = as_u8(value)
                .filter(|m| *m <= 3)
                .ok_or_else(|| DriverError::InvalidArgument("a mode 0–3".into()))?;
            c.set(vec![0x6D, 0x01, m]).await?
        }
        _ => {
            return Err(DriverError::InvalidArgument(format!(
                "{} cannot be set",
                vid.short()
            )));
        }
    };
    let outcome = SetOutcome::from_sent(&sent);
    if outcome == SetOutcome::Success {
        c.update(vid.clone(), value.clone(), None);
    } else {
        verify_later(c.d, c.node, c.ep, c.cc, Duration::from_secs(2));
    }
    Ok(outcome)
}
