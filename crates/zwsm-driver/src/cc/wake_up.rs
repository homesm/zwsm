//! Wake Up and Battery.

use std::time::Duration;

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Metadata, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_i64};
use crate::driver::{Driver, DriverError};
use crate::node::NodeStatus;
use crate::tx::SendOptions;

/// The wake-up interval zwsm sets when a node reports none or less than this (seconds).
const DEFAULT_INTERVAL: u32 = 3600 * 12;
/// How long a node stays awake after the last command, so that the application can react.
const SEND_TO_SLEEP_AFTER: Duration = Duration::from_millis(1000);

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    let node = rx.meta.node;
    match (rx.cc, cmd) {
        // Wake Up Notification.
        (id::WAKE_UP, 0x07) => {
            let d = rx.d.clone();
            rx.d.spawn(async move { d.on_wake_up(node).await });
        }
        // Wake Up Interval Report: interval (3 bytes), controller node.
        (id::WAKE_UP, 0x06) => {
            if p.len() < 4 {
                return;
            }
            let interval = (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]);
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                n.cache.wake_up_interval = Some(interval);
            }
            rx.update(
                ValueId::new(id::WAKE_UP, 0, "wakeUpInterval"),
                json!(interval),
                Some(interval_meta(None)),
            );
            rx.update(
                ValueId::new(id::WAKE_UP, 0, "controllerNodeId"),
                json!(p[3]),
                Some(Metadata::read_only_number().label("Node ID of the controller")),
            );
        }
        // Wake Up Interval Capabilities Report: min, max, default, step (3 bytes each).
        (id::WAKE_UP, 0x0A) => {
            if p.len() < 12 {
                return;
            }
            let r = |i: usize| (u32::from(p[i]) << 16) | (u32::from(p[i + 1]) << 8) | u32::from(p[i + 2]);
            let caps = (r(0), r(3), r(6), r(9));
            rx.store_internal("capabilities", json!([caps.0, caps.1, caps.2, caps.3]));
            rx.d.define_value(
                node,
                ValueId::new(id::WAKE_UP, 0, "wakeUpInterval"),
                interval_meta(Some(caps)),
            );
            if p.len() >= 13 {
                rx.store_internal("wakeUpOnDemandSupported", json!(p[12] & 0x01 != 0));
            }
        }
        // Battery Report: level (0xFF low), v2 status bytes.
        (id::BATTERY, 0x03) => {
            let Some(level) = p.first() else { return };
            let (lvl, low) = if *level == 0xFF {
                (0u8, true)
            } else {
                (*level.min(&100), false)
            };
            rx.update(
                rx.vid("level"),
                json!(lvl),
                Some(
                    Metadata::read_only_uint8()
                        .range(0.0, 100.0)
                        .unit("%")
                        .label("Battery level"),
                ),
            );
            rx.update(
                rx.vid("isLow"),
                json!(low),
                Some(Metadata::read_only_boolean().label("Low battery level")),
            );
            if p.len() >= 3 {
                let a = p[1];
                let b = p[2];
                let ro = |l: &'static str| Some(Metadata::read_only_boolean().label(l));
                rx.update(
                    rx.vid("chargingStatus"),
                    json!(a >> 6),
                    Some(Metadata::read_only_uint8().label("Charging status").states([
                        (0, "Discharging"),
                        (1, "Charging"),
                        (2, "Maintaining"),
                    ])),
                );
                rx.update(rx.vid("rechargeable"), json!(a & 0x20 != 0), ro("Rechargeable"));
                rx.update(rx.vid("backup"), json!(a & 0x10 != 0), ro("Used as backup"));
                rx.update(rx.vid("overheating"), json!(a & 0x08 != 0), ro("Overheating"));
                rx.update(rx.vid("lowFluid"), json!(a & 0x04 != 0), ro("Fluid is low"));
                rx.update(
                    rx.vid("rechargeOrReplace"),
                    json!(a & 0x03),
                    Some(Metadata::read_only_uint8().label("Recharge or replace").states([
                        (0, "No"),
                        (1, "Soon"),
                        (2, "Now"),
                    ])),
                );
                rx.update(
                    rx.vid("disconnected"),
                    json!(b & 0x01 != 0),
                    ro("Battery is disconnected"),
                );
                if rx.version() >= 3 {
                    rx.update(
                        rx.vid("lowTemperatureStatus"),
                        json!(b & 0x02 != 0),
                        ro("Battery temperature is low"),
                    );
                }
            }
        }
        // Battery Health Report: maximum capacity, scale/precision/size, temperature.
        (id::BATTERY, 0x05) => {
            if let Some(cap) = p.first().filter(|c| **c != 0xFF) {
                rx.update(
                    rx.vid("maximumCapacity"),
                    json!(cap),
                    Some(
                        Metadata::read_only_uint8()
                            .range(0.0, 100.0)
                            .unit("%")
                            .label("Maximum capacity"),
                    ),
                );
            }
            if let Some((t, _)) = p.get(1..).and_then(zwsm_proto::value::Scaled::parse)
                && t.size > 0
            {
                rx.update(
                    rx.vid("temperature"),
                    json!(t.value),
                    Some(Metadata::read_only_number().unit("°C").label("Temperature")),
                );
            }
        }
        _ => {}
    }
}

fn interval_meta(caps: Option<(u32, u32, u32, u32)>) -> Metadata {
    let mut m = Metadata::number().label("Wake Up interval").unit("seconds");
    match caps {
        Some((min, max, def, step)) => {
            m = m.range(f64::from(min), f64::from(max)).default_value(json!(def));
            if step > 0 {
                m.steps = Some(f64::from(step));
            }
        }
        None => m = m.range(0.0, f64::from(0xFF_FFFFu32)),
    }
    m
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::WAKE_UP => {
            if c.ep != 0 {
                return Ok(());
            }
            if c.version() >= 2 {
                let _ = c.get(vec![0x84, 0x09], 0x0A).await;
            }
            let own = c.d.controller().own_node_id;
            let r = c.get(vec![0x84, 0x05], 0x06).await?;
            let [a, b, seconds, target, ..] = r[..] else {
                return Err(DriverError::Failed(
                    "the Wake Up Interval Report is too short".into(),
                ));
            };
            let interval = u32::from_be_bytes([0, a, b, seconds]);
            let target = u16::from(target);
            // Make this controller the wake-up destination; keep the node's interval unless it
            // has none.
            if target != own || interval == 0 {
                let caps = c.internal("capabilities").and_then(|v| v.as_array().cloned());
                let mut want = if interval == 0 { DEFAULT_INTERVAL } else { interval };
                if let Some(caps) = caps {
                    let at = |i: usize| caps.get(i).and_then(Value::as_u64).unwrap_or(0) as u32;
                    let (min, max) = (at(0), at(1));
                    // A smallest interval above the largest says nothing usable.
                    if max > 0 && min <= max {
                        want = want.clamp(min, max);
                    }
                }
                set_interval(c, want).await?;
            }
            Ok(())
        }
        id::BATTERY => {
            c.define(
                c.vid("level"),
                Metadata::read_only_uint8()
                    .range(0.0, 100.0)
                    .unit("%")
                    .label("Battery level"),
            );
            c.define(
                c.vid("isLow"),
                Metadata::read_only_boolean().label("Low battery level"),
            );
            refresh(c).await
        }
        _ => Ok(()),
    }
}

async fn set_interval(c: &Ctx<'_>, seconds: u32) -> Result<(), DriverError> {
    let own = c.d.controller().own_node_id;
    let cmd = vec![
        0x84,
        0x04,
        (seconds >> 16) as u8,
        (seconds >> 8) as u8,
        seconds as u8,
        own as u8,
    ];
    c.send(cmd).await?;
    let _ = c.get(vec![0x84, 0x05], 0x06).await;
    Ok(())
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::BATTERY => {
            c.get(vec![0x80, 0x02], 0x03).await?;
            if c.version() >= 2 {
                let _ = c.get(vec![0x80, 0x04], 0x05).await;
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
        (id::WAKE_UP, Some("wakeUpInterval")) => {
            let s = as_i64(value)
                .filter(|v| (0..=0xFF_FFFF).contains(v))
                .ok_or_else(|| DriverError::InvalidArgument("seconds 0–16777215".into()))?;
            set_interval(c, s as u32).await?;
            Ok(SetOutcome::Success)
        }
        _ => Err(DriverError::InvalidArgument(format!(
            "{} cannot be set",
            vid.short()
        ))),
    }
}

/// After a wake-up: the node's values the application wants, then Wake Up No More
/// Information once nothing else waits for it.
pub async fn after_wake_up(d: &Driver, node: u16) {
    let ready = d.with_node(node, |n| n.ready).unwrap_or(false);
    if ready {
        // Batteries report rarely: read the level at each wake-up.
        if d.with_node(node, |n| n.supports(0, id::BATTERY)).unwrap_or(false) {
            let _ = crate::cc::refresh(d, node, 0, id::BATTERY).await;
        }
    }
    // Give queued commands a moment, then let the node sleep.
    tokio::time::sleep(SEND_TO_SLEEP_AFTER).await;
    let lock = d.node_lock(node);
    let _g = lock.lock().await;
    let still_awake = d
        .with_node(node, |n| n.status == NodeStatus::Awake && !n.interviewing)
        .unwrap_or(false);
    if still_awake {
        let opts = SendOptions {
            no_retry: true,
            ..SendOptions::default()
        };
        let _ = d.transmit(node, 0, vec![0x84, 0x08], &opts).await;
        d.set_status(node, NodeStatus::Asleep);
    }
}
