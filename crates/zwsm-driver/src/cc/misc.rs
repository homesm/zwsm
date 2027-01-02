//! The smaller command classes: Indicator, Protection, Sound Switch, Barrier Operator,
//! Window Covering, Basic Window Covering, Clock, Time, Time Parameters, Hail, Device Reset
//! Locally, Language, Energy Production, Entry Control, Application Status, Powerlevel.

use std::time::Duration;

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::registry;
use zwsm_proto::serialapi::parse_node_mask;
use zwsm_proto::value::{Duration as ZDuration, Metadata, Prop, Scaled, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_bool, as_i64, as_u8, duration_byte, verify_later};
use crate::driver::{DriverError, now_ms};
use crate::node::NodeStatus;

const WC_PARAMS: [&str; 24] = [
    "Outbound Left (no position)",
    "Outbound Left",
    "Outbound Right (no position)",
    "Outbound Right",
    "Inbound Left (no position)",
    "Inbound Left",
    "Inbound Right (no position)",
    "Inbound Right",
    "Inbound Left/Right (no position)",
    "Inbound Left/Right",
    "Vertical Slats Angle (no position)",
    "Vertical Slats Angle",
    "Outbound Bottom (no position)",
    "Outbound Bottom",
    "Outbound Top (no position)",
    "Outbound Top",
    "Inbound Bottom (no position)",
    "Inbound Bottom",
    "Inbound Top (no position)",
    "Inbound Top",
    "Inbound Top/Bottom (no position)",
    "Inbound Top/Bottom",
    "Horizontal Slats Angle (no position)",
    "Horizontal Slats Angle",
];

fn wc_name(p: u8) -> &'static str {
    WC_PARAMS.get(p as usize).copied().unwrap_or("Unknown")
}

fn local_time() -> (u16, u8, u8, u8, u8, u8, u8) {
    // UTC calendar from the system clock (no time zone library: Z-Wave nodes take UTC in Time
    // Parameters, and Clock is set to UTC as well).
    let secs = now_ms() / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = ((rem / 3600) as u8, ((rem % 3600) / 60) as u8, (rem % 60) as u8);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = if m <= 2 { y + 1 } else { y } as u16;
    // 1970-01-01 was a Thursday; Z-Wave weekdays are 1 = Monday … 7 = Sunday.
    let weekday = ((days + 3).rem_euclid(7) + 1) as u8;
    (y, m, d, hour, minute, second, weekday)
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    let node = rx.meta.node;
    match (rx.cc, cmd) {
        // Indicator Report: v1 value, [count, (indicator, property, value)…].
        (id::INDICATOR, 0x03) => {
            let Some(v1) = p.first() else { return };
            let count = p.get(1).copied().unwrap_or(0) as usize;
            if count == 0 {
                rx.update(
                    rx.vid("value"),
                    json!(v1),
                    Some(Metadata::uint8().label("Indicator value")),
                );
                return;
            }
            for i in 0..count {
                let Some(t) = p.get(2 + i * 3..5 + i * 3) else {
                    break;
                };
                let (ind, prop, val) = (t[0], t[1], t[2]);
                let def = registry::indicator_property(prop);
                if def.is_some_and(|d| !d.expose) && rx.version() >= 2 {
                    continue;
                }
                let name = registry::indicator_name(ind).unwrap_or("Unknown");
                let plabel = def.map(|d| d.label).unwrap_or("Unknown");
                let boolean = def.and_then(|d| d.value_type) == Some("boolean");
                let value = if boolean { json!(val != 0) } else { json!(val) };
                let meta = if boolean {
                    Metadata::boolean()
                } else {
                    Metadata::uint8()
                }
                .label(format!("{name} - {plabel}"))
                .cc_specific(json!({ "indicatorId": ind, "propertyId": prop }));
                rx.update(rx.vid_key(u32::from(ind), u32::from(prop)), value, Some(meta));
            }
        }
        // Indicator Supported Report: indicator, next, length, property bitmask.
        (id::INDICATOR, 0x05) => {
            if p.len() < 3 {
                return;
            }
            let props: Vec<u16> = parse_node_mask(p.get(3..3 + (p[2] & 0x1F) as usize).unwrap_or(&[]), 0);
            let mut all = rx
                .internal("supportedIndicators")
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            all.insert(p[0].to_string(), json!(props));
            rx.store_internal("supportedIndicators", Value::Object(all));
        }
        // Protection Report: local, [rf].
        (id::PROTECTION, 0x03) => {
            if let Some(l) = p.first() {
                rx.update(
                    rx.vid("local"),
                    json!(l & 0x0F),
                    Some(Metadata::number().label("Local protection state").states([
                        (0, "Unprotected"),
                        (1, "ProtectedBySequence"),
                        (2, "NoOperationPossible"),
                    ])),
                );
            }
            if let Some(r) = p.get(1) {
                rx.update(
                    rx.vid("rf"),
                    json!(r & 0x0F),
                    Some(Metadata::number().label("RF protection state").states([
                        (0, "Unprotected"),
                        (1, "NoControl"),
                        (2, "NoResponse"),
                    ])),
                );
            }
        }
        // Sound Switch: tones count, tone info, configuration, tone play.
        (id::SOUND_SWITCH, 0x02) => rx.store_internal("toneCount", json!(p.first().copied().unwrap_or(0))),
        (id::SOUND_SWITCH, 0x04) => {
            if p.len() < 4 {
                return;
            }
            let name = String::from_utf8_lossy(p.get(4..4 + p[3] as usize).unwrap_or(&[])).to_string();
            let mut tones = rx
                .internal("tones")
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            tones.insert(
                p[0].to_string(),
                json!({ "name": name, "duration": u16::from_be_bytes([p[1], p[2]]) }),
            );
            rx.store_internal("tones", Value::Object(tones));
        }
        (id::SOUND_SWITCH, 0x07) => {
            if p.len() >= 2 {
                rx.update(
                    rx.vid("defaultVolume"),
                    json!(p[0]),
                    Some(
                        Metadata::number()
                            .range(0.0, 100.0)
                            .unit("%")
                            .label("Default volume"),
                    ),
                );
                rx.update(
                    rx.vid("defaultToneId"),
                    json!(p[1]),
                    Some(Metadata::number().range(1.0, 254.0).label("Default tone ID")),
                );
            }
        }
        (id::SOUND_SWITCH, 0x0A) => {
            if let Some(t) = p.first() {
                rx.update(rx.vid("toneId"), json!(t), None);
            }
            if let Some(v) = p.get(1) {
                rx.update(rx.vid("volume"), json!(v), None);
            }
        }
        // Barrier Operator Report: state.
        (id::BARRIER_OPERATOR, 0x03) => {
            let Some(s) = p.first() else { return };
            let states = [
                (0, "Closed"),
                (252, "Closing"),
                (253, "Stopped"),
                (254, "Opening"),
                (255, "Open"),
            ];
            rx.update(
                rx.vid("currentState"),
                json!(s),
                Some(
                    Metadata::read_only_uint8()
                        .label("Current Barrier State")
                        .states(states),
                ),
            );
            if (1..=99).contains(s) {
                rx.update(
                    rx.vid("position"),
                    json!(s),
                    Some(
                        Metadata::read_only_uint8()
                            .range(0.0, 100.0)
                            .unit("%")
                            .label("Barrier Position"),
                    ),
                );
            }
        }
        (id::BARRIER_OPERATOR, 0x05) => {
            rx.store_internal("supportedSubsystemTypes", json!(parse_node_mask(p, 1)))
        }
        (id::BARRIER_OPERATOR, 0x08) => {
            if p.len() >= 2 {
                let name = if p[0] == 1 {
                    "Audible Notification"
                } else {
                    "Visual Notification"
                };
                rx.update(
                    rx.vid_key("signalingState", u32::from(p[0])),
                    json!(p[1]),
                    Some(
                        Metadata::uint8()
                            .label(format!("Signaling State ({name})"))
                            .states([(0, "Off"), (255, "On")]),
                    ),
                );
            }
        }
        // Window Covering: supported parameters, report.
        (id::WINDOW_COVERING, 0x02) => {
            let n = p.first().map(|b| (b & 0x0F) as usize).unwrap_or(0);
            let params: Vec<u16> = parse_node_mask(p.get(1..1 + n).unwrap_or(&[]), 0);
            rx.store_internal("supportedParameters", json!(params));
            for prm in params {
                define_wc(rx.d, node, rx.meta.endpoint, prm as u8);
            }
        }
        (id::WINDOW_COVERING, 0x04) => {
            if p.len() < 4 {
                return;
            }
            let k = u32::from(p[0]);
            rx.update(rx.vid_key("currentValue", k), json!(p[1]), None);
            rx.update(rx.vid_key("targetValue", k), json!(p[2]), None);
            rx.update(
                rx.vid_key("duration", k),
                ZDuration::from_report(p[3]).as_json(),
                Some(Metadata::read_only_duration().label(format!("Remaining duration - {}", wc_name(p[0])))),
            );
        }
        // Clock Report: weekday and hour, minute (kept as an event; zwsm sets clocks).
        (id::CLOCK, 0x06) => {}
        // Time requests from the node: answer with this machine's time.
        (id::TIME, 0x01) => {
            let (_, _, _, h, m, s, _) = local_time();
            rx.d.spawn_encapsulated_reply(
                node,
                rx.meta.endpoint,
                vec![0x8A, 0x02, h & 0x1F, m, s],
                rx.meta.security,
            );
        }
        (id::TIME, 0x03) => {
            let (y, mo, d, ..) = local_time();
            let yb = y.to_be_bytes();
            rx.d.spawn_encapsulated_reply(
                node,
                rx.meta.endpoint,
                vec![0x8A, 0x04, yb[0], yb[1], mo, d],
                rx.meta.security,
            );
        }
        (id::TIME, 0x06) => {
            // Time Offset: UTC, no daylight saving.
            rx.d.spawn_encapsulated_reply(
                node,
                rx.meta.endpoint,
                vec![0x8A, 0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                rx.meta.security,
            );
        }
        (id::TIME_PARAMETERS, 0x03) => {
            if p.len() >= 7 {
                let s = format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                    u16::from_be_bytes([p[0], p[1]]),
                    p[2],
                    p[3],
                    p[4],
                    p[5],
                    p[6]
                );
                rx.update(
                    rx.vid("dateAndTime"),
                    json!(s),
                    Some(Metadata::any().label("Date and Time")),
                );
            }
        }
        // Hail: the node asks to be read.
        (id::HAIL, 0x01) => {
            crate::interview::read_after_hail(rx.d, node);
        }
        // Device Reset Locally Notification: the node left the network by a reset.
        (id::DEVICE_RESET_LOCALLY, 0x01) => {
            rx.d.set_status(node, NodeStatus::Dead);
            rx.event(json!({ "event": "reset locally" }));
        }
        (id::LANGUAGE, 0x03) => {
            if p.len() >= 3 {
                rx.update(
                    rx.vid("language"),
                    json!(String::from_utf8_lossy(&p[..3])),
                    Some(Metadata::read_only_string().label("Language code")),
                );
                if p.len() >= 5 {
                    rx.update(
                        rx.vid("country"),
                        json!(String::from_utf8_lossy(&p[3..5])),
                        Some(Metadata::read_only_string().label("Country code")),
                    );
                }
            }
        }
        // Energy Production Report: parameter, pss value.
        (id::ENERGY_PRODUCTION, 0x03) => {
            if p.len() < 2 {
                return;
            }
            let Some((v, _)) = Scaled::parse(&p[1..]) else {
                return;
            };
            let (label, unit) = match p[0] {
                0 => ("Power", "W"),
                1 => ("Production Total", "Wh"),
                2 => ("Production Today", "Wh"),
                3 => ("Total Time", if v.scale == 1 { "h" } else { "s" }),
                _ => ("Unknown", ""),
            };
            rx.update(
                rx.vid_key("value", u32::from(p[0])),
                json!(v.value),
                Some(
                    Metadata::read_only_number()
                        .label(label)
                        .unit(unit)
                        .cc_specific(json!({ "parameter": p[0], "scale": v.scale })),
                ),
            );
        }
        // Entry Control Notification: sequence, data type, event type, data.
        (id::ENTRY_CONTROL, 0x01) => {
            if p.len() < 4 {
                return;
            }
            let data = p.get(4..4 + p[3] as usize).unwrap_or(&[]);
            let text = if p[1] == 2 {
                String::from_utf8_lossy(data).to_string()
            } else {
                crate::link::hex(data)
            };
            rx.event(
                json!({ "sequenceNumber": p[0], "dataType": p[1], "eventType": p[2], "eventData": text }),
            );
        }
        (id::ENTRY_CONTROL, 0x08) => {
            if p.len() >= 2 {
                rx.update(
                    rx.vid("keyCacheSize"),
                    json!(p[0]),
                    Some(Metadata::uint8().range(1.0, 32.0).label("Key cache size")),
                );
                rx.update(
                    rx.vid("keyCacheTimeout"),
                    json!(p[1]),
                    Some(
                        Metadata::uint8()
                            .range(1.0, 10.0)
                            .unit("seconds")
                            .label("Key cache timeout"),
                    ),
                );
            }
        }
        // Application Status: Busy (status, wait time) or Rejected.
        (id::APPLICATION_STATUS, 0x01) | (id::APPLICATION_STATUS, 0x02) => {
            rx.event(json!({ "applicationStatus": if cmd == 0x01 { "busy" } else { "rejected" }, "status": p.first(), "waitTime": p.get(1) }));
        }
        // Powerlevel Test Node Report: node, status, acknowledged frames.
        (id::POWERLEVEL, 0x06) if p.len() >= 4 => {
            rx.event(
                json!({ "testNode": p[0], "status": p[1], "acknowledged": u16::from_be_bytes([p[2], p[3]]) }),
            );
        }
        _ => {}
    }
}

fn define_wc(d: &crate::driver::Driver, node: u16, ep: u8, prm: u8) {
    let k = u32::from(prm);
    let name = wc_name(prm);
    let positional = prm % 2 == 1;
    let v = |p: &'static str| ValueId::with_key(id::WINDOW_COVERING, ep, p, k);
    if positional {
        d.define_value(
            node,
            v("currentValue"),
            Metadata::read_only_level()
                .label(format!("Current value - {name}"))
                .cc_specific(json!({ "parameter": prm })),
        );
        d.define_value(
            node,
            v("targetValue"),
            Metadata::level()
                .label(format!("Target value - {name}"))
                .change_options(&["transitionDuration"])
                .cc_specific(json!({ "parameter": prm })),
        );
    }
    let (down, up) = if (10..=11).contains(&prm) || (22..=23).contains(&prm) {
        ("Close (Left)", "Close (Right)")
    } else {
        ("Close", "Open")
    };
    d.define_value(
        node,
        v("levelChangeUp"),
        Metadata::write_only_boolean()
            .label(format!("{up} - {name}"))
            .states([(1, "Start"), (0, "Stop")])
            .change_options(&["transitionDuration"])
            .cc_specific(json!({ "parameter": prm })),
    );
    d.define_value(
        node,
        v("levelChangeDown"),
        Metadata::write_only_boolean()
            .label(format!("{down} - {name}"))
            .states([(1, "Start"), (0, "Stop")])
            .change_options(&["transitionDuration"])
            .cc_specific(json!({ "parameter": prm })),
    );
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::INDICATOR => {
            if c.version() >= 2 {
                let mut ind = 0u8;
                for _ in 0..32 {
                    let target = ind;
                    let Ok(p) = c
                        .get_where(vec![0x87, 0x04, ind], 0x05, move |p| {
                            target == 0 || p.first() == Some(&target)
                        })
                        .await
                    else {
                        break;
                    };
                    let next = p.get(1).copied().unwrap_or(0);
                    if next == 0 {
                        break;
                    }
                    ind = next;
                }
            }
            if c.version() >= 3 {
                c.define(
                    c.vid("identify"),
                    Metadata::write_only_boolean()
                        .label("Identify")
                        .states([(1, "Identify")]),
                );
            }
            refresh(c).await
        }
        id::PROTECTION => {
            if c.version() >= 2 {
                let _ = c.get(vec![0x75, 0x04], 0x05).await;
            }
            refresh(c).await
        }
        id::SOUND_SWITCH => {
            let n = c.get(vec![0x79, 0x01], 0x02).await?.first().copied().unwrap_or(0);
            for t in 1..=n.min(254) {
                let target = t;
                let _ = c
                    .get_where(vec![0x79, 0x03, t], 0x04, move |p| p.first() == Some(&target))
                    .await;
            }
            let tones = c
                .internal("tones")
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let mut states: Vec<(i64, String)> = vec![(0, "off".into())];
            for (k, v) in &tones {
                if let Ok(id) = k.parse::<i64>() {
                    states.push((
                        id,
                        format!("{} ({} sec)", v["name"].as_str().unwrap_or(""), v["duration"]),
                    ));
                }
            }
            states.push((255, "default".into()));
            c.define(
                c.vid("toneId"),
                Metadata::uint8()
                    .label("Play Tone")
                    .states(states)
                    .change_options(&["volume"]),
            );
            c.define(
                c.vid("volume"),
                Metadata::uint8()
                    .range(0.0, 100.0)
                    .unit("%")
                    .label("Volume")
                    .states([(0, "default")]),
            );
            let _ = c.get(vec![0x79, 0x06], 0x07).await;
            Ok(())
        }
        id::BARRIER_OPERATOR => {
            c.define(
                c.vid("targetState"),
                Metadata::uint8()
                    .label("Target Barrier State")
                    .states([(0, "Closed"), (255, "Open")]),
            );
            if let Ok(p) = c.get(vec![0x66, 0x04], 0x05).await {
                for sub in parse_node_mask(&p, 1) {
                    let s = sub as u8;
                    let _ = c
                        .get_where(vec![0x66, 0x07, s], 0x08, move |p| p.first() == Some(&s))
                        .await;
                }
            }
            refresh(c).await
        }
        id::WINDOW_COVERING => {
            c.get(vec![0x6A, 0x01], 0x02).await?;
            refresh(c).await
        }
        id::BASIC_WINDOW_COVERING => {
            c.define(
                c.vid("levelChangeUp"),
                Metadata::write_only_boolean()
                    .label("Open")
                    .states([(1, "Start"), (0, "Stop")]),
            );
            c.define(
                c.vid("levelChangeDown"),
                Metadata::write_only_boolean()
                    .label("Close")
                    .states([(1, "Start"), (0, "Stop")]),
            );
            Ok(())
        }
        id::CLOCK => {
            let (_, _, _, h, m, _, wd) = local_time();
            c.send(vec![0x81, 0x04, (wd << 5) | (h & 0x1F), m])
                .await
                .map(|_| ())
        }
        id::TIME_PARAMETERS => {
            let (y, mo, d, h, m, s, _) = local_time();
            let yb = y.to_be_bytes();
            c.send(vec![0x8B, 0x01, yb[0], yb[1], mo, d, h, m, s]).await?;
            let _ = c.get(vec![0x8B, 0x02], 0x03).await;
            Ok(())
        }
        id::LANGUAGE => c.get(vec![0x89, 0x02], 0x03).await.map(|_| ()),
        id::ENERGY_PRODUCTION => refresh(c).await,
        id::ENTRY_CONTROL => {
            let _ = c.get(vec![0x6F, 0x07], 0x08).await;
            Ok(())
        }
        _ => Ok(()),
    }
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::INDICATOR => {
            if c.version() >= 2 {
                let inds: Vec<u8> = c
                    .internal("supportedIndicators")
                    .and_then(|v| {
                        v.as_object()
                            .map(|o| o.keys().filter_map(|k| k.parse().ok()).collect())
                    })
                    .unwrap_or_default();
                for i in inds.into_iter().filter(|i| *i != 0) {
                    let target = i;
                    let _ = c
                        .get_where(vec![0x87, 0x02, i], 0x03, move |p| {
                            p.get(2) == Some(&target) || p.get(1) == Some(&0)
                        })
                        .await;
                }
                Ok(())
            } else {
                c.get(vec![0x87, 0x02], 0x03).await.map(|_| ())
            }
        }
        id::PROTECTION => c.get(vec![0x75, 0x02], 0x03).await.map(|_| ()),
        id::SOUND_SWITCH => c.get(vec![0x79, 0x09], 0x0A).await.map(|_| ()),
        id::BARRIER_OPERATOR => c.get(vec![0x66, 0x02], 0x03).await.map(|_| ()),
        id::WINDOW_COVERING => {
            let params: Vec<u8> = c
                .internal("supportedParameters")
                .and_then(|v| {
                    v.as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
                })
                .unwrap_or_default();
            for prm in params.into_iter().filter(|p| p % 2 == 1) {
                let target = prm;
                let _ = c
                    .get_where(vec![0x6A, 0x03, prm], 0x04, move |p| p.first() == Some(&target))
                    .await;
            }
            Ok(())
        }
        id::ENERGY_PRODUCTION => {
            for prm in 0u8..=3 {
                let target = prm;
                let _ = c
                    .get_where(vec![0x90, 0x02, prm], 0x03, move |p| p.first() == Some(&target))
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
    opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    let prop = vid.property.as_str();
    let key = vid.property_key.as_ref().and_then(Prop::as_num);
    let sent = match (c.cc, prop, key) {
        (id::INDICATOR, Some("value"), None) => {
            c.set(vec![
                0x87,
                0x01,
                as_u8(value).ok_or_else(|| DriverError::InvalidArgument("0–255".into()))?,
            ])
            .await?
        }
        (id::INDICATOR, Some("identify"), None) => {
            // Identify (0x50): on/off period 0.8 s, 3 cycles, on time 0.6 s.
            c.send(vec![
                0x87, 0x01, 0x00, 0x03, 0x50, 0x03, 0x08, 0x50, 0x04, 0x03, 0x50, 0x05, 0x06,
            ])
            .await?
        }
        (id::INDICATOR, None, Some(prop_id)) => {
            let ind = vid
                .property
                .as_num()
                .ok_or_else(|| DriverError::InvalidArgument("an indicator".into()))?
                as u8;
            let v = if let Some(b) = value.as_bool() {
                if b { 0xFF } else { 0x00 }
            } else {
                as_u8(value).ok_or_else(|| DriverError::InvalidArgument("0–255".into()))?
            };
            c.set(vec![0x87, 0x01, 0x00, 0x01, ind, prop_id as u8, v]).await?
        }
        (id::INDICATOR, _, Some(prop_id)) => {
            let ind = vid.property.as_num().unwrap_or(0) as u8;
            let v = as_u8(value).ok_or_else(|| DriverError::InvalidArgument("0–255".into()))?;
            c.set(vec![0x87, 0x01, 0x00, 0x01, ind, prop_id as u8, v]).await?
        }
        (id::PROTECTION, Some(p @ ("local" | "rf")), None) => {
            let v = as_u8(value)
                .filter(|v| *v <= 2)
                .ok_or_else(|| DriverError::InvalidArgument("0–2".into()))?;
            let local = if p == "local" {
                v
            } else {
                c.value(&c.vid("local")).and_then(|x| as_u8(&x)).unwrap_or(0)
            };
            let mut cmd = vec![0x75, 0x01, local];
            if c.version() >= 2 {
                let rf = if p == "rf" {
                    v
                } else {
                    c.value(&c.vid("rf")).and_then(|x| as_u8(&x)).unwrap_or(0)
                };
                cmd.push(rf);
            }
            c.set(cmd).await?
        }
        (id::SOUND_SWITCH, Some("toneId"), None) => {
            let t = as_u8(value).ok_or_else(|| DriverError::InvalidArgument("a tone".into()))?;
            let mut cmd = vec![0x79, 0x08, t];
            if c.version() >= 2 {
                cmd.push(opts.volume.unwrap_or(0));
            }
            c.set(cmd).await?
        }
        (id::SOUND_SWITCH, Some(p @ ("defaultVolume" | "defaultToneId")), None) => {
            let v = as_u8(value).ok_or_else(|| DriverError::InvalidArgument("a number".into()))?;
            let vol = if p == "defaultVolume" { v } else { 0xFF };
            let tone = if p == "defaultToneId" { v } else { 0x00 };
            c.set(vec![0x79, 0x05, vol, tone]).await?
        }
        (id::SOUND_SWITCH, Some("volume"), None) => {
            let v = as_u8(value)
                .filter(|v| *v <= 100)
                .ok_or_else(|| DriverError::InvalidArgument("0–100".into()))?;
            c.update(vid.clone(), json!(v), None);
            return Ok(SetOutcome::Success);
        }
        (id::BARRIER_OPERATOR, Some("targetState"), None) => {
            let v = as_u8(value)
                .filter(|v| *v == 0 || *v == 255)
                .ok_or_else(|| DriverError::InvalidArgument("0 or 255".into()))?;
            c.set(vec![0x66, 0x01, v]).await?
        }
        (id::BARRIER_OPERATOR, Some("signalingState"), Some(sub)) => {
            let v = as_u8(value)
                .filter(|v| *v == 0 || *v == 255)
                .ok_or_else(|| DriverError::InvalidArgument("0 or 255".into()))?;
            c.set(vec![0x66, 0x06, sub as u8, v]).await?
        }
        (id::WINDOW_COVERING, Some("targetValue"), Some(prm)) => {
            let v = as_u8(value)
                .filter(|v| *v <= 99)
                .ok_or_else(|| DriverError::InvalidArgument("0–99".into()))?;
            c.set(vec![0x6A, 0x05, 0x01, prm as u8, v, duration_byte(opts)])
                .await?
        }
        (id::WINDOW_COVERING, Some(dir @ ("levelChangeUp" | "levelChangeDown")), Some(prm)) => {
            let start = as_bool(value)
                .ok_or_else(|| DriverError::InvalidArgument("true starts, false stops".into()))?;
            if start {
                let up_down = if dir == "levelChangeUp" { 0x00 } else { 0x40 };
                c.set(vec![0x6A, 0x06, up_down, prm as u8, duration_byte(opts)])
                    .await?
            } else {
                c.set(vec![0x6A, 0x07, prm as u8]).await?
            }
        }
        (id::BASIC_WINDOW_COVERING, Some(dir @ ("levelChangeUp" | "levelChangeDown")), None) => {
            let start = as_bool(value)
                .ok_or_else(|| DriverError::InvalidArgument("true starts, false stops".into()))?;
            if start {
                c.set(vec![0x50, 0x01, if dir == "levelChangeUp" { 0x40 } else { 0x00 }])
                    .await?
            } else {
                c.set(vec![0x50, 0x02]).await?
            }
        }
        (id::ENTRY_CONTROL, Some(p @ ("keyCacheSize" | "keyCacheTimeout")), None) => {
            let v = as_i64(value).ok_or_else(|| DriverError::InvalidArgument("a number".into()))? as u8;
            let size = if p == "keyCacheSize" {
                v
            } else {
                c.value(&c.vid("keyCacheSize"))
                    .and_then(|x| as_u8(&x))
                    .unwrap_or(8)
            };
            let timeout = if p == "keyCacheTimeout" {
                v
            } else {
                c.value(&c.vid("keyCacheTimeout"))
                    .and_then(|x| as_u8(&x))
                    .unwrap_or(5)
            };
            c.set(vec![0x6F, 0x06, size, timeout]).await?
        }
        _ => {
            return Err(DriverError::InvalidArgument(format!(
                "{} cannot be set",
                vid.short()
            )));
        }
    };
    let outcome = SetOutcome::from_sent(&sent);
    verify_later(c.d, c.node, c.ep, c.cc, Duration::from_secs(1));
    Ok(outcome)
}
