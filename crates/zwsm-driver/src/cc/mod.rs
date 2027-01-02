//! Command classes: what each one interviews, how its reports become values, and how values
//! are set. Every command class of the specification is decoded at least as a frame; these
//! modules give the ones that carry state their values.

pub mod alarm;
pub mod association;
pub mod basic;
pub mod color;
pub mod config;
pub mod info;
pub mod lock;
pub mod misc;
pub mod multi_channel;
pub mod notification;
pub mod scene;
pub mod sensor;
pub mod thermostat;
pub mod wake_up;

use std::time::Duration;

use serde_json::Value;
use zwsm_proto::cc::id;
use zwsm_proto::value::{Metadata, Prop, ValueId};

use crate::driver::{Driver, DriverError};
use crate::rx::RxMeta;
use crate::tx::{SendOptions, Sent, SupervisionStatus};

/// The handlers' view of one endpoint of a node.
pub struct Ctx<'a> {
    pub d: &'a Driver,
    pub node: u16,
    pub ep: u8,
    pub cc: u16,
}

impl<'a> Ctx<'a> {
    pub fn new(d: &'a Driver, node: u16, ep: u8, cc: u16) -> Self {
        Ctx { d, node, ep, cc }
    }

    pub fn version(&self) -> u8 {
        self.d
            .with_node(self.node, |n| n.version(self.ep, self.cc))
            .unwrap_or(0)
            .max(1)
    }

    pub fn version_of(&self, cc: u16) -> u8 {
        self.d
            .with_node(self.node, |n| n.version(self.ep, cc))
            .unwrap_or(0)
    }

    pub fn supports(&self, cc: u16) -> bool {
        self.d
            .with_node(self.node, |n| n.supports(self.ep, cc))
            .unwrap_or(false)
    }

    fn opts(&self) -> SendOptions {
        // During interviews and refreshes a sleeping node is awake; give it time.
        SendOptions::default()
    }

    /// Sends a Get and returns the report's parameters.
    pub async fn get(&self, payload: Vec<u8>, report: u8) -> Result<Vec<u8>, DriverError> {
        self.d
            .request(self.node, self.ep, payload, self.cc, report, self.opts())
            .await
    }

    /// Sends a Get and waits for a report whose parameters satisfy `m`.
    pub async fn get_where(
        &self,
        payload: Vec<u8>,
        report: u8,
        m: impl Fn(&[u8]) -> bool + Send + 'static,
    ) -> Result<Vec<u8>, DriverError> {
        self.d
            .request_matching(
                self.node,
                self.ep,
                payload,
                self.cc,
                Box::new(move |c, p| c == report && m(p)),
                self.opts(),
            )
            .await
            .map(|(_, p)| p)
    }

    /// A Set, supervised when the node supports Supervision.
    pub async fn set(&self, payload: Vec<u8>) -> Result<Sent, DriverError> {
        self.d
            .send(self.node, self.ep, payload, SendOptions::supervised())
            .await
    }

    pub async fn send(&self, payload: Vec<u8>) -> Result<Sent, DriverError> {
        self.d.send(self.node, self.ep, payload, self.opts()).await
    }

    pub fn vid(&self, property: impl Into<Prop>) -> ValueId {
        ValueId::new(self.cc, self.ep, property)
    }

    pub fn vid_key(&self, property: impl Into<Prop>, key: impl Into<Prop>) -> ValueId {
        ValueId::with_key(self.cc, self.ep, property, key)
    }

    pub fn update(&self, vid: ValueId, value: Value, meta: Option<Metadata>) {
        self.d.update_value(self.node, vid, value, meta);
    }

    pub fn define(&self, vid: ValueId, meta: Metadata) {
        self.d.define_value(self.node, vid, meta);
    }

    pub fn value(&self, vid: &ValueId) -> Option<Value> {
        self.d.value(self.node, vid)
    }

    /// An internal value (never shown): kept in the node's values without metadata.
    pub fn store_internal(&self, property: &'static str, value: Value) {
        self.d
            .store_internal(self.node, ValueId::new(self.cc, self.ep, property), value);
    }

    pub fn internal(&self, property: &'static str) -> Option<Value> {
        self.value(&ValueId::new(self.cc, self.ep, property))
    }
}

/// The receive-side view for report handlers.
pub struct Rx<'a> {
    pub d: &'a Driver,
    pub meta: &'a RxMeta,
    pub cc: u16,
}

impl<'a> Rx<'a> {
    pub fn vid(&self, property: impl Into<Prop>) -> ValueId {
        ValueId::new(self.cc, self.meta.endpoint, property)
    }

    pub fn vid_key(&self, property: impl Into<Prop>, key: impl Into<Prop>) -> ValueId {
        ValueId::with_key(self.cc, self.meta.endpoint, property, key)
    }

    pub fn update(&self, vid: ValueId, value: Value, meta: Option<Metadata>) {
        self.d.update_value(self.meta.node, vid, value, meta);
    }

    pub fn notify(&self, vid: ValueId, value: Value, meta: Option<Metadata>) {
        self.d.notify_value(self.meta.node, vid, value, meta);
    }

    pub fn event(&self, args: Value) {
        self.d.emit(crate::driver::Event::Notification {
            node_id: self.meta.node,
            endpoint: self.meta.endpoint,
            command_class: self.cc,
            args,
        });
    }

    pub fn version(&self) -> u8 {
        self.d
            .with_node(self.meta.node, |n| n.version(self.meta.endpoint, self.cc))
            .unwrap_or(0)
            .max(1)
    }

    pub fn internal(&self, property: &'static str) -> Option<Value> {
        self.d.value(
            self.meta.node,
            &ValueId::new(self.cc, self.meta.endpoint, property),
        )
    }

    pub fn store_internal(&self, property: &'static str, value: Value) {
        let vid = ValueId::new(self.cc, self.meta.endpoint, property);
        self.d.store_internal(self.meta.node, vid, value);
    }
}

/// A report or command from a node.
pub fn handle(d: &Driver, meta: &RxMeta, cc: u16, cmd: u8, p: &[u8]) {
    let rx = Rx { d, meta, cc };
    match cc {
        id::BASIC | id::BINARY_SWITCH | id::MULTILEVEL_SWITCH => basic::handle(&rx, cmd, p),
        id::VERSION | id::MANUFACTURER_SPECIFIC | id::ZWAVE_PLUS_INFO | id::NODE_NAMING => {
            info::handle(&rx, cmd, p)
        }
        id::WAKE_UP | id::BATTERY => wake_up::handle(&rx, cmd, p),
        id::MULTI_CHANNEL => multi_channel::handle(&rx, cmd, p),
        id::ASSOCIATION | id::MULTI_CHANNEL_ASSOCIATION | id::ASSOCIATION_GROUP_INFO => {
            association::handle(&rx, cmd, p)
        }
        id::BINARY_SENSOR | id::MULTILEVEL_SENSOR | id::METER => sensor::handle(&rx, cmd, p),
        id::NOTIFICATION => notification::handle(&rx, cmd, p),
        id::ALARM_SENSOR => alarm::handle(&rx, cmd, p),
        id::CENTRAL_SCENE | id::SCENE_ACTIVATION | id::SCENE_ACTUATOR_CONF | id::SCENE_CONTROLLER_CONF => {
            scene::handle(&rx, cmd, p)
        }
        id::CONFIGURATION => config::handle(&rx, cmd, p),
        id::COLOR_SWITCH => color::handle(&rx, cmd, p),
        id::DOOR_LOCK | id::LOCK => lock::handle(&rx, cmd, p),
        id::THERMOSTAT_MODE
        | id::THERMOSTAT_SETPOINT
        | id::THERMOSTAT_OPERATING_STATE
        | id::THERMOSTAT_FAN_MODE
        | id::THERMOSTAT_FAN_STATE
        | id::HUMIDITY_CONTROL_MODE
        | id::HUMIDITY_CONTROL_OPERATING_STATE
        | id::HUMIDITY_CONTROL_SETPOINT => thermostat::handle(&rx, cmd, p),
        _ => misc::handle(&rx, cmd, p),
    }
}

/// The interview of one command class on one endpoint.
pub async fn interview(d: &Driver, node: u16, ep: u8, cc: u16) -> Result<(), DriverError> {
    let c = Ctx::new(d, node, ep, cc);
    match cc {
        id::BASIC | id::BINARY_SWITCH | id::MULTILEVEL_SWITCH => basic::interview(&c).await,
        id::VERSION | id::MANUFACTURER_SPECIFIC | id::ZWAVE_PLUS_INFO | id::NODE_NAMING => {
            info::interview(&c).await
        }
        id::WAKE_UP | id::BATTERY => wake_up::interview(&c).await,
        id::MULTI_CHANNEL => multi_channel::interview(&c).await,
        id::ASSOCIATION | id::MULTI_CHANNEL_ASSOCIATION | id::ASSOCIATION_GROUP_INFO => {
            association::interview(&c).await
        }
        id::BINARY_SENSOR | id::MULTILEVEL_SENSOR | id::METER => sensor::interview(&c).await,
        id::NOTIFICATION => notification::interview(&c).await,
        id::ALARM_SENSOR => alarm::interview(&c).await,
        id::CENTRAL_SCENE | id::SCENE_ACTIVATION | id::SCENE_ACTUATOR_CONF | id::SCENE_CONTROLLER_CONF => {
            scene::interview(&c).await
        }
        id::CONFIGURATION => config::interview(&c).await,
        id::COLOR_SWITCH => color::interview(&c).await,
        id::DOOR_LOCK | id::LOCK => lock::interview(&c).await,
        id::THERMOSTAT_MODE
        | id::THERMOSTAT_SETPOINT
        | id::THERMOSTAT_OPERATING_STATE
        | id::THERMOSTAT_FAN_MODE
        | id::THERMOSTAT_FAN_STATE
        | id::HUMIDITY_CONTROL_MODE
        | id::HUMIDITY_CONTROL_OPERATING_STATE
        | id::HUMIDITY_CONTROL_SETPOINT => thermostat::interview(&c).await,
        _ => misc::interview(&c).await,
    }
}

/// Reads one command class's current values again.
pub async fn refresh(d: &Driver, node: u16, ep: u8, cc: u16) -> Result<(), DriverError> {
    let c = Ctx::new(d, node, ep, cc);
    match cc {
        id::BASIC | id::BINARY_SWITCH | id::MULTILEVEL_SWITCH => basic::refresh(&c).await,
        id::WAKE_UP | id::BATTERY => wake_up::refresh(&c).await,
        id::BINARY_SENSOR | id::MULTILEVEL_SENSOR | id::METER => sensor::refresh(&c).await,
        id::NOTIFICATION => notification::refresh(&c).await,
        id::ALARM_SENSOR => alarm::refresh(&c).await,
        id::COLOR_SWITCH => color::refresh(&c).await,
        id::DOOR_LOCK | id::LOCK => lock::refresh(&c).await,
        id::THERMOSTAT_MODE
        | id::THERMOSTAT_SETPOINT
        | id::THERMOSTAT_OPERATING_STATE
        | id::THERMOSTAT_FAN_MODE
        | id::THERMOSTAT_FAN_STATE
        | id::HUMIDITY_CONTROL_MODE
        | id::HUMIDITY_CONTROL_OPERATING_STATE
        | id::HUMIDITY_CONTROL_SETPOINT => thermostat::refresh(&c).await,
        id::CENTRAL_SCENE | id::SCENE_ACTIVATION | id::SCENE_ACTUATOR_CONF | id::SCENE_CONTROLLER_CONF => {
            scene::refresh(&c).await
        }
        id::CONFIGURATION => config::refresh(&c).await,
        _ => misc::refresh(&c).await,
    }
}

/// Options of a value write.
#[derive(Debug, Clone, Default)]
pub struct SetOptions {
    /// `transitionDuration` (a duration) and `volume`, as zwave-js-ui passes them.
    pub transition: Option<zwsm_proto::value::Duration>,
    pub volume: Option<u8>,
    /// How long to wait for a sleeping node to wake up.
    pub wake_up_wait: Option<Duration>,
}

/// How a write went.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SetOutcome {
    /// The node confirmed it (Supervision success, or its report).
    Success,
    /// The node is working on it; done after `duration_s`.
    Working { duration_s: u32 },
    /// The node acknowledged; it does not confirm.
    Sent,
    /// The node refused or failed it.
    Fail { reason: String },
    /// The command waits for the node to wake up.
    Queued,
}

impl SetOutcome {
    pub fn from_sent(s: &Sent) -> SetOutcome {
        match s.supervision {
            Some((SupervisionStatus::Success, _)) => SetOutcome::Success,
            Some((SupervisionStatus::Working, d)) => SetOutcome::Working {
                duration_s: zwsm_proto::value::Duration::from_report(d).seconds(),
            },
            Some((SupervisionStatus::Fail, _)) => SetOutcome::Fail {
                reason: "the node reported a failure".into(),
            },
            Some((SupervisionStatus::NoSupport, _)) => SetOutcome::Fail {
                reason: "the node does not support this command".into(),
            },
            _ => SetOutcome::Sent,
        }
    }

    pub fn is_ok(&self) -> bool {
        !matches!(self, SetOutcome::Fail { .. })
    }
}

/// Writes a value: checks it against what the node supports, sends the command, and updates
/// the value when the node confirms (else verifies it with a Get shortly after).
pub async fn set_value(
    d: &Driver,
    node: u16,
    vid: &ValueId,
    value: &Value,
    opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    let meta = d
        .with_node(node, |n| n.metadata(vid).cloned())
        .ok_or(DriverError::UnknownNode(node))?;
    if let Some(m) = &meta {
        if !m.writeable {
            return Err(DriverError::InvalidArgument(format!(
                "{} is read-only",
                vid.short()
            )));
        }
        check_value(m, value)?;
    }
    let c = Ctx::new(d, node, vid.endpoint, vid.command_class);
    let r = match vid.command_class {
        id::BASIC | id::BINARY_SWITCH | id::MULTILEVEL_SWITCH => basic::set(&c, vid, value, opts).await,
        id::WAKE_UP | id::BATTERY => wake_up::set(&c, vid, value, opts).await,
        id::MANUFACTURER_SPECIFIC | id::VERSION | id::ZWAVE_PLUS_INFO | id::NODE_NAMING => {
            info::set(&c, vid, value, opts).await
        }
        id::METER | id::MULTILEVEL_SENSOR | id::BINARY_SENSOR => sensor::set(&c, vid, value, opts).await,
        id::NOTIFICATION => notification::set(&c, vid, value, opts).await,
        id::CENTRAL_SCENE | id::SCENE_ACTIVATION | id::SCENE_ACTUATOR_CONF | id::SCENE_CONTROLLER_CONF => {
            scene::set(&c, vid, value, opts).await
        }
        id::CONFIGURATION => config::set(&c, vid, value, opts).await,
        id::COLOR_SWITCH => color::set(&c, vid, value, opts).await,
        id::DOOR_LOCK | id::LOCK => lock::set(&c, vid, value, opts).await,
        id::THERMOSTAT_MODE
        | id::THERMOSTAT_SETPOINT
        | id::THERMOSTAT_FAN_MODE
        | id::HUMIDITY_CONTROL_MODE
        | id::HUMIDITY_CONTROL_SETPOINT => thermostat::set(&c, vid, value, opts).await,
        _ => misc::set(&c, vid, value, opts).await,
    };
    match r {
        Err(DriverError::Timeout(m)) if m.contains("asleep") => Ok(SetOutcome::Queued),
        other => other,
    }
}

/// Checks a value against its metadata: type and range.
pub fn check_value(m: &Metadata, v: &Value) -> Result<(), DriverError> {
    use zwsm_proto::value::ValueType as T;
    let bad = |what: &str| Err(DriverError::InvalidArgument(format!("the value must be {what}")));
    match m.value_type {
        T::Boolean => {
            if !v.is_boolean() {
                return bad("true or false");
            }
        }
        T::Number => {
            let Some(n) = v.as_f64() else {
                return bad("a number");
            };
            if m.min.is_some_and(|min| n < min) || m.max.is_some_and(|max| n > max) {
                // A named state outside the range is still allowed.
                if !m.states.iter().any(|(k, _)| (*k as f64 - n).abs() < f64::EPSILON) {
                    return Err(DriverError::InvalidArgument(format!(
                        "{n} is outside {}..{}",
                        m.min.map(|x| x.to_string()).unwrap_or_default(),
                        m.max.map(|x| x.to_string()).unwrap_or_default()
                    )));
                }
            }
        }
        T::String if !v.is_string() => {
            return bad("a text");
        }
        _ => {}
    }
    Ok(())
}

/// After a write that the node did not confirm: read the state back once it should be there.
pub fn verify_later(d: &Driver, node: u16, ep: u8, cc: u16, delay: Duration) {
    let d2 = d.clone();
    d.spawn(async move {
        tokio::time::sleep(delay).await;
        let _ = refresh(&d2, node, ep, cc).await;
    });
}

pub fn as_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_f64().map(|x| x != 0.0),
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "on" | "1" => Some(true),
            "false" | "off" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

pub fn as_u8(v: &Value) -> Option<u8> {
    v.as_f64()
        .filter(|x| (0.0..=255.0).contains(x))
        .map(|x| x.round() as u8)
}

pub fn as_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|x| x.round() as i64))
}

/// A duration as a set byte, from the write options, else the device's default.
pub fn duration_byte(opts: &SetOptions) -> u8 {
    opts.transition.map(|d| d.to_set_byte()).unwrap_or(0xFF)
}
