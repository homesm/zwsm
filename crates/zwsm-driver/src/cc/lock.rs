//! Door Lock and Lock.

use std::time::Duration;

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Duration as ZDuration, Metadata, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_bool, as_i64, as_u8, verify_later};
use crate::driver::DriverError;

const MODES: [(i64, &str); 8] = [
    (0x00, "Unsecured"),
    (0x01, "UnsecuredWithTimeout"),
    (0x10, "InsideUnsecured"),
    (0x11, "InsideUnsecuredWithTimeout"),
    (0x20, "OutsideUnsecured"),
    (0x21, "OutsideUnsecuredWithTimeout"),
    (0xFE, "Unknown"),
    (0xFF, "Secured"),
];

fn handles(nibble: u8) -> Value {
    json!([nibble & 1 != 0, nibble & 2 != 0, nibble & 4 != 0, nibble & 8 != 0])
}

fn handles_byte(v: &Value) -> Option<u8> {
    let a = v.as_array()?;
    Some(a.iter().take(4).enumerate().fold(0u8, |acc, (i, b)| {
        acc | if b.as_bool().unwrap_or(false) { 1 << i } else { 0 }
    }))
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match (rx.cc, cmd) {
        // Door Lock Operation Report.
        (id::DOOR_LOCK, 0x03) => {
            if p.len() < 5 {
                return;
            }
            rx.update(
                rx.vid("currentMode"),
                json!(p[0]),
                Some(
                    Metadata::read_only_uint8()
                        .label("Current lock mode")
                        .states(MODES),
                ),
            );
            rx.update(
                rx.vid("outsideHandlesCanOpenDoor"),
                handles(p[1] >> 4),
                Some(
                    Metadata::read_only_any()
                        .label("Which outside handles can open the door (actual status)"),
                ),
            );
            rx.update(
                rx.vid("insideHandlesCanOpenDoor"),
                handles(p[1] & 0x0F),
                Some(
                    Metadata::read_only_any().label("Which inside handles can open the door (actual status)"),
                ),
            );
            let cond = p[2];
            let latch_supported = rx
                .internal("latchSupported")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let bolt_supported = rx
                .internal("boltSupported")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let door_supported = rx
                .internal("doorSupported")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if door_supported {
                rx.update(
                    rx.vid("doorStatus"),
                    json!(if cond & 0x01 != 0 { "closed" } else { "open" }),
                    Some(Metadata::read_only_any().label("Current status of the door")),
                );
            }
            if bolt_supported {
                rx.update(
                    rx.vid("boltStatus"),
                    json!(if cond & 0x02 != 0 { "unlocked" } else { "locked" }),
                    Some(Metadata::read_only_any().label("Current status of the bolt")),
                );
            }
            if latch_supported {
                rx.update(
                    rx.vid("latchStatus"),
                    json!(if cond & 0x04 != 0 { "closed" } else { "open" }),
                    Some(Metadata::read_only_any().label("Current status of the latch")),
                );
            }
            if p[3] != 0xFE && p[4] != 0xFE {
                let secs = u32::from(p[3]) * 60 + u32::from(p[4]);
                rx.update(
                    rx.vid("lockTimeout"),
                    json!(secs),
                    Some(Metadata::read_only_uint16().label("Seconds until lock mode times out")),
                );
            }
            if p.len() >= 7 {
                rx.update(rx.vid("targetMode"), json!(p[5]), None);
                rx.update(
                    rx.vid("duration"),
                    ZDuration::from_report(p[6]).as_json(),
                    Some(Metadata::read_only_duration().label("Remaining duration until target lock mode")),
                );
            }
        }
        // Door Lock Configuration Report.
        (id::DOOR_LOCK, 0x06) => {
            if p.len() < 4 {
                return;
            }
            rx.update(
                rx.vid("operationType"),
                json!(p[0]),
                Some(
                    Metadata::uint8()
                        .label("Lock operation type")
                        .states([(1, "Constant"), (2, "Timed")]),
                ),
            );
            rx.update(
                rx.vid("outsideHandlesCanOpenDoorConfiguration"),
                handles(p[1] >> 4),
                Some(Metadata::any().label("Which outside handles can open the door (configuration)")),
            );
            rx.update(
                rx.vid("insideHandlesCanOpenDoorConfiguration"),
                handles(p[1] & 0x0F),
                Some(Metadata::any().label("Which inside handles can open the door (configuration)")),
            );
            if p[0] == 2 && p[2] != 0xFE {
                let secs = u32::from(p[2]) * 60 + u32::from(p[3]);
                rx.update(
                    rx.vid("lockTimeoutConfiguration"),
                    json!(secs),
                    Some(
                        Metadata::number()
                            .range(0.0, 65535.0)
                            .label("Duration of timed mode in seconds"),
                    ),
                );
            }
            if p.len() >= 9 && rx.version() >= 4 {
                rx.update(
                    rx.vid("autoRelockTime"),
                    json!(u16::from_be_bytes([p[4], p[5]])),
                    Some(
                        Metadata::number()
                            .range(0.0, 65535.0)
                            .label("Duration in seconds until lock returns to secure state"),
                    ),
                );
                rx.update(
                    rx.vid("holdAndReleaseTime"),
                    json!(u16::from_be_bytes([p[6], p[7]])),
                    Some(
                        Metadata::number()
                            .range(0.0, 65535.0)
                            .label("Duration in seconds the latch stays retracted"),
                    ),
                );
                rx.update(
                    rx.vid("twistAssist"),
                    json!(p[8] & 0x01 != 0),
                    Some(Metadata::boolean().label("Twist Assist enabled")),
                );
                rx.update(
                    rx.vid("blockToBlock"),
                    json!(p[8] & 0x02 != 0),
                    Some(Metadata::boolean().label("Block-to-block functionality enabled")),
                );
            }
        }
        // Door Lock Capabilities Report: (simplified) which statuses the lock reports.
        (id::DOOR_LOCK, 0x08) => {
            // Operation types bitmask length, bitmask, modes length, modes, handles, door
            // components (bit 0 latch, bit 1 bolt, bit 2 door), flags.
            let Some(ot_len) = p.first().map(|b| (b & 0x1F) as usize) else {
                return;
            };
            let Some(m_len) = p.get(1 + ot_len).map(|b| *b as usize) else {
                return;
            };
            let comp_at = 1 + ot_len + 1 + m_len + 1;
            if let Some(comp) = p.get(comp_at) {
                rx.store_internal("latchSupported", json!(comp & 0x01 != 0));
                rx.store_internal("boltSupported", json!(comp & 0x02 != 0));
                rx.store_internal("doorSupported", json!(comp & 0x04 != 0));
            }
            if let Some(flags) = p.get(comp_at + 1) {
                rx.store_internal("autoRelockSupported", json!(flags & 0x08 != 0));
                rx.store_internal("holdAndReleaseSupported", json!(flags & 0x04 != 0));
                rx.store_internal("twistAssistSupported", json!(flags & 0x02 != 0));
                rx.store_internal("blockToBlockSupported", json!(flags & 0x01 != 0));
            }
        }
        // Lock Report.
        (id::LOCK, 0x03) => {
            if let Some(s) = p.first() {
                rx.update(
                    rx.vid("locked"),
                    json!(*s != 0),
                    Some(
                        Metadata::boolean()
                            .label("Locked")
                            .description("Whether the lock is locked"),
                    ),
                );
            }
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    if c.cc == id::DOOR_LOCK {
        c.define(
            c.vid("targetMode"),
            Metadata::uint8().label("Target lock mode").states(MODES),
        );
        c.define(
            c.vid("currentMode"),
            Metadata::read_only_uint8()
                .label("Current lock mode")
                .states(MODES),
        );
        if c.version() >= 4 {
            let _ = c.get(vec![0x62, 0x07], 0x08).await;
        }
        let _ = c.get(vec![0x62, 0x05], 0x06).await;
    }
    refresh(c).await
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::DOOR_LOCK => c.get(vec![0x62, 0x02], 0x03).await.map(|_| ()),
        id::LOCK => c.get(vec![0x76, 0x02], 0x03).await.map(|_| ()),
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
    match (c.cc, prop) {
        (id::DOOR_LOCK, "targetMode") => {
            let mode = as_u8(value)
                .filter(|m| MODES.iter().any(|(k, _)| *k == i64::from(*m) && *m != 0xFE))
                .ok_or_else(|| DriverError::InvalidArgument("a lock mode".into()))?;
            let sent = c.set(vec![0x62, 0x01, mode]).await?;
            c.update(vid.clone(), json!(mode), None);
            // Locks take a few seconds to move the bolt.
            verify_later(c.d, c.node, c.ep, c.cc, Duration::from_secs(3));
            Ok(SetOutcome::from_sent(&sent))
        }
        (id::DOOR_LOCK, p)
            if p.ends_with("Configuration")
                || matches!(
                    p,
                    "operationType"
                        | "autoRelockTime"
                        | "holdAndReleaseTime"
                        | "twistAssist"
                        | "blockToBlock"
                ) =>
        {
            let get = |k: &str| c.value(&c.vid(zwsm_proto::value::Prop::owned(k.to_string())));
            let pick = |k: &str| if k == p { Some(value.clone()) } else { get(k) };
            let op = pick("operationType").and_then(|v| as_u8(&v)).unwrap_or(1);
            let outside = pick("outsideHandlesCanOpenDoorConfiguration")
                .and_then(|v| handles_byte(&v))
                .unwrap_or(0x0F);
            let inside = pick("insideHandlesCanOpenDoorConfiguration")
                .and_then(|v| handles_byte(&v))
                .unwrap_or(0x0F);
            let timeout = pick("lockTimeoutConfiguration")
                .and_then(|v| as_i64(&v))
                .unwrap_or(0)
                .clamp(0, 0xFFFF) as u32;
            let (min, sec) = if op == 2 {
                ((timeout / 60).min(253) as u8, (timeout % 60) as u8)
            } else {
                (0xFE, 0xFE)
            };
            let mut cmd = vec![0x62, 0x04, op, (outside << 4) | inside, min, sec];
            if c.version() >= 4 {
                let relock = pick("autoRelockTime")
                    .and_then(|v| as_i64(&v))
                    .unwrap_or(0)
                    .clamp(0, 0xFFFF) as u16;
                let hold = pick("holdAndReleaseTime")
                    .and_then(|v| as_i64(&v))
                    .unwrap_or(0)
                    .clamp(0, 0xFFFF) as u16;
                let ta = pick("twistAssist").and_then(|v| as_bool(&v)).unwrap_or(false);
                let btb = pick("blockToBlock").and_then(|v| as_bool(&v)).unwrap_or(false);
                cmd.extend(relock.to_be_bytes());
                cmd.extend(hold.to_be_bytes());
                cmd.push(u8::from(ta) | (u8::from(btb) << 1));
            }
            let sent = c.set(cmd).await?;
            let _ = c.get(vec![0x62, 0x05], 0x06).await;
            Ok(SetOutcome::from_sent(&sent))
        }
        (id::LOCK, "locked") => {
            let on = as_bool(value).ok_or_else(|| DriverError::InvalidArgument("true or false".into()))?;
            let sent = c.set(vec![0x76, 0x01, u8::from(on)]).await?;
            verify_later(c.d, c.node, c.ep, c.cc, Duration::from_secs(2));
            Ok(SetOutcome::from_sent(&sent))
        }
        _ => Err(DriverError::InvalidArgument(format!(
            "{} cannot be set",
            vid.short()
        ))),
    }
}
