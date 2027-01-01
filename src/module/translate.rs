//! Z-Wave values as HomeSM's catalogue sees them: devices, parts, capabilities, readings,
//! events, and commands back to values.

use std::collections::{BTreeMap, BTreeSet};

use homesm_base::{Color, Data};
use homesm_protocol::{Availability, Device, Identifier, Limits, Part, PartCapability, Versions};
use serde_json::Value;
use zwsm_driver::cc::sensor;
use zwsm_driver::{Node, NodeStatus};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Prop, ValueId};

pub fn device_id(home: u32, node: u16) -> String {
    format!("{home:08x}-{node}")
}

/// "1 device", "3 devices": a count of devices in a sentence.
pub fn devices(n: usize) -> String {
    if n == 1 {
        "1 device".to_string()
    } else {
        format!("{n} devices")
    }
}

pub fn part_name(ep: u8) -> String {
    if ep == 0 { "main".into() } else { format!("ep{ep}") }
}

pub fn part_endpoint(part: &str) -> Option<u8> {
    if part == "main" {
        Some(0)
    } else {
        part.strip_prefix("ep").and_then(|e| e.parse().ok())
    }
}

fn has(n: &Node, ep: u8, cc: u16, prop: &str) -> bool {
    n.metadata(&ValueId::new(cc, ep, Prop::owned(prop.to_string())))
        .is_some()
}

fn is_cover(n: &Node) -> bool {
    let r = n.root();
    r.generic == 0x09 || (r.generic == 0x11 && matches!(r.specific, 0x05..=0x07))
}

/// The capabilities of one endpoint.
fn capabilities(n: &Node, ep: u8) -> Vec<PartCapability> {
    let mut caps = Vec::new();
    let cover = is_cover(n);
    if has(n, ep, id::BINARY_SWITCH, "currentValue") {
        caps.push(PartCapability::new("onoff"));
    }
    if has(n, ep, id::MULTILEVEL_SWITCH, "currentValue") {
        if cover {
            caps.push(
                PartCapability::new("window_covering")
                    .with_values(&["position", "moving"])
                    .with_features(&["position"]),
            );
        } else {
            if !caps.iter().any(|c| c.capability == "onoff") {
                caps.push(PartCapability::new("onoff"));
            }
            caps.push(PartCapability::new("level").with_features(&["transition"]));
        }
    }
    if has(n, ep, id::COLOR_SWITCH, "hexColor") {
        caps.push(PartCapability::new("color"));
    }
    if has(n, ep, id::THERMOSTAT_MODE, "mode")
        || n.metadata(&ValueId::with_key(id::THERMOSTAT_SETPOINT, ep, "setpoint", 1u32))
            .is_some()
    {
        let sp = n.metadata(&ValueId::with_key(id::THERMOSTAT_SETPOINT, ep, "setpoint", 1u32));
        let mut c = PartCapability::new("thermostat").with_values(&["setpoint", "mode", "action"]);
        c = c.with_limit(
            "setpoint",
            Limits::new()
                .min(sp.and_then(|m| m.min).unwrap_or(4.0).max(4.0))
                .max(sp.and_then(|m| m.max).unwrap_or(35.0).min(35.0))
                .step(0.5),
        );
        let modes: Vec<String> = n
            .metadata(&ValueId::new(id::THERMOSTAT_MODE, ep, "mode"))
            .map(|m| {
                m.states
                    .iter()
                    .filter_map(|(_, l)| thermostat_mode(l))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !modes.is_empty() {
            c = c.with_limit("mode", Limits::new().options(modes));
        }
        caps.push(c);
    }
    if has(n, ep, id::DOOR_LOCK, "currentMode") || has(n, ep, id::LOCK, "locked") {
        caps.push(PartCapability::new("lock"));
    }
    for (vid, slot) in n
        .values
        .range(ValueId::new(id::MULTILEVEL_SENSOR, ep, Prop::Num(0))..)
    {
        if vid.command_class != id::MULTILEVEL_SENSOR || vid.endpoint != ep {
            break;
        }
        if slot.metadata.is_none() {
            continue;
        }
        if let Some(cap) = vid.property.as_str().and_then(sensor_capability)
            && !caps.iter().any(|c| c.capability == cap.0)
        {
            caps.push(PartCapability::new(cap.0));
        }
    }
    let meters = meters(n, ep);
    let has_meter = |f: fn(&Meter) -> bool| meters.iter().any(f);
    if has_meter(|m| matches!(m, Meter::Imported | Meter::Exported)) {
        let values: &[&str] = if has_meter(|m| *m == Meter::Exported) {
            &["exported"]
        } else {
            &[]
        };
        caps.push(PartCapability::new("energy_meter").with_values(values));
    }
    let mut power_values = Vec::new();
    if has_meter(|m| matches!(m, Meter::PowerIn | Meter::PowerOut)) {
        power_values.push("power");
    }
    if has_meter(|m| *m == Meter::Voltage) {
        power_values.push("voltage");
    }
    if has_meter(|m| *m == Meter::Current) {
        power_values.push("current");
    }
    if !power_values.is_empty() {
        caps.push(PartCapability::new("power_measurement").with_values(&power_values));
    }
    // One medium stays on the endpoint's part; beside another, each goes on a part of its own
    // (`device`).
    if !several_media(&meters) {
        for (_, _, cap) in MEDIUM_PARTS {
            if meters.iter().any(|m| m.medium() == Some(cap)) {
                caps.push(PartCapability::new(cap));
            }
        }
    }
    for (vid, slot) in &n.values {
        if vid.endpoint != ep || slot.metadata.is_none() {
            continue;
        }
        if let Some((cap, _)) = binary_capability(vid)
            && !caps.iter().any(|c| c.capability == cap)
        {
            caps.push(PartCapability::new(cap));
        }
    }
    if ep == 0 {
        if has(n, 0, id::BATTERY, "level") {
            caps.push(PartCapability::new("battery").with_values(&["level", "low"]));
        }
        if has(n, 0, id::INDICATOR, "identify") {
            caps.push(PartCapability::new("identify"));
        }
        caps.push(PartCapability::new("signal").with_values(&["strength"]));
    }
    caps
}

/// Litres in a cubic foot and in a US gallon.
const LITRES_PER_CUBIC_FOOT: f64 = 28.316846592;
const LITRES_PER_US_GALLON: f64 = 3.785411784;

/// What a Meter value is in the catalogue, by its meter type, scale and rate type (its key).
/// Electric kVAh, kVar, kVarh, pulse counts and power factor, gas and water pulse counts, gas,
/// water, heating and cooling of rate type export, and every meter of rate type 3 (reserved:
/// neither import nor export) are none of these.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meter {
    /// Electric kWh, import or rate type unspecified: `energy_meter.imported`.
    Imported,
    /// Electric kWh, export: `energy_meter.exported`.
    Exported,
    /// Electric W, import or unspecified.
    PowerIn,
    /// Electric W, export.
    PowerOut,
    /// Electric V.
    Voltage,
    /// Electric A.
    Current,
    /// Gas, in litres to the meter's unit (m³, ft³): `gas_meter.volume`.
    Gas(f64),
    /// Water, in litres to the meter's unit (m³, ft³, US gallons): `water_meter.volume`.
    Water(f64),
    /// Heating kWh: `heat_meter.energy`.
    Heat,
    /// Cooling kWh: a reading on a part of its own.
    Cooling,
}

/// A value's meter, when it is a Meter value the catalogue has.
fn meter(vid: &ValueId) -> Option<Meter> {
    if vid.command_class != id::METER || vid.property != Prop::name("value") {
        return None;
    }
    let (t, scale, rate) = sensor::meter_of(vid.property_key.as_ref()?.as_num()?);
    let import = matches!(rate, 0 | 1);
    let export = rate == 2;
    Some(match (t, scale) {
        (1, 0) if import => Meter::Imported,
        (1, 0) if export => Meter::Exported,
        (1, 2) if import => Meter::PowerIn,
        (1, 2) if export => Meter::PowerOut,
        (1, 4) => Meter::Voltage,
        (1, 5) => Meter::Current,
        (2, 0) if import => Meter::Gas(1000.0),
        (2, 1) if import => Meter::Gas(LITRES_PER_CUBIC_FOOT),
        (3, 0) if import => Meter::Water(1000.0),
        (3, 1) if import => Meter::Water(LITRES_PER_CUBIC_FOOT),
        (3, 2) if import => Meter::Water(LITRES_PER_US_GALLON),
        (4, 0) if import => Meter::Heat,
        (5, 0) if import => Meter::Cooling,
        _ => return None,
    })
}

/// The meters of an endpoint the device reported.
fn meters(n: &Node, ep: u8) -> Vec<Meter> {
    n.values
        .iter()
        .filter(|(v, s)| v.endpoint == ep && s.metadata.is_some())
        .filter_map(|(v, _)| meter(v))
        .collect()
}

impl Meter {
    /// The capability of a medium other than electricity this meter counts.
    fn medium(self) -> Option<&'static str> {
        match self {
            Meter::Gas(_) => Some("gas_meter"),
            Meter::Water(_) => Some("water_meter"),
            Meter::Heat => Some("heat_meter"),
            _ => None,
        }
    }

    fn electric(self) -> bool {
        matches!(
            self,
            Meter::Imported
                | Meter::Exported
                | Meter::PowerIn
                | Meter::PowerOut
                | Meter::Voltage
                | Meter::Current
        )
    }
}

/// The parts of their own of gas, water and heat beside another medium on one endpoint: the
/// part's suffix, its label, and its capability, which is also its kind.
const MEDIUM_PARTS: [(&str, &str, &str); 3] = [
    ("gas", "Gas", "gas_meter"),
    ("water", "Water", "water_meter"),
    ("heat", "Heat", "heat_meter"),
];

/// Whether an endpoint's meters count more than one medium (electricity, gas, water, heat): a
/// part has one, so then each but electricity goes on a part of its own.
fn several_media(meters: &[Meter]) -> bool {
    let electric = usize::from(meters.iter().any(|m| m.electric()));
    let others = MEDIUM_PARTS
        .iter()
        .filter(|(_, _, cap)| meters.iter().any(|m| m.medium() == Some(cap)))
        .count();
    electric + others > 1
}

/// The part of an endpoint's meter of a medium on a part of its own: `main_gas`, `ep2_heat`.
fn medium_part(ep: u8, cap: &str) -> String {
    let suffix = MEDIUM_PARTS
        .iter()
        .find(|(_, _, c)| *c == cap)
        .map_or("meter", |(s, _, _)| s);
    format!("{}_{suffix}", part_name(ep))
}

/// The part of an endpoint's cooling meter: a reading of its own beside the endpoint's part.
fn cooling_part(ep: u8) -> String {
    format!("{}_cooling", part_name(ep))
}

/// The endpoint a command to `part` goes to. A meter's part of its own (`main_gas`,
/// `ep2_cooling`) has no commands, so a command to it is refused by its capability.
pub fn command_endpoint(part: &str, capability: &str, command: &str) -> Result<u8, (i32, String)> {
    use homesm_protocol::code;
    if let Some(ep) = part_endpoint(part) {
        return Ok(ep);
    }
    let meter_part = part.rsplit_once('_').is_some_and(|(base, suffix)| {
        part_endpoint(base).is_some()
            && (suffix == "cooling" || MEDIUM_PARTS.iter().any(|(s, _, _)| *s == suffix))
    });
    Err(if meter_part {
        (
            code::UNSUPPORTED_COMMAND,
            format!("{capability} has no command {command} here"),
        )
    } else {
        (
            code::UNSUPPORTED_COMMAND,
            format!("the device has no part {part}"),
        )
    })
}

/// The meter types of a device's meters (1 electric, 2 gas, 3 water, 4 heating, 5 cooling).
fn meter_types(n: &Node) -> BTreeSet<u8> {
    n.values
        .iter()
        .filter(|(v, s)| {
            v.command_class == id::METER && v.property == Prop::name("value") && s.metadata.is_some()
        })
        .filter_map(|(v, _)| Some(sensor::meter_of(v.property_key.as_ref()?.as_num()?).0))
        .collect()
}

/// An endpoint's power from its electric W meters: what it draws less what it returns where it
/// tells both, each side's last value (nothing until both have been heard once); the import as
/// it comes where it tells that alone, the export with its sign turned.
fn power(n: &Node, ep: u8, this: Meter, v: f64) -> Option<f64> {
    let other = if this == Meter::PowerIn {
        Meter::PowerOut
    } else {
        Meter::PowerIn
    };
    let other = n
        .values
        .iter()
        .find(|(vid, s)| vid.endpoint == ep && s.metadata.is_some() && meter(vid) == Some(other))
        .map(|(_, s)| s.value.as_ref().and_then(Value::as_f64));
    let p = match (this, other) {
        (Meter::PowerIn, None) => v,
        (_, None) => -v,
        (_, Some(None)) => return None,
        (Meter::PowerIn, Some(Some(out))) => v - out,
        (_, Some(Some(drawn))) => drawn - v,
    };
    // Three decimals take a difference's float noise away; adding 0 makes −0 a 0.
    Some((p * 1000.0).round() / 1000.0 + 0.0)
}

/// kWh as Wh.
fn watt_hours(kwh: f64) -> Data {
    Data::Number((kwh * 1000.0).round())
}

/// A multilevel sensor's capability and value.
pub fn sensor_capability(label: &str) -> Option<(&'static str, &'static str)> {
    Some(match label {
        "Air temperature" => ("temperature_measurement", "temperature"),
        "Humidity" => ("humidity_measurement", "humidity"),
        "Illuminance" => ("illuminance_measurement", "illuminance"),
        "Atmospheric pressure" | "Barometric pressure" => ("pressure_measurement", "pressure"),
        "Carbon dioxide (CO₂) level" => ("co2_measurement", "co2"),
        "Particulate Matter 2.5" => ("pm25_measurement", "pm25"),
        "Particulate Matter 10" => ("pm10_measurement", "pm10"),
        "Volatile Organic Compound level" => ("tvoc_measurement", "tvoc"),
        _ => return None,
    })
}

/// Two-state sensors: (capability, value) from Binary Sensor or a notification variable.
pub fn binary_capability(vid: &ValueId) -> Option<(&'static str, &'static str)> {
    match vid.command_class {
        id::BINARY_SENSOR => Some(match vid.property.as_str()? {
            "Motion" => ("occupancy", "occupied"),
            "Door/Window" => ("contact", "open"),
            "Water" => ("water_leak", "leak"),
            "Smoke" => ("smoke", "detected"),
            "CO" => ("carbon_monoxide", "detected"),
            _ => return None,
        }),
        id::NOTIFICATION => {
            let t = vid.property.as_str()?;
            let k = vid.property_key.as_ref()?.as_str()?;
            Some(match (t, k) {
                ("Home Security", "Motion sensor status") => ("occupancy", "occupied"),
                ("Access Control", "Door state") | ("Access Control", "Door state (simple)") => {
                    ("contact", "open")
                }
                ("Water Alarm", "Sensor status") => ("water_leak", "leak"),
                ("Smoke Alarm", "Sensor status") => ("smoke", "detected"),
                ("CO Alarm", "Sensor status") => ("carbon_monoxide", "detected"),
                _ => return None,
            })
        }
        _ => None,
    }
}

/// A notification variable's state as "on".
fn notification_on(vid: &ValueId, v: i64) -> bool {
    match (
        vid.property.as_str(),
        vid.property_key.as_ref().and_then(Prop::as_str),
    ) {
        (Some("Access Control"), _) => v == 22,
        (Some("Home Security"), _) => matches!(v, 7 | 8),
        _ => v != 0,
    }
}

pub fn thermostat_mode(label: &str) -> Option<&'static str> {
    Some(match label {
        "Off" => "off",
        "Heat" => "heat",
        "Cool" => "cool",
        "Auto" | "Auto changeover" => "auto",
        "Fan" => "fan_only",
        "Dry" => "dry",
        _ => return None,
    })
}

/// The declared kind, only from what the device says it is: its device class, else the medium
/// of its meters when they are all of one other than electricity, else, for a meter (generic
/// class 0x31) with an electric energy meter, a `power_meter`: a meter whose place in the home
/// is not known, which the core asks about.
fn kind(n: &Node, caps: &[PartCapability]) -> Option<String> {
    let r = n.root();
    let has_cap = |c: &str| caps.iter().any(|x| x.capability == c);
    let medium = || {
        let types = meter_types(n);
        if types.len() != 1 {
            return None;
        }
        match types.first()? {
            2 if has_cap("gas_meter") => Some("gas_meter"),
            3 if has_cap("water_meter") => Some("water_meter"),
            4 if has_cap("heat_meter") => Some("heat_meter"),
            _ => None,
        }
    };
    Some(
        match (r.generic, r.specific) {
            (0x08, _) if has_cap("thermostat") => "thermostat",
            (0x40, _) if has_cap("lock") => "lock",
            (0x09, _) if has_cap("window_covering") => "blind",
            (0x11, 0x05..=0x07) if has_cap("window_covering") => "blind",
            (0x18, _) | (0x01, _) => "remote",
            (0x21, _) if has_cap("temperature_measurement") => "climate_sensor",
            _ => medium()
                .or_else(|| (r.generic == 0x31 && has_cap("energy_meter")).then_some("power_meter"))?,
        }
        .to_string(),
    )
}

/// The device record of a node.
pub fn device(n: &Node, home: u32, network: &str) -> Device {
    let eps: Vec<u8> = n.cache.endpoints.keys().copied().collect();
    let mut parts = Vec::new();
    for ep in eps {
        let caps = capabilities(n, ep);
        if !caps.is_empty() {
            parts.push(Part::new(part_name(ep), caps));
        }
        let meters = meters(n, ep);
        if several_media(&meters) {
            for (_, label, cap) in MEDIUM_PARTS {
                if meters.iter().any(|m| m.medium() == Some(cap)) {
                    parts.push(
                        Part::new(medium_part(ep, cap), vec![PartCapability::new(cap)])
                            .label(label)
                            .kind(cap),
                    );
                }
            }
        }
        if meters.contains(&Meter::Cooling) {
            parts.push(
                Part::new(
                    cooling_part(ep),
                    vec![PartCapability::new("reading").with_values(&["energy_total"])],
                )
                .label("Cooling"),
            );
        }
    }
    // Scene keys are parts of their own.
    for (vid, slot) in &n.values {
        if vid.command_class == id::CENTRAL_SCENE
            && vid.property == Prop::name("scene")
            && slot.metadata.is_some()
            && let Some(k) = vid.property_key.as_ref().and_then(Prop::as_str)
        {
            let num: u32 = k.trim_start_matches('0').parse().unwrap_or(0);
            parts.push(
                Part::new(
                    format!("button_{num}"),
                    vec![PartCapability::new("button").with_features(&["multi_press", "long_press"])],
                )
                .label(format!("Button {num}")),
            );
        }
    }
    if parts.is_empty() {
        parts.push(Part::new(
            "main",
            vec![PartCapability::new("signal").with_values(&["strength"])],
        ));
    }
    let all_caps: Vec<PartCapability> = parts.iter().flat_map(|p| p.capabilities.clone()).collect();
    let availability = match n.status {
        NodeStatus::Alive | NodeStatus::Awake | NodeStatus::Asleep => Availability::Online,
        NodeStatus::Dead => Availability::Offline,
        NodeStatus::Unknown => Availability::Unknown,
    };
    let model_id = match (n.cache.manufacturer_id, n.cache.product_type, n.cache.product_id) {
        (Some(m), Some(t), Some(p)) => Some(format!("{m:04x}-{t:04x}-{p:04x}")),
        _ => None,
    };
    let label = zwsm_proto::cc::spec::device_class_name(n.root().generic, Some(n.root().specific))
        .or_else(|| zwsm_proto::cc::spec::device_class_name(n.root().generic, None))
        .map(str::to_string);
    let mut d = Device::new(
        device_id(home, n.id()),
        vec![Identifier::new("zwave_node", format!("0x{home:08x}:{}", n.id()))],
        availability,
        parts,
    )
    .model(label)
    .model_id(model_id)
    .network(network.to_string())
    .kind(kind(n, &all_caps));
    if let Some(m) = n.cache.manufacturer_id {
        d = d.maker(match zwsm_proto::registry::manufacturer_name(m) {
            Some(name) => name.to_string(),
            None => format!("Z-Wave manufacturer 0x{m:04x}"),
        });
    }
    if let Some(fw) = n.cache.firmware_versions.first() {
        let mut v = Versions::new();
        v = v.software(fw.clone());
        d = d.versions(v);
    }
    d
}

/// A Z-Wave value as readings: (part, capability, value, data).
pub fn readings(n: &Node, vid: &ValueId, value: &Value) -> Vec<(String, &'static str, &'static str, Data)> {
    let part = part_name(vid.endpoint);
    let num = || value.as_f64();
    let mut out = Vec::new();
    let prop = vid.property.as_str().unwrap_or("");
    match (vid.command_class, prop) {
        (id::BINARY_SWITCH, "currentValue") => {
            if let Some(b) = value.as_bool() {
                out.push((part, "onoff", "on", Data::Bool(b)));
            }
        }
        (id::MULTILEVEL_SWITCH, "currentValue") => {
            if let Some(l) = num() {
                let pct = (l.clamp(0.0, 99.0) * 100.0 / 99.0).round();
                if is_cover(n) {
                    out.push((part, "window_covering", "position", Data::Number(pct)));
                } else {
                    out.push((part.clone(), "level", "level", Data::Number(pct)));
                    if !has(n, vid.endpoint, id::BINARY_SWITCH, "currentValue") {
                        out.push((part, "onoff", "on", Data::Bool(l > 0.0)));
                    }
                }
            }
        }
        (id::COLOR_SWITCH, "hexColor") => {
            if let Some(s) = value.as_str() {
                out.push((
                    part,
                    "color",
                    "color",
                    Data::Color(Color {
                        xy: None,
                        hs: None,
                        rgb: Some(format!("#{s}")),
                    }),
                ));
            }
        }
        (id::THERMOSTAT_SETPOINT, "setpoint") if vid.property_key == Some(Prop::Num(1)) => {
            if let Some(v) = num() {
                let unit = n.metadata(vid).and_then(|m| m.unit.as_deref()).unwrap_or("°C");
                let c = if unit == "°F" { (v - 32.0) * 5.0 / 9.0 } else { v };
                out.push((
                    part,
                    "thermostat",
                    "setpoint",
                    Data::Number((c * 10.0).round() / 10.0),
                ));
            }
        }
        (id::THERMOSTAT_MODE, "mode") => {
            let label = n.metadata(vid).and_then(|m| {
                value
                    .as_i64()
                    .and_then(|v| m.states.iter().find(|(k, _)| *k == v).map(|(_, l)| l.to_string()))
            });
            if let Some(m) = label.as_deref().and_then(thermostat_mode) {
                out.push((part, "thermostat", "mode", Data::Text(m.into())));
            }
        }
        (id::THERMOSTAT_OPERATING_STATE, "state") => {
            let a = match value.as_i64() {
                Some(1 | 4 | 7 | 8 | 10 | 11) => "heating",
                Some(2 | 5 | 9) => "cooling",
                Some(3 | 6) => "fan",
                _ => "idle",
            };
            out.push((part, "thermostat", "action", Data::Text(a.into())));
        }
        (id::DOOR_LOCK, "currentMode") => {
            if let Some(m) = value.as_i64() {
                out.push((
                    part,
                    "lock",
                    "state",
                    Data::Text(if m == 255 { "locked" } else { "unlocked" }.into()),
                ));
            }
        }
        (id::LOCK, "locked") => {
            if let Some(b) = value.as_bool() {
                out.push((
                    part,
                    "lock",
                    "state",
                    Data::Text(if b { "locked" } else { "unlocked" }.into()),
                ));
            }
        }
        (id::MULTILEVEL_SENSOR, label) => {
            if let (Some((cap, val)), Some(mut v)) = (sensor_capability(label), num()) {
                let unit = n.metadata(vid).and_then(|m| m.unit.clone()).unwrap_or_default();
                match unit.as_ref() {
                    "°F" => v = (v - 32.0) * 5.0 / 9.0,
                    "kPa" => v *= 10.0,
                    "inHg" => v *= 33.8639,
                    "%" if cap == "illuminance_measurement" => return out,
                    _ => {}
                }
                out.push((part, cap, val, Data::Number((v * 100.0).round() / 100.0)));
            }
        }
        (id::METER, "value") => {
            let (Some(m), Some(v)) = (meter(vid), num()) else {
                return out;
            };
            let ep = vid.endpoint;
            // Gas, water and heat beside another medium are on parts of their own.
            let part = match m.medium() {
                Some(cap) if several_media(&meters(n, ep)) => medium_part(ep, cap),
                _ => part,
            };
            match m {
                Meter::Imported => out.push((part, "energy_meter", "imported", watt_hours(v))),
                Meter::Exported => out.push((part, "energy_meter", "exported", watt_hours(v))),
                Meter::PowerIn | Meter::PowerOut => {
                    if let Some(p) = power(n, ep, m, v) {
                        out.push((part, "power_measurement", "power", Data::Number(p)));
                    }
                }
                Meter::Voltage => out.push((part, "power_measurement", "voltage", Data::Number(v))),
                Meter::Current => out.push((part, "power_measurement", "current", Data::Number(v))),
                Meter::Gas(litres) => {
                    out.push((part, "gas_meter", "volume", Data::Number((v * litres).round())))
                }
                Meter::Water(litres) => out.push((
                    part,
                    "water_meter",
                    "volume",
                    Data::Number((v * litres * 10.0).round() / 10.0),
                )),
                Meter::Heat => out.push((part, "heat_meter", "energy", watt_hours(v))),
                Meter::Cooling => out.push((cooling_part(ep), "reading", "energy_total", watt_hours(v))),
            }
        }
        (id::BATTERY, "level") => {
            if let Some(v) = num() {
                out.push((part, "battery", "level", Data::Number(v)));
            }
        }
        (id::BATTERY, "isLow") => {
            if let Some(b) = value.as_bool() {
                out.push((part, "battery", "low", Data::Bool(b)));
            }
        }
        _ => {
            if let Some((cap, val)) = binary_capability(vid) {
                let on = match value {
                    Value::Bool(b) => *b,
                    Value::Number(x) => x.as_i64().is_some_and(|v| notification_on(vid, v)),
                    _ => return out,
                };
                out.push((part, cap, val, Data::Bool(on)));
            }
        }
    }
    out
}

/// A button event: the part, the event, its data.
pub type ButtonEvent = (String, &'static str, Option<BTreeMap<String, Data>>);

/// A scene key's notification as a button event.
pub fn button_event(vid: &ValueId, value: &Value) -> Option<ButtonEvent> {
    if vid.command_class != id::CENTRAL_SCENE || vid.property != Prop::name("scene") {
        return None;
    }
    let num: u32 = vid
        .property_key
        .as_ref()?
        .as_str()?
        .trim_start_matches('0')
        .parse()
        .ok()?;
    let part = format!("button_{num}");
    Some(match value.as_i64()? {
        0 => (part, "pressed", None),
        1 => (part, "released", None),
        2 => (part, "long_pressed", None),
        n @ 3..=6 => {
            let mut d = BTreeMap::new();
            d.insert("count".to_string(), Data::Number((n - 1) as f64));
            (part, "multi_pressed", Some(d))
        }
        _ => return None,
    })
}

/// A command as a value write: the value ID and the value. `Err` carries the protocol's code
/// and the reason.
pub fn command(
    n: &Node,
    ep: u8,
    capability: &str,
    command: &str,
    args: &BTreeMap<String, Data>,
) -> Result<(ValueId, Value), (i32, String)> {
    use homesm_protocol::code;
    use serde_json::json;
    let bad = |m: &str| Err((code::INVALID_ARGUMENTS, m.to_string()));
    let num = |k: &str| args.get(k).and_then(Data::as_f64);
    let mswitch = has(n, ep, id::MULTILEVEL_SWITCH, "targetValue");
    let bswitch = has(n, ep, id::BINARY_SWITCH, "targetValue");
    match (capability, command) {
        ("onoff", "turn_on" | "turn_off" | "toggle") => {
            let current_on = if bswitch {
                n.value(&ValueId::new(id::BINARY_SWITCH, ep, "currentValue"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            } else {
                n.value(&ValueId::new(id::MULTILEVEL_SWITCH, ep, "currentValue"))
                    .and_then(Value::as_f64)
                    .is_some_and(|l| l > 0.0)
            };
            let on = match command {
                "turn_on" => true,
                "turn_off" => false,
                _ => !current_on,
            };
            if bswitch {
                Ok((ValueId::new(id::BINARY_SWITCH, ep, "targetValue"), json!(on)))
            } else if mswitch {
                Ok((
                    ValueId::new(id::MULTILEVEL_SWITCH, ep, "targetValue"),
                    json!(if on { 255 } else { 0 }),
                ))
            } else {
                Err((code::UNSUPPORTED_COMMAND, "no switch on this part".into()))
            }
        }
        ("level", "set_level") if mswitch => {
            let Some(p) = num("level").filter(|p| (0.0..=100.0).contains(p)) else {
                return bad("level is 0 to 100 %");
            };
            Ok((
                ValueId::new(id::MULTILEVEL_SWITCH, ep, "targetValue"),
                json!((p * 99.0 / 100.0).round() as u8),
            ))
        }
        ("window_covering", "open" | "close" | "set_position") if mswitch => {
            let p = match command {
                "open" => 100.0,
                "close" => 0.0,
                _ => match num("position").filter(|p| (0.0..=100.0).contains(p)) {
                    Some(p) => p,
                    None => return bad("position is 0 to 100 %"),
                },
            };
            Ok((
                ValueId::new(id::MULTILEVEL_SWITCH, ep, "targetValue"),
                json!((p * 99.0 / 100.0).round() as u8),
            ))
        }
        ("color", "set_color") => {
            let Some(Data::Color(c)) = args.get("color") else {
                return bad("a colour");
            };
            let hex = match (&c.rgb, c.hs, c.xy) {
                (Some(rgb), _, _) => rgb.trim_start_matches('#').to_lowercase(),
                (None, Some([h, s]), _) => hs_to_hex(h, s),
                (None, None, Some([x, y])) => xy_to_hex(x, y),
                _ => return bad("a colour as rgb, hs or xy"),
            };
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return bad("rgb as #rrggbb");
            }
            Ok((ValueId::new(id::COLOR_SWITCH, ep, "hexColor"), json!(hex)))
        }
        ("thermostat", "set_setpoint") => {
            let Some(c) = num("setpoint").filter(|v| (4.0..=35.0).contains(v)) else {
                return bad("setpoint is 4 to 35 °C");
            };
            let vid = ValueId::with_key(id::THERMOSTAT_SETPOINT, ep, "setpoint", 1u32);
            let unit = n.metadata(&vid).and_then(|m| m.unit.as_deref()).unwrap_or("°C");
            let v = if unit == "°F" {
                (c * 9.0 / 5.0 + 32.0).round()
            } else {
                c
            };
            Ok((vid, json!(v)))
        }
        ("thermostat", "set_mode") => {
            let Some(want) = args.get("mode").and_then(Data::as_str) else {
                return bad("a mode");
            };
            let vid = ValueId::new(id::THERMOSTAT_MODE, ep, "mode");
            let code_of = n.metadata(&vid).and_then(|m| {
                m.states
                    .iter()
                    .find(|(_, l)| thermostat_mode(l) == Some(want))
                    .map(|(k, _)| *k)
            });
            match code_of {
                Some(k) => Ok((vid, json!(k))),
                None => bad("the thermostat has no such mode"),
            }
        }
        ("lock", "lock" | "unlock") => {
            if has(n, ep, id::DOOR_LOCK, "targetMode") {
                Ok((
                    ValueId::new(id::DOOR_LOCK, ep, "targetMode"),
                    json!(if command == "lock" { 255 } else { 0 }),
                ))
            } else {
                Ok((ValueId::new(id::LOCK, ep, "locked"), json!(command == "lock")))
            }
        }
        ("identify", "identify") => Ok((ValueId::new(id::INDICATOR, ep, "identify"), json!(true))),
        _ => Err((
            code::UNSUPPORTED_COMMAND,
            format!("{capability} has no command {command} here"),
        )),
    }
}

fn hs_to_hex(h: f64, s: f64) -> String {
    let (h, s) = (h.rem_euclid(360.0) / 60.0, (s / 100.0).clamp(0.0, 1.0));
    let c = s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = 1.0 - c;
    format!(
        "{:02x}{:02x}{:02x}",
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8
    )
}

fn xy_to_hex(x: f64, y: f64) -> String {
    if y <= 0.0 {
        return "ffffff".into();
    }
    let (bx, by, bz) = (x / y, 1.0, (1.0 - x - y) / y);
    let r = bx * 3.2406 - by * 1.5372 - bz * 0.4986;
    let g = -bx * 0.9689 + by * 1.8758 + bz * 0.0415;
    let b = bx * 0.0557 - by * 0.2040 + bz * 1.0570;
    let max = r.max(g).max(b).max(1e-9);
    let gamma = |c: f64| {
        let c = (c / max).clamp(0.0, 1.0);
        if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    format!(
        "{:02x}{:02x}{:02x}",
        (gamma(r) * 255.0).round() as u8,
        (gamma(g) * 255.0).round() as u8,
        (gamma(b) * 255.0).round() as u8
    )
}

/// The value that reports what a written value asked for (`targetValue` → `currentValue`).
pub fn current_of(asked: &ValueId) -> ValueId {
    let property = match asked.property.as_str() {
        Some("targetValue") => Prop::name("currentValue"),
        Some("targetMode") => Prop::name("currentMode"),
        _ => asked.property.clone(),
    };
    ValueId {
        property,
        ..asked.clone()
    }
}

/// Whether a reported value confirms what a command asked for.
pub fn confirms(asked: &ValueId, value: &Value, reported_vid: &ValueId, reported: &Value) -> bool {
    if &current_of(asked) != reported_vid {
        return false;
    }
    match (value, reported) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap_or(-1.0), b.as_f64().unwrap_or(-2.0));
            // 255 asks for the last level: any level on confirms it.
            (a == 255.0 && b > 0.0) || (a - b).abs() < 0.51
        }
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zwsm_driver::node::ValueSlot;
    use zwsm_proto::value::Metadata;

    fn node_with(values: &[(ValueId, Value, Metadata)]) -> Node {
        let mut n = Node::new(5);
        for (vid, v, m) in values {
            n.values.insert(
                vid.clone(),
                ValueSlot {
                    value: Some(v.clone()),
                    metadata: Some(m.clone()),
                    updated_ms: 1,
                },
            );
        }
        n
    }

    #[test]
    fn a_dimmer_is_onoff_and_level_with_percent() {
        let cur = ValueId::new(id::MULTILEVEL_SWITCH, 0, "currentValue");
        let n = node_with(&[
            (cur.clone(), json!(99), Metadata::read_only_level()),
            (
                ValueId::new(id::MULTILEVEL_SWITCH, 0, "targetValue"),
                json!(99),
                Metadata::level(),
            ),
        ]);
        let d = device(&n, 0xe5d245bf, "zwave");
        let caps: Vec<&str> = d.parts[0]
            .capabilities
            .iter()
            .map(|c| c.capability.as_str())
            .collect();
        assert!(caps.contains(&"onoff") && caps.contains(&"level"));
        let r = readings(&n, &cur, &json!(49));
        assert!(
            r.iter()
                .any(|(_, c, v, d)| *c == "level" && *v == "level" && *d == Data::Number(49.0))
        );
        let (vid, v) = command(
            &n,
            0,
            "level",
            "set_level",
            &BTreeMap::from([("level".to_string(), Data::Number(50.0))]),
        )
        .unwrap();
        assert_eq!(vid.property, Prop::name("targetValue"));
        assert_eq!(v, json!(50));
        assert!(confirms(&vid, &v, &cur, &json!(50)));
        assert!(!confirms(&vid, &v, &cur, &json!(20)));
    }

    #[test]
    fn energy_is_watt_hours_and_motion_is_occupancy() {
        let kwh = ValueId::with_key(id::METER, 0, "value", 0x01_00_01u32);
        let motion = ValueId::with_key(
            id::NOTIFICATION,
            0,
            Prop::name("Home Security"),
            Prop::name("Motion sensor status"),
        );
        let n = node_with(&[
            (kwh.clone(), json!(1.5), Metadata::read_only_number().unit("kWh")),
            (motion.clone(), json!(0), Metadata::read_only_uint8()),
        ]);
        assert_eq!(readings(&n, &kwh, &json!(1.5))[0].3, Data::Number(1500.0));
        assert_eq!(readings(&n, &motion, &json!(8))[0].3, Data::Bool(true));
        assert_eq!(readings(&n, &motion, &json!(0))[0].3, Data::Bool(false));
        assert_eq!(device_id(0xe5d245bf, 5), "e5d245bf-5");
    }

    /// A node with the values the Meter Reports `reports` set (endpoint, report parameters as
    /// the Meter command class lays them out), and those values' ids in that order.
    fn metered(reports: &[(u8, &[u8])]) -> (Node, Vec<ValueId>) {
        let values: Vec<(ValueId, Value, Metadata)> = reports
            .iter()
            .map(|(ep, p)| {
                let (key, v, m) = sensor::meter_report(p, 4).unwrap();
                (ValueId::with_key(id::METER, *ep, "value", key), v, m)
            })
            .collect();
        let mut n = node_with(&values);
        for (ep, _) in reports {
            n.cache
                .endpoints
                .entry(*ep)
                .or_insert_with(|| zwsm_driver::node::Endpoint::new(*ep));
        }
        (n, values.into_iter().map(|(v, _, _)| v).collect())
    }

    /// Every reading of the node's values: (part, capability, value, data).
    fn all_readings(n: &Node) -> Vec<(String, &'static str, &'static str, Data)> {
        n.values
            .iter()
            .filter_map(|(vid, s)| Some(readings(n, vid, s.value.as_ref()?)))
            .flatten()
            .collect()
    }

    fn part_caps<'a>(d: &'a Device, part: &str) -> Vec<&'a PartCapability> {
        d.parts
            .iter()
            .find(|p| p.part == part)
            .map(|p| p.capabilities.iter().collect())
            .unwrap_or_default()
    }

    fn cap<'a>(d: &'a Device, part: &str, capability: &str) -> Option<&'a PartCapability> {
        part_caps(d, part)
            .into_iter()
            .find(|c| c.capability == capability)
    }

    // Meter Reports (first byte: scale bit 2, rate type, meter type; second: precision, scale
    // bits 1-0, size; then the value and a delta time of 0).
    /// Electric, import, kWh: 123.45 kWh.
    const ELECTRIC_IMPORT_KWH: &[u8] = &[0x21, 0x44, 0x00, 0x00, 0x30, 0x39, 0x00, 0x00];
    /// Electric, export, kWh: 12.34 kWh.
    const ELECTRIC_EXPORT_KWH: &[u8] = &[0x41, 0x44, 0x00, 0x00, 0x04, 0xd2, 0x00, 0x00];
    /// Electric, import, W: 123.4 W.
    const ELECTRIC_IMPORT_W: &[u8] = &[0x21, 0x32, 0x04, 0xd2, 0x00, 0x00];
    /// Electric, export, W: 20.1 W.
    const ELECTRIC_EXPORT_W: &[u8] = &[0x41, 0x32, 0x00, 0xc9, 0x00, 0x00];
    /// Gas, m³: 1,234.567 m³.
    const GAS_M3: &[u8] = &[0x22, 0x64, 0x00, 0x12, 0xd6, 0x87, 0x00, 0x00];
    /// Gas, ft³: 100.00 ft³.
    const GAS_FT3: &[u8] = &[0x22, 0x4c, 0x00, 0x00, 0x27, 0x10, 0x00, 0x00];
    /// Water, US gallons: 1,234.5 gal.
    const WATER_GAL: &[u8] = &[0x23, 0x34, 0x00, 0x00, 0x30, 0x39, 0x00, 0x00];
    /// Water, m³: 12.345 m³.
    const WATER_M3: &[u8] = &[0x23, 0x64, 0x00, 0x00, 0x30, 0x39, 0x00, 0x00];
    /// Heating, kWh: 1,234.56 kWh.
    const HEATING_KWH: &[u8] = &[0x24, 0x44, 0x00, 0x01, 0xe2, 0x40, 0x00, 0x00];
    /// Cooling, kWh: 123.45 kWh.
    const COOLING_KWH: &[u8] = &[0x25, 0x44, 0x00, 0x00, 0x30, 0x39, 0x00, 0x00];

    #[test]
    fn an_electric_meter_counts_import_and_export_on_one_part() {
        let (n, _) = metered(&[
            (0, ELECTRIC_IMPORT_KWH),
            (0, ELECTRIC_EXPORT_KWH),
            (0, ELECTRIC_IMPORT_W),
            (0, ELECTRIC_EXPORT_W),
        ]);
        let d = device(&n, 1, "zwave");
        assert_eq!(
            cap(&d, "main", "energy_meter").map(|c| c.values.clone()),
            Some(vec!["exported".to_string()])
        );
        assert_eq!(
            cap(&d, "main", "power_measurement").map(|c| c.values.clone()),
            Some(vec!["power".to_string()])
        );
        let r = all_readings(&n);
        let energy: Vec<_> = r.iter().filter(|x| x.1 == "energy_meter").collect();
        assert_eq!(energy.len(), 2);
        assert!(energy.contains(&&(
            "main".to_string(),
            "energy_meter",
            "imported",
            Data::Number(123_450.0)
        )));
        assert!(energy.contains(&&(
            "main".to_string(),
            "energy_meter",
            "exported",
            Data::Number(12_340.0)
        )));
        // The power is what it draws less what it returns, from either side's report.
        let power: Vec<_> = r.iter().filter(|x| x.2 == "power").map(|x| x.3.clone()).collect();
        assert_eq!(power, [Data::Number(103.3), Data::Number(103.3)]);
        assert_eq!(d.kind, None);
    }

    #[test]
    fn power_out_turns_its_sign_and_waits_for_both_sides() {
        // Export alone: below zero.
        let (n, vids) = metered(&[(0, ELECTRIC_EXPORT_W)]);
        assert_eq!(
            readings(&n, &vids[0], &json!(20.1)),
            [(
                "main".to_string(),
                "power_measurement",
                "power",
                Data::Number(-20.1)
            )]
        );
        assert_eq!(
            readings(&n, &vids[0], &json!(0.0)),
            [(
                "main".to_string(),
                "power_measurement",
                "power",
                Data::Number(0.0)
            )]
        );
        // Import alone: as it comes, also below zero where the device says so.
        let (n, vids) = metered(&[(0, ELECTRIC_IMPORT_W)]);
        assert_eq!(readings(&n, &vids[0], &json!(-42.5))[0].3, Data::Number(-42.5));
        // Both told, the export not yet heard: nothing until it is.
        let (mut n, vids) = metered(&[(0, ELECTRIC_IMPORT_W), (0, ELECTRIC_EXPORT_W)]);
        if let Some(s) = n.values.get_mut(&vids[1]) {
            s.value = None;
        }
        assert!(readings(&n, &vids[0], &json!(123.4)).is_empty());
        if let Some(s) = n.values.get_mut(&vids[1]) {
            s.value = Some(json!(150.0));
        }
        // The import's change with the export's last value, and the export's with the import's.
        assert_eq!(readings(&n, &vids[0], &json!(100.0))[0].3, Data::Number(-50.0));
        assert_eq!(readings(&n, &vids[1], &json!(23.4))[0].3, Data::Number(100.0));
    }

    #[test]
    fn an_export_meter_alone_reports_exported_and_no_imported() {
        let (n, _) = metered(&[(0, ELECTRIC_EXPORT_KWH)]);
        let d = device(&n, 1, "zwave");
        assert_eq!(
            cap(&d, "main", "energy_meter").map(|c| c.values.clone()),
            Some(vec!["exported".to_string()])
        );
        assert_eq!(
            all_readings(&n),
            [(
                "main".to_string(),
                "energy_meter",
                "exported",
                Data::Number(12_340.0)
            )]
        );
    }

    #[test]
    fn gas_water_and_heat_meters_have_their_capabilities_and_kinds() {
        let (n, _) = metered(&[(0, GAS_M3)]);
        let d = device(&n, 1, "zwave");
        assert!(cap(&d, "main", "gas_meter").is_some());
        assert!(cap(&d, "main", "energy_meter").is_none());
        assert_eq!(d.kind.as_deref(), Some("gas_meter"));
        assert_eq!(
            all_readings(&n),
            [(
                "main".to_string(),
                "gas_meter",
                "volume",
                Data::Number(1_234_567.0)
            )]
        );
        // 100 ft³ are 2,831.68 L, in whole litres.
        let (n, _) = metered(&[(0, GAS_FT3)]);
        assert_eq!(all_readings(&n)[0].3, Data::Number(2_832.0));

        let (n, _) = metered(&[(0, WATER_GAL)]);
        let d = device(&n, 1, "zwave");
        assert!(cap(&d, "main", "water_meter").is_some());
        assert_eq!(d.kind.as_deref(), Some("water_meter"));
        // 1,234.5 US gal are 4,673.09 L, to a tenth.
        assert_eq!(
            all_readings(&n),
            [("main".to_string(), "water_meter", "volume", Data::Number(4_673.1))]
        );
        let (n, _) = metered(&[(0, WATER_M3)]);
        assert_eq!(all_readings(&n)[0].3, Data::Number(12_345.0));

        let (n, _) = metered(&[(0, HEATING_KWH)]);
        let d = device(&n, 1, "zwave");
        assert!(cap(&d, "main", "heat_meter").is_some());
        assert!(cap(&d, "main", "energy_meter").is_none());
        assert_eq!(d.kind.as_deref(), Some("heat_meter"));
        assert_eq!(
            all_readings(&n),
            [(
                "main".to_string(),
                "heat_meter",
                "energy",
                Data::Number(1_234_560.0)
            )]
        );
    }

    /// `n` as a device of generic class `generic` (0x31 is Meter), specific `specific`.
    fn of_class(mut n: Node, generic: u8, specific: u8) -> Node {
        if let Some(root) = n.cache.endpoints.get_mut(&0) {
            root.generic = generic;
            root.specific = specific;
        }
        n
    }

    #[test]
    fn a_meter_with_electric_energy_is_a_power_meter() {
        // A meter (generic class 0x31) with an electric energy meter, import or export alone, or
        // beside a heating meter.
        for reports in [
            &[(0, ELECTRIC_IMPORT_KWH), (0, ELECTRIC_IMPORT_W)][..],
            &[(0, ELECTRIC_EXPORT_KWH)][..],
            &[(0, ELECTRIC_IMPORT_KWH), (0, HEATING_KWH)][..],
        ] {
            let (n, _) = metered(reports);
            let d = device(&of_class(n, 0x31, 0x01), 1, "zwave");
            assert_eq!(d.kind.as_deref(), Some("power_meter"));
        }
        // A medium's kind comes first.
        let (n, _) = metered(&[(0, HEATING_KWH)]);
        let d = device(&of_class(n, 0x31, 0x01), 1, "zwave");
        assert_eq!(d.kind.as_deref(), Some("heat_meter"));
        // A meter of power alone is none, nor is an energy meter of another class (a plug's).
        let (n, _) = metered(&[(0, ELECTRIC_IMPORT_W)]);
        assert_eq!(device(&of_class(n, 0x31, 0x01), 1, "zwave").kind, None);
        let (n, _) = metered(&[(0, ELECTRIC_IMPORT_KWH)]);
        assert_eq!(device(&of_class(n, 0x10, 0x01), 1, "zwave").kind, None);
    }

    #[test]
    fn an_electric_and_a_heat_meter_on_one_endpoint_keep_their_own_values() {
        let (n, _) = metered(&[(0, ELECTRIC_IMPORT_KWH), (0, HEATING_KWH)]);
        let d = device(&n, 1, "zwave");
        assert!(cap(&d, "main", "energy_meter").is_some());
        // A part has one medium: the heat is on a part of its own.
        assert!(cap(&d, "main", "heat_meter").is_none());
        assert!(cap(&d, "main_heat", "heat_meter").is_some());
        // Two media: the core asks what it is.
        assert_eq!(d.kind, None);
        let r = all_readings(&n);
        assert_eq!(r.len(), 2);
        assert!(r.contains(&(
            "main".to_string(),
            "energy_meter",
            "imported",
            Data::Number(123_450.0)
        )));
        assert!(r.contains(&(
            "main_heat".to_string(),
            "heat_meter",
            "energy",
            Data::Number(1_234_560.0)
        )));
    }

    #[test]
    fn each_medium_beside_another_is_a_part_of_its_own() {
        let (n, _) = metered(&[
            (0, ELECTRIC_IMPORT_KWH),
            (0, GAS_M3),
            (0, WATER_GAL),
            (0, HEATING_KWH),
            (2, ELECTRIC_IMPORT_W),
            (2, HEATING_KWH),
        ]);
        let d = device(&n, 1, "zwave");
        let ids: Vec<&str> = d.parts.iter().map(|p| p.part.as_str()).collect();
        assert_eq!(
            ids,
            ["main", "main_gas", "main_water", "main_heat", "ep2", "ep2_heat"]
        );
        for c in ["gas_meter", "water_meter", "heat_meter"] {
            assert!(cap(&d, "main", c).is_none(), "{c}");
        }
        assert!(cap(&d, "ep2", "heat_meter").is_none());
        for (part, label, kind) in [
            ("main_gas", "Gas", "gas_meter"),
            ("main_water", "Water", "water_meter"),
            ("main_heat", "Heat", "heat_meter"),
            ("ep2_heat", "Heat", "heat_meter"),
        ] {
            let p = d.parts.iter().find(|p| p.part == part).unwrap();
            assert_eq!(p.label.as_deref(), Some(label));
            assert_eq!(p.kind.as_deref(), Some(kind));
            let caps: Vec<&str> = p.capabilities.iter().map(|c| c.capability.as_str()).collect();
            assert_eq!(caps, [kind]);
        }
        let r = all_readings(&n);
        for x in [
            (
                "main".to_string(),
                "energy_meter",
                "imported",
                Data::Number(123_450.0),
            ),
            (
                "main_gas".to_string(),
                "gas_meter",
                "volume",
                Data::Number(1_234_567.0),
            ),
            (
                "main_water".to_string(),
                "water_meter",
                "volume",
                Data::Number(4_673.1),
            ),
            (
                "main_heat".to_string(),
                "heat_meter",
                "energy",
                Data::Number(1_234_560.0),
            ),
            (
                "ep2".to_string(),
                "power_measurement",
                "power",
                Data::Number(123.4),
            ),
            (
                "ep2_heat".to_string(),
                "heat_meter",
                "energy",
                Data::Number(1_234_560.0),
            ),
        ] {
            assert!(r.contains(&x), "{x:?}");
        }
        assert_eq!(r.len(), 6);
        // Gas and water without electricity are two media too.
        let (n, _) = metered(&[(0, GAS_M3), (0, WATER_M3)]);
        let d = device(&n, 1, "zwave");
        assert!(cap(&d, "main_gas", "gas_meter").is_some());
        assert!(cap(&d, "main_water", "water_meter").is_some());
        assert!(cap(&d, "main", "gas_meter").is_none());
        // Commands to a meter's part of its own are refused by its capability.
        use homesm_protocol::code::UNSUPPORTED_COMMAND;
        for part in ["main_gas", "main_water", "ep2_heat", "main_cooling"] {
            assert_eq!(
                command_endpoint(part, "onoff", "turn_on"),
                Err((
                    UNSUPPORTED_COMMAND,
                    "onoff has no command turn_on here".to_string()
                )),
                "{part}"
            );
        }
        assert_eq!(command_endpoint("main", "onoff", "turn_on"), Ok(0));
        assert_eq!(command_endpoint("ep3", "onoff", "turn_on"), Ok(3));
        for part in ["button_1", "main_x", "x_gas"] {
            assert_eq!(
                command_endpoint(part, "onoff", "turn_on"),
                Err((UNSUPPORTED_COMMAND, format!("the device has no part {part}"))),
                "{part}"
            );
        }
    }

    #[test]
    fn cooling_is_a_reading_of_its_own_never_energy() {
        let (n, _) = metered(&[(0, HEATING_KWH), (0, COOLING_KWH), (2, COOLING_KWH)]);
        let d = device(&n, 1, "zwave");
        let cooling = d.parts.iter().find(|p| p.part == "main_cooling").unwrap();
        assert_eq!(cooling.label.as_deref(), Some("Cooling"));
        assert_eq!(cooling.capabilities.len(), 1);
        assert_eq!(cooling.capabilities[0].capability, "reading");
        assert_eq!(cooling.capabilities[0].values, ["energy_total"]);
        assert!(d.parts.iter().any(|p| p.part == "ep2_cooling"));
        // An endpoint with only a cooling meter has no part of its own beside it.
        assert!(!d.parts.iter().any(|p| p.part == "ep2"));
        assert!(cap(&d, "main", "energy_meter").is_none());
        assert_eq!(d.kind, None);
        let r = all_readings(&n);
        assert!(r.contains(&(
            "main_cooling".to_string(),
            "reading",
            "energy_total",
            Data::Number(123_450.0)
        )));
        assert!(r.contains(&(
            "ep2_cooling".to_string(),
            "reading",
            "energy_total",
            Data::Number(123_450.0)
        )));
        assert!(!r.iter().any(|x| x.1 == "energy_meter"));
    }

    #[test]
    fn other_electric_scales_stay_unmapped() {
        // kVAh (scale 1), pulse count (3), power factor (6), kVarh (7 with a second scale of 1),
        // a gas meter's pulse count, and electric kWh and W of rate type 3 (reserved).
        let (n, _) = metered(&[
            (0, &[0x21, 0x0c, 0x00, 0x00, 0x30, 0x39]),
            (0, &[0x21, 0x1c, 0x00, 0x00, 0x30, 0x39]),
            (0, &[0xa1, 0x31, 0x5f]),
            (0, &[0xa1, 0x19, 0x05, 0x00, 0x00, 0x01]),
            (0, &[0x22, 0x1c, 0x00, 0x00, 0x30, 0x39]),
            (0, &[0x61, 0x44, 0x00, 0x00, 0x30, 0x39]),
            (0, &[0x61, 0x32, 0x04, 0xd2]),
        ]);
        assert!(all_readings(&n).is_empty());
        let d = device(&n, 1, "zwave");
        for c in ["energy_meter", "power_measurement", "gas_meter"] {
            assert!(cap(&d, "main", c).is_none(), "{c}");
        }
        assert_eq!(d.kind, None);
    }

    #[test]
    fn scene_keys_become_button_events() {
        let vid = ValueId::with_key(id::CENTRAL_SCENE, 0, "scene", Prop::name("002"));
        assert_eq!(
            button_event(&vid, &json!(0)).map(|(p, e, _)| (p, e)),
            Some(("button_2".to_string(), "pressed"))
        );
        let (_, e, d) = button_event(&vid, &json!(3)).unwrap();
        assert_eq!(e, "multi_pressed");
        assert_eq!(d.unwrap()["count"], Data::Number(2.0));
    }
}
