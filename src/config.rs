//! zwsm.toml: the Z-Wave networks (each its own controller), what listens, and the optional
//! connectors.

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Networks one zwsm runs at most; each needs its own controller.
pub const NETWORK_LIMIT: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Default)]
pub struct Config {
    #[serde(default)]
    pub api: ApiConfig,
    #[serde(default)]
    pub mqtt: MqttConfig,
    #[serde(default)]
    pub log: LogConfig,
    /// The networks, in the order they were added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<NetworkConfig>,
}

/// One Z-Wave network: its controller, region and keys.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    /// A short name for paths and topics: 1 to 32 of `a-z`, `0-9`, `-`, `_`.
    pub id: String,
    /// The name people see.
    #[serde(default)]
    pub name: String,
    /// `tcp://host:port` or a serial device.
    #[serde(default)]
    pub port: String,
    /// The RF region to set: `eu`, `us`, `anz`, `hk`, `in`, `il`, `ru`, `cn`, `us_lr`, `eu_lr`,
    /// `jp`, `kr`; empty keeps the controller's.
    #[serde(default)]
    pub rf_region: String,
    /// Restart the controller at start (default true; some old sticks must not).
    #[serde(default = "yes")]
    pub soft_reset: bool,
    /// Run the network (false keeps it configured but stopped).
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Keys given here win over the ones zwsm generated and keeps in its database.
    #[serde(default, skip_serializing_if = "SecurityConfig::is_empty")]
    pub security: SecurityConfig,
}

fn yes() -> bool {
    true
}

impl NetworkConfig {
    pub fn new(id: &str, name: &str, port: &str) -> NetworkConfig {
        NetworkConfig {
            id: id.into(),
            name: name.into(),
            port: port.into(),
            rf_region: String::new(),
            soft_reset: true,
            enabled: true,
            security: SecurityConfig::default(),
        }
    }

    /// The name people see, else the id.
    pub fn title(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.id
        } else {
            self.name.trim()
        }
    }

    pub fn rf_region_code(&self) -> Result<Option<u8>, ConfigError> {
        rf_region_code(&self.rf_region)
    }

    /// Checks this network alone.
    pub fn check(&self) -> Result<(), ConfigError> {
        if !valid_id(&self.id) {
            return Err(ConfigError(format!(
                "network id {:?}: 1 to 32 of a-z, 0-9, - and _",
                self.id
            )));
        }
        if self.name.len() > 64 {
            return Err(ConfigError(format!(
                "network {}: the name is longer than 64 bytes",
                self.id
            )));
        }
        self.rf_region_code()
            .map_err(|e| ConfigError(format!("network {}: {}", self.id, e.0)))?;
        for k in self.security.all() {
            parse_key(k).map_err(|e| ConfigError(format!("network {}: {}", self.id, e.0)))?;
        }
        Ok(())
    }
}

pub fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Network keys as 32 hexadecimal digits; empty keys are generated at the network's first start
/// and kept in the database.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    #[serde(default)]
    pub s0_legacy: String,
    #[serde(default)]
    pub s2_unauthenticated: String,
    #[serde(default)]
    pub s2_authenticated: String,
    #[serde(default)]
    pub s2_access_control: String,
    #[serde(default)]
    pub lr_s2_authenticated: String,
    #[serde(default)]
    pub lr_s2_access_control: String,
}

impl SecurityConfig {
    pub fn all(&self) -> [&String; 6] {
        [
            &self.s0_legacy,
            &self.s2_unauthenticated,
            &self.s2_authenticated,
            &self.s2_access_control,
            &self.lr_s2_authenticated,
            &self.lr_s2_access_control,
        ]
    }

    pub fn is_empty(&self) -> bool {
        self.all().iter().all(|k| k.trim().is_empty())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiConfig {
    /// HTTP API, WebSocket and web UI.
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    /// Serve the web UI.
    #[serde(default = "yes")]
    pub ui: bool,
    /// A bearer token for the API; empty: only connections from this machine are accepted,
    /// unless `open` is set.
    #[serde(default)]
    pub token: String,
    /// Accept connections from the network without a token (a trusted LAN only).
    #[serde(default)]
    pub open: bool,
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8091))
}

impl Default for ApiConfig {
    fn default() -> Self {
        ApiConfig {
            listen: default_listen(),
            ui: true,
            token: String::new(),
            open: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttConfig {
    #[serde(default)]
    pub enabled: bool,
    /// `mqtt://host:1883` (or `mqtts://`).
    #[serde(default = "default_mqtt_url")]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// Each network's base topic, by network id; a network not listed publishes under
    /// `zwsm/<network id>`. `zwave` is zwave-js-ui's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub base_topics: BTreeMap<String, String>,
    /// Networks with no broker session and no topics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_networks: Vec<String>,
    /// The gateway's name in `_CLIENTS/ZWAVE_GATEWAY-<name>`; each network's broker client ID
    /// is `<name>-<network id>`.
    #[serde(default = "default_name")]
    pub name: String,
    /// Node names in topics instead of `nodeID_<n>`.
    #[serde(default = "yes")]
    pub node_names: bool,
    /// Leave the location out of topics.
    #[serde(default)]
    pub ignore_location: bool,
    /// `json` ({"time", "value"}), `raw` (the value), `value` (the whole value object).
    #[serde(default = "default_payload")]
    pub payload: String,
    #[serde(default = "yes")]
    pub retain: bool,
    /// Home Assistant MQTT discovery.
    #[serde(default)]
    pub ha_discovery: bool,
    #[serde(default = "default_discovery_prefix")]
    pub discovery_prefix: String,
}

fn default_mqtt_url() -> String {
    "mqtt://127.0.0.1:1883".into()
}
fn default_name() -> String {
    "zwsm".into()
}
fn default_payload() -> String {
    "json".into()
}
fn default_discovery_prefix() -> String {
    "homeassistant".into()
}

impl Default for MqttConfig {
    fn default() -> Self {
        MqttConfig {
            enabled: false,
            url: default_mqtt_url(),
            username: String::new(),
            password: String::new(),
            base_topics: BTreeMap::new(),
            excluded_networks: Vec::new(),
            name: default_name(),
            node_names: true,
            ignore_location: false,
            payload: default_payload(),
            retain: true,
            ha_discovery: false,
            discovery_prefix: default_discovery_prefix(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogConfig {
    /// `error`, `warn`, `info`, `debug`, `trace`, or a filter such as `zwsm_driver=debug`.
    #[serde(default = "default_level")]
    pub level: String,
}

fn default_level() -> String {
    "info".into()
}

impl Default for LogConfig {
    fn default() -> Self {
        LogConfig {
            level: default_level(),
        }
    }
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Reads and checks the file; a missing file is the default configuration. An empty one is
    /// an error: zwsm never writes one, so its networks were lost, and starting without them
    /// would write that down for good.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let config: Config = match std::fs::read_to_string(path) {
            Ok(text) if text.trim().is_empty() => {
                return Err(ConfigError(format!(
                    "{}: the file is empty; put a copy of it back, or delete it to begin without networks",
                    path.display()
                )));
            }
            Ok(text) => toml::from_str(&text).map_err(|e| ConfigError(format!("{}: {e}", path.display())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(ConfigError(format!("{}: {e}", path.display()))),
        };
        config
            .check()
            .map_err(|e| ConfigError(format!("{}: {}", path.display(), e.0)))?;
        Ok(config)
    }

    /// Checks, then writes the file atomically: a temporary file, on the disk before it is
    /// renamed over the old one, so that a power cut leaves one of the two. Only its owner may
    /// read it: it holds keys, the API's token and the MQTT password.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.check()?;
        let text = toml::to_string_pretty(self).map_err(|e| ConfigError(e.to_string()))?;
        let tmp: PathBuf = path.with_extension("toml.tmp");
        write_private(&tmp, text.as_bytes()).map_err(|e| ConfigError(format!("{}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, path).map_err(|e| ConfigError(format!("{}: {e}", path.display())))?;
        // The rename itself is on the disk once the folder is (Windows has no such call).
        #[cfg(unix)]
        {
            let folder = match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            std::fs::File::open(folder)
                .and_then(|f| f.sync_all())
                .map_err(|e| ConfigError(format!("{}: {e}", folder.display())))?;
        }
        Ok(())
    }

    /// A network's MQTT base topic.
    pub fn mqtt_base(&self, id: &str) -> String {
        match self
            .mqtt
            .base_topics
            .get(id)
            .map(|b| b.trim().trim_end_matches('/'))
        {
            Some(b) if !b.is_empty() => b.to_string(),
            _ => format!("zwsm/{id}"),
        }
    }

    /// Whether a network has a broker session (MQTT on and the network not excluded).
    pub fn mqtt_publishes(&self, id: &str) -> bool {
        self.mqtt.enabled && !self.mqtt.excluded_networks.iter().any(|x| x == id)
    }

    pub fn network(&self, id: &str) -> Option<&NetworkConfig> {
        self.networks.iter().find(|n| n.id == id)
    }

    /// Checks the networks together: distinct ids, controllers and MQTT prefixes.
    pub fn check(&self) -> Result<(), ConfigError> {
        if self.networks.len() > NETWORK_LIMIT {
            return Err(ConfigError(format!("zwsm runs at most {NETWORK_LIMIT} networks")));
        }
        let mut ids = HashSet::new();
        let mut ports = HashSet::new();
        let mut bases = HashSet::new();
        for n in &self.networks {
            n.check()?;
            if !ids.insert(n.id.as_str()) {
                return Err(ConfigError(format!("two networks are called {}", n.id)));
            }
            let port = n.port.trim().to_ascii_lowercase();
            if !port.is_empty() && !ports.insert(port) {
                return Err(ConfigError(format!(
                    "network {} uses the controller of another network",
                    n.id
                )));
            }
            if self.mqtt_publishes(&n.id) && !bases.insert(self.mqtt_base(&n.id)) {
                return Err(ConfigError(format!(
                    "network {} publishes under the MQTT base topic of another network; set [mqtt] base_topics",
                    n.id
                )));
            }
        }
        for (id, base) in &self.mqtt.base_topics {
            if !ids.contains(id.as_str()) {
                return Err(ConfigError(format!(
                    "[mqtt] base_topics names {id}, which is not a network"
                )));
            }
            let b = base.trim();
            if b.is_empty()
                || b.len() > 128
                || b.contains(['+', '#', '\0'])
                || b.starts_with('/')
                || b.ends_with('/')
            {
                return Err(ConfigError(format!(
                    "[mqtt] base_topics.{id}: 1 to 128 bytes, no wildcards, no leading or trailing /"
                )));
            }
        }
        Ok(())
    }

    /// Forgets a network's MQTT settings (when it is removed).
    pub fn drop_mqtt_settings(&mut self, id: &str) {
        self.mqtt.base_topics.remove(id);
        self.mqtt.excluded_networks.retain(|x| x != id);
    }

    /// An unused network id built from a name.
    pub fn free_id(&self, name: &str) -> String {
        let mut base: String = name
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        base.truncate(28);
        if base.is_empty() {
            base = "zwave".into();
        }
        if self.network(&base).is_none() {
            return base;
        }
        (2..)
            .map(|i| format!("{base}-{i}"))
            .find(|id| self.network(id).is_none())
            .unwrap_or(base)
    }
}

/// Writes a new file that only its owner may read, and waits until it is on the disk.
fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    // One left by an interrupted save may have other rights.
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut f = options.open(path)?;
    std::io::Write::write_all(&mut f, content)?;
    f.sync_all()
}

pub fn rf_region_code(region: &str) -> Result<Option<u8>, ConfigError> {
    Ok(Some(match region.trim().to_ascii_lowercase().as_str() {
        "" => return Ok(None),
        "eu" => 0x00,
        "us" => 0x01,
        "anz" => 0x02,
        "hk" => 0x03,
        "in" => 0x05,
        "il" => 0x06,
        "ru" => 0x07,
        "cn" => 0x08,
        "us_lr" => 0x09,
        "eu_lr" => 0x0B,
        "jp" => 0x20,
        "kr" => 0x21,
        other => return Err(ConfigError(format!("unknown RF region {other}"))),
    }))
}

/// A key from 32 hexadecimal digits.
pub fn parse_key(s: &str) -> Result<Option<[u8; 16]>, ConfigError> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    if s.len() != 32 || !s.is_ascii() {
        return Err(ConfigError("a network key is 32 hexadecimal digits".into()));
    }
    let mut k = [0u8; 16];
    for (i, b) in k.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
            .map_err(|_| ConfigError("a network key is hexadecimal".into()))?;
    }
    Ok(Some(k))
}

pub fn key_hex(k: &[u8; 16]) -> String {
    k.iter().map(|b| format!("{b:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let text = r#"
[mqtt]
enabled = true
base_topics = { home = "zwave" }

[[networks]]
id = "home"
port = "tcp://192.168.1.62:8638"

[[networks]]
id = "barn"
port = "/dev/ttyUSB0"
[networks.security]
s0_legacy = "0102030405060708090A0B0C0D0E0F10"
"#;
        let c: Config = toml::from_str(text).unwrap();
        c.check().unwrap();
        assert_eq!(c.networks.len(), 2);
        assert_eq!(c.networks[0].port, "tcp://192.168.1.62:8638");
        assert!(c.networks[0].soft_reset && c.networks[0].enabled);
        assert_eq!(c.mqtt_base("home"), "zwave");
        assert_eq!(c.mqtt_base("barn"), "zwsm/barn");
        assert_eq!(
            c.networks[1].security.s0_legacy,
            "0102030405060708090A0B0C0D0E0F10"
        );
        assert_eq!(c.api.listen.port(), 8091);
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(back.networks, c.networks);
        assert!(toml::from_str::<Config>("[[networks]]\nid = \"a\"\nprot = 1\n").is_err());
    }

    #[test]
    fn an_empty_file_is_an_error_and_a_missing_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zwsm.toml");
        assert!(Config::load(&path).unwrap().networks.is_empty());
        for left in ["", "\n \n"] {
            std::fs::write(&path, left).unwrap();
            let e = Config::load(&path).unwrap_err();
            assert!(e.0.contains("empty"), "{e}");
        }
        // A saved configuration with nothing set is not empty.
        Config::default().save(&path).unwrap();
        assert!(Config::load(&path).unwrap().networks.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_for_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zwsm.toml");
        // Also when what is there, or what an interrupted save left, can be read by all.
        for old in [&path, &path.with_extension("toml.tmp")] {
            std::fs::write(old, "x").unwrap();
            std::fs::set_permissions(old, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        Config::default().save(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn networks_must_differ() {
        let mut c = Config::default();
        c.mqtt.enabled = true;
        c.networks.push(NetworkConfig::new("home", "Home", "tcp://a:1"));
        c.networks.push(NetworkConfig::new("home", "Again", "tcp://b:1"));
        assert!(c.check().is_err());
        c.networks[1].id = "barn".into();
        c.check().unwrap();
        // The same base topic twice.
        c.mqtt.base_topics.insert("home".into(), "zwave".into());
        c.mqtt.base_topics.insert("barn".into(), "zwave".into());
        assert!(c.check().is_err());
        // Unless one of them is not published.
        c.mqtt.excluded_networks.push("barn".into());
        c.check().unwrap();
        c.mqtt.excluded_networks.clear();
        c.mqtt.base_topics.insert("barn".into(), "zwave/barn".into());
        c.check().unwrap();
        c.mqtt.base_topics.insert("cellar".into(), "x".into());
        assert!(c.check().is_err());
        c.drop_mqtt_settings("cellar");
        c.check().unwrap();
        c.networks[1].port = "TCP://a:1".into();
        assert!(c.check().is_err());
        c.networks[1].port = "tcp://b:1".into();
        c.networks[1].id = "Barn".into();
        assert!(c.check().is_err());
        assert_eq!(c.free_id("Home"), "home-2");
        assert_eq!(c.free_id("  Upstairs Z-Wave! "), "upstairs-z-wave");
        assert_eq!(c.free_id("!!"), "zwave");
    }

    #[test]
    fn keys_parse() {
        assert_eq!(parse_key("").unwrap(), None);
        let k = parse_key("0102030405060708090A0B0C0D0E0F10").unwrap().unwrap();
        assert_eq!(key_hex(&k), "0102030405060708090A0B0C0D0E0F10");
        assert!(parse_key("12").is_err());
        assert!(parse_key("ééééééééééééééééé").is_err());
    }
}
