//! Home Assistant MQTT discovery, as zeesm publishes it: per network a bridge device (its
//! connection, version, an inclusion switch, restart and route rebuilding), and the nodes'
//! devices connected through it (`via_device`). Discovery topics are
//! `<prefix>/<component>/zwsm_<network>_node<n>/<object>/config`, so that networks never share
//! one; the nodes' device identifiers and unique IDs keep zwave-js-ui's forms
//! (`zwavejs2mqtt_<home>_node<n>`, `..._Node<n>_<object id>`), which the home ID already makes
//! distinct per network, so that Home Assistant keeps devices that move from it. Every record
//! carries `origin`.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use zwsm_driver::Node;
use zwsm_proto::cc::id;
use zwsm_proto::value::{Metadata, Prop, ValueId, ValueType};

use super::sanitize;

fn object_id(s: &str) -> String {
    sanitize(&s.replace('/', "_")).to_lowercase()
}

/// A multilevel sensor's Home Assistant device class and state class.
fn sensor_class(label: &str) -> Option<(&'static str, &'static str)> {
    Some(match label {
        "Air temperature"
        | "Water temperature"
        | "Soil temperature"
        | "Target temperature"
        | "Boiler water temperature"
        | "Domestic hot water temperature"
        | "Outside temperature"
        | "Exhaust temperature"
        | "Return Air temperature"
        | "Supply Air temperature"
        | "Condenser Coil temperature"
        | "Evaporator Coil temperature"
        | "Liquid Line temperature"
        | "Discharge Line temperature"
        | "Defrost temperature" => ("temperature", "measurement"),
        "Humidity" => ("humidity", "measurement"),
        "Illuminance" => ("illuminance", "measurement"),
        "Power" => ("power", "measurement"),
        "Voltage" => ("voltage", "measurement"),
        "Current" => ("current", "measurement"),
        "Atmospheric pressure" | "Barometric pressure" => ("atmospheric_pressure", "measurement"),
        "Carbon dioxide (CO₂) level" => ("carbon_dioxide", "measurement"),
        "Carbon monoxide (CO) level" => ("carbon_monoxide", "measurement"),
        "Particulate Matter 2.5" => ("pm25", "measurement"),
        "Particulate Matter 10" => ("pm10", "measurement"),
        "Volatile Organic Compound level" => ("volatile_organic_compounds", "measurement"),
        "Distance" => ("distance", "measurement"),
        "Weight" => ("weight", "measurement"),
        "Moisture" => ("moisture", "measurement"),
        "Frequency" => ("frequency", "measurement"),
        "Sound pressure" | "Loudness" => ("sound_pressure", "measurement"),
        _ => return None,
    })
}

fn meter_class(unit: &str) -> Option<(&'static str, &'static str)> {
    Some(match unit {
        "kWh" => ("energy", "total_increasing"),
        "W" => ("power", "measurement"),
        "V" => ("voltage", "measurement"),
        "A" => ("current", "measurement"),
        "m³" | "ft³" => ("water", "total_increasing"),
        "kVAh" => ("energy", "total_increasing"),
        "kVar" => ("reactive_power", "measurement"),
        _ => return None,
    })
}

fn binary_sensor_class(name: &str) -> Option<&'static str> {
    Some(match name {
        "Motion" => "motion",
        "Door/Window" => "door",
        "Water" => "moisture",
        "Smoke" => "smoke",
        "CO" => "carbon_monoxide",
        "CO2" => "gas",
        "Heat" => "heat",
        "Freeze" => "cold",
        "Tamper" => "tamper",
        "Tilt" => "garage_door",
        "Glass Break" => "safety",
        _ => return None,
    })
}

/// The entity of a notification variable when it is a two-state sensor: device class and the
/// states that mean "on".
fn notification_binary(notification: &str, variable: &str) -> Option<(&'static str, &'static [i64])> {
    Some(match (notification, variable) {
        ("Home Security", "Motion sensor status") => ("motion", &[7, 8]),
        ("Home Security", "Cover status") => ("tamper", &[3]),
        ("Access Control", "Door state") | ("Access Control", "Door state (simple)") => ("door", &[22]),
        ("Smoke Alarm", "Sensor status") => ("smoke", &[1, 2]),
        ("CO Alarm", "Sensor status") => ("carbon_monoxide", &[1, 2]),
        ("CO2 Alarm", "Sensor status") => ("gas", &[1, 2]),
        ("Heat Alarm", "Heat sensor status") => ("heat", &[1, 2]),
        ("Water Alarm", "Sensor status") => ("moisture", &[1, 2]),
        ("Power Management", "Mains status") => ("power", &[2]),
        _ => return None,
    })
}

/// Where a network publishes.
pub struct Where<'a> {
    /// The network's id.
    pub network: &'a str,
    pub home: u32,
    /// The network's base topic.
    pub base: &'a str,
    /// The gateway's name in `<base>/_CLIENTS/<client_id>`.
    pub client_id: &'a str,
    /// Home Assistant's discovery prefix.
    pub dprefix: &'a str,
}

impl Where<'_> {
    fn gateway_status(&self) -> String {
        format!("{}/_CLIENTS/{}/status", self.base, self.client_id)
    }
}

pub fn bridge_id(network: &str) -> String {
    format!("zwsm_{network}_bridge")
}

fn origin() -> Value {
    json!({ "name": "zwsm", "sw_version": env!("CARGO_PKG_VERSION") })
}

/// The bridge device of a network: its connection, version, an inclusion switch, and buttons
/// that restart the network and rebuild its routes.
pub fn bridge(w: &Where, title: &str) -> Vec<(String, Value)> {
    let id = bridge_id(w.network);
    let device = json!({
        "identifiers": [id],
        "name": title,
        "manufacturer": "zwsm",
        "model": "Z-Wave network",
        "sw_version": env!("CARGO_PKG_VERSION"),
    });
    let availability = json!([{ "topic": w.gateway_status(), "value_template": "{{'online' if value_json.value else 'offline'}}" }]);
    let b = w.base;
    let records = [
        (
            "binary_sensor",
            "connection",
            json!({
                "name": "Connection",
                "state_topic": format!("{b}/driver/status"),
                "payload_on": "true",
                "payload_off": "false",
                "device_class": "connectivity",
                "entity_category": "diagnostic",
            }),
        ),
        (
            "sensor",
            "version",
            json!({
                "name": "Version",
                "state_topic": format!("{b}/_CLIENTS/{}/version", w.client_id),
                "value_template": "{{ value_json.value }}",
                "entity_category": "diagnostic",
            }),
        ),
        (
            "switch",
            "inclusion",
            json!({
                "name": "Inclusion",
                "state_topic": format!("{b}/driver/inclusion"),
                "command_topic": format!("{b}/driver/inclusion/set"),
                "payload_on": "true",
                "payload_off": "false",
                "state_on": "true",
                "state_off": "false",
                "entity_category": "config",
            }),
        ),
        (
            "button",
            "restart",
            json!({
                "name": "Restart network",
                "command_topic": format!("{b}/driver/restart/set"),
                "payload_press": "restart",
                "device_class": "restart",
                "entity_category": "config",
            }),
        ),
        (
            "button",
            "rebuild_routes",
            json!({
                "name": "Rebuild routes",
                "command_topic": format!("{b}/driver/rebuild_routes/set"),
                "payload_press": "rebuild",
                "entity_category": "config",
            }),
        ),
    ];
    records
        .into_iter()
        .map(|(component, object, mut config)| {
            if let Some(o) = config.as_object_mut() {
                o.insert("unique_id".into(), json!(format!("{id}_{object}")));
                o.insert("object_id".into(), json!(format!("{id}_{object}")));
                o.insert("device".into(), device.clone());
                o.insert("availability".into(), availability.clone());
                o.insert("origin".into(), origin());
            }
            (format!("{}/{component}/{id}/{object}/config", w.dprefix), config)
        })
        .collect()
}

struct Ctx<'a> {
    node: &'a Node,
    home: u32,
    dprefix: &'a str,
    /// The node's discovery topic level: `zwsm_<network>_node<n>`.
    node_level: String,
    node_name: String,
    device: Value,
    availability: Value,
    topic: &'a dyn Fn(&ValueId) -> String,
    out: Vec<(String, Value)>,
    used: HashSet<String>,
}

impl Ctx<'_> {
    fn add(&mut self, component: &str, object: &str, mut config: Map<String, Value>, ep: u8) {
        let mut oid = object_id(object);
        if ep > 0 {
            oid = format!("{oid}_{ep}");
        }
        let mut unique = oid.clone();
        let mut i = 2;
        while !self.used.insert(format!("{component}_{unique}")) {
            unique = format!("{oid}_{i}");
            i += 1;
        }
        let topic = format!("{}/{component}/{}/{unique}/config", self.dprefix, self.node_level);
        config.insert(
            "unique_id".into(),
            json!(format!(
                "zwavejs2mqtt_0x{:08x}_Node{}_{unique}",
                self.home,
                self.node.id()
            )),
        );
        config.insert(
            "object_id".into(),
            json!(format!("{}_{unique}", self.node_name.to_lowercase())),
        );
        config.insert("device".into(), self.device.clone());
        config.insert("availability".into(), self.availability.clone());
        config.insert("availability_mode".into(), json!("all"));
        config.insert("origin".into(), origin());
        config
            .entry("value_template")
            .or_insert(json!("{{ value_json.value }}"));
        self.out.push((topic, Value::Object(config)));
    }

    fn t(&self, vid: &ValueId) -> String {
        (self.topic)(vid)
    }

    fn has(&self, vid: &ValueId) -> bool {
        self.node.metadata(vid).is_some()
    }
}

fn name_of(m: &Metadata, fallback: &str) -> String {
    m.label.as_deref().unwrap_or(fallback).to_string()
}

/// Every entity of a node: (discovery topic, configuration).
pub fn entities(
    n: &Node,
    w: &Where,
    topic: &dyn Fn(&ValueId) -> String,
    node_topic: &str,
) -> Vec<(String, Value)> {
    let home = w.home;
    let node_name = sanitize(
        n.cache
            .name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&format!("nodeID_{}", n.id())),
    );
    let model = match (n.cache.manufacturer_id, n.cache.product_type, n.cache.product_id) {
        (Some(m), Some(t), Some(p)) => format!("0x{m:04x}-0x{t:04x}-0x{p:04x}"),
        _ => "Z-Wave device".to_string(),
    };
    let device = json!({
        "identifiers": [format!("zwavejs2mqtt_0x{home:08x}_node{}", n.id())],
        "manufacturer": n.cache.manufacturer_id.map(|m| format!("Manufacturer 0x{m:04x}")).unwrap_or_else(|| "Z-Wave".into()),
        "model": model,
        "name": n.cache.name.clone().unwrap_or_else(|| format!("nodeID_{}", n.id())),
        "sw_version": n.cache.firmware_versions.first(),
        "suggested_area": n.cache.location,
        "via_device": bridge_id(w.network),
    });
    let availability = json!([
        { "topic": format!("{node_topic}/status"), "value_template": "{{'true' if value_json.value else 'false'}}", "payload_available": "true", "payload_not_available": "false" },
        { "topic": w.gateway_status(), "value_template": "{{'online' if value_json.value else 'offline'}}" },
        { "topic": format!("{}/driver/status", w.base), "payload_available": "true", "payload_not_available": "false" },
    ]);
    let node_level = format!("zwsm_{}_node{}", w.network, n.id());
    let mut c = Ctx {
        node: n,
        home,
        dprefix: w.dprefix,
        node_level,
        node_name,
        device,
        availability,
        topic,
        out: Vec::new(),
        used: HashSet::new(),
    };
    let generic = n.root().generic;
    let specific = n.root().specific;

    for (vid, slot) in &n.values {
        let Some(m) = &slot.metadata else { continue };
        let ep = vid.endpoint;
        let prop = vid.property.as_str().unwrap_or("");
        match (vid.command_class, prop) {
            (id::BINARY_SWITCH, "currentValue") => {
                let mut cfg = Map::new();
                cfg.insert(
                    "name".into(),
                    json!(if ep > 0 {
                        format!("Switch {ep}")
                    } else {
                        "Switch".into()
                    }),
                );
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert(
                    "value_template".into(),
                    json!("{{ 'ON' if value_json.value else 'OFF' }}"),
                );
                cfg.insert(
                    "command_topic".into(),
                    json!(format!(
                        "{}/set",
                        c.t(&ValueId::new(id::BINARY_SWITCH, ep, "targetValue"))
                    )),
                );
                cfg.insert("payload_on".into(), json!("true"));
                cfg.insert("payload_off".into(), json!("false"));
                cfg.insert("state_on".into(), json!("ON"));
                cfg.insert("state_off".into(), json!("OFF"));
                c.add("switch", "switch", cfg, ep);
            }
            (id::MULTILEVEL_SWITCH, "currentValue") => {
                let target = format!(
                    "{}/set",
                    c.t(&ValueId::new(id::MULTILEVEL_SWITCH, ep, "targetValue"))
                );
                let is_cover = generic == 0x09 || (generic == 0x11 && matches!(specific, 0x05..=0x07));
                let mut cfg = Map::new();
                if is_cover {
                    cfg.insert("name".into(), json!("Cover"));
                    cfg.insert("position_topic".into(), json!(c.t(vid)));
                    cfg.insert("position_template".into(), json!("{{ value_json.value }}"));
                    cfg.insert("set_position_topic".into(), json!(target));
                    cfg.insert("position_open".into(), json!(99));
                    cfg.insert("position_closed".into(), json!(0));
                    cfg.insert("command_topic".into(), json!(target));
                    cfg.insert("payload_open".into(), json!("99"));
                    cfg.insert("payload_close".into(), json!("0"));
                    cfg.insert("payload_stop".into(), Value::Null);
                    c.add("cover", "position", cfg, ep);
                } else {
                    let hex = ValueId::new(id::COLOR_SWITCH, ep, "hexColor");
                    cfg.insert(
                        "name".into(),
                        json!(if ep > 0 {
                            format!("Light {ep}")
                        } else {
                            "Light".into()
                        }),
                    );
                    cfg.insert("state_topic".into(), json!(c.t(vid)));
                    cfg.insert(
                        "state_value_template".into(),
                        json!("{{ 'ON' if value_json.value > 0 else 'OFF' }}"),
                    );
                    cfg.insert("command_topic".into(), json!(target));
                    cfg.insert("on_command_type".into(), json!("brightness"));
                    cfg.insert("payload_off".into(), json!("0"));
                    cfg.insert("brightness_state_topic".into(), json!(c.t(vid)));
                    cfg.insert(
                        "brightness_value_template".into(),
                        json!("{{ value_json.value }}"),
                    );
                    cfg.insert("brightness_command_topic".into(), json!(target));
                    cfg.insert("brightness_scale".into(), json!(99));
                    if c.has(&hex) {
                        cfg.insert("rgb_state_topic".into(), json!(c.t(&hex)));
                        cfg.insert("rgb_value_template".into(), json!("{{ value_json.value[0:2] | int(base=16) }},{{ value_json.value[2:4] | int(base=16) }},{{ value_json.value[4:6] | int(base=16) }}"));
                        cfg.insert("rgb_command_topic".into(), json!(format!("{}/set", c.t(&hex))));
                        cfg.insert(
                            "rgb_command_template".into(),
                            json!("{{ '%02x%02x%02x' | format(red, green, blue) }}"),
                        );
                    }
                    c.add("light", "dimmer", cfg, ep);
                }
            }
            (id::MULTILEVEL_SENSOR, label) => {
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!(label));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                if let Some(u) = &m.unit {
                    cfg.insert("unit_of_measurement".into(), json!(u));
                }
                if let Some((dc, sc)) = sensor_class(label) {
                    cfg.insert("device_class".into(), json!(dc));
                    cfg.insert("state_class".into(), json!(sc));
                } else {
                    cfg.insert("state_class".into(), json!("measurement"));
                }
                c.add("sensor", label, cfg, ep);
            }
            (id::METER, "value") => {
                let label = name_of(m, "Meter");
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!(label));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                if let Some(u) = &m.unit {
                    cfg.insert("unit_of_measurement".into(), json!(u));
                    if let Some((dc, sc)) = meter_class(u) {
                        cfg.insert("device_class".into(), json!(dc));
                        cfg.insert("state_class".into(), json!(sc));
                    }
                }
                c.add("sensor", &label.replace(['[', ']'], ""), cfg, ep);
            }
            (id::BINARY_SENSOR, name) => {
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!(name_of(m, name)));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert(
                    "value_template".into(),
                    json!("{{ 'ON' if value_json.value else 'OFF' }}"),
                );
                if let Some(dc) = binary_sensor_class(name) {
                    cfg.insert("device_class".into(), json!(dc));
                }
                c.add("binary_sensor", name, cfg, ep);
            }
            (id::NOTIFICATION, notification) => {
                let Some(variable) = vid.property_key.as_ref().and_then(Prop::as_str) else {
                    continue;
                };
                let mut cfg = Map::new();
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                match notification_binary(notification, variable) {
                    Some((dc, on)) => {
                        cfg.insert("name".into(), json!(variable));
                        let list = on.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ");
                        cfg.insert(
                            "value_template".into(),
                            json!(format!(
                                "{{{{ 'ON' if value_json.value in [{list}] else 'OFF' }}}}"
                            )),
                        );
                        cfg.insert("device_class".into(), json!(dc));
                        c.add("binary_sensor", &format!("{notification}_{variable}"), cfg, ep);
                    }
                    None => {
                        cfg.insert("name".into(), json!(format!("{notification}: {variable}")));
                        let map: Map<String, Value> =
                            m.states.iter().map(|(k, l)| (k.to_string(), json!(l))).collect();
                        cfg.insert(
                            "value_template".into(),
                            json!(format!(
                                "{{{{ {} [value_json.value | string] | default(value_json.value) }}}}",
                                Value::Object(map)
                            )),
                        );
                        c.add("sensor", &format!("{notification}_{variable}"), cfg, ep);
                    }
                }
            }
            (id::BATTERY, "level") => {
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!("Battery level"));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert("unit_of_measurement".into(), json!("%"));
                cfg.insert("device_class".into(), json!("battery"));
                cfg.insert("state_class".into(), json!("measurement"));
                cfg.insert("entity_category".into(), json!("diagnostic"));
                c.add("sensor", "battery_level", cfg, ep);
            }
            (id::BATTERY, "isLow") => {
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!("Battery low"));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert(
                    "value_template".into(),
                    json!("{{ 'ON' if value_json.value else 'OFF' }}"),
                );
                cfg.insert("device_class".into(), json!("battery"));
                cfg.insert("entity_category".into(), json!("diagnostic"));
                c.add("binary_sensor", "battery_low", cfg, ep);
            }
            (id::DOOR_LOCK, "currentMode") => {
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!("Lock"));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert(
                    "value_template".into(),
                    json!("{{ 'LOCKED' if value_json.value == 255 else 'UNLOCKED' }}"),
                );
                cfg.insert(
                    "command_topic".into(),
                    json!(format!(
                        "{}/set",
                        c.t(&ValueId::new(id::DOOR_LOCK, ep, "targetMode"))
                    )),
                );
                cfg.insert("payload_lock".into(), json!("255"));
                cfg.insert("payload_unlock".into(), json!("0"));
                c.add("lock", "lock", cfg, ep);
            }
            (id::LOCK, "locked") => {
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!("Lock"));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert(
                    "value_template".into(),
                    json!("{{ 'LOCKED' if value_json.value else 'UNLOCKED' }}"),
                );
                cfg.insert("command_topic".into(), json!(format!("{}/set", c.t(vid))));
                cfg.insert("payload_lock".into(), json!("true"));
                cfg.insert("payload_unlock".into(), json!("false"));
                c.add("lock", "lock", cfg, ep);
            }
            (id::THERMOSTAT_MODE, "mode") => {
                let modes: Vec<(i64, String)> = m.states.iter().map(|(k, l)| (*k, l.to_string())).collect();
                let ha_mode = |label: &str| -> Option<&'static str> {
                    Some(match label {
                        "Off" => "off",
                        "Heat" => "heat",
                        "Cool" => "cool",
                        "Auto" => "auto",
                        "Dry" => "dry",
                        "Fan" => "fan_only",
                        "Auto changeover" => "heat_cool",
                        _ => return None,
                    })
                };
                let supported: Vec<(i64, &'static str)> = modes
                    .iter()
                    .filter_map(|(k, l)| ha_mode(l).map(|h| (*k, h)))
                    .collect();
                let to_ha: Map<String, Value> =
                    supported.iter().map(|(k, h)| (k.to_string(), json!(h))).collect();
                let from_ha: Map<String, Value> =
                    supported.iter().map(|(k, h)| (h.to_string(), json!(k))).collect();
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!("Thermostat"));
                cfg.insert(
                    "modes".into(),
                    json!(supported.iter().map(|(_, h)| *h).collect::<Vec<_>>()),
                );
                cfg.insert("mode_state_topic".into(), json!(c.t(vid)));
                cfg.insert(
                    "mode_state_template".into(),
                    json!(format!(
                        "{{{{ {} [value_json.value | string] | default('off') }}}}",
                        Value::Object(to_ha)
                    )),
                );
                cfg.insert("mode_command_topic".into(), json!(format!("{}/set", c.t(vid))));
                cfg.insert(
                    "mode_command_template".into(),
                    json!(format!("{{{{ {} [value] }}}}", Value::Object(from_ha))),
                );
                let sp = ValueId::with_key(id::THERMOSTAT_SETPOINT, ep, "setpoint", 1u32);
                if let Some(spm) = n.metadata(&sp) {
                    cfg.insert("temperature_state_topic".into(), json!(c.t(&sp)));
                    cfg.insert(
                        "temperature_state_template".into(),
                        json!("{{ value_json.value }}"),
                    );
                    cfg.insert(
                        "temperature_command_topic".into(),
                        json!(format!("{}/set", c.t(&sp))),
                    );
                    if let (Some(lo), Some(hi)) = (spm.min, spm.max) {
                        cfg.insert("min_temp".into(), json!(lo));
                        cfg.insert("max_temp".into(), json!(hi));
                    }
                    cfg.insert("temp_step".into(), json!(0.5));
                }
                let temp = ValueId::new(id::MULTILEVEL_SENSOR, ep, Prop::name("Air temperature"));
                if c.has(&temp) {
                    cfg.insert("current_temperature_topic".into(), json!(c.t(&temp)));
                    cfg.insert(
                        "current_temperature_template".into(),
                        json!("{{ value_json.value }}"),
                    );
                }
                c.add("climate", "thermostat", cfg, ep);
            }
            (id::CENTRAL_SCENE, "scene") => {
                let key = vid
                    .property_key
                    .as_ref()
                    .map(|k| k.to_string())
                    .unwrap_or_default();
                let types: Vec<String> = m.states.iter().map(|(_, l)| l.to_string()).collect();
                let map: Map<String, Value> =
                    m.states.iter().map(|(k, l)| (k.to_string(), json!(l))).collect();
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!(format!("Scene {key}")));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert("event_types".into(), json!(types));
                cfg.insert(
                    "value_template".into(),
                    json!(format!(
                        "{{{{ {{\"event_type\": {} [value_json.value | string]}} | tojson }}}}",
                        Value::Object(map)
                    )),
                );
                c.add("event", &format!("scene_{key}"), cfg, ep);
            }
            (id::CONFIGURATION, _) => {
                let Some(param) = vid.property.as_num() else {
                    continue;
                };
                if !m.writeable || m.value_type != ValueType::Number {
                    continue;
                }
                let mut cfg = Map::new();
                cfg.insert("name".into(), json!(name_of(m, &format!("Param {param}"))));
                cfg.insert("state_topic".into(), json!(c.t(vid)));
                cfg.insert("command_topic".into(), json!(format!("{}/set", c.t(vid))));
                cfg.insert("entity_category".into(), json!("config"));
                cfg.insert("enabled_by_default".into(), json!(false));
                if m.states.is_empty() {
                    if let (Some(lo), Some(hi)) = (m.min, m.max) {
                        cfg.insert("min".into(), json!(lo));
                        cfg.insert("max".into(), json!(hi));
                    }
                    c.add("number", &format!("config_{param}"), cfg, ep);
                } else {
                    let options: Vec<String> = m.states.iter().map(|(_, l)| l.to_string()).collect();
                    let to_label: Map<String, Value> =
                        m.states.iter().map(|(k, l)| (k.to_string(), json!(l))).collect();
                    let to_value: Map<String, Value> =
                        m.states.iter().map(|(k, l)| (l.to_string(), json!(k))).collect();
                    cfg.insert("options".into(), json!(options));
                    cfg.insert(
                        "value_template".into(),
                        json!(format!(
                            "{{{{ {} [value_json.value | string] }}}}",
                            Value::Object(to_label)
                        )),
                    );
                    cfg.insert(
                        "command_template".into(),
                        json!(format!("{{{{ {} [value] }}}}", Value::Object(to_value))),
                    );
                    c.add("select", &format!("config_{param}"), cfg, ep);
                }
            }
            _ => {}
        }
    }
    c.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zwsm_driver::node::ValueSlot;

    #[test]
    fn a_switch_and_a_motion_sensor() {
        let mut n = Node::new(5);
        n.cache.name = Some("Hall plug".into());
        let cur = ValueId::new(id::BINARY_SWITCH, 0, "currentValue");
        n.values.insert(
            cur.clone(),
            ValueSlot {
                value: Some(json!(true)),
                metadata: Some(Metadata::read_only_boolean()),
                updated_ms: 1,
            },
        );
        let motion = ValueId::with_key(
            id::NOTIFICATION,
            0,
            Prop::name("Home Security"),
            Prop::name("Motion sensor status"),
        );
        n.values.insert(
            motion.clone(),
            ValueSlot {
                value: Some(json!(0)),
                metadata: Some(Metadata::read_only_uint8()),
                updated_ms: 1,
            },
        );
        let topic = |v: &ValueId| {
            format!(
                "zwave/Hall_plug/{}/{}/{}",
                v.command_class, v.endpoint, v.property
            )
        };
        let w = Where {
            network: "home",
            home: 0xe5d245bf,
            base: "zwave",
            client_id: "ZWAVE_GATEWAY-zwsm",
            dprefix: "homeassistant",
        };
        let e = entities(&n, &w, &topic, "zwave/Hall_plug");
        let sw = e
            .iter()
            .find(|(t, _)| t.starts_with("homeassistant/switch/"))
            .expect("a switch");
        assert_eq!(sw.0, "homeassistant/switch/zwsm_home_node5/switch/config");
        assert_eq!(sw.1["device"]["via_device"], "zwsm_home_bridge");
        assert_eq!(sw.1["origin"]["name"], "zwsm");
        assert_eq!(sw.1["unique_id"], "zwavejs2mqtt_0xe5d245bf_Node5_switch");
        assert_eq!(sw.1["command_topic"], "zwave/Hall_plug/37/0/targetValue/set");
        assert_eq!(sw.1["device"]["identifiers"][0], "zwavejs2mqtt_0xe5d245bf_node5");
        let bs = e
            .iter()
            .find(|(t, _)| t.starts_with("homeassistant/binary_sensor/"))
            .expect("a binary sensor");
        assert_eq!(bs.1["device_class"], "motion");
        assert_eq!(
            bs.1["value_template"],
            "{{ 'ON' if value_json.value in [7, 8] else 'OFF' }}"
        );
    }

    #[test]
    fn each_network_has_a_bridge_device() {
        let w = Where {
            network: "barn",
            home: 1,
            base: "zwsm/barn",
            client_id: "ZWAVE_GATEWAY-zwsm",
            dprefix: "homeassistant",
        };
        let b = bridge(&w, "Barn");
        let inc = b
            .iter()
            .find(|(t, _)| t == "homeassistant/switch/zwsm_barn_bridge/inclusion/config")
            .expect("an inclusion switch");
        assert_eq!(inc.1["command_topic"], "zwsm/barn/driver/inclusion/set");
        assert_eq!(inc.1["device"]["identifiers"][0], "zwsm_barn_bridge");
        assert_eq!(inc.1["unique_id"], "zwsm_barn_bridge_inclusion");
        assert!(
            b.iter()
                .any(|(t, _)| t == "homeassistant/button/zwsm_barn_bridge/restart/config")
        );
    }
}
