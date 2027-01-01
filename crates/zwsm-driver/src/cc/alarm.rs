//! Alarm Sensor.

use serde_json::json;
use zwsm_proto::serialapi::parse_node_mask;
use zwsm_proto::value::Metadata;

use super::{Ctx, Rx};
use crate::driver::DriverError;

fn name(t: u8) -> &'static str {
    match t {
        0x00 => "General Purpose",
        0x01 => "Smoke",
        0x02 => "CO",
        0x03 => "CO2",
        0x04 => "Heat",
        0x05 => "Water Leak",
        0xFF => "Any",
        _ => "Unknown",
    }
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match cmd {
        // Report: source node, type, state, [seconds].
        0x02 => {
            if p.len() < 3 {
                return;
            }
            let (t, state) = (p[1], p[2]);
            let alarm = name(t);
            let key = u32::from(t);
            rx.update(
                rx.vid_key("state", key),
                json!(state != 0),
                Some(
                    Metadata::read_only_boolean()
                        .label(format!("{alarm} state"))
                        .cc_specific(json!({ "sensorType": t }))
                        .description("Whether the alarm is active"),
                ),
            );
            if (1..=100).contains(&state) {
                rx.update(
                    rx.vid_key("severity", key),
                    json!(state),
                    Some(
                        Metadata::read_only_number()
                            .range(1.0, 100.0)
                            .unit("%")
                            .label(format!("{alarm} severity"))
                            .cc_specific(json!({ "sensorType": t })),
                    ),
                );
            }
            if p.len() >= 5 {
                rx.update(
                    rx.vid_key("duration", key),
                    json!(u16::from_be_bytes([p[3], p[4]])),
                    Some(
                        Metadata::read_only_number()
                            .unit("s")
                            .label(format!("{alarm} duration"))
                            .cc_specific(json!({ "sensorType": t })),
                    ),
                );
            }
        }
        // Supported Report: length, bitmask.
        0x04 => {
            let len = p.first().copied().unwrap_or(0) as usize;
            let types: Vec<u16> = parse_node_mask(p.get(1..1 + len).unwrap_or(&[]), 0);
            rx.store_internal("supportedSensorTypes", json!(types));
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    let _ = c.get(vec![0x9C, 0x03], 0x04).await;
    refresh(c).await
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    let types: Vec<u8> = c
        .internal("supportedSensorTypes")
        .and_then(|v| {
            v.as_array()
                .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
        })
        .unwrap_or_default();
    if types.is_empty() {
        let _ = c.get(vec![0x9C, 0x01, 0xFF], 0x02).await;
    }
    for t in types {
        let target = t;
        let _ = c
            .get_where(vec![0x9C, 0x01, t], 0x02, move |p| p.get(1) == Some(&target))
            .await;
    }
    Ok(())
}
