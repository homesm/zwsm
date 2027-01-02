//! Color Switch: colour components, the combined colour and an RGB hex colour.

use std::time::Duration;

use serde_json::{Map, Value, json};
use zwsm_proto::serialapi::parse_node_mask;
use zwsm_proto::value::{Duration as ZDuration, Metadata, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_u8, duration_byte, verify_later};
use crate::driver::DriverError;

/// zwave-js's component names, by component ID.
pub const COMPONENTS: [&str; 9] = [
    "warmWhite",
    "coldWhite",
    "red",
    "green",
    "blue",
    "amber",
    "cyan",
    "purple",
    "index",
];
const LABELS: [&str; 9] = [
    "Warm White",
    "Cold White",
    "Red",
    "Green",
    "Blue",
    "Amber",
    "Cyan",
    "Purple",
    "Index",
];

fn component(name: &str) -> Option<u8> {
    COMPONENTS.iter().position(|c| *c == name).map(|i| i as u8)
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match cmd {
        // Supported Report: component bitmask (2 bytes).
        0x02 => {
            let comps: Vec<u16> = parse_node_mask(p, 0).into_iter().filter(|c| *c < 9).collect();
            rx.store_internal("supportedColorComponents", json!(comps));
            for c in &comps {
                let i = *c as usize;
                rx.d.define_value(
                    rx.meta.node,
                    rx.vid_key("currentColor", *c as u32),
                    Metadata::read_only_uint8().label(format!("Current value ({})", LABELS[i])),
                );
                rx.d.define_value(
                    rx.meta.node,
                    rx.vid_key("targetColor", *c as u32),
                    Metadata::uint8()
                        .label(format!("Target value ({})", LABELS[i]))
                        .change_options(&["transitionDuration"]),
                );
            }
            if [2u16, 3, 4].iter().all(|c| comps.contains(c)) {
                rx.store_internal("supportsHexColor", json!(true));
                rx.d.define_value(
                    rx.meta.node,
                    rx.vid("hexColor"),
                    Metadata::color()
                        .label("RGB Color")
                        .change_options(&["transitionDuration"]),
                );
            }
        }
        // Report: component, current, [target, duration].
        0x04 => {
            if p.len() < 2 || p[0] > 8 {
                return;
            }
            let (comp, cur) = (p[0], p[1]);
            let i = comp as usize;
            rx.update(
                rx.vid_key("currentColor", u32::from(comp)),
                json!(cur),
                Some(Metadata::read_only_uint8().label(format!("Current value ({})", LABELS[i]))),
            );
            if let Some(t) = p.get(2) {
                rx.update(rx.vid_key("targetColor", u32::from(comp)), json!(t), None);
            }
            if let Some(d) = p.get(3) {
                rx.update(
                    rx.vid("duration"),
                    ZDuration::from_report(*d).as_json(),
                    Some(Metadata::read_only_duration().label("Remaining duration")),
                );
            }
            // The combined colour and the hex colour follow the components.
            let mut obj =
                rx.d.value(rx.meta.node, &rx.vid("currentColor"))
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
            obj.insert(COMPONENTS[i].to_string(), json!(cur));
            rx.update(
                rx.vid("currentColor"),
                Value::Object(obj.clone()),
                Some(Metadata::read_only_any().label("Current color")),
            );
            if let (Some(r), Some(g), Some(b)) = (obj.get("red"), obj.get("green"), obj.get("blue")) {
                let hex = format!(
                    "{:02x}{:02x}{:02x}",
                    r.as_u64().unwrap_or(0),
                    g.as_u64().unwrap_or(0),
                    b.as_u64().unwrap_or(0)
                );
                rx.update(rx.vid("hexColor"), json!(hex), None);
            }
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    c.get(vec![0x33, 0x01], 0x02).await?;
    c.define(
        c.vid("currentColor"),
        Metadata::read_only_any().label("Current color"),
    );
    c.define(
        c.vid("targetColor"),
        Metadata::any()
            .label("Target color")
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

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    let comps: Vec<u8> = c
        .internal("supportedColorComponents")
        .and_then(|v| {
            v.as_array()
                .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
        })
        .unwrap_or_default();
    for comp in comps {
        let target = comp;
        let _ = c
            .get_where(vec![0x33, 0x03, comp], 0x04, move |p| p.first() == Some(&target))
            .await;
    }
    Ok(())
}

pub async fn set(
    c: &Ctx<'_>,
    vid: &ValueId,
    value: &Value,
    opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    let supported: Vec<u8> = c
        .internal("supportedColorComponents")
        .and_then(|v| {
            v.as_array()
                .map(|a| a.iter().filter_map(|x| x.as_u64()).map(|x| x as u8).collect())
        })
        .unwrap_or_default();
    let mut pairs: Vec<(u8, u8)> = Vec::new();
    match (vid.property.as_str(), &vid.property_key) {
        (Some("targetColor"), Some(k)) => {
            let comp = k
                .as_num()
                .ok_or_else(|| DriverError::InvalidArgument("a component number".into()))?
                as u8;
            pairs.push((
                comp,
                as_u8(value).ok_or_else(|| DriverError::InvalidArgument("0–255".into()))?,
            ));
        }
        (Some("targetColor"), None) => {
            let obj: Map<String, Value> = value
                .as_object()
                .cloned()
                .ok_or_else(|| DriverError::InvalidArgument("an object of components".into()))?;
            for (name, v) in obj {
                let comp = component(&name)
                    .ok_or_else(|| DriverError::InvalidArgument(format!("unknown component {name}")))?;
                pairs.push((
                    comp,
                    as_u8(&v).ok_or_else(|| DriverError::InvalidArgument("0–255".into()))?,
                ));
            }
        }
        (Some("hexColor"), None) => {
            let s = value.as_str().unwrap_or("").trim_start_matches('#');
            // Six digits, each one byte: also what `byte` cuts the text by.
            if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(DriverError::InvalidArgument("RRGGBB".into()));
            }
            let byte = |i: usize| {
                u8::from_str_radix(&s[i..i + 2], 16)
                    .map_err(|_| DriverError::InvalidArgument("RRGGBB".into()))
            };
            pairs.extend([(2, byte(0)?), (3, byte(2)?), (4, byte(4)?)]);
            // Colour from RGB: whites off.
            for w in [0u8, 1] {
                if supported.contains(&w) {
                    pairs.push((w, 0));
                }
            }
        }
        _ => {
            return Err(DriverError::InvalidArgument(format!(
                "{} cannot be set",
                vid.short()
            )));
        }
    }
    if let Some((comp, _)) = pairs
        .iter()
        .find(|(comp, _)| !supported.is_empty() && !supported.contains(comp))
    {
        return Err(DriverError::InvalidArgument(format!(
            "component {} is not supported",
            COMPONENTS.get(*comp as usize).unwrap_or(&"?")
        )));
    }
    if pairs.is_empty() || pairs.len() > 31 {
        return Err(DriverError::InvalidArgument("1 to 31 components".into()));
    }
    let mut cmd = vec![0x33, 0x05, pairs.len() as u8];
    for (comp, v) in &pairs {
        cmd.push(*comp);
        cmd.push(*v);
    }
    if c.version() >= 2 {
        cmd.push(duration_byte(opts));
    }
    let sent = c.set(cmd).await?;
    let outcome = SetOutcome::from_sent(&sent);
    for (comp, v) in &pairs {
        c.update(c.vid_key("targetColor", u32::from(*comp)), json!(v), None);
    }
    let t = opts.transition.map(|d| d.seconds()).unwrap_or(0);
    verify_later(
        c.d,
        c.node,
        c.ep,
        c.cc,
        Duration::from_millis(1000 + u64::from(t) * 1000),
    );
    Ok(outcome)
}
