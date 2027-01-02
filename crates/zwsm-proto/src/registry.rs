//! The registries of names: multilevel sensor types and scales, meter types and scales,
//! notification types with their variables, states and events, indicators and their
//! properties, binary sensor types. Names as zwave-js-ui shows them.

pub struct ScaleDef {
    pub key: u8,
    pub label: &'static str,
    pub unit: Option<&'static str>,
}

pub struct SensorDef {
    pub key: u8,
    pub label: &'static str,
    pub scales: &'static [ScaleDef],
}

pub struct MeterDef {
    pub key: u8,
    pub name: &'static str,
    pub scales: &'static [ScaleDef],
}

pub struct NotificationStateDef {
    pub key: u8,
    pub label: &'static str,
    /// The kind of event parameter: `duration`, `commandclass`, `value`, `enum`.
    pub parameter: Option<&'static str>,
}

pub struct NotificationVariableDef {
    pub name: &'static str,
    /// Whether the variable goes back to idle (0).
    pub idle: bool,
    pub states: &'static [NotificationStateDef],
}

pub struct NotificationDef {
    pub key: u8,
    pub name: &'static str,
    pub variables: &'static [NotificationVariableDef],
    pub events: &'static [NotificationStateDef],
}

pub struct IndicatorPropertyDef {
    pub key: u8,
    pub label: &'static str,
    pub value_type: Option<&'static str>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub readonly: bool,
    pub expose: bool,
}

pub use super::registry_gen::{
    INDICATOR_PROPERTIES, INDICATORS, MANUFACTURERS, METERS, NOTIFICATIONS, SENSORS,
};

pub fn sensor(t: u8) -> Option<&'static SensorDef> {
    SENSORS.iter().find(|s| s.key == t)
}

/// "Air temperature", or "Unknown (0x..)" for a type not in the registry.
pub fn sensor_name(t: u8) -> String {
    sensor(t)
        .map(|s| s.label.to_string())
        .unwrap_or_else(|| format!("UNKNOWN (0x{t:02x})"))
}

pub fn sensor_scale(t: u8, scale: u8) -> Option<&'static ScaleDef> {
    sensor(t)?.scales.iter().find(|s| s.key == scale)
}

pub fn meter(t: u8) -> Option<&'static MeterDef> {
    METERS.iter().find(|m| m.key == t)
}

pub fn meter_scale(t: u8, scale: u8) -> Option<&'static ScaleDef> {
    meter(t)?.scales.iter().find(|s| s.key == scale)
}

pub fn notification(t: u8) -> Option<&'static NotificationDef> {
    NOTIFICATIONS.iter().find(|n| n.key == t)
}

/// The variable a notification event belongs to, with the state's definition.
pub fn notification_state(
    t: u8,
    event: u8,
) -> Option<(&'static NotificationVariableDef, &'static NotificationStateDef)> {
    let n = notification(t)?;
    for v in n.variables {
        if let Some(s) = v.states.iter().find(|s| s.key == event) {
            return Some((v, s));
        }
    }
    None
}

/// A notification event that is not a state (it has no idle).
pub fn notification_event(t: u8, event: u8) -> Option<&'static NotificationStateDef> {
    notification(t)?.events.iter().find(|e| e.key == event)
}

/// A manufacturer's name, by its Z-Wave manufacturer ID.
pub fn manufacturer_name(id: u16) -> Option<&'static str> {
    MANUFACTURERS
        .binary_search_by_key(&id, |(k, _)| *k)
        .ok()
        .and_then(|i| MANUFACTURERS.get(i))
        .map(|(_, n)| *n)
}

pub fn indicator_name(id: u8) -> Option<&'static str> {
    INDICATORS.iter().find(|(k, _)| *k == id).map(|(_, n)| *n)
}

pub fn indicator_property(id: u8) -> Option<&'static IndicatorPropertyDef> {
    INDICATOR_PROPERTIES.iter().find(|p| p.key == id)
}

/// Binary Sensor types (Binary Sensor Command Class).
pub fn binary_sensor_name(t: u8) -> &'static str {
    match t {
        0x01 => "General Purpose",
        0x02 => "Smoke",
        0x03 => "CO",
        0x04 => "CO2",
        0x05 => "Heat",
        0x06 => "Water",
        0x07 => "Freeze",
        0x08 => "Tamper",
        0x09 => "Aux",
        0x0A => "Door/Window",
        0x0B => "Tilt",
        0x0C => "Motion",
        0x0D => "Glass Break",
        0xFF => "Any",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registries_carry_the_known_names() {
        assert_eq!(sensor_name(0x01), "Air temperature");
        assert_eq!(sensor_scale(0x01, 0).and_then(|s| s.unit), Some("°C"));
        assert_eq!(meter(0x01).map(|m| m.name), Some("Electric"));
        assert_eq!(meter_scale(0x01, 2).and_then(|s| s.unit), Some("W"));
        let (var, state) = notification_state(0x07, 0x08).unwrap();
        assert_eq!(notification(0x07).unwrap().name, "Home Security");
        assert_eq!(var.name, "Motion sensor status");
        assert!(state.label.contains("Motion detection"));
        assert_eq!(indicator_name(0x50), Some("Node Identify"));
    }
}
