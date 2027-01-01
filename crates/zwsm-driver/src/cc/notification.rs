//! Notification (formerly Alarm): states become values (property: the notification type,
//! key: the variable), events become events.

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::registry::{self, NotificationVariableDef};
use zwsm_proto::serialapi::parse_node_mask;
use zwsm_proto::value::{Metadata, Prop, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome};
use crate::driver::DriverError;

fn type_name(t: u8) -> String {
    registry::notification(t)
        .map(|n| n.name.to_string())
        .unwrap_or_else(|| format!("Unknown notification (0x{t:02x})"))
}

fn variable_meta(t: u8, var: &NotificationVariableDef) -> Metadata {
    let mut states: Vec<(i64, String)> = vec![(0, "idle".to_string())];
    states.extend(var.states.iter().map(|s| (i64::from(s.key), s.label.to_string())));
    Metadata::read_only_uint8()
        .label(var.name)
        .states(states)
        .cc_specific(json!({ "notificationType": t }))
}

fn vid(ep: u8, t: u8, var: &str) -> ValueId {
    ValueId::with_key(
        id::NOTIFICATION,
        ep,
        Prop::owned(type_name(t)),
        Prop::owned(var.to_string()),
    )
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match cmd {
        // Notification Report.
        0x05 => {
            if p.len() < 2 {
                return;
            }
            let (alarm_type, alarm_level) = (p[0], p[1]);
            if alarm_type != 0 || p.len() < 6 {
                rx.update(
                    rx.vid("alarmType"),
                    json!(alarm_type),
                    Some(Metadata::read_only_uint8().label("Alarm Type")),
                );
                rx.update(
                    rx.vid("alarmLevel"),
                    json!(alarm_level),
                    Some(Metadata::read_only_uint8().label("Alarm Level")),
                );
            }
            if p.len() < 6 {
                return;
            }
            let status = p[3];
            let t = p[4];
            let event = p[5];
            let plen = p.get(6).map(|b| (b & 0x1F) as usize).unwrap_or(0);
            let params = p.get(7..7 + plen).unwrap_or(&[]);
            if status == 0x00 || t == 0x00 || t == 0xFF {
                // Disabled notification or a "pending" placeholder.
                return;
            }
            on_event(rx, t, event, params);
        }
        // Notification Supported Report: v1 alarm flag and length, type bitmask.
        0x08 => {
            let Some(first) = p.first() else { return };
            let len = (first & 0x1F) as usize;
            let types: Vec<u16> = parse_node_mask(p.get(1..1 + len).unwrap_or(&[]), 0)
                .into_iter()
                .filter(|t| *t != 0)
                .collect();
            rx.store_internal("supportedNotificationTypes", json!(types));
            rx.store_internal("supportsV1Alarm", json!(first & 0x80 != 0));
        }
        // Event Supported Report: type, length, event bitmask.
        0x02 => {
            if p.len() < 2 {
                return;
            }
            let t = p[0];
            let len = (p[1] & 0x1F) as usize;
            let events: Vec<u8> = parse_node_mask(p.get(2..2 + len).unwrap_or(&[]), 0)
                .into_iter()
                .filter(|e| *e != 0)
                .map(|e| e as u8)
                .collect();
            define_variables(rx.d, rx.meta.node, rx.meta.endpoint, t, &events);
        }
        _ => {}
    }
}

/// Creates the values of the variables whose states the node supports.
fn define_variables(d: &crate::driver::Driver, node: u16, ep: u8, t: u8, events: &[u8]) {
    let Some(def) = registry::notification(t) else {
        return;
    };
    for var in def.variables {
        if var.states.iter().any(|s| events.contains(&s.key)) {
            d.define_value(node, vid(ep, t, var.name), variable_meta(t, var));
        }
    }
}

fn on_event(rx: &Rx<'_>, t: u8, event: u8, params: &[u8]) {
    let ep = rx.meta.endpoint;
    if event == 0x00 {
        // Idle: the state in the parameters goes back to idle, or every idle-able state.
        let Some(def) = registry::notification(t) else {
            return;
        };
        let target = params.first().copied();
        for var in def.variables.iter().filter(|v| v.idle) {
            if target.is_none_or(|e| var.states.iter().any(|s| s.key == e)) {
                let id = vid(ep, t, var.name);
                if target.is_some()
                    || rx
                        .d
                        .with_node(rx.meta.node, |n| n.values.contains_key(&id))
                        .unwrap_or(false)
                {
                    rx.update(id, json!(0), Some(variable_meta(t, var)));
                }
            }
        }
        rx.event(json!({ "type": t, "event": 0, "label": type_name(t), "eventLabel": "idle" }));
        return;
    }
    let parameters = decode_params(params);
    match registry::notification_state(t, event) {
        Some((var, state)) => {
            rx.update(vid(ep, t, var.name), json!(event), Some(variable_meta(t, var)));
            rx.event(json!({
                "type": t, "event": event, "label": type_name(t), "eventLabel": state.label, "parameters": parameters,
            }));
        }
        None => {
            let label = registry::notification_event(t, event)
                .map(|e| e.label.to_string())
                .unwrap_or_else(|| format!("Unknown event (0x{event:02x})"));
            rx.event(json!({
                "type": t, "event": event, "label": type_name(t), "eventLabel": label, "parameters": parameters,
            }));
        }
    }
}

/// Event parameters: a user ID or keypad entry (Access Control), a duration, raw bytes.
fn decode_params(p: &[u8]) -> Value {
    match p.len() {
        0 => Value::Null,
        1 => json!(p[0]),
        _ => json!(crate::link::hex(p)),
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    if c.version() >= 3 {
        let p = c.get(vec![0x71, 0x07], 0x08).await?;
        let len = (p.first().copied().unwrap_or(0) & 0x1F) as usize;
        let types: Vec<u8> = parse_node_mask(p.get(1..1 + len).unwrap_or(&[]), 0)
            .into_iter()
            .filter(|t| *t != 0)
            .map(|t| t as u8)
            .collect();
        for t in types {
            let target = t;
            let _ = c
                .get_where(vec![0x71, 0x01, t], 0x02, move |p| p.first() == Some(&target))
                .await;
            // Enable unsolicited reports of this type.
            let _ = c.send(vec![0x71, 0x06, t, 0xFF]).await;
        }
    }
    refresh(c).await
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    if c.version() < 2 {
        return Ok(());
    }
    let types: Vec<u8> = c
        .internal("supportedNotificationTypes")
        .and_then(|v| {
            v.as_array()
                .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
        })
        .unwrap_or_default();
    for t in types {
        let target = t;
        let cmd = if c.version() >= 3 {
            vec![0x71, 0x04, 0x00, t, 0x00]
        } else {
            vec![0x71, 0x04, 0x00, t]
        };
        let _ = c.get_where(cmd, 0x05, move |p| p.get(4) == Some(&target)).await;
    }
    Ok(())
}

pub async fn set(
    _c: &Ctx<'_>,
    vid: &ValueId,
    _value: &Value,
    _opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    Err(DriverError::InvalidArgument(format!(
        "{} cannot be set",
        vid.short()
    )))
}
