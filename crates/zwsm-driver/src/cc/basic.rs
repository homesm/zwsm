//! Basic, Binary Switch and Multilevel Switch.

use std::time::Duration;

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Duration as ZDuration, Metadata, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_bool, as_u8, duration_byte, verify_later};
use crate::driver::DriverError;

/// The words of a Multilevel Switch's level change by its primary switch type: (down, up).
fn switch_type_words(t: u8) -> (&'static str, &'static str) {
    match t {
        0x01 => ("Off", "On"),
        0x03 => ("Close", "Open"),
        0x04 => ("CCW", "CW"),
        0x05 => ("Left", "Right"),
        0x06 => ("Reverse", "Forward"),
        0x07 => ("Pull", "Push"),
        _ => ("Down", "Up"),
    }
}

fn level_meta(writeable: bool) -> Metadata {
    if writeable {
        Metadata::level()
            .label("Target value")
            .change_options(&["transitionDuration"])
    } else {
        Metadata::read_only_level().label("Current value")
    }
}

/// A level byte as a value: 0–99, 0xFF "on" (shown as 99 for Multilevel Switch reports).
fn level_value(b: u8) -> Option<Value> {
    match b {
        0..=99 => Some(json!(b)),
        0xFF => Some(json!(99)),
        _ => None,
    }
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match (rx.cc, cmd) {
        // Basic Report / Switch Multilevel Report: current, [target, duration].
        (id::BASIC, 0x03) | (id::MULTILEVEL_SWITCH, 0x03) => {
            let Some(cur) = p.first().and_then(|b| level_value(*b)) else {
                if rx.cc == id::BASIC && p.first() == Some(&0xFE) {
                    // Unknown state.
                    rx.update(rx.vid("currentValue"), Value::Null, None);
                }
                return;
            };
            rx.update(rx.vid("currentValue"), cur, Some(level_meta(false)));
            if let Some(t) = p.get(1).and_then(|b| level_value(*b)) {
                rx.update(rx.vid("targetValue"), t, None);
            }
            if let Some(d) = p.get(2) {
                rx.update(
                    rx.vid("duration"),
                    ZDuration::from_report(*d).as_json(),
                    Some(Metadata::read_only_duration().label("Remaining duration")),
                );
            }
        }
        // A Basic Set from a node (a remote or a sensor using Basic): an event.
        (id::BASIC, 0x01) => {
            if let Some(v) = p.first() {
                rx.notify(
                    rx.vid("event"),
                    json!(v),
                    Some(Metadata::read_only_uint8().label("Event value")),
                );
            }
        }
        (id::MULTILEVEL_SWITCH, 0x01) => {
            if let Some(v) = p.first() {
                rx.notify(
                    rx.vid("event"),
                    json!(v),
                    Some(Metadata::read_only_uint8().label("Event value")),
                );
            }
        }
        // Binary Switch Report: current, [target, duration].
        (id::BINARY_SWITCH, 0x03) => {
            let Some(cur) = p.first() else { return };
            let as_bool = |b: u8| match b {
                0x00 => Some(json!(false)),
                0xFF => Some(json!(true)),
                0x01..=0x63 => Some(json!(true)),
                _ => None,
            };
            if let Some(v) = as_bool(*cur) {
                rx.update(
                    rx.vid("currentValue"),
                    v,
                    Some(Metadata::read_only_boolean().label("Current value")),
                );
            } else {
                rx.update(
                    rx.vid("currentValue"),
                    Value::Null,
                    Some(Metadata::read_only_boolean().label("Current value")),
                );
            }
            if let Some(t) = p.get(1).and_then(|b| as_bool(*b)) {
                rx.update(rx.vid("targetValue"), t, None);
            }
            if let Some(d) = p.get(2) {
                rx.update(
                    rx.vid("duration"),
                    ZDuration::from_report(*d).as_json(),
                    Some(Metadata::read_only_duration().label("Remaining duration")),
                );
            }
        }
        // Switch Multilevel Supported Report: the switch type names the level-change values.
        (id::MULTILEVEL_SWITCH, 0x07) => {
            let t = p.first().map(|b| b & 0x1F).unwrap_or(0x02);
            rx.store_internal("switchType", json!(t));
            define_level_change(rx.d, rx.meta.node, rx.meta.endpoint, t);
        }
        _ => {}
    }
}

fn define_level_change(d: &crate::driver::Driver, node: u16, ep: u8, t: u8) {
    let (down, up) = switch_type_words(t);
    for (word, label) in [(up, up), (down, down)] {
        d.define_value(
            node,
            ValueId::new(id::MULTILEVEL_SWITCH, ep, zwsm_proto::value::Prop::name(word)),
            Metadata::write_only_boolean()
                .label(format!("Perform a level change ({label})"))
                .states([(1, "Start"), (0, "Stop")])
                .change_options(&["transitionDuration"])
                .cc_specific(json!({ "switchType": t })),
        );
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::BASIC => {
            // Basic is interviewed only when nothing else covers the endpoint; its values are
            // shown when the node reports through it.
            let others = [
                id::BINARY_SWITCH,
                id::MULTILEVEL_SWITCH,
                id::BINARY_SENSOR,
                id::MULTILEVEL_SENSOR,
                id::DOOR_LOCK,
                id::NOTIFICATION,
                id::THERMOSTAT_MODE,
            ];
            if others.iter().any(|cc| c.supports(*cc)) {
                return Ok(());
            }
            c.define(
                c.vid("targetValue"),
                Metadata::uint8().range(0.0, 255.0).label("Target value"),
            );
            c.define(c.vid("currentValue"), level_meta(false));
            refresh(c).await
        }
        id::BINARY_SWITCH => {
            c.define(
                c.vid("currentValue"),
                Metadata::read_only_boolean().label("Current value"),
            );
            c.define(
                c.vid("targetValue"),
                Metadata::boolean()
                    .label("Target value")
                    .change_options(&["transitionDuration"]),
            );
            if c.version() >= 2 {
                c.define(
                    c.vid("duration"),
                    Metadata::read_only_duration().label("Remaining duration"),
                );
            }
            refresh(c).await
        }
        id::MULTILEVEL_SWITCH => {
            c.define(c.vid("currentValue"), level_meta(false));
            c.define(c.vid("targetValue"), level_meta(true));
            c.define(
                c.vid("duration"),
                Metadata::read_only_duration().label("Remaining duration"),
            );
            c.define(
                c.vid("restorePrevious"),
                Metadata::write_only_boolean()
                    .label("Restore previous value")
                    .states([(1, "Restore")]),
            );
            let t = if c.version() >= 3 {
                c.get(vec![0x26, 0x06], 0x07)
                    .await
                    .ok()
                    .and_then(|p| p.first().map(|b| b & 0x1F))
                    .unwrap_or(0x02)
            } else {
                0x02
            };
            c.store_internal("switchType", json!(t));
            define_level_change(c.d, c.node, c.ep, t);
            refresh(c).await
        }
        _ => Ok(()),
    }
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    let get = match c.cc {
        id::BASIC => vec![0x20, 0x02],
        id::BINARY_SWITCH => vec![0x25, 0x02],
        id::MULTILEVEL_SWITCH => vec![0x26, 0x02],
        _ => return Ok(()),
    };
    c.get(get, 0x03).await.map(|_| ())
}

pub async fn set(
    c: &Ctx<'_>,
    vid: &ValueId,
    value: &Value,
    opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    let prop = vid.property.as_str().unwrap_or("");
    let v2 = c.version() >= 2;
    match (c.cc, prop) {
        (id::BINARY_SWITCH, "targetValue") => {
            let on = as_bool(value).ok_or_else(|| DriverError::InvalidArgument("on or off".into()))?;
            let mut cmd = vec![0x25, 0x01, if on { 0xFF } else { 0x00 }];
            if v2 {
                cmd.push(duration_byte(opts));
            }
            let sent = c.set(cmd).await?;
            let outcome = SetOutcome::from_sent(&sent);
            c.update(c.vid("targetValue"), json!(on), None);
            after_set(c, &outcome, json!(on), opts);
            Ok(outcome)
        }
        (id::MULTILEVEL_SWITCH, "targetValue") | (id::BASIC, "targetValue") => {
            let level =
                as_u8(value).ok_or_else(|| DriverError::InvalidArgument("a level 0–99 or 255".into()))?;
            if level > 99 && level != 255 {
                return Err(DriverError::InvalidArgument("a level 0–99 or 255".into()));
            }
            let mut cmd = vec![c.cc as u8, 0x01, level];
            if v2 && c.cc == id::MULTILEVEL_SWITCH {
                cmd.push(duration_byte(opts));
            }
            let sent = c.set(cmd).await?;
            let outcome = SetOutcome::from_sent(&sent);
            c.update(c.vid("targetValue"), json!(level), None);
            if level != 255 {
                after_set(c, &outcome, json!(level), opts);
            } else {
                verify_later(c.d, c.node, c.ep, c.cc, Duration::from_secs(2));
            }
            Ok(outcome)
        }
        (id::MULTILEVEL_SWITCH | id::BASIC, "restorePrevious") => {
            let sent = c.set(vec![c.cc as u8, 0x01, 0xFF]).await?;
            verify_later(c.d, c.node, c.ep, c.cc, Duration::from_secs(2));
            Ok(SetOutcome::from_sent(&sent))
        }
        (id::MULTILEVEL_SWITCH, word) => {
            // A level change: true starts it, false stops it.
            let t = c.internal("switchType").and_then(|v| v.as_u64()).unwrap_or(2) as u8;
            let (down, up) = switch_type_words(t);
            if word != up && word != down {
                return Err(DriverError::InvalidArgument(format!("unknown property {word}")));
            }
            let start = as_bool(value)
                .ok_or_else(|| DriverError::InvalidArgument("true starts, false stops".into()))?;
            let sent = if start {
                let up_down = if word == up { 0x00 } else { 0x40 };
                let mut cmd = vec![0x26, 0x04, up_down | 0x20, 0x00];
                if v2 {
                    cmd.push(duration_byte(opts));
                }
                c.set(cmd).await?
            } else {
                let s = c.set(vec![0x26, 0x05]).await?;
                verify_later(c.d, c.node, c.ep, c.cc, Duration::from_millis(500));
                s
            };
            Ok(SetOutcome::from_sent(&sent))
        }
        _ => Err(DriverError::InvalidArgument(format!(
            "{} cannot be set",
            vid.short()
        ))),
    }
}

/// After a write: a confirmed one becomes the current value; otherwise the state is read back
/// once the transition is over.
fn after_set(c: &Ctx<'_>, outcome: &SetOutcome, value: Value, opts: &SetOptions) {
    match outcome {
        SetOutcome::Success => c.update(c.vid("currentValue"), value, None),
        SetOutcome::Working { duration_s } => {
            verify_later(
                c.d,
                c.node,
                c.ep,
                c.cc,
                Duration::from_secs(u64::from(*duration_s) + 1),
            );
        }
        SetOutcome::Sent => {
            let t = opts.transition.map(|d| d.seconds()).unwrap_or(0);
            verify_later(
                c.d,
                c.node,
                c.ep,
                c.cc,
                Duration::from_millis(1000 + u64::from(t) * 1000),
            );
        }
        _ => {}
    }
}
