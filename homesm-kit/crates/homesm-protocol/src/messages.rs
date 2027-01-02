//! The protocol's messages. Field names and shapes follow
//! `contracts/schemas/module-protocol.schema.json`; the tests read every
//! example in `contracts/examples/module-messages/` into these types.
//!
//! A module builds every message with its constructor (`Device::new`,
//! `Part::new`, `SetupFlow::new` ...) and the setters of its optional fields
//! (`.network(..)`, `.suggested_name(..)`). The structs are
//! `#[non_exhaustive]`, so a field the protocol adds later leaves a module's
//! code as it is (`docs/contracts/module-protocol.md`, "How a module builds
//! messages"). Their fields stay public, to read and to change.
//!
//! Every message is read leniently: a field a reader does not know, at any
//! level, is ignored, so that a core and a module of different releases
//! understand each other ("Versions"). The schema stays strict: it says
//! exactly what this version sends.

use std::collections::BTreeMap;

use homesm_base::{Cause, Data, Quality};
use serde::{Deserialize, Serialize};

/// What the setter of an optional field takes: the value (for a text, a
/// `&str` or a `String`), or an `Option` of it, `None` leaving the field
/// out.
pub trait Maybe<T> {
    fn maybe(self) -> Option<T>;
}

impl<T> Maybe<T> for T {
    fn maybe(self) -> Option<T> {
        Some(self)
    }
}

impl<T> Maybe<T> for Option<T> {
    fn maybe(self) -> Option<T> {
        self
    }
}

impl Maybe<String> for &str {
    fn maybe(self) -> Option<String> {
        Some(self.to_owned())
    }
}

impl Maybe<String> for &String {
    fn maybe(self) -> Option<String> {
        Some(self.clone())
    }
}

impl Maybe<String> for Option<&str> {
    fn maybe(self) -> Option<String> {
        self.map(str::to_owned)
    }
}

impl Maybe<String> for Option<&String> {
    fn maybe(self) -> Option<String> {
        self.cloned()
    }
}

// ---------------------------------------------------------------- hello

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct HelloParams {
    pub core_version: String,
    pub protocols: Vec<u32>,
    pub catalogue: String,
    /// Values of a later release this core reads ([`reads`]): a module
    /// sends such a value only to a core that lists it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
}

impl HelloParams {
    pub fn new(core_version: impl Into<String>, protocols: Vec<u32>, catalogue: impl Into<String>) -> Self {
        HelloParams {
            core_version: core_version.into(),
            protocols,
            catalogue: catalogue.into(),
            reads: Vec::new(),
        }
    }
    pub fn reads(mut self, v: &[&str]) -> Self {
        self.reads = v.iter().map(|s| (*s).to_owned()).collect();
        self
    }
    /// Whether this core reads `value`.
    pub fn knows(&self, value: &str) -> bool {
        self.reads.iter().any(|r| r == value)
    }
}

/// The values of later releases a core lists in `hello`'s `reads`
/// ([`HelloParams::reads`]).
pub mod reads {
    /// The operation state [`super::OpState::Stored`].
    pub const STORED: &str = "stored";
}

/// A set-up conversation a module offers: [`SetupFlow::new`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SetupFlow {
    pub id: String,
    pub title: String,
    /// What it is for: [`purpose::NETWORK`] sets up a network,
    /// [`purpose::ADD`] adds devices, [`purpose::CHANNEL`] finds and sets
    /// the best channel of a running network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// The way of connecting it belongs to, for a module that has several
    /// (one of [`ModuleInfo::connects`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connects: Option<String>,
    /// For a [`purpose::RECONNECT`] conversation: the networks whose devices
    /// it brings back, by id; empty, every device of the module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<String>,
    /// Whether the devices it adds prove that the person holds them
    /// ([`possession`]): in a building, a flat's people start only such a
    /// conversation. Left out, it proves nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub possession: Option<String>,
}

impl SetupFlow {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        SetupFlow {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        }
    }
    /// The conversation, saying what it is for ([`purpose`]).
    pub fn purpose(mut self, purpose: &str) -> Self {
        self.purpose = Some(purpose.into());
        self
    }
    /// The conversation, saying which way of connecting it belongs to ([`connects`]).
    pub fn connects(mut self, connects: &str) -> Self {
        self.connects = Some(connects.into());
        self
    }
    /// A reconnect conversation, for the devices of these networks only (at
    /// most [`crate::MAX_NETWORKS`]).
    pub fn networks(mut self, networks: &[&str]) -> Self {
        self.networks = networks
            .iter()
            .take(crate::MAX_NETWORKS)
            .map(|n| (*n).to_owned())
            .collect();
        self
    }
    /// The conversation, saying how the devices it adds prove that the
    /// person holds them ([`possession`]).
    pub fn possession(mut self, possession: &str) -> Self {
        self.possession = Some(possession.into());
        self
    }
}

/// How a set-up conversation's devices prove that the person holds them
/// (`SetupFlow::possession`), so that in a building a flat's people may
/// add them. A reader ignores a value it does not know.
pub mod possession {
    /// Every device it adds proves it: what joins in its window, what takes
    /// an install code.
    pub const ALWAYS: &str = "always";
    /// It proves it when `setup.start` asks (`SetupStartParams::possession_asked`):
    /// it then lists and adds only what the person just showed, and refuses
    /// a choice it did not list.
    pub const ON_REQUEST: &str = "on_request";
}

/// What a set-up conversation is for (`SetupFlow::purpose`).
pub mod purpose {
    /// Sets up a network: forms it, takes one over or restores it, adds
    /// what listens. Changing a running network is listed in its `setup`
    /// with no purpose, but for [`CHANNEL`].
    pub const NETWORK: &str = "network";
    /// Finds and sets the best channel of a running network: listed in the
    /// network's `setup` and started with its id
    /// ([`SetupStartParams::network_id`]).
    pub const CHANNEL: &str = "channel";
    /// Adds devices: what it finds, and `address` for one it did not.
    pub const ADD: &str = "add";
    /// Brings back one of the module's devices that cannot be reached: the
    /// core starts it with `setup.start`'s `device`
    /// ([`SetupStartParams::device_id`]), and its `done` step names the
    /// device that answered ([`Step::device`]).
    pub const RECONNECT: &str = "reconnect";
    /// Asks an account for the permission to write into one of the
    /// module's calendars (Google's and Microsoft's second consent): the
    /// core starts it with `setup.start`'s `device`, the calendar.
    pub const WRITE: &str = "write";
}

/// How a person connects a module's devices (`ModuleInfo::connects`), and
/// the kinds of network (`Network::kind`). A reader ignores a value it does
/// not know.
pub mod connects {
    pub const ZIGBEE: &str = "zigbee";
    pub const BLUETOOTH: &str = "bluetooth";
    /// Wi-Fi or cable: the home network.
    pub const LAN: &str = "lan";
    pub const INFRARED: &str = "infrared";
    /// An account or a service on the internet.
    pub const SERVICE: &str = "service";
    /// Something of the home's own.
    pub const HOME: &str = "home";
    pub const THREAD: &str = "thread";
    pub const MATTER: &str = "matter";
    pub const ZWAVE: &str = "zwave";
}

/// What a module offers in `hello` ([`ModuleInfo::offers`]). A reader
/// ignores an offer it does not know.
pub mod offer {
    pub const SETUP: &str = "setup";
    pub const PAIRING: &str = "pairing";
    pub const REMOVE: &str = "remove";
    /// The module takes `device.replaced`, to carry over what it keeps for
    /// a device that another of its devices replaces.
    pub const REPLACE: &str = "replace";
    /// The module updates its devices' firmware: it reports `firmware` on
    /// the devices it can update, takes `firmware.check`, and runs
    /// `operation.start` of the kind `firmware_update`.
    pub const FIRMWARE: &str = "firmware";
    pub const INTERVIEW: &str = "interview";
    pub const DIAGNOSTICS: &str = "diagnostics";
    pub const DESCRIPTIONS: &str = "descriptions";
    /// The module takes `device.refresh`: it reads a device's values again
    /// when the core asks, once the device is back after it could not be
    /// reached or when a person asks (a synced calendar's "Sync now"), at
    /// most once a minute for a device.
    pub const REFRESH: &str = "refresh";
    /// The module takes `library.browse`: some of its parts are media
    /// libraries (`media_library`) that a screen browses.
    pub const LIBRARY: &str = "library";
    /// The module keeps calendars: it sends `calendar.horizon` and
    /// `calendar.state`, and takes `calendar.range`, `calendar.watch`,
    /// `calendar.configure`, and ends a calendar write `stored` for a core
    /// that reads it (`calsync`).
    pub const CALENDAR: &str = "calendar";
    /// The module hands its calendars to another through the core: it
    /// takes `calendar.handover` (the online module).
    pub const CALENDAR_HANDOVER: &str = "calendar_handover";
    /// The module takes `weather.forecast`: the weather at an event's
    /// place and time (the online module, while it has a forecast from
    /// MET Norway).
    pub const FORECAST: &str = "forecast";
}

/// What a module says of itself in `hello`: [`ModuleInfo::new`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ModuleInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub offers: Vec<String>,
    /// The set-up conversations this module offers, for `setup.start`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup: Vec<SetupFlow>,
    /// How a person connects its devices ([`connects`]), at most
    /// [`crate::MAX_CONNECTS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connects: Vec<String>,
    /// Names people look for when they add one of its devices, at most
    /// [`crate::MAX_BRANDS`] of [`crate::MAX_BRAND`] characters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brands: Vec<String>,
}

impl ModuleInfo {
    /// A module with its id, its name for people and its version.
    pub fn new(id: impl Into<String>, name: impl Into<String>, version: impl Into<String>) -> Self {
        ModuleInfo {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            ..Default::default()
        }
    }
    /// The module, with what it offers (`setup`, `pairing`, `remove` ...).
    pub fn offers(mut self, offers: &[&str]) -> Self {
        self.offers = offers.iter().map(|o| (*o).to_owned()).collect();
        self
    }
    /// The module, with the set-up conversations it offers.
    pub fn setup(mut self, flows: Vec<SetupFlow>) -> Self {
        self.setup = flows;
        self
    }
    /// The module, saying how its devices are connected.
    pub fn connects(mut self, connects: &[&str]) -> Self {
        self.connects = connects.iter().map(|c| (*c).to_owned()).collect();
        self
    }
    /// The module, with the names people look for.
    pub fn brands(mut self, brands: &[&str]) -> Self {
        self.brands = brands.iter().map(|b| (*b).to_owned()).collect();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct HelloResult {
    pub protocol: u32,
    pub module: ModuleInfo,
}

impl HelloResult {
    pub fn new(protocol: u32, module: ModuleInfo) -> Self {
        HelloResult { protocol, module }
    }
}

// ---------------------------------------------------------------- health

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Starting,
    Ok,
    Degraded,
    Failing,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkState {
    #[default]
    Starting,
    Running,
    Stopped,
    Failed,
}

/// A network the module's devices are on (with a [`Network::kind`]), or a
/// connection of the module's own (a broker, a cloud service), without one:
/// [`Network::new`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Network {
    pub id: String,
    /// What kind of network it is ([`connects`]: zigbee, bluetooth ...).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub state: NetworkState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What it runs on or is heard through, at most [`crate::MAX_RADIOS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub radios: Vec<Radio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u32>,
    /// How many devices are on it, as the module counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<u32>,
    /// New devices join through a pairing window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pairing: bool,
    /// Its keys and devices are in the module's backup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backup: bool,
    /// The module stops, starts and restarts it when asked
    /// ([`OperationKind::NetworkStop`] and the others, with its id as
    /// `options.network`); a stopped network stays stopped until started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub control: bool,
    /// The module reads who hears whom on it when asked
    /// ([`OperationKind::NetworkMap`], with its id as `options.network`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub map: bool,
    /// The set-up conversations that apply to it, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup: Vec<String>,
}

impl Network {
    pub fn new(id: impl Into<String>, state: NetworkState) -> Self {
        Network {
            id: id.into(),
            state,
            ..Default::default()
        }
    }
    /// The network, with what a person should know of its state.
    pub fn detail(mut self, detail: impl Maybe<String>) -> Self {
        self.detail = detail.maybe();
        self
    }
    /// The network, saying what kind it is ([`connects`]) and its name.
    pub fn kind(mut self, kind: &str, title: impl Into<String>) -> Self {
        self.kind = Some(kind.into());
        self.title = Some(title.into());
        self
    }
    /// The network's name for people.
    pub fn title(mut self, title: impl Maybe<String>) -> Self {
        self.title = title.maybe();
        self
    }
    /// The network, with one more radio it runs on or is heard through.
    pub fn radio(mut self, radio: Radio) -> Self {
        self.radios.push(radio);
        self
    }
    /// The network, with the radios it runs on or is heard through.
    pub fn radios(mut self, radios: Vec<Radio>) -> Self {
        self.radios = radios;
        self
    }
    /// The network's radio channel.
    pub fn channel(mut self, channel: impl Maybe<u32>) -> Self {
        self.channel = channel.maybe();
        self
    }
    /// The network, with how many devices are on it.
    pub fn devices(mut self, devices: impl Maybe<u32>) -> Self {
        self.devices = devices.maybe();
        self
    }
    /// The network, saying whether new devices join through a pairing window.
    pub fn pairing(mut self, pairing: bool) -> Self {
        self.pairing = pairing;
        self
    }
    /// The network, saying whether its keys and devices are in the module's backup.
    pub fn backup(mut self, backup: bool) -> Self {
        self.backup = backup;
        self
    }
    /// The network, saying whether the module stops, starts and restarts it
    /// when asked.
    pub fn control(mut self, control: bool) -> Self {
        self.control = control;
        self
    }
    /// The network, saying whether the module reads its map when asked.
    pub fn map(mut self, map: bool) -> Self {
        self.map = map;
        self
    }
    /// The network, with the set-up conversations that apply to it, by id.
    pub fn setup(mut self, flows: &[&str]) -> Self {
        self.setup = flows.iter().map(|f| (*f).to_owned()).collect();
        self
    }
}

/// A radio a network runs on or is heard through: [`Radio::new`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Radio {
    pub id: String,
    /// Its name and model, such as "SMHUB radio 1 (TI CC2652P)".
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<NetworkState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Radio {
    pub fn new(id: impl Into<String>, title: impl Into<String>, state: NetworkState) -> Self {
        Radio {
            id: id.into(),
            title: title.into(),
            state: Some(state),
            detail: None,
        }
    }
    /// The radio, with what a person should know of its state.
    pub fn detail(mut self, detail: impl Maybe<String>) -> Self {
        self.detail = detail.maybe();
        self
    }
}

/// A module's health, with its networks: [`Health::new`], [`Health::ok`],
/// [`Health::starting`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Health {
    pub state: HealthState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<Network>,
}

impl Health {
    pub fn new(state: HealthState) -> Self {
        Health {
            state,
            detail: None,
            networks: Vec::new(),
        }
    }
    pub fn ok() -> Self {
        Health::new(HealthState::Ok)
    }
    pub fn starting() -> Self {
        Health::new(HealthState::Starting)
    }
    /// The health, with what a person should know.
    pub fn detail(mut self, detail: impl Maybe<String>) -> Self {
        self.detail = detail.maybe();
        self
    }
    /// The health, with one more network of the module's.
    pub fn network(mut self, network: Network) -> Self {
        self.networks.push(network);
        self
    }
    /// The health, with the module's networks.
    pub fn networks(mut self, networks: Vec<Network>) -> Self {
        self.networks = networks;
        self
    }
}

// ---------------------------------------------------------------- devices

/// How a device is known outside HomeSM (`zigbee_ieee`, `mac` ...):
/// [`Identifier::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Identifier {
    pub scheme: String,
    pub value: String,
}

impl Identifier {
    pub fn new(scheme: impl Into<String>, value: impl Into<String>) -> Self {
        Identifier {
            scheme: scheme.into(),
            value: value.into(),
        }
    }
}

/// A device's versions: [`Versions::new`], then `.hardware(..)` and `.software(..)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Versions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software: Option<String>,
}

impl Versions {
    pub fn new() -> Self {
        Versions::default()
    }
    pub fn hardware(mut self, hardware: impl Maybe<String>) -> Self {
        self.hardware = hardware.maybe();
        self
    }
    pub fn software(mut self, software: impl Maybe<String>) -> Self {
        self.software = software.maybe();
        self
    }
}

/// A value's limits on one device: [`Limits::new`] or [`Limits::range`],
/// then `.min(..)`, `.max(..)`, `.step(..)` and `.options(..)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

impl Limits {
    pub fn new() -> Self {
        Limits::default()
    }
    /// From `min` to `max`.
    pub fn range(min: f64, max: f64) -> Self {
        Limits::new().min(min).max(max)
    }
    pub fn min(mut self, min: impl Maybe<f64>) -> Self {
        self.min = min.maybe();
        self
    }
    pub fn max(mut self, max: impl Maybe<f64>) -> Self {
        self.max = max.maybe();
        self
    }
    pub fn step(mut self, step: impl Maybe<f64>) -> Self {
        self.step = step.maybe();
        self
    }
    /// The options a choice value has on this device.
    pub fn options(mut self, options: impl Maybe<Vec<String>>) -> Self {
        self.options = options.maybe();
        self
    }
}

/// A capability of a part: [`PartCapability::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PartCapability {
    pub capability: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// The optional values this part has; required values are always there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<String, Limits>,
    /// With `camera` and its feature `snapshot`: the least time, in seconds,
    /// between two stills nobody asked for by hand, while someone looks at
    /// the camera's card. For a camera whose stills come through its maker's
    /// cloud; left out, 10, and never less.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub still_every_s: Option<u32>,
}

impl PartCapability {
    pub fn new(capability: &str) -> Self {
        PartCapability {
            capability: capability.into(),
            features: Vec::new(),
            values: Vec::new(),
            limits: BTreeMap::new(),
            still_every_s: None,
        }
    }
    pub fn with_values(mut self, values: &[&str]) -> Self {
        self.values = values.iter().map(|v| (*v).to_owned()).collect();
        self
    }
    pub fn with_features(mut self, features: &[&str]) -> Self {
        self.features = features.iter().map(|v| (*v).to_owned()).collect();
        self
    }
    pub fn with_limit(mut self, value: &str, limits: Limits) -> Self {
        self.limits.insert(value.into(), limits);
        self
    }
    /// How often a camera may be asked for a still while someone looks at its card.
    pub fn with_still_every(mut self, seconds: u32) -> Self {
        self.still_every_s = Some(seconds);
        self
    }
}

/// A part of a device, with its capabilities: [`Part::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Part {
    pub part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub capabilities: Vec<PartCapability>,
}

impl Part {
    pub fn new(part: impl Into<String>, capabilities: Vec<PartCapability>) -> Self {
        Part {
            part: part.into(),
            kind: None,
            label: None,
            capabilities,
        }
    }
    /// The part's declared kind, when it differs from the device's.
    pub fn kind(mut self, kind: impl Maybe<String>) -> Self {
        self.kind = kind.maybe();
        self
    }
    /// A label the device itself carries for the part (its button's, its output's).
    pub fn label(mut self, label: impl Maybe<String>) -> Self {
        self.label = label.maybe();
        self
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Online,
    Offline,
    #[default]
    Unknown,
}

/// Whether a module's reconnect conversation applies to a device, when the
/// module says more than that the conversation is listed
/// ([`Device::reconnect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reconnect {
    /// The module holds the device back, sending nothing with its sign-in,
    /// until a person has been through its reconnect conversation.
    Needed,
    /// The conversation does not apply to it: it has no address of its own
    /// to look for.
    None,
}

impl Availability {
    pub fn as_str(self) -> &'static str {
        match self {
            Availability::Online => "online",
            Availability::Offline => "offline",
            Availability::Unknown => "unknown",
        }
    }
}

/// What a module knows of updating a device's firmware: [`Firmware::new`],
/// then `.installed(..)`, `.update(..)`, `.checked_at(..)` and
/// `.updating(..)` (`docs/contracts/module-protocol.md`, "Firmware
/// updates").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Firmware {
    /// The installed firmware as updates name it, when that is not
    /// `versions.software`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    /// The newest update found, newer than what is installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<FirmwareUpdate>,
    /// When the module last looked for updates for the device,
    /// milliseconds since 1970 (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<i64>,
    /// While an update runs: its operation and the version it installs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updating: Option<FirmwareUpdating>,
}

impl Firmware {
    /// A device whose firmware the module can update, with nothing known yet.
    pub fn new() -> Self {
        Firmware::default()
    }
    pub fn installed(mut self, installed: impl Maybe<String>) -> Self {
        self.installed = installed.maybe();
        self
    }
    pub fn update(mut self, update: impl Maybe<FirmwareUpdate>) -> Self {
        self.update = update.maybe();
        self
    }
    pub fn checked_at(mut self, at: impl Maybe<i64>) -> Self {
        self.checked_at = at.maybe();
        self
    }
    /// The update that runs: the operation's id and the version it installs.
    pub fn updating(mut self, updating: impl Maybe<FirmwareUpdating>) -> Self {
        self.updating = updating.maybe();
        self
    }
}

/// An update a module found for a device: [`FirmwareUpdate::new`] with its
/// version, then the setters of what it knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FirmwareUpdate {
    pub version: String,
    /// Its size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// What it changes, in plain words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// The maker's page about it (`https://`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_url: Option<String>,
    /// About how long it takes, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
    /// The device sleeps most of the time: it fetches the update when it wakes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sleepy: bool,
    /// The device must stay powered until it is done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_powered: bool,
    /// The update may make the device leave its network.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub may_unpair: bool,
}

impl FirmwareUpdate {
    pub fn new(version: impl Into<String>) -> Self {
        FirmwareUpdate {
            version: version.into(),
            ..Default::default()
        }
    }
    pub fn size(mut self, bytes: impl Maybe<u64>) -> Self {
        self.size = bytes.maybe();
        self
    }
    pub fn notes(mut self, notes: impl Maybe<String>) -> Self {
        self.notes = notes.maybe();
        self
    }
    pub fn notes_url(mut self, url: impl Maybe<String>) -> Self {
        self.notes_url = url.maybe();
        self
    }
    pub fn duration_s(mut self, seconds: impl Maybe<u32>) -> Self {
        self.duration_s = seconds.maybe();
        self
    }
    pub fn sleepy(mut self, sleepy: bool) -> Self {
        self.sleepy = sleepy;
        self
    }
    pub fn keep_powered(mut self, keep_powered: bool) -> Self {
        self.keep_powered = keep_powered;
        self
    }
    pub fn may_unpair(mut self, may_unpair: bool) -> Self {
        self.may_unpair = may_unpair;
        self
    }
}

/// An update that runs: [`FirmwareUpdating::new`] with the operation's id
/// and the version it installs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FirmwareUpdating {
    pub op: String,
    pub version: String,
}

impl FirmwareUpdating {
    pub fn new(op: impl Into<String>, version: impl Into<String>) -> Self {
        FirmwareUpdating {
            op: op.into(),
            version: version.into(),
        }
    }
}

/// A device whose firmware is older than its module works with
/// (`docs/contracts/module-protocol.md`, "Firmware too old"):
/// [`FirmwareRequired::new`] with the lowest version the module works with,
/// then what is known. The UI says it in its own words.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FirmwareRequired {
    /// The lowest firmware the module works with, as the maker writes it.
    pub version: String,
    /// The firmware the device runs, when the module could read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    /// On a step: the name the device carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// On a step: the product, as the device names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The maker's instructions for updating the firmware, `https://`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help_url: Option<String>,
}

impl FirmwareRequired {
    /// The lowest firmware the module works with.
    pub fn new(version: impl Into<String>) -> Self {
        FirmwareRequired {
            version: version.into(),
            ..Default::default()
        }
    }
    pub fn installed(mut self, installed: impl Maybe<String>) -> Self {
        self.installed = installed.maybe();
        self
    }
    pub fn name(mut self, name: impl Maybe<String>) -> Self {
        self.name = name.maybe();
        self
    }
    pub fn model(mut self, model: impl Maybe<String>) -> Self {
        self.model = model.maybe();
        self
    }
    pub fn help_url(mut self, url: impl Maybe<String>) -> Self {
        self.help_url = url.maybe();
        self
    }
}

/// A device as its module reports it: [`Device::new`], then the setters of
/// the fields it fills.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Device {
    pub device: String,
    pub identifiers: Vec<Identifier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<Versions>,
    /// Present when the module can update the device's firmware
    /// ([`Firmware`]); boxed, so that a device without it costs a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<Box<Firmware>>,
    /// Present while the device's firmware is older than the module works
    /// with: the module does not use it until it is updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_required: Option<Box<FirmwareRequired>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// The device of the same module this one is built into, such as a
    /// radio chip in a gateway: the core keeps it in that device's home and
    /// place and shows it as a part of that device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_of: Option<String>,
    /// The id of the module's network the device is on ([`Network::id`]).
    /// Left out, it is on the module's network when the module has exactly
    /// one of a kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Reached on the home network only, though its module's other devices
    /// get what they report from the internet: a rule that uses it does not
    /// need the internet. Left out: as its module's devices are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<bool>,
    /// A service, not a thing in the home (a forecast, an AI model, a
    /// message channel): the core puts it in the whole home when it first
    /// appears. Left out: a thing in the home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_room: Option<String>,
    /// A name the person gave while setting the device up; the core names a
    /// new device with it. The module holds it only until then: names belong
    /// to the core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub availability: Availability,
    pub parts: Vec<Part>,
    /// When it last joined its network, or joined it again, in milliseconds
    /// since 1970 (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<i64>,
    /// The set-up conversation that added it (its `flow_id`), while that
    /// conversation is open: the core puts a new device in the home it was
    /// started in, and a calendar it adds is its starter's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    /// When it left its network (it announced leaving, or was told to):
    /// left out while it is on it, and again once it joins it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at: Option<i64>,
    /// Whether the module's reconnect conversation applies to it, when it
    /// says more than that the conversation is listed: `needed` while the
    /// module holds it back for a person, `none` when the conversation does
    /// not apply to it. Left out: the listed conversation applies. A value
    /// this version does not know (from a newer module) reads as left out,
    /// so the device and the others of the same message are kept.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_reconnect"
    )]
    pub reconnect: Option<Reconnect>,
}

/// A device's `reconnect`, a value this version does not know read as none.
fn known_reconnect<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Reconnect>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.and_then(|v| serde_json::from_value(v).ok()))
}

impl Device {
    /// A device with its id within the module, how it is known outside
    /// HomeSM (at least one identifier), whether it can be reached, and its
    /// parts (at least one).
    pub fn new(
        device: impl Into<String>,
        identifiers: Vec<Identifier>,
        availability: Availability,
        parts: Vec<Part>,
    ) -> Self {
        Device {
            device: device.into(),
            identifiers,
            availability,
            parts,
            ..Default::default()
        }
    }
    pub fn maker(mut self, maker: impl Maybe<String>) -> Self {
        self.maker = maker.maybe();
        self
    }
    pub fn model(mut self, model: impl Maybe<String>) -> Self {
        self.model = model.maybe();
        self
    }
    pub fn model_id(mut self, model_id: impl Maybe<String>) -> Self {
        self.model_id = model_id.maybe();
        self
    }
    pub fn versions(mut self, versions: impl Maybe<Versions>) -> Self {
        self.versions = versions.maybe();
        self
    }
    /// What the module knows of updating the device's firmware; for a
    /// module that offers [`offer::FIRMWARE`].
    pub fn firmware(mut self, firmware: impl Maybe<Firmware>) -> Self {
        self.firmware = firmware.maybe().map(Box::new);
        self
    }
    /// The device's firmware is older than the module works with
    /// ([`FirmwareRequired`]): it is shown and not used.
    pub fn firmware_required(mut self, required: impl Maybe<FirmwareRequired>) -> Self {
        self.firmware_required = required.maybe().map(Box::new);
        self
    }
    /// The declared kind, when the device says what it is.
    pub fn kind(mut self, kind: impl Maybe<String>) -> Self {
        self.kind = kind.maybe();
        self
    }
    /// The device this one is reached through, such as a bridge.
    pub fn via(mut self, via: impl Maybe<String>) -> Self {
        self.via = via.maybe();
        self
    }
    /// The device of the same module this one is built into, such as a
    /// radio chip in a gateway.
    pub fn part_of(mut self, part_of: impl Maybe<String>) -> Self {
        self.part_of = part_of.maybe();
        self
    }
    /// The id of the module's network the device is on ([`Network::id`]).
    pub fn network(mut self, network: impl Maybe<String>) -> Self {
        self.network = network.maybe();
        self
    }
    /// A room the person gave while setting the device up.
    pub fn suggested_room(mut self, room: impl Maybe<String>) -> Self {
        self.suggested_room = room.maybe();
        self
    }
    /// A name the person gave while setting the device up.
    pub fn suggested_name(mut self, name: impl Maybe<String>) -> Self {
        self.suggested_name = name.maybe();
        self
    }
    /// The device description that matched it.
    pub fn description(mut self, description: impl Maybe<String>) -> Self {
        self.description = description.maybe();
        self
    }
    /// Reached on the home network only ([`Device::local`]); `false` leaves it out.
    pub fn local(mut self, local: bool) -> Self {
        self.local = local.then_some(true);
        self
    }
    /// A service, not a thing in the home ([`Device::service`]); `false`
    /// leaves it out.
    pub fn service(mut self, service: bool) -> Self {
        self.service = service.then_some(true);
        self
    }
    /// When it last joined its network or joined it again, milliseconds
    /// since 1970 (UTC).
    pub fn joined_at(mut self, at: impl Maybe<i64>) -> Self {
        self.joined_at = at.maybe();
        self
    }
    /// The set-up conversation that added it, while that one is open.
    pub fn flow(mut self, flow: impl Maybe<String>) -> Self {
        self.flow = flow.maybe();
        self
    }
    /// When it left its network; `None` while it is on it.
    pub fn left_at(mut self, at: impl Maybe<i64>) -> Self {
        self.left_at = at.maybe();
        self
    }
    /// Whether the module's reconnect conversation applies to it
    /// ([`Device::reconnect`]); `None` leaves it out.
    pub fn reconnect(mut self, reconnect: impl Maybe<Reconnect>) -> Self {
        self.reconnect = reconnect.maybe();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub session: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InventorySnapshot {
    pub cursor: Cursor,
    pub devices: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InventoryChanged {
    pub cursor: Cursor,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Device>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updated: Vec<Device>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

// ---------------------------------------------------------------- values

/// A reading of a value: [`Reading::new`], fresh and taken now unless
/// `.at(..)` and `.quality(..)` say otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Reading {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub value: String,
    pub data: Data,
    pub at: i64,
    pub quality: Quality,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<Cause>,
}

impl Reading {
    pub fn new(
        device: impl Into<String>,
        part: impl Into<String>,
        capability: impl Into<String>,
        value: impl Into<String>,
        data: Data,
    ) -> Self {
        Reading {
            device: device.into(),
            part: part.into(),
            capability: capability.into(),
            value: value.into(),
            data,
            at: homesm_base::time::now_ms(),
            quality: Quality::Fresh,
            cause: None,
        }
    }
    /// When it was observed, milliseconds since 1970 (UTC).
    pub fn at(mut self, at: i64) -> Self {
        self.at = at;
        self
    }
    pub fn quality(mut self, quality: Quality) -> Self {
        self.quality = quality;
        self
    }
    /// What caused it, when known.
    pub fn cause(mut self, cause: impl Maybe<Cause>) -> Self {
        self.cause = cause.maybe();
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ValuesSnapshotParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValuesSnapshot {
    pub cursor: Cursor,
    pub readings: Vec<Reading>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValuesChanged {
    pub cursor: Cursor,
    pub readings: Vec<Reading>,
}

/// Something that happened without a lasting state: [`Event::new`], taken
/// now unless `.at(..)` says otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Event {
    pub device: String,
    pub part: String,
    pub capability: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<BTreeMap<String, Data>>,
    pub at: i64,
    /// What led to it, when known: a calendar's event a rule wrote carries
    /// that rule. Left out by older senders, so it reads as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<Cause>,
}

impl Event {
    pub fn new(
        device: impl Into<String>,
        part: impl Into<String>,
        capability: impl Into<String>,
        event: impl Into<String>,
    ) -> Self {
        Event {
            device: device.into(),
            part: part.into(),
            capability: capability.into(),
            event: event.into(),
            data: None,
            at: homesm_base::time::now_ms(),
            cause: None,
        }
    }
    /// The event's fields, by name.
    pub fn data(mut self, data: impl Maybe<BTreeMap<String, Data>>) -> Self {
        self.data = data.maybe();
        self
    }
    /// When it happened, milliseconds since 1970 (UTC).
    pub fn at(mut self, at: i64) -> Self {
        self.at = at;
        self
    }
    /// What caused it, when known.
    pub fn cause(mut self, cause: impl Maybe<Cause>) -> Self {
        self.cause = cause.maybe();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Events {
    pub cursor: Cursor,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SubscribeParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Cursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    Restarted,
    Overflow,
    UnknownCursor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gap {
    pub reason: GapReason,
}

// ---------------------------------------------------------------- commands

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpRef {
    pub op: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRef {
    pub device: String,
}

/// `device.replaced`: one of the module's devices (`new`) takes the place
/// of another of its devices (`old`) in the home, part by part (`parts`:
/// the old device's part ids to the new one's). Sent only to a module that
/// offers [`offer::REPLACE`], when both are its own; `device.remove` for the
/// old one follows. [`DeviceReplacedParams::new`] builds one, for a
/// module's tests.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DeviceReplacedParams {
    pub old: String,
    pub new: String,
    #[serde(default)]
    pub parts: BTreeMap<String, String>,
}

/// `library.browse`: one page of a folder of a media library, a part with
/// `media_library`; the top folder when `container` is left out. Sent only
/// to a module that offers [`offer::LIBRARY`]. At most
/// [`LibraryBrowseParams::MAX_COUNT`] entries a page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LibraryBrowseParams {
    pub device: String,
    pub part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default)]
    pub start: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

impl LibraryBrowseParams {
    /// Entries in one page, at most; and when `count` is left out.
    pub const MAX_COUNT: u32 = 100;
    pub const COUNT: u32 = 50;

    /// The first page of a folder, for a module's tests.
    pub fn new(device: impl Into<String>, part: impl Into<String>, container: Option<String>) -> Self {
        LibraryBrowseParams {
            device: device.into(),
            part: part.into(),
            container,
            start: 0,
            count: None,
        }
    }

    /// How many entries were asked for, within the limit.
    pub fn count(&self) -> u32 {
        self.count.unwrap_or(Self::COUNT).clamp(1, Self::MAX_COUNT)
    }
}

/// The answer to `library.browse`: the folder, how many entries it holds,
/// and the page of them asked for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LibraryPage {
    pub container: String,
    pub total: u32,
    #[serde(default)]
    pub start: u32,
    pub items: Vec<LibraryItem>,
}

impl LibraryPage {
    pub fn new(container: impl Into<String>, total: u32, start: u32, items: Vec<LibraryItem>) -> Self {
        LibraryPage {
            container: container.into(),
            total,
            start,
            items,
        }
    }
}

/// A folder of a library (`folder`: browse it by its `id`), or something to
/// play at `url` on a player with `play_url`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub folder: bool,
    /// `audio`, `video`, `image` or `other`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    /// A folder's entries, where the library tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

impl LibraryItem {
    /// A folder.
    pub fn folder(id: impl Into<String>, title: impl Into<String>) -> Self {
        LibraryItem {
            id: id.into(),
            title: title.into(),
            folder: true,
            ..LibraryItem::default()
        }
    }

    /// Something to play, at an address.
    pub fn playable(
        id: impl Into<String>,
        title: impl Into<String>,
        kind: &str,
        url: impl Into<String>,
    ) -> Self {
        LibraryItem {
            id: id.into(),
            title: title.into(),
            folder: false,
            kind: Some(kind.to_owned()),
            url: Some(url.into()),
            ..LibraryItem::default()
        }
    }

    pub fn mime(mut self, m: impl Maybe<String>) -> Self {
        self.mime = m.maybe();
        self
    }
    pub fn artist(mut self, a: impl Maybe<String>) -> Self {
        self.artist = a.maybe();
        self
    }
    pub fn album(mut self, a: impl Maybe<String>) -> Self {
        self.album = a.maybe();
        self
    }
    pub fn art(mut self, a: impl Maybe<String>) -> Self {
        self.art = a.maybe();
        self
    }
    pub fn duration_s(mut self, d: Option<f64>) -> Self {
        self.duration_s = d;
        self
    }
    pub fn count(mut self, c: Option<u32>) -> Self {
        self.count = c;
        self
    }
}

/// `weather.forecast`: the weather at a point from `from` to `to`
/// (RFC 3339 instants), for an event's place and time. Sent only to a
/// module that offers [`offer::FORECAST`]. The point has at most
/// [`WeatherForecastParams::DECIMALS`] decimals, about a kilometre; the
/// span is at most [`WeatherForecastParams::MAX_SPAN_MS`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct WeatherForecastParams {
    pub latitude: f64,
    pub longitude: f64,
    pub from: String,
    pub to: String,
}

impl WeatherForecastParams {
    /// Decimals of a point, at most.
    pub const DECIMALS: i32 = 2;
    /// The longest span asked for: 10 days.
    pub const MAX_SPAN_MS: i64 = 10 * homesm_base::time::DAY;

    /// The weather at a point, rounded to [`Self::DECIMALS`], over a span
    /// in milliseconds since 1970.
    pub fn new(latitude: f64, longitude: f64, from: i64, to: i64) -> Self {
        WeatherForecastParams {
            latitude: Self::round(latitude),
            longitude: Self::round(longitude),
            from: homesm_base::time::format_rfc3339(from),
            to: homesm_base::time::format_rfc3339(to),
        }
    }

    /// A coordinate rounded to [`Self::DECIMALS`].
    pub fn round(x: f64) -> f64 {
        (x * 100.0).round() / 100.0
    }

    /// The span asked for, in milliseconds since 1970, when the request
    /// holds: a point on the earth with at most two decimals, `from`
    /// before `to`, at most 10 days apart. Else what is wrong, for an
    /// invalid-params error.
    pub fn span(&self) -> Result<(i64, i64), String> {
        let two = |x: f64| x.is_finite() && ((x * 100.0).round() - x * 100.0).abs() < 1e-6;
        if !(-90.0..=90.0).contains(&self.latitude) || !(-180.0..=180.0).contains(&self.longitude) {
            return Err("a latitude of -90 to 90 and a longitude of -180 to 180".into());
        }
        if !two(self.latitude) || !two(self.longitude) {
            return Err("a point with at most 2 decimals".into());
        }
        let from = homesm_base::time::parse_rfc3339(&self.from).ok_or("from: an RFC 3339 instant")?;
        let to = homesm_base::time::parse_rfc3339(&self.to).ok_or("to: an RFC 3339 instant")?;
        if to <= from || to - from > Self::MAX_SPAN_MS {
            return Err("to after from, at most 10 days after it".into());
        }
        Ok((from, to))
    }
}

/// The answer to `weather.forecast`: the forecast's points that overlap
/// the span asked for, in its own steps (hourly, then six-hourly), as far
/// as it reaches, and when it ends (`until`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct WeatherForecast {
    pub points: Vec<ForecastPoint>,
    pub until: String,
}

impl WeatherForecast {
    /// Points in one answer, at most: 10 days of hours.
    pub const MAX_POINTS: usize = 240;

    pub fn new(points: Vec<ForecastPoint>, until: i64) -> Self {
        WeatherForecast {
            points,
            until: homesm_base::time::format_rfc3339(until),
        }
    }
}

/// One step of a forecast: from `starts` to `ends`, its weather (the
/// catalogue's `weather.condition`), the temperature at its start in °C,
/// its precipitation in mm and the wind at its start in m/s.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ForecastPoint {
    pub starts: String,
    pub ends: String,
    pub condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precipitation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wind_speed: Option<f64>,
}

impl ForecastPoint {
    pub fn new(starts: i64, ends: i64, condition: &str) -> Self {
        ForecastPoint {
            starts: homesm_base::time::format_rfc3339(starts),
            ends: homesm_base::time::format_rfc3339(ends),
            condition: condition.to_owned(),
            ..ForecastPoint::default()
        }
    }
    pub fn temperature(mut self, t: Option<f64>) -> Self {
        self.temperature = t;
        self
    }
    pub fn precipitation(mut self, mm: Option<f64>) -> Self {
        self.precipitation = mm;
        self
    }
    pub fn wind_speed(mut self, w: Option<f64>) -> Self {
        self.wind_speed = w;
        self
    }
}

impl DeviceReplacedParams {
    /// The old device, the new one, and which new part follows each old one.
    pub fn new(old: impl Into<String>, new: impl Into<String>, parts: BTreeMap<String, String>) -> Self {
        DeviceReplacedParams {
            old: old.into(),
            new: new.into(),
            parts,
        }
    }
}

/// A command from the core. [`CommandParams::new`] builds one, for a
/// module's tests: no arguments, a deadline of 5 s and the system as its
/// cause, unless the setters say otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CommandParams {
    pub op: String,
    pub device: String,
    pub part: String,
    pub capability: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Data>,
    pub deadline_ms: u64,
    pub cause: Cause,
}

impl CommandParams {
    pub fn new(
        op: impl Into<String>,
        device: impl Into<String>,
        part: impl Into<String>,
        capability: impl Into<String>,
        command: impl Into<String>,
    ) -> Self {
        CommandParams {
            op: op.into(),
            device: device.into(),
            part: part.into(),
            capability: capability.into(),
            command: command.into(),
            args: BTreeMap::new(),
            deadline_ms: crate::REQUEST_TIMEOUT_MS,
            cause: Cause::system(),
        }
    }
    /// The command with its arguments, by name.
    pub fn args(mut self, args: BTreeMap<String, Data>) -> Self {
        self.args = args;
        self
    }
    /// The command with one more argument.
    pub fn arg(mut self, name: impl Into<String>, data: Data) -> Self {
        self.args.insert(name.into(), data);
        self
    }
    pub fn deadline_ms(mut self, deadline_ms: u64) -> Self {
        self.deadline_ms = deadline_ms;
        self
    }
    pub fn cause(mut self, cause: Cause) -> Self {
        self.cause = cause;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Accepted {
    pub op: String,
    pub accepted: bool,
}

/// What a long operation is. A module that matches it has an arm for the
/// kinds it does not know: the protocol may add one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OperationKind {
    PairingWindow,
    Interview,
    FirmwareUpdate,
    Diagnostics,
    /// Stop the network `options.network`, and keep it stopped until it is
    /// started, also when the module or the machine starts again.
    NetworkStop,
    /// Start the network `options.network`.
    NetworkStart,
    /// Stop and start the network `options.network`; a stopped one is started.
    NetworkRestart,
    /// Read who hears whom on the network `options.network`: it ends `done`
    /// with the network's map ([`Operation::map`]).
    NetworkMap,
}

/// Who hears whom on a network, as its devices said when the module asked
/// them (a Zigbee network's neighbour tables): [`NetworkMap::new`]. Each
/// link is what `from` says it hears of `to`; a network's routes may take
/// other ways.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct NetworkMap {
    /// When it was read, milliseconds since 1970 (UTC).
    pub read_at: i64,
    /// Not every device answered, or there were more links than
    /// [`crate::MAX_MAP_LINKS`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// At most [`crate::MAX_MAP_LINKS`].
    pub links: Vec<MapLink>,
}

impl NetworkMap {
    pub fn new(read_at: i64, links: Vec<MapLink>) -> Self {
        NetworkMap {
            read_at,
            truncated: false,
            links,
        }
    }
    /// The map, saying whether it is incomplete.
    pub fn truncated(mut self, truncated: bool) -> Self {
        self.truncated = truncated;
        self
    }
}

/// One end of a link: a device of the module, by its id within the module,
/// or one of the network's radios ([`Radio::id`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapEnd {
    Device(String),
    Radio(String),
}

/// What one device or radio says it hears of another: [`MapLink::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MapLink {
    pub from: MapEnd,
    pub to: MapEnd,
    /// How well `from` hears `to`, 0 to 255 (Zigbee's link quality).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lqi: Option<u8>,
    /// What `to` is to `from`: `parent`, `child`, `sibling`, `none` or
    /// `previous_child`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
}

impl MapLink {
    pub fn new(from: MapEnd, to: MapEnd) -> Self {
        MapLink {
            from,
            to,
            lqi: None,
            relation: None,
        }
    }
    /// The link, with how well `from` hears `to`.
    pub fn lqi(mut self, lqi: impl Maybe<u8>) -> Self {
        self.lqi = lqi.maybe();
        self
    }
    /// The link, with what `to` is to `from`.
    pub fn relation(mut self, relation: impl Maybe<String>) -> Self {
        self.relation = relation.maybe();
        self
    }
}

/// The start of a long operation, from the core: [`OperationStartParams::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OperationStartParams {
    pub op: String,
    pub kind: OperationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<serde_json::Map<String, serde_json::Value>>,
}

impl OperationStartParams {
    pub fn new(op: impl Into<String>, kind: OperationKind) -> Self {
        OperationStartParams {
            op: op.into(),
            kind,
            device: None,
            duration_s: None,
            options: None,
        }
    }
    pub fn device(mut self, device: impl Maybe<String>) -> Self {
        self.device = device.maybe();
        self
    }
    pub fn duration_s(mut self, duration_s: impl Maybe<u32>) -> Self {
        self.duration_s = duration_s.maybe();
        self
    }
    pub fn options(mut self, options: impl Maybe<serde_json::Map<String, serde_json::Value>>) -> Self {
        self.options = options.maybe();
        self
    }
    /// The network the core asks for, `options.network`: the id of one of
    /// the module's networks (a pairing window opened on it, the network to
    /// stop, start or restart).
    pub fn network_id(&self) -> Option<&str> {
        self.options
            .as_ref()
            .and_then(|o| o.get("network"))
            .and_then(serde_json::Value::as_str)
    }
    /// The version a firmware update is to install, `options.version`: the
    /// version of the device's `firmware.update` the person chose.
    pub fn firmware_version(&self) -> Option<&str> {
        self.options
            .as_ref()
            .and_then(|o| o.get("version"))
            .and_then(serde_json::Value::as_str)
    }
}

/// `firmware.check`: look for firmware updates for one device, or for every
/// device the module can update when `device` is `None`. Sent only to a
/// module that offers [`offer::FIRMWARE`]; the end follows as an operation
/// update of `op`. [`FirmwareCheckParams::new`] builds one, for a module's
/// tests.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FirmwareCheckParams {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

impl FirmwareCheckParams {
    pub fn new(op: impl Into<String>) -> Self {
        FirmwareCheckParams {
            op: op.into(),
            device: None,
        }
    }
    pub fn device(mut self, device: impl Maybe<String>) -> Self {
        self.device = device.maybe();
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpState {
    Queued,
    Running,
    Sent,
    Confirmed,
    Failed,
    Unknown,
    Cancelled,
    Done,
    /// A calendar write the module holds durably and delivers later
    /// (`module-protocol.md`, "Calendars"): final, so it no longer counts
    /// against the commands in progress and no deadline applies to its
    /// delivery. Only for a calendar write, and only to a core whose
    /// `hello` reads it ([`reads::STORED`]).
    Stored,
}

impl OpState {
    /// Whether the operation has ended.
    pub fn is_final(self) -> bool {
        !matches!(self, OpState::Queued | OpState::Running)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            OpState::Queued => "queued",
            OpState::Running => "running",
            OpState::Sent => "sent",
            OpState::Confirmed => "confirmed",
            OpState::Failed => "failed",
            OpState::Unknown => "unknown",
            OpState::Cancelled => "cancelled",
            OpState::Done => "done",
            OpState::Stored => "stored",
        }
    }
}

/// The state or outcome of a command or a long operation: [`Operation::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Operation {
    pub op: String,
    pub state: OpState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// With a confirmed command whose capability declares a result: its
    /// values by name (a camera snapshot's `picture` address, an AI
    /// model's `answer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<BTreeMap<String, Data>>,
    /// With a `network_map` that is done: the network's map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<Box<NetworkMap>>,
    pub at: i64,
}

impl Operation {
    pub fn new(op: &str, state: OpState) -> Self {
        Operation {
            op: op.into(),
            state,
            progress: None,
            evidence: None,
            error: None,
            result: None,
            map: None,
            at: homesm_base::time::now_ms(),
        }
    }
    /// The operation, done with the network's map.
    pub fn map(mut self, map: NetworkMap) -> Self {
        self.map = Some(Box::new(map));
        self
    }
    /// One value of the command's result.
    pub fn result(mut self, name: &str, value: Data) -> Self {
        self.result
            .get_or_insert_with(BTreeMap::new)
            .insert(name.into(), value);
        self
    }
    /// What the outcome rests on, in plain words.
    pub fn evidence(mut self, text: impl Maybe<String>) -> Self {
        self.evidence = text.maybe();
        self
    }
    pub fn error(mut self, text: impl Maybe<String>) -> Self {
        self.error = text.maybe();
        self
    }
    /// Progress in per cent, held to 0 to 100.
    pub fn progress(mut self, p: f64) -> Self {
        self.progress = Some(p.clamp(0.0, 100.0));
        self
    }
    /// When it was so, milliseconds since 1970 (UTC); now unless set.
    pub fn at(mut self, at: i64) -> Self {
        self.at = at;
        self
    }
}

// ---------------------------------------------------------------- set-up

/// The start of a set-up conversation, from the core: [`SetupStartParams::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SetupStartParams {
    pub flow: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The network the conversation is for: the id of one of the module's
    /// networks, for a conversation listed in that network's `setup`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// The device the conversation is for, by its id within the module: the
    /// one a reconnect conversation brings back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The IP address the person's device reached the core from, when it
    /// came straight from the home network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_address: Option<String>,
    /// For a conversation offered with [`possession::ON_REQUEST`]: true when
    /// it must add only what the person just showed (a flat's person in a
    /// building).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub possession: Option<bool>,
    /// For calsync's `link_calendar`: how many more calendars the home may
    /// link (20 a home, less those it has).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<u32>,
}

impl SetupStartParams {
    pub fn new(flow: impl Into<String>) -> Self {
        SetupStartParams {
            flow: flow.into(),
            language: None,
            network: None,
            device: None,
            client_address: None,
            possession: None,
            room: None,
        }
    }
    /// Asks an [`possession::ON_REQUEST`] conversation to add only what the
    /// person just showed.
    pub fn possession(mut self, asked: impl Into<Option<bool>>) -> Self {
        self.possession = asked.into();
        self
    }
    /// Whether the conversation must add only what the person just showed.
    pub fn possession_asked(&self) -> bool {
        self.possession == Some(true)
    }
    /// The address of the person's device on the home network.
    pub fn client_address(mut self, address: impl Maybe<String>) -> Self {
        self.client_address = address.maybe();
        self
    }
    /// The address the person's device reached the core from, when it came
    /// straight from the home network: a module that finds devices there
    /// points at the one in the person's hand. `None` when the core did not
    /// say, or what it said is not an address.
    pub fn client_ip(&self) -> Option<std::net::IpAddr> {
        self.client_address.as_deref().and_then(|a| a.parse().ok())
    }
    /// The language the core asks the steps' texts in.
    pub fn language(mut self, language: impl Maybe<String>) -> Self {
        self.language = language.maybe();
        self
    }
    /// The network the conversation is for, by its id in `health`.
    pub fn network(mut self, network: impl Maybe<String>) -> Self {
        self.network = network.maybe();
        self
    }
    /// The network the core started the conversation for, if it named one.
    /// A module with several networks uses it for the conversations its
    /// networks list in `setup`; with one network it may ignore it.
    pub fn network_id(&self) -> Option<&str> {
        self.network.as_deref()
    }
    /// The device the conversation is for, by its id within the module.
    pub fn device(mut self, device: impl Maybe<String>) -> Self {
        self.device = device.maybe();
        self
    }
    /// The device the core started the conversation for, if it named one:
    /// the one a reconnect conversation brings back, or the calendar a
    /// write conversation asks the permission to write into.
    pub fn device_id(&self) -> Option<&str> {
        self.device.as_deref()
    }
}

/// The answer to a set-up step, from the core: [`SetupStepParams::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SetupStepParams {
    pub flow_id: String,
    pub input: serde_json::Map<String, serde_json::Value>,
}

impl SetupStepParams {
    pub fn new(flow_id: impl Into<String>, input: serde_json::Map<String, serde_json::Value>) -> Self {
        SetupStepParams {
            flow_id: flow_id.into(),
            input,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Form,
    Choice,
    Progress,
    Done,
    Error,
}

/// An entry of a `choice` step: [`Choice::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Choice {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// An entry of a search's choice: the heading it stands under where
    /// what every search found is listed together, at most 60 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// An entry of a search's choice of the module for described devices:
    /// the id of the device description it would be added with, whose label
    /// the UI shows on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A device found whose firmware is too old: shown, and not chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_required: Option<Box<FirmwareRequired>>,
}

impl Choice {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Choice {
            id: id.into(),
            title: title.into(),
            text: None,
            group: None,
            description: None,
            firmware_required: None,
        }
    }
    /// A line below the entry's title.
    pub fn text(mut self, text: impl Maybe<String>) -> Self {
        self.text = text.maybe();
        self
    }
    /// The heading a found entry stands under ("Found on your home
    /// network"); left out, the module's first brand.
    pub fn group(mut self, group: impl Maybe<String>) -> Self {
        self.group = group.maybe();
        self
    }
    /// The id of the device description a found entry would be added with:
    /// the UI shows that description's label on it.
    pub fn description(mut self, description: impl Maybe<String>) -> Self {
        self.description = description.maybe();
        self
    }
    /// A device found whose firmware is too old for the module: the UI shows
    /// it with its own words and does not let it be chosen.
    pub fn firmware_required(mut self, required: impl Maybe<FirmwareRequired>) -> Self {
        self.firmware_required = required.maybe().map(Box::new);
        self
    }
}

/// A step of a set-up conversation: [`Step::form`], [`Step::choice`],
/// [`Step::progress`], [`Step::done`], [`Step::error`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Step {
    pub kind: StepKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A JSON Schema of the fields to ask for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<Choice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    /// A QR code for the person to scan with a phone. Boxed, as is the
    /// table: a step without them, as most are, stays small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr: Option<Box<Qr>>,
    /// An address the person opens, such as a maker's sign-in page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Box<Link>>,
    /// Results in columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<Box<Table>>,
    /// A text the person copies to another place by hand, such as this
    /// machine's public key; never a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<Box<CopyText>>,
    /// On a reconnect conversation's `done` step: the device that answered,
    /// by its id within the module (the one it was started for when it is
    /// back, another one when a different device joined instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// On an `error` step: the device chosen or typed in is too old for the
    /// module. The step's title and text are for a core that drops it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware_required: Option<Box<FirmwareRequired>>,
}

impl Step {
    pub fn form(title: impl Into<String>, text: Option<String>, form: serde_json::Value) -> Self {
        Step {
            kind: StepKind::Form,
            title: title.into(),
            text,
            form: Some(form),
            choices: None,
            progress: None,
            qr: None,
            link: None,
            table: None,
            copy: None,
            device: None,
            firmware_required: None,
        }
    }
    pub fn choice(title: impl Into<String>, text: Option<String>, choices: Vec<Choice>) -> Self {
        Step {
            kind: StepKind::Choice,
            title: title.into(),
            text,
            form: None,
            choices: Some(choices),
            progress: None,
            qr: None,
            link: None,
            table: None,
            copy: None,
            device: None,
            firmware_required: None,
        }
    }
    /// A progress step without a number: the module is at it, and cannot
    /// say how far (a search that listens for a set time, a handshake).
    pub fn waiting(title: impl Into<String>, text: Option<String>) -> Self {
        Step {
            progress: None,
            ..Step::progress(title, text, 0.0)
        }
    }

    pub fn progress(title: impl Into<String>, text: Option<String>, progress: f64) -> Self {
        Step {
            kind: StepKind::Progress,
            title: title.into(),
            text,
            form: None,
            choices: None,
            progress: Some(progress),
            qr: None,
            link: None,
            table: None,
            copy: None,
            device: None,
            firmware_required: None,
        }
    }
    pub fn done(title: impl Into<String>, text: Option<String>) -> Self {
        Step {
            kind: StepKind::Done,
            title: title.into(),
            text,
            form: None,
            choices: None,
            progress: None,
            qr: None,
            link: None,
            table: None,
            copy: None,
            device: None,
            firmware_required: None,
        }
    }
    pub fn error(title: impl Into<String>, text: Option<String>) -> Self {
        Step {
            kind: StepKind::Error,
            title: title.into(),
            text,
            form: None,
            choices: None,
            progress: None,
            qr: None,
            link: None,
            table: None,
            copy: None,
            device: None,
            firmware_required: None,
        }
    }
    /// The step, with its text below the title.
    pub fn text(mut self, text: impl Maybe<String>) -> Self {
        self.text = text.maybe();
        self
    }
    /// The step with a QR code: what it holds, and what scans it ([`Qr::new`]).
    pub fn with_qr(mut self, text: impl Into<String>, caption: impl Into<String>) -> Self {
        self.qr = Some(Box::new(Qr::new(text, caption)));
        self
    }
    /// The step with a link to open, such as a maker's sign-in page
    /// ([`Link::new`]); an address that is not `https://` or is too long
    /// leaves the step without it.
    pub fn with_link(mut self, url: impl Into<String>, text: impl Into<String>) -> Self {
        self.link = Link::new(url, text).map(Box::new);
        self
    }
    /// The step with a table of results.
    pub fn with_table(mut self, table: Table) -> Self {
        self.table = Some(Box::new(table));
        self
    }
    /// The step with a text to copy and its caption ([`CopyText::new`]):
    /// a value the person carries to another place by hand, never a secret.
    /// A text that is empty or too long leaves the step without it.
    pub fn with_copy(mut self, text: impl Into<String>, caption: impl Into<String>) -> Self {
        self.copy = CopyText::new(text, caption).map(Box::new);
        self
    }
    /// A reconnect conversation's `done` step, naming the device that
    /// answered.
    pub fn device(mut self, device: impl Maybe<String>) -> Self {
        self.device = device.maybe();
        self
    }
    /// An `error` step for a device too old for the module
    /// ([`FirmwareRequired`], with its name or model).
    pub fn firmware_required(mut self, required: impl Maybe<FirmwareRequired>) -> Self {
        self.firmware_required = required.maybe().map(Box::new);
        self
    }
}

/// A text cut to at most `max` characters, the last of them "…".
fn cut(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A QR code on a step: what it holds, and a short caption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Qr {
    pub text: String,
    pub caption: String,
}

impl Qr {
    /// Both are cut to their limits ([`crate::MAX_QR_TEXT`], [`crate::MAX_QR_CAPTION`]).
    pub fn new(text: impl Into<String>, caption: impl Into<String>) -> Self {
        Qr {
            text: cut(text.into(), crate::MAX_QR_TEXT),
            caption: cut(caption.into(), crate::MAX_QR_CAPTION),
        }
    }
}

/// A text to copy on a step: a value the person carries to another place by
/// hand (this machine's public key for a server), and a short caption above
/// it. Never a secret: the UI keeps it on the screen and puts it on the
/// clipboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CopyText {
    pub text: String,
    pub caption: String,
}

impl CopyText {
    /// A text of one line, of 1 to [`crate::MAX_COPY_TEXT`] characters and
    /// not only spaces, and a caption that is not empty, cut to
    /// [`crate::MAX_COPY_CAPTION`]; `None` for any other. The text is never
    /// cut: a value shortened would be copied wrong. One line, because a
    /// browser's copy by hand turns line ends into its own.
    pub fn new(text: impl Into<String>, caption: impl Into<String>) -> Option<Self> {
        let text = text.into();
        let caption = caption.into();
        let n = text.chars().count();
        let line = !text.contains(['\r', '\n']) && !text.trim().is_empty();
        ((1..=crate::MAX_COPY_TEXT).contains(&n) && line && !caption.trim().is_empty()).then(|| CopyText {
            text,
            caption: cut(caption, crate::MAX_COPY_CAPTION),
        })
    }
}

/// A link on a step: an address the person opens in a new tab of their
/// browser (a maker's sign-in page, a page where a code is entered), and
/// what the link says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Link {
    pub url: String,
    pub text: String,
}

impl Link {
    /// An `https://` address of at most [`crate::MAX_LINK_URL`] characters,
    /// or a plain `http://` one on this machine (`127.0.0.1`, `localhost`:
    /// the tests' fakes), the text cut to [`crate::MAX_LINK_TEXT`]; `None`
    /// for any other.
    pub fn new(url: impl Into<String>, text: impl Into<String>) -> Option<Self> {
        let url = url.into();
        let text = text.into();
        let ok = !text.trim().is_empty()
            && url.len() <= crate::MAX_LINK_URL
            && (url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) && url.len() > 8
                || [
                    "http://127.0.0.1:",
                    "http://127.0.0.1/",
                    "http://localhost:",
                    "http://localhost/",
                ]
                .iter()
                .any(|p| url.starts_with(p)))
            && !url.chars().any(|c| c.is_whitespace() || c.is_control());
        ok.then(|| Link {
            url,
            text: cut(text, crate::MAX_LINK_TEXT),
        })
    }
}

/// A column of a step's table. `key` asks for a title the UI has in every
/// language (`docs/contracts/module-protocol.md`, "Set-up conversations").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Column {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl Column {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Column {
            id: id.into(),
            title: cut(title.into(), crate::MAX_COLUMN_TITLE),
            key: None,
        }
    }
    /// The column, with a title the UI has in every language.
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellStatus {
    Ok,
    Warning,
    Failed,
}

/// A typed cell, which the UI formats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cell {
    Text {
        text: String,
    },
    /// A number, with a unit of the catalogue or none.
    Number {
        number: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    /// A duration in milliseconds.
    Duration {
        ms: u64,
    },
    Status {
        status: CellStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
}

impl Cell {
    /// A text, cut to [`crate::MAX_CELL_TEXT`] characters.
    pub fn text(text: impl Into<String>) -> Self {
        Cell::Text {
            text: cut(text.into(), crate::MAX_CELL_TEXT),
        }
    }
    /// A number; one that JSON cannot hold (infinite, not a number) becomes its text.
    pub fn number(number: f64, unit: Option<&str>) -> Self {
        if number.is_finite() {
            Cell::Number {
                number,
                unit: unit.map(str::to_owned),
            }
        } else {
            Cell::text(number.to_string())
        }
    }
    pub fn duration(d: std::time::Duration) -> Self {
        Cell::Duration {
            ms: u64::try_from(d.as_millis()).unwrap_or(u64::MAX),
        }
    }
    /// A status, with a text cut to [`crate::MAX_CELL_TEXT`] characters.
    pub fn status(status: CellStatus, text: Option<String>) -> Self {
        Cell::Status {
            status,
            text: text.map(|t| cut(t, crate::MAX_CELL_TEXT)),
        }
    }
}

/// Results in columns: each row holds its cells by column id, and a column a
/// row leaves out is empty there. At most [`crate::MAX_TABLE_COLUMNS`]
/// columns and [`crate::MAX_TABLE_ROWS`] rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Vec<BTreeMap<String, Cell>>,
}

impl Table {
    /// A table with these columns; those beyond the limit are left out.
    pub fn new(mut columns: Vec<Column>) -> Self {
        columns.truncate(crate::MAX_TABLE_COLUMNS);
        Table {
            columns,
            rows: Vec::new(),
        }
    }
    /// Adds a row of cells by column id; cells of no column are left out.
    /// Answers false, and adds nothing, when the table holds its rows.
    pub fn push<'a>(&mut self, cells: impl IntoIterator<Item = (&'a str, Cell)>) -> bool {
        if self.is_full() {
            return false;
        }
        let row = cells
            .into_iter()
            .filter(|(id, _)| self.columns.iter().any(|c| c.id == *id))
            .map(|(id, cell)| (id.to_owned(), cell))
            .collect();
        self.rows.push(row);
        true
    }
    pub fn is_full(&self) -> bool {
        self.rows.len() >= crate::MAX_TABLE_ROWS
    }
}

/// A step of the set-up conversation `flow_id`: [`SetupStep::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SetupStep {
    pub flow_id: String,
    pub step: Step,
}

impl SetupStep {
    pub fn new(flow_id: impl Into<String>, step: Step) -> Self {
        SetupStep {
            flow_id: flow_id.into(),
            step,
        }
    }
}

// ---------------------------------------------------------------- backup, shutdown

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupParams {
    pub folder: String,
}

/// A file a module wrote for `backup`: [`BackupFile::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BackupFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

impl BackupFile {
    /// A file by its path within the folder, its size and its SHA-256 in hex.
    pub fn new(path: impl Into<String>, bytes: u64, sha256: impl Into<String>) -> Self {
        BackupFile {
            path: path.into(),
            bytes,
            sha256: sha256.into(),
        }
    }
}

/// The answer to `backup`: [`BackupResult::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BackupResult {
    pub files: Vec<BackupFile>,
}

impl BackupResult {
    pub fn new(files: Vec<BackupFile>) -> Self {
        BackupResult { files }
    }
}

/// Why the core asks a module to shut down. A module that matches it has an
/// arm for the reasons it does not know: the protocol may add one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ShutdownReason {
    Stop,
    Restart,
    Update,
    SafeMode,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShutdownParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ShutdownReason>,
}

/// An empty result or parameter object, `{}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Empty {}

/// Method names.
pub mod method {
    pub const HELLO: &str = "hello";
    pub const HEALTH: &str = "health";
    pub const INVENTORY_SNAPSHOT: &str = "inventory.snapshot";
    pub const VALUES_SNAPSHOT: &str = "values.snapshot";
    pub const SUBSCRIBE: &str = "subscribe";
    pub const COMMAND: &str = "command";
    pub const OPERATION_START: &str = "operation.start";
    pub const OPERATION_CANCEL: &str = "operation.cancel";
    pub const SETUP_START: &str = "setup.start";
    pub const SETUP_STEP: &str = "setup.step";
    pub const DEVICE_REMOVE: &str = "device.remove";
    /// Reads one device's values again (`DeviceRef`); only to a module that
    /// offers [`super::offer::REFRESH`].
    pub const DEVICE_REFRESH: &str = "device.refresh";
    pub const DEVICE_REPLACED: &str = "device.replaced";
    pub const FIRMWARE_CHECK: &str = "firmware.check";
    /// One page of a folder of a media library ([`super::LibraryBrowseParams`]);
    /// only to a module that offers [`super::offer::LIBRARY`].
    pub const LIBRARY_BROWSE: &str = "library.browse";
    /// The weather at a point over a span ([`super::WeatherForecastParams`]);
    /// only to a module that offers [`super::offer::FORECAST`].
    pub const WEATHER_FORECAST: &str = "weather.forecast";
    /// A page of one calendar's occurrences, or its days
    /// ([`super::CalendarRangeParams`]); only to a module that offers
    /// [`super::offer::CALENDAR`].
    pub const CALENDAR_RANGE: &str = "calendar.range";
    /// A person looks at these calendars ([`super::CalendarWatchParams`]).
    pub const CALENDAR_WATCH: &str = "calendar.watch";
    /// What a calendar's owner chose for it ([`super::CalendarConfigureParams`]).
    pub const CALENDAR_CONFIGURE: &str = "calendar.configure";
    /// The calendars a module hands over, or forgets
    /// ([`super::CalendarHandoverParams`]); only to a module that offers
    /// [`super::offer::CALENDAR_HANDOVER`].
    pub const CALENDAR_HANDOVER: &str = "calendar.handover";
    /// The calendars another module handed over, to `calsync`
    /// ([`super::CalendarAdoptParams`]).
    pub const CALENDAR_ADOPT: &str = "calendar.adopt";
    pub const BACKUP: &str = "backup";
    pub const SHUTDOWN: &str = "shutdown";
    // Notifications.
    pub const VALUES_CHANGED: &str = "values.changed";
    pub const EVENTS: &str = "events";
    pub const INVENTORY_CHANGED: &str = "inventory.changed";
    pub const OPERATION_UPDATED: &str = "operation.updated";
    pub const SETUP_UPDATED: &str = "setup.updated";
    pub const GAP: &str = "gap";
    pub const HEALTH_CHANGED: &str = "health.changed";
    /// What the core's index holds of one calendar ([`super::CalendarHorizon`]).
    pub const CALENDAR_HORIZON: &str = "calendar.horizon";
    /// How one calendar stands with its account ([`super::CalendarState`]).
    pub const CALENDAR_STATE: &str = "calendar.state";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::*;
    use crate::rpc::Incoming;

    /// Every example message parses as JSON-RPC, and its params or result
    /// parse into the matching type.
    #[test]
    fn examples_parse() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/examples/module-messages"
        );
        let mut seen = 0;
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut last_method = String::new();
        for e in entries {
            let text = std::fs::read_to_string(e.path()).unwrap();
            let msg = Incoming::parse(&text).unwrap_or_else(|err| panic!("{:?}: {err:?}", e.path()));
            let name = e.file_name().to_string_lossy().to_string();
            match msg {
                Incoming::Request { method, params, .. } => {
                    last_method = method.clone();
                    match method.as_str() {
                        method::HELLO => drop(serde_json::from_value::<HelloParams>(params).unwrap()),
                        method::COMMAND => drop(serde_json::from_value::<CommandParams>(params).unwrap()),
                        method::BACKUP => drop(serde_json::from_value::<BackupParams>(params).unwrap()),
                        method::OPERATION_START => {
                            drop(serde_json::from_value::<OperationStartParams>(params).unwrap())
                        }
                        method::SETUP_START => {
                            drop(serde_json::from_value::<SetupStartParams>(params).unwrap())
                        }
                        method::SETUP_STEP => {
                            let p = serde_json::from_value::<SetupStepParams>(params).unwrap();
                            // A multi-line field's value arrives with its line ends.
                            if name.contains("multiline") {
                                let v = p.input.values().find_map(|v| v.as_str()).unwrap_or_default();
                                assert!(v.contains('\n'), "{name}");
                            }
                        }
                        method::DEVICE_REMOVE | method::DEVICE_REFRESH => {
                            drop(serde_json::from_value::<DeviceRef>(params).unwrap())
                        }
                        method::DEVICE_REPLACED => {
                            let p = serde_json::from_value::<DeviceReplacedParams>(params).unwrap();
                            assert_ne!(p.old, p.new, "{name}");
                        }
                        method::FIRMWARE_CHECK => {
                            drop(serde_json::from_value::<FirmwareCheckParams>(params).unwrap())
                        }
                        method::LIBRARY_BROWSE => {
                            let p = serde_json::from_value::<LibraryBrowseParams>(params).unwrap();
                            assert!(p.count() <= LibraryBrowseParams::MAX_COUNT, "{name}");
                        }
                        method::WEATHER_FORECAST => {
                            let p = serde_json::from_value::<WeatherForecastParams>(params).unwrap();
                            p.span().unwrap_or_else(|e| panic!("{name}: {e}"));
                        }
                        method::CALENDAR_RANGE => {
                            let p = serde_json::from_value::<CalendarRangeParams>(params).unwrap();
                            assert!(p.from < p.to, "{name}");
                        }
                        method::CALENDAR_CONFIGURE => {
                            let p = serde_json::from_value::<CalendarConfigureParams>(params).unwrap();
                            assert!((MIN_EVERY..=MAX_EVERY).contains(&p.every), "{name}");
                        }
                        method::CALENDAR_WATCH => {
                            let p = serde_json::from_value::<CalendarWatchParams>(params).unwrap();
                            assert!(
                                !p.calendars.is_empty() && p.calendars.len() <= MAX_WATCH,
                                "{name}"
                            );
                        }
                        method::CALENDAR_HANDOVER => {
                            let p = serde_json::from_value::<CalendarHandoverParams>(params).unwrap();
                            assert!(p.drop.len() <= MAX_HANDOVER, "{name}");
                        }
                        method::CALENDAR_ADOPT => {
                            let p = serde_json::from_value::<CalendarAdoptParams>(params).unwrap();
                            assert!(!p.entries.is_empty() && p.entries.len() <= MAX_HANDOVER, "{name}");
                        }
                        other => panic!("{name}: no check for {other}"),
                    }
                }
                Incoming::Notification { method, params } => match method.as_str() {
                    method::VALUES_CHANGED => drop(serde_json::from_value::<ValuesChanged>(params).unwrap()),
                    method::EVENTS => drop(serde_json::from_value::<Events>(params).unwrap()),
                    method::OPERATION_UPDATED => drop(serde_json::from_value::<Operation>(params).unwrap()),
                    method::SETUP_UPDATED => drop(serde_json::from_value::<SetupStep>(params).unwrap()),
                    method::HEALTH_CHANGED => drop(serde_json::from_value::<Health>(params).unwrap()),
                    method::INVENTORY_CHANGED => {
                        drop(serde_json::from_value::<InventoryChanged>(params).unwrap())
                    }
                    method::CALENDAR_STATE => {
                        let st = serde_json::from_value::<CalendarState>(params).unwrap();
                        assert!(st.account.id.len() <= MAX_ACCOUNT_ID, "{name}");
                    }
                    method::CALENDAR_HORIZON => {
                        let h = serde_json::from_value::<CalendarHorizon>(params).unwrap();
                        assert!(
                            h.upsert.len() <= MAX_HORIZON_ITEMS && h.remove.len() <= MAX_HORIZON_ITEMS,
                            "{name}"
                        );
                    }
                    other => panic!("{name}: no check for {other}"),
                },
                Incoming::Response { result, .. } => {
                    if name.contains("hello") {
                        serde_json::from_value::<HelloResult>(result).unwrap();
                    } else if name.contains("inventory") {
                        serde_json::from_value::<InventorySnapshot>(result).unwrap();
                    } else if name.contains("setup") {
                        let s = serde_json::from_value::<SetupStep>(result).unwrap();
                        // A text to copy is read within its limits.
                        if name.contains("copy") {
                            let c = s.step.copy.as_deref().unwrap();
                            assert!(c.text.chars().count() <= crate::MAX_COPY_TEXT, "{name}");
                            assert!(c.caption.chars().count() <= crate::MAX_COPY_CAPTION, "{name}");
                        }
                    } else if name.contains("library") {
                        let p = serde_json::from_value::<LibraryPage>(result).unwrap();
                        assert!(p.items.len() as u32 <= LibraryBrowseParams::MAX_COUNT, "{name}");
                    } else if name.contains("forecast") {
                        let f = serde_json::from_value::<WeatherForecast>(result).unwrap();
                        assert!(f.points.len() <= WeatherForecast::MAX_POINTS, "{name}");
                        assert!(homesm_base::time::parse_rfc3339(&f.until).is_some(), "{name}");
                    } else if name.contains("calendar-days") {
                        drop(serde_json::from_value::<CalendarDays>(result).unwrap());
                    } else if name.contains("calendar-page") || name.contains("calendar-event-whole") {
                        let p = serde_json::from_value::<CalendarPage>(result).unwrap();
                        assert!(p.items.len() as u32 <= MAX_RANGE_COUNT, "{name}");
                    } else if name.contains("calendar-handover-entries") {
                        drop(serde_json::from_value::<CalendarEntries>(result).unwrap());
                    } else if name.contains("calendar-adopted") {
                        drop(serde_json::from_value::<CalendarAdopted>(result).unwrap());
                    } else {
                        panic!("{name}: no check (after {last_method})");
                    }
                }
                Incoming::Error { error, .. } => assert!(error.code > 1000),
            }
            seen += 1;
        }
        assert!(seen >= 10);
    }

    /// A forecast's point has at most two decimals and its span at most
    /// ten days; anything else is refused before the module sees it.
    #[test]
    fn a_forecast_is_asked_for_a_rounded_point_and_a_short_span() {
        let t = 1_795_000_000_000;
        let p = WeatherForecastParams::new(51.5169, -0.1342, t, t + 3 * homesm_base::time::DAY);
        assert_eq!((p.latitude, p.longitude), (51.52, -0.13));
        assert_eq!(p.span(), Ok((t, t + 3 * homesm_base::time::DAY)));
        let at = |lat: f64, lon: f64, days: i64| WeatherForecastParams {
            latitude: lat,
            longitude: lon,
            ..WeatherForecastParams::new(0.0, 0.0, t, t + days * homesm_base::time::DAY)
        };
        assert!(at(51.51, -0.07, 10).span().is_ok());
        assert!(at(51.517, -0.13, 1).span().is_err(), "three decimals");
        assert!(at(51.51, -0.1342, 1).span().is_err(), "four decimals");
        assert!(at(91.0, 13.4, 1).span().is_err());
        assert!(at(f64::NAN, 13.4, 1).span().is_err());
        assert!(at(51.51, -0.14, 11).span().is_err(), "eleven days");
        let back = WeatherForecastParams {
            to: p.from.clone(),
            ..p.clone()
        };
        assert!(back.span().is_err());
    }

    /// An event from a sender that knows no cause still reads, with none;
    /// one with a cause keeps it, and an event without one writes none.
    #[test]
    fn an_event_reads_with_or_without_its_cause() {
        let old: Event = serde_json::from_value(serde_json::json!({
            "device": "d1", "part": "main", "capability": "button", "event": "pressed", "at": 1
        }))
        .unwrap();
        assert_eq!(old.cause, None);
        assert!(serde_json::to_value(&old).unwrap().get("cause").is_none());
        let e = Event::new("cal1", "main", "calendar", "added")
            .at(2)
            .cause(Cause::new(homesm_base::CauseBy::Rule, "school_events"));
        let back: Event = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
        assert_eq!(
            back.cause.as_ref().and_then(|c| c.id.as_deref()),
            Some("school_events")
        );
    }

    /// A network, a device and a module built without the fields added
    /// later write only what they hold; the added ones are read back.
    #[test]
    fn networks_and_what_connects() {
        let n = Network::new("zb", NetworkState::Running).detail("on channel 20");
        assert_eq!(
            serde_json::to_value(&n).unwrap(),
            serde_json::json!({"id": "zb", "state": "running", "detail": "on channel 20"})
        );
        let n = n
            .kind(connects::ZIGBEE, "Zigbee network")
            .radio(Radio::new("c", "SMHUB radio 1", NetworkState::Running))
            .channel(20)
            .pairing(true);
        let v = serde_json::to_value(&n).unwrap();
        assert_eq!(v["type"], "zigbee");
        assert_eq!(
            v["radios"][0],
            serde_json::json!({"id": "c", "title": "SMHUB radio 1", "state": "running"})
        );
        assert!(v.get("backup").is_none());
        assert_eq!(serde_json::from_value::<Network>(v).unwrap(), n);

        let part = Part::new("main", vec![PartCapability::new("onoff")]);
        let d = Device::new(
            "x",
            vec![Identifier::new("mac", "aa")],
            Availability::Online,
            vec![part],
        );
        assert!(serde_json::to_value(&d).unwrap().get("network").is_none());

        let info = ModuleInfo::new("m", "M", "1")
            .setup(vec![SetupFlow::new("add", "Add").purpose(purpose::ADD)])
            .connects(&[connects::LAN])
            .brands(&["WLED"]);
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(
            v["setup"][0],
            serde_json::json!({"id": "add", "title": "Add", "purpose": "add"})
        );
        assert_eq!(v["connects"], serde_json::json!(["lan"]));
        assert_eq!(serde_json::from_value::<ModuleInfo>(v).unwrap(), info);
    }

    /// A set-up conversation or a pairing window started for one network
    /// names it; the module reads it with `network_id`.
    #[test]
    fn started_for_a_network() {
        let p = SetupStartParams::new("radio").language("fr");
        assert_eq!(p.network_id(), None);
        assert!(serde_json::to_value(&p).unwrap().get("network").is_none());
        let p = p.network("zb_2");
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"flow": "radio", "language": "fr", "network": "zb_2"})
        );
        let read: SetupStartParams =
            serde_json::from_value(serde_json::json!({"flow": "radio", "network": "zb_2"})).unwrap();
        assert_eq!(read.network_id(), Some("zb_2"));
        assert_eq!(p.network(None::<String>).network_id(), None);

        let mut options = serde_json::Map::new();
        options.insert("network".into(), serde_json::json!("zb_2"));
        let o = OperationStartParams::new("op_1", OperationKind::PairingWindow);
        assert_eq!(o.network_id(), None);
        assert_eq!(o.options(options).network_id(), Some("zb_2"));
    }

    /// A conversation that proves possession says so; one that does not
    /// is as before, and a module that knows nothing of it reads a start
    /// that asks for it all the same.
    #[test]
    fn possession_is_offered_per_conversation_and_asked_for_on_request() {
        let f = SetupFlow::new("add", "Add a phone")
            .purpose(purpose::ADD)
            .possession(possession::ON_REQUEST);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            serde_json::json!({"id": "add", "title": "Add a phone", "purpose": "add", "possession": "on_request"})
        );
        let plain = SetupFlow::new("add", "Add").purpose(purpose::ADD);
        assert!(serde_json::to_value(&plain).unwrap().get("possession").is_none());
        let p = SetupStartParams::new("add");
        assert!(!p.possession_asked());
        assert!(serde_json::to_value(&p).unwrap().get("possession").is_none());
        let p = p.possession(true);
        assert!(p.possession_asked());
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"flow": "add", "possession": true})
        );
        let read: SetupStartParams =
            serde_json::from_value(serde_json::json!({"flow": "add", "possession": true, "later": 1}))
                .unwrap();
        assert!(read.possession_asked());
        let read: SetupFlow = serde_json::from_value(
            serde_json::json!({"id": "add", "title": "Add", "possession": "later_kind"}),
        )
        .unwrap();
        assert_eq!(read.possession.as_deref(), Some("later_kind"));
    }

    /// A reconnect conversation is offered for some networks, started for
    /// one device, and its end names the device that answered.
    #[test]
    fn a_reconnect_conversation_names_its_device() {
        let f = SetupFlow::new("reconnect", "Reconnect a device")
            .purpose(purpose::RECONNECT)
            .networks(&["zb"]);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            serde_json::json!({"id": "reconnect", "title": "Reconnect a device", "purpose": "reconnect", "networks": ["zb"]})
        );
        let all = SetupFlow::new("reconnect", "Reconnect").purpose(purpose::RECONNECT);
        assert!(serde_json::to_value(&all).unwrap().get("networks").is_none());
        let p = SetupStartParams::new("reconnect").device("0x00a1");
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"flow": "reconnect", "device": "0x00a1"})
        );
        let read: SetupStartParams =
            serde_json::from_value(serde_json::json!({"flow": "reconnect", "device": "0x00a1"})).unwrap();
        assert_eq!(read.device_id(), Some("0x00a1"));
        assert_eq!(SetupStartParams::new("add").device_id(), None);
        let done = Step::done("Back", None).device("0x00a1");
        assert_eq!(serde_json::to_value(&done).unwrap()["device"], "0x00a1");
        assert!(
            serde_json::to_value(Step::done("Back", None))
                .unwrap()
                .get("device")
                .is_none()
        );
    }

    /// A conversation that finds a network's best channel is listed in the
    /// network's `setup` and started for it.
    #[test]
    fn a_channel_conversation_is_for_one_network() {
        let f = SetupFlow::new("channel", "Change the Zigbee channel").purpose(purpose::CHANNEL);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            serde_json::json!({"id": "channel", "title": "Change the Zigbee channel", "purpose": "channel"})
        );
        let n = Network::new("zb", NetworkState::Running).setup(&["channel"]);
        assert_eq!(
            serde_json::to_value(&n).unwrap()["setup"],
            serde_json::json!(["channel"])
        );
        let p = SetupStartParams::new("channel").network("zb");
        assert_eq!(p.network_id(), Some("zb"));
    }

    /// A conversation started from a device on the home network carries
    /// that device's address; without it, or with something that is not an
    /// address, a module reads none.
    #[test]
    fn started_from_a_device_at_home() {
        let p = SetupStartParams::new("add");
        assert_eq!(p.client_ip(), None);
        assert!(serde_json::to_value(&p).unwrap().get("client_address").is_none());
        let p = p.client_address("192.168.1.84");
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"flow": "add", "client_address": "192.168.1.84"})
        );
        assert_eq!(p.client_ip(), Some("192.168.1.84".parse().unwrap()));
        let read: SetupStartParams =
            serde_json::from_value(serde_json::json!({"flow": "add", "client_address": "fe80::1"})).unwrap();
        assert_eq!(read.client_ip(), Some("fe80::1".parse().unwrap()));
        assert_eq!(p.client_address("a phone").client_ip(), None);
    }

    /// A device says when its module's reconnect conversation applies to it
    /// otherwise than as listed; left out, nothing is said.
    #[test]
    fn a_device_says_when_reconnect_is_needed_or_does_not_apply() {
        let d = Device::new(
            "plug",
            vec![Identifier::new("ip", "192.168.1.20")],
            Availability::Offline,
            vec![Part::new("main", vec![PartCapability::new("onoff")])],
        );
        assert!(serde_json::to_value(&d).unwrap().get("reconnect").is_none());
        let held = d.clone().reconnect(Reconnect::Needed);
        let v = serde_json::to_value(&held).unwrap();
        assert_eq!(v["reconnect"], "needed");
        assert_eq!(serde_json::from_value::<Device>(v).unwrap(), held);
        let none = d.reconnect(Reconnect::None);
        assert_eq!(serde_json::to_value(&none).unwrap()["reconnect"], "none");
        // A value of a newer module is read as left out, and the device kept.
        let mut later = serde_json::to_value(&none).unwrap();
        later["reconnect"] = "by_hand".into();
        let read = serde_json::from_value::<Device>(later).unwrap();
        assert_eq!(read.reconnect, None);
        let mut other = serde_json::to_value(&read).unwrap();
        other["device"] = "plug_2".into();
        other["reconnect"] = 7.into();
        let both: Vec<Device> =
            serde_json::from_value(serde_json::json!([serde_json::to_value(&read).unwrap(), other])).unwrap();
        assert_eq!(both.len(), 2, "an unknown value loses no device");
    }

    /// A device that left its network says when; joining again clears it.
    #[test]
    fn joined_and_left() {
        let d = Device::new(
            "plug",
            vec![Identifier::new("zigbee_ieee", "00:11:22:33:44:55:66:77")],
            Availability::Offline,
            vec![Part::new("main", vec![PartCapability::new("onoff")])],
        )
        .joined_at(1_700_000_000_000)
        .left_at(1_700_000_600_000);
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(
            (v["joined_at"].as_i64(), v["left_at"].as_i64()),
            (Some(1_700_000_000_000), Some(1_700_000_600_000))
        );
        assert_eq!(serde_json::from_value::<Device>(v).unwrap(), d);
        let back = d.joined_at(1_700_000_613_000).left_at(None::<i64>);
        let v = serde_json::to_value(&back).unwrap();
        assert!(v.get("left_at").is_none());
        assert_eq!(v["joined_at"], 1_700_000_613_000_i64);
    }

    /// `value` without the fields named `future…`, at every level.
    fn known(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(o) => o
                .iter()
                .filter(|(k, _)| !k.starts_with("future"))
                .map(|(k, v)| (k.clone(), known(v)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            serde_json::Value::Array(a) => a.iter().map(known).collect(),
            v => v.clone(),
        }
    }

    /// A message with fields of a later release (`future…`) is read, and
    /// they are ignored: what is read is the message without them.
    fn reads<T: serde::de::DeserializeOwned + Serialize>(message: serde_json::Value) {
        let read: T = serde_json::from_value(message.clone()).unwrap_or_else(|e| panic!("{e}: {message}"));
        assert_eq!(serde_json::to_value(&read).unwrap(), known(&message));
    }

    /// Both ways, a reader ignores a field it does not know, at any level.
    #[test]
    fn unknown_fields_are_ignored() {
        use serde_json::json;
        let cursor = json!({"session": "s1", "seq": 4, "future": 1});
        // Module → core.
        reads::<HelloResult>(json!({
            "protocol": 1, "future": {"x": 1},
            "module": {"id": "m", "name": "M", "version": "1", "offers": ["setup"], "future_offers": [],
                "setup": [{"id": "add", "title": "Add", "purpose": "add", "future": true}]}
        }));
        let device = json!({
            "device": "lamp", "future_colour_of_box": "grey",
            "identifiers": [{"scheme": "mac", "value": "aa", "future": 1}],
            "versions": {"software": "1.2", "future": "x"},
            "firmware": {"installed": "0x01", "future": 1, "checked_at": 5,
                "update": {"version": "0x02", "sleepy": true, "future": 2},
                "updating": {"op": "op_9", "version": "0x02", "future": 3}},
            "availability": "online",
            "parts": [{"part": "main", "future": 2, "capabilities": [{"capability": "level", "future": 3,
                "limits": {"level": {"min": 1.0, "max": 100.0, "future": 4}}}]}]
        });
        reads::<InventorySnapshot>(json!({"cursor": cursor, "devices": [device], "future": []}));
        reads::<InventoryChanged>(json!({"cursor": cursor, "updated": [device], "future": []}));
        reads::<ValuesChanged>(json!({"cursor": cursor, "readings": [{
            "device": "lamp", "part": "main", "capability": "level", "value": "level", "data": 40.0,
            "at": 5, "quality": "fresh", "future": 1, "cause": {"by": "person", "id": "p1", "future": 2}}]}));
        reads::<Events>(json!({"cursor": cursor, "events": [{
            "device": "b", "part": "main", "capability": "push_button", "event": "pressed", "at": 5, "future": 1}]}));
        reads::<Health>(
            json!({"state": "ok", "future": 1, "networks": [{"id": "zb", "state": "running",
            "type": "zigbee", "future": 2, "radios": [{"id": "r", "title": "Radio", "future": 3}]}]}),
        );
        reads::<Operation>(json!({"op": "op_1", "state": "confirmed", "at": 5, "future": 1}));
        reads::<SetupStep>(
            json!({"flow_id": "f_1", "future": 1, "step": {"kind": "choice", "title": "Pick",
            "future": 2, "choices": [{"id": "a", "title": "A", "future": 3}],
            "qr": {"text": "x", "caption": "Scan", "future": 4},
            "table": {"columns": [{"id": "c", "title": "C", "future": 5}], "rows": [], "future": 6}}}),
        );
        reads::<BackupResult>(json!({"future": 1, "files": [{"path": "a", "bytes": 1,
            "sha256": "0000000000000000000000000000000000000000000000000000000000000000", "future": 2}]}));
        // Core → module.
        reads::<HelloParams>(json!({"core_version": "1", "protocols": [1], "catalogue": "1", "future": 1}));
        reads::<CommandParams>(
            json!({"op": "op_1", "device": "lamp", "part": "main", "capability": "onoff",
            "command": "on", "deadline_ms": 5000, "future": 1, "cause": {"by": "rule", "id": "r1", "future": 2}}),
        );
        reads::<OperationStartParams>(
            json!({"op": "op_2", "kind": "pairing_window", "duration_s": 60, "future": 1}),
        );
        for kind in ["network_stop", "network_start", "network_restart"] {
            let start = json!({"op": "op_4", "kind": kind, "options": {"network": "zb"}, "future": 1});
            reads::<OperationStartParams>(start.clone());
            let start: OperationStartParams = serde_json::from_value(start).unwrap();
            assert_eq!(start.network_id(), Some("zb"));
        }
        reads::<SetupStartParams>(json!({"flow": "add", "language": "fr", "network": "zb", "future": 1}));
        reads::<FirmwareCheckParams>(json!({"op": "op_3", "device": "lamp", "future": 1}));
        reads::<SetupStepParams>(json!({"flow_id": "f_1", "input": {"name": "x"}, "future": 1}));
        reads::<SubscribeParams>(json!({"from": cursor, "future": 1}));
        reads::<ValuesSnapshotParams>(json!({"devices": ["lamp"], "future": 1}));
        reads::<ShutdownParams>(json!({"reason": "stop", "future": 1}));
        reads::<BackupParams>(json!({"folder": "/var/b", "future": 1}));
        reads::<Empty>(json!({"future": 1}));
        // A colour's forms are closed: an object with another field is not a value.
        assert!(serde_json::from_value::<Data>(json!({"rgb": "#ff0000", "future": 1})).is_err());
    }

    /// A message built with its constructor writes only what it holds; a
    /// setter takes the value, a text as `&str` or `String`, or an `Option`
    /// of it, `None` leaving the field out.
    #[test]
    fn constructors_and_setters() {
        let name: Option<String> = None;
        let room = String::from("Kitchen");
        let d = Device::new(
            "lamp_1",
            vec![Identifier::new("zigbee_ieee", "00:11:22:33:44:55:66:77")],
            Availability::Online,
            vec![
                Part::new("main", vec![PartCapability::new("onoff")])
                    .kind(None::<&str>)
                    .label("Left"),
            ],
        )
        .maker("IKEA")
        .model(String::from("TRADFRI bulb"))
        .model_id(Some("LED1545G12"))
        .versions(Versions::new().software(Some(String::from("2.3.087"))))
        .network("zb")
        .suggested_name(name)
        .suggested_room(&room);
        assert_eq!(
            serde_json::to_value(&d).unwrap(),
            serde_json::json!({
                "device": "lamp_1",
                "identifiers": [{"scheme": "zigbee_ieee", "value": "00:11:22:33:44:55:66:77"}],
                "maker": "IKEA", "model": "TRADFRI bulb", "model_id": "LED1545G12",
                "versions": {"software": "2.3.087"},
                "network": "zb", "suggested_room": "Kitchen",
                "availability": "online",
                "parts": [{"part": "main", "label": "Left", "capabilities": [{"capability": "onoff"}]}]
            })
        );
        assert_eq!(
            serde_json::to_value(Limits::range(2200.0, 4000.0).step(None)).unwrap(),
            serde_json::json!({"min": 2200.0, "max": 4000.0})
        );
        let h = Health::new(HealthState::Degraded)
            .detail("one network failed")
            .network(
                Network::new("zb", NetworkState::Failed)
                    .devices(3)
                    .backup(true)
                    .control(true),
            );
        assert_eq!(
            serde_json::to_value(&h).unwrap(),
            serde_json::json!({"state": "degraded", "detail": "one network failed",
                "networks": [{"id": "zb", "state": "failed", "devices": 3, "backup": true, "control": true}]})
        );
        let r = Reading::new("lamp_1", "main", "onoff", "on", Data::Bool(true)).at(5);
        assert_eq!((r.quality, r.at, r.cause), (Quality::Fresh, 5, None));
        let step = SetupStep::new(
            "f_1",
            Step::choice("Pick one", None, vec![Choice::new("a", "A").text("first")]),
        );
        assert_eq!(
            serde_json::to_value(&step).unwrap(),
            serde_json::json!({"flow_id": "f_1", "step": {"kind": "choice", "title": "Pick one",
                "choices": [{"id": "a", "title": "A", "text": "first"}]}})
        );
        let c = CommandParams::new("op_1", "lamp_1", "main", "onoff", "on").arg("x", Data::Null);
        assert_eq!((c.deadline_ms, c.args.len()), (crate::REQUEST_TIMEOUT_MS, 1));
    }

    /// A device too old for its module, an entry of a choice and an error
    /// step carry `firmware_required` as the schema has it, and only when set.
    #[test]
    fn firmware_too_old() {
        use serde_json::json;
        let req = FirmwareRequired::new("v3.4.5.dev1").installed("v2.7.6".to_string());
        let device = Device::new("slzb_1", Vec::new(), Availability::Online, Vec::new())
            .firmware_required(req.clone());
        let v = serde_json::to_value(&device).unwrap();
        assert_eq!(
            v["firmware_required"],
            json!({"version": "v3.4.5.dev1", "installed": "v2.7.6"})
        );
        let back: Device = serde_json::from_value(v).unwrap();
        assert_eq!(back.firmware_required.as_deref(), Some(&req));
        let plain = Device::new("x", Vec::new(), Availability::Online, Vec::new());
        assert!(
            serde_json::to_value(&plain)
                .unwrap()
                .get("firmware_required")
                .is_none()
        );

        let entry =
            Choice::new("slzb_1", "slzb-kitchen").firmware_required(FirmwareRequired::new("v3.4.5.dev1"));
        assert_eq!(
            serde_json::to_value(&entry).unwrap()["firmware_required"],
            json!({"version": "v3.4.5.dev1"})
        );
        assert!(
            serde_json::to_value(Choice::new("a", "b"))
                .unwrap()
                .get("firmware_required")
                .is_none()
        );

        let step = Step::error("This device's firmware is too old", None).firmware_required(
            FirmwareRequired::new("v3.4.5.dev1")
                .name("slzb-kitchen".to_string())
                .model("SLZB-06M".to_string()),
        );
        let v = serde_json::to_value(&step).unwrap();
        assert_eq!(v["firmware_required"]["model"], "SLZB-06M");
        let back: Step = serde_json::from_value(v).unwrap();
        assert_eq!(back, step);
    }

    /// A device's firmware is written as the schema has it, its flags only
    /// when set, and read back the same; a firmware update says the version
    /// it installs.
    #[test]
    fn firmware_of_a_device() {
        let fw = Firmware::new()
            .installed("0x23087631")
            .update(
                FirmwareUpdate::new("0x23094631")
                    .size(245_760)
                    .notes(None::<&str>)
                    .duration_s(900)
                    .keep_powered(true),
            )
            .checked_at(5)
            .updating(FirmwareUpdating::new("op_fw_9", "0x23094631"));
        let d = Device::new(
            "lamp_1",
            vec![Identifier::new("mac", "aa")],
            Availability::Online,
            vec![Part::new("main", vec![PartCapability::new("onoff")])],
        )
        .firmware(fw.clone());
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(
            v["firmware"],
            serde_json::json!({"installed": "0x23087631", "checked_at": 5,
                "update": {"version": "0x23094631", "size": 245760, "duration_s": 900, "keep_powered": true},
                "updating": {"op": "op_fw_9", "version": "0x23094631"}})
        );
        let back: Device = serde_json::from_value(v).unwrap();
        assert_eq!(back.firmware.as_deref(), Some(&fw));
        let plain = Device::new("x", Vec::new(), Availability::Online, Vec::new()).firmware(None);
        assert!(serde_json::to_value(&plain).unwrap().get("firmware").is_none());
        let start = OperationStartParams::new("op_fw_9", OperationKind::FirmwareUpdate)
            .device("lamp_1")
            .options(serde_json::json!({"version": "0x23094631"}).as_object().cloned());
        assert_eq!(start.firmware_version(), Some("0x23094631"));
        assert_eq!(
            serde_json::to_value(FirmwareCheckParams::new("op_3").device(None::<&str>)).unwrap(),
            serde_json::json!({"op": "op_3"})
        );
    }

    /// A link is an https address within its limit, or none.
    #[test]
    fn links() {
        let form = || {
            Step::form(
                "Sign in",
                None,
                serde_json::json!({"type": "object", "properties": {}}),
            )
        };
        let s = form().with_link("https://accounts.example.com/authorize?a=1", "x".repeat(100));
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["link"]["url"], "https://accounts.example.com/authorize?a=1");
        assert_eq!(
            v["link"]["text"].as_str().unwrap().chars().count(),
            crate::MAX_LINK_TEXT
        );
        assert_eq!(serde_json::from_value::<Step>(v).unwrap(), s);
        for bad in [
            "http://example.com/".to_owned(),
            "http://127.0.0.1.example.com/".to_owned(),
            "javascript:alert(1)".to_owned(),
            "https://".to_owned(),
            "https://a b".to_owned(),
            format!("https://example.com/{}", "a".repeat(crate::MAX_LINK_URL)),
        ] {
            assert!(form().with_link(bad.clone(), "Open").link.is_none(), "{bad}");
        }
        assert!(serde_json::to_value(form()).unwrap().get("link").is_none());
        assert!(
            form()
                .with_link("http://127.0.0.1:41873/authorize", "Open")
                .link
                .is_some(),
            "a fake on this machine"
        );
    }

    /// A text to copy is written as the schema has them and read back the
    /// same; its limits count characters, and a text beyond them is left
    /// out rather than cut.
    #[test]
    fn texts_to_copy() {
        let key = "dGhpcyBpcyBhbiBleGFtcGxlIGtleSwgbm90IHJlYWw=";
        let step = Step::done("This machine's public key", None).with_copy(key, "Public key");
        let v = serde_json::to_value(&step).unwrap();
        assert_eq!(
            v["copy"],
            serde_json::json!({"text": key, "caption": "Public key"})
        );
        assert_eq!(serde_json::from_value::<Step>(v).unwrap(), step);

        let longest = "é".repeat(crate::MAX_COPY_TEXT);
        let step = Step::done("Key", None).with_copy(longest.clone(), "ž".repeat(200));
        let copy = step.copy.as_deref().unwrap();
        assert_eq!(copy.text, longest);
        assert_eq!(copy.caption.chars().count(), crate::MAX_COPY_CAPTION);
        let none = |text: String, caption: &str| Step::done("Key", None).with_copy(text, caption).copy;
        assert!(none("x".repeat(crate::MAX_COPY_TEXT + 1), "Key").is_none());
        assert!(none(String::new(), "Key").is_none());
        assert!(none("x".into(), " ").is_none());
        // One line, and not only spaces.
        assert!(none("   ".into(), "Key").is_none());
        assert!(none("first\r\nsecond".into(), "Key").is_none());
        assert!(none("first\nsecond".into(), "Key").is_none());
        assert!(none("first\rsecond".into(), "Key").is_none());
        assert!(none(" a key with spaces ".into(), "Key").is_some());
        let plain = serde_json::to_value(Step::done("Key", None)).unwrap();
        assert!(plain.get("copy").is_none());
    }

    /// A QR code and a table are written as the schema has them, within
    /// their limits, and read back the same.
    #[test]
    fn qr_codes_and_tables() {
        let mut table = Table::new(vec![
            Column::new("value", "Value").key("value"),
            Column::new("read", "Read as"),
            Column::new("time", "Time").key("time"),
            Column::new("result", "Result"),
        ]);
        assert!(table.push([
            ("value", Cell::text("power")),
            ("read", Cell::number(12.5, Some("watt"))),
            ("time", Cell::duration(std::time::Duration::from_micros(38_400))),
            ("result", Cell::status(CellStatus::Ok, None)),
            ("nowhere", Cell::text("left out")),
        ]));
        assert!(table.push([("read", Cell::number(f64::NAN, None))]));
        let step = Step::form(
            "Scan",
            None,
            serde_json::json!({"type": "object", "properties": {}}),
        )
        .with_qr("x".repeat(600), "Scan it with the app")
        .with_table(table);
        let v = serde_json::to_value(&step).unwrap();
        assert_eq!(
            v["qr"]["text"].as_str().unwrap().chars().count(),
            crate::MAX_QR_TEXT
        );
        assert_eq!(
            v["table"]["columns"][0],
            serde_json::json!({"id": "value", "title": "Value", "key": "value"})
        );
        assert_eq!(
            v["table"]["columns"][1],
            serde_json::json!({"id": "read", "title": "Read as"})
        );
        assert_eq!(
            v["table"]["rows"][0],
            serde_json::json!({
                "value": {"kind": "text", "text": "power"},
                "read": {"kind": "number", "number": 12.5, "unit": "watt"},
                "time": {"kind": "duration", "ms": 38},
                "result": {"kind": "status", "status": "ok"}
            })
        );
        assert_eq!(
            v["table"]["rows"][1]["read"],
            serde_json::json!({"kind": "text", "text": "NaN"})
        );
        assert_eq!(serde_json::from_value::<Step>(v).unwrap(), step);

        // A cell of an unknown kind is refused; a field it does not have is ignored.
        assert!(serde_json::from_value::<Cell>(serde_json::json!({"kind": "picture"})).is_err());
        assert_eq!(
            serde_json::from_value::<Cell>(serde_json::json!({"kind": "duration", "ms": 1, "s": 2})).unwrap(),
            Cell::Duration { ms: 1 }
        );
        assert_eq!(
            Cell::text("é".repeat(400)),
            Cell::Text {
                text: format!("{}…", "é".repeat(crate::MAX_CELL_TEXT - 1))
            }
        );

        let mut full = Table::new((0..10).map(|i| Column::new(format!("c{i}"), "C")).collect());
        assert_eq!(full.columns.len(), crate::MAX_TABLE_COLUMNS);
        while full.push([("c0", Cell::text("x"))]) {}
        assert_eq!(full.rows.len(), crate::MAX_TABLE_ROWS);
    }
}
