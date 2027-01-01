//! The application: the configured networks, each a driver with its stored nodes and keys, and
//! the task per network that keeps the store current. Networks are added, changed, started,
//! stopped and removed while zwsm runs; the configuration file follows.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};
use zwsm_driver::inclusion::Provisioning;
use zwsm_driver::{ControllerState, Driver, DriverOptions, Event, NetworkKeys, NodeCache, PortSpec};

use crate::config::{ApiConfig, Config, MqttConfig, NetworkConfig, SecurityConfig, key_hex, parse_key};
use crate::store::Store;

/// Structural changes (interview stages, endpoints, security) are stored within this time.
const STRUCTURE_FLUSH: Duration = Duration::from_secs(2);
/// Value changes alone are stored at most this often per node: each write is the node's whole
/// record, the values are read again or reported anyway, and a stop stores them all.
const VALUE_FLUSH: Duration = Duration::from_secs(300);
/// How long a stopping network may take to close its controller's port.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// Network changes waiting for slow followers at most.
const CHANGES_QUEUE: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredKeys {
    s0: String,
    s2_unauthenticated: String,
    s2_authenticated: String,
    s2_access_control: String,
    lr_s2_authenticated: String,
    lr_s2_access_control: String,
}

fn keys_key(id: &str) -> String {
    format!("keys:{id}")
}
fn home_key(id: &str) -> String {
    format!("home:{id}")
}
fn provisioning_key(id: &str) -> String {
    format!("provisioning:{id}")
}
/// The controller's own node ID, so that a stopped network's devices are told from it.
fn own_key(id: &str) -> String {
    format!("own:{id}")
}

/// What is stored of a network that does not run: its home ID, the controller's own node ID and
/// its nodes. Read by the module role.
#[cfg_attr(not(feature = "homesm-module"), allow(dead_code))]
pub struct StoredNetwork {
    pub home_id: u32,
    pub own_node: u16,
    pub nodes: Vec<NodeCache>,
}

/// A change to the set of networks or to one network's run state.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "change", content = "network", rename_all = "snake_case")]
pub enum Change {
    Started(String),
    Stopped(String),
    /// Added, renamed, reconfigured or removed.
    Listed(String),
    /// Its controller's state changed.
    State(String),
}

/// A running network.
pub struct Net {
    pub id: String,
    pub config: NetworkConfig,
    pub driver: Driver,
    /// The home ID stored for this network, known before its controller answers.
    stored_home: Option<u32>,
    /// Why the network was stopped by zwsm itself (another network has its controller).
    fault: Mutex<Option<String>>,
    persist: Mutex<Option<JoinHandle<()>>>,
}

impl Net {
    pub fn title(&self) -> &str {
        self.config.title()
    }

    pub fn fault(&self) -> Option<String> {
        self.fault.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The network's home ID: the controller's, else the stored one (0 for a new network).
    pub fn home_id(&self) -> u32 {
        match self.driver.controller().home_id {
            0 => self.stored_home.unwrap_or(0),
            h => h,
        }
    }

    /// The controller's own node ID (1 until it answered).
    pub fn own_node(&self) -> u16 {
        match self.driver.controller().own_node_id {
            0 => 1,
            n => n,
        }
    }
}

pub struct App {
    pub data: PathBuf,
    pub config_path: PathBuf,
    /// Settings read at start; changing them needs a restart.
    pub api: ApiConfig,
    /// Read by the MQTT connector, which a build without the `mqtt` feature does not have.
    #[cfg_attr(not(feature = "mqtt"), allow(dead_code))]
    pub mqtt: MqttConfig,
    pub store: Store,
    pub started: Instant,
    config: Mutex<Config>,
    nets: Mutex<BTreeMap<String, Arc<Net>>>,
    /// Why an enabled network was not started, by its id.
    refused: Mutex<BTreeMap<String, String>>,
    changes: broadcast::Sender<Change>,
    /// One network change at a time (they wait for ports to close).
    admin: tokio::sync::Mutex<()>,
    /// One search for controllers at a time.
    searching: tokio::sync::Mutex<()>,
}

/// A network's MQTT settings as people set them with the network.
#[derive(Debug, Clone, Default)]
pub struct MqttChoice {
    /// `Some(false)` excludes the network from MQTT; `None` keeps it as it is.
    pub publish: Option<bool>,
    /// The base topic; `Some("")` returns to the default `zwsm/<id>`; `None` keeps it.
    pub base_topic: Option<String>,
}

impl MqttChoice {
    fn apply(&self, config: &mut Config, id: &str) {
        if let Some(publish) = self.publish {
            config.mqtt.excluded_networks.retain(|x| x != id);
            if !publish {
                config.mqtt.excluded_networks.push(id.to_string());
            }
        }
        if let Some(base) = &self.base_topic {
            let base = base.trim().trim_end_matches('/');
            if base.is_empty() {
                config.mqtt.base_topics.remove(id);
            } else {
                config.mqtt.base_topics.insert(id.to_string(), base.to_string());
            }
        }
    }
}

#[derive(Debug)]
pub struct AppError(pub String);

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AppError {}

impl From<crate::config::ConfigError> for AppError {
    fn from(e: crate::config::ConfigError) -> Self {
        AppError(e.0)
    }
}

fn random_key() -> Result<[u8; 16], AppError> {
    let mut k = [0u8; 16];
    getrandom::fill(&mut k).map_err(|e| AppError(format!("no random numbers: {e}")))?;
    Ok(k)
}

/// A network's keys: the configured ones, else the stored ones, else new ones, which are on the
/// disk before the network starts and gives them to a device. Only a network that never ran
/// (`known` is false) gets new ones: another network's devices have the old keys, which may
/// still be recovered, so nothing is written over them.
async fn network_keys(n: &NetworkConfig, store: &Store, known: bool) -> Result<NetworkKeys, AppError> {
    const WAYS_OUT: &str = "the network is not started, so that its keys are not replaced; put a copy of the data folder back, give the keys in zwsm.toml, or remove the network with its stored data to begin again";
    let key = keys_key(&n.id);
    // What is wrong with the row is not repeated: it could show a key.
    let mut stored: StoredKeys = match store.read_setting(&key).await {
        Ok(None) => StoredKeys::default(),
        Ok(Some(s)) => serde_json::from_str(&s)
            .map_err(|_| AppError(format!("the stored network keys are damaged: {WAYS_OUT}")))?,
        Err(e) => {
            return Err(AppError(format!(
                "the stored network keys could not be read ({e}): {WAYS_OUT}"
            )));
        }
    };
    let sec = &n.security;
    let mut changed = false;
    let mut pick = |configured: &str, kept: &mut String| -> Result<[u8; 16], AppError> {
        if let Some(k) = parse_key(configured)? {
            return Ok(k);
        }
        match parse_key(kept) {
            Ok(Some(k)) => return Ok(k),
            Ok(None) if !known => {}
            Ok(None) => return Err(AppError(format!("a stored network key is missing: {WAYS_OUT}"))),
            Err(_) => return Err(AppError(format!("a stored network key is damaged: {WAYS_OUT}"))),
        }
        let k = random_key()?;
        *kept = key_hex(&k);
        changed = true;
        Ok(k)
    };
    let keys = NetworkKeys {
        s0: Some(pick(&sec.s0_legacy, &mut stored.s0)?),
        s2_unauthenticated: Some(pick(&sec.s2_unauthenticated, &mut stored.s2_unauthenticated)?),
        s2_authenticated: Some(pick(&sec.s2_authenticated, &mut stored.s2_authenticated)?),
        s2_access_control: Some(pick(&sec.s2_access_control, &mut stored.s2_access_control)?),
        lr_s2_authenticated: Some(pick(&sec.lr_s2_authenticated, &mut stored.lr_s2_authenticated)?),
        lr_s2_access_control: Some(pick(&sec.lr_s2_access_control, &mut stored.lr_s2_access_control)?),
    };
    if changed {
        store
            .put_setting_synced(
                &key,
                serde_json::to_string(&stored).map_err(|e| AppError(e.to_string()))?,
            )
            .await
            .map_err(|e| AppError(format!("the new network keys could not be stored: {e}")))?;
        info!(network = %n.id, "network keys generated and stored");
    }
    Ok(keys)
}

impl App {
    /// Opens the store and starts every enabled network.
    pub async fn start(config: Config, config_path: PathBuf, data: PathBuf) -> Result<Arc<App>, AppError> {
        config.check()?;
        std::fs::create_dir_all(&data).map_err(|e| AppError(format!("{}: {e}", data.display())))?;
        let store = Store::open(&data.join("zwsm.sqlite")).map_err(|e| AppError(e.to_string()))?;
        let (changes, _) = broadcast::channel(CHANGES_QUEUE);
        let app = Arc::new(App {
            data,
            config_path,
            api: config.api.clone(),
            mqtt: config.mqtt.clone(),
            store,
            started: Instant::now(),
            config: Mutex::new(config.clone()),
            nets: Mutex::new(BTreeMap::new()),
            refused: Mutex::new(BTreeMap::new()),
            changes,
            admin: tokio::sync::Mutex::new(()),
            searching: tokio::sync::Mutex::new(()),
        });
        if config.networks.is_empty() {
            info!("no network is configured yet; add one in the web UI or in zwsm.toml");
        }
        for n in config.networks.iter().filter(|n| n.enabled) {
            if let Err(e) = app.start_net(n).await {
                error!(network = %n.id, "the network did not start: {e}");
            }
        }
        Ok(app)
    }

    fn nets_lock(&self) -> MutexGuard<'_, BTreeMap<String, Arc<Net>>> {
        self.nets.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn refused_lock(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.refused.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Why a network was not started, when its start was refused.
    pub fn refused(&self, id: &str) -> Option<String> {
        self.refused_lock().get(id).cloned()
    }

    fn config_lock(&self) -> MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The configuration as it is now.
    pub fn config(&self) -> Config {
        self.config_lock().clone()
    }

    /// A running network.
    pub fn net(&self, id: &str) -> Option<Arc<Net>> {
        self.nets_lock().get(id).cloned()
    }

    /// The running networks.
    pub fn nets(&self) -> Vec<Arc<Net>> {
        self.nets_lock().values().cloned().collect()
    }

    /// Searches for Z-Wave controllers (see `search`), comparing them with the configured
    /// networks. One search at a time: another one meanwhile is refused.
    pub async fn search(&self, options: crate::search::Options) -> Result<crate::search::Report, AppError> {
        let Ok(_turn) = self.searching.try_lock() else {
            return Err(AppError(
                "a search for controllers is running; try again in a few seconds".into(),
            ));
        };
        let configured = self.configured_controllers().await;
        Ok(crate::search::search(options, &configured).await)
    }

    /// Each configured network's port and its controller's home ID (the running one's, else
    /// the one stored at its last start).
    pub async fn configured_controllers(&self) -> Vec<crate::search::Configured> {
        let config = self.config();
        let mut out = Vec::with_capacity(config.networks.len());
        for n in &config.networks {
            let running = self.net(&n.id).map(|net| net.home_id()).filter(|h| *h != 0);
            let home_id = match running {
                Some(h) => Some(h),
                None => self
                    .store
                    .setting(&home_key(&n.id))
                    .await
                    .and_then(|s| s.parse().ok()),
            };
            out.push(crate::search::Configured {
                id: n.id.clone(),
                port: n.port.clone(),
                home_id,
            });
        }
        out
    }

    /// What is stored of a network that does not run (None for one that never ran). Its nodes
    /// are what the network had when it last ran; the controller's own node is among them.
    #[cfg_attr(not(feature = "homesm-module"), allow(dead_code))]
    pub async fn stored_network(&self, id: &str) -> Option<StoredNetwork> {
        let home_id: u32 = self
            .store
            .setting(&home_key(id))
            .await
            .and_then(|s| s.parse().ok())?;
        let own_node = self
            .store
            .setting(&own_key(id))
            .await
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let nodes = self
            .store
            .load_nodes(home_id)
            .await
            .into_iter()
            .filter_map(|json| serde_json::from_str::<NodeCache>(&json).ok())
            .collect();
        Some(StoredNetwork {
            home_id,
            own_node,
            nodes,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    fn changed(&self, c: Change) {
        let _ = self.changes.send(c);
    }

    /// Every configured network with its state.
    pub fn network_views(&self) -> Vec<Value> {
        let config = self.config();
        config
            .networks
            .iter()
            .map(|n| {
                let running = self.net(&n.id);
                let (state, detail, home, nodes) = match &running {
                    Some(net) => {
                        let fault = net.fault();
                        let state = if fault.is_some() {
                            ControllerState::Failed
                        } else {
                            net.driver.controller_state()
                        };
                        let fault = fault.or_else(|| net.driver.controller_detail());
                        let home = net.home_id();
                        (
                            json!(state),
                            fault,
                            (home != 0).then_some(home),
                            net.driver.node_ids().len(),
                        )
                    }
                    None => match self.refused(&n.id) {
                        Some(why) => (json!(ControllerState::Failed), Some(why), None, 0),
                        None => (json!(ControllerState::Stopped), None, None, 0),
                    },
                };
                json!({
                    "id": n.id,
                    "name": n.title(),
                    "port": n.port,
                    "rfRegion": n.rf_region,
                    "softReset": n.soft_reset,
                    "enabled": n.enabled,
                    "mqtt": config.mqtt_publishes(&n.id),
                    "mqttBaseTopic": config.mqtt_base(&n.id),
                    "state": state,
                    "detail": detail,
                    "homeId": home,
                    "nodes": nodes,
                })
            })
            .collect()
    }

    /// Starts a network, or keeps why it did not start for whoever looks at it.
    async fn start_net(self: &Arc<Self>, n: &NetworkConfig) -> Result<Arc<Net>, AppError> {
        let result = self.open_net(n).await;
        let why = result.as_ref().err().map(|e| e.0.clone());
        let changed = {
            let mut refused = self.refused_lock();
            match &why {
                Some(w) => refused.insert(n.id.clone(), w.clone()).as_ref() != Some(w),
                None => refused.remove(&n.id).is_some(),
            }
        };
        if changed {
            self.changed(Change::State(n.id.clone()));
        }
        result
    }

    async fn open_net(self: &Arc<Self>, n: &NetworkConfig) -> Result<Arc<Net>, AppError> {
        if let Some(net) = self.net(&n.id) {
            if net.fault().is_none() {
                return Ok(net);
            }
            // Stopped by zwsm itself: try again from the start.
            self.stop_net(&n.id).await;
        }
        if n.port.trim().is_empty() {
            return Err(AppError(format!("network {} has no controller port", n.id)));
        }
        let home = self
            .store
            .read_setting(&home_key(&n.id))
            .await
            .map_err(|e| AppError(format!("the network's stored data could not be read: {e}")))?;
        let keys = network_keys(n, &self.store, home.is_some()).await?;
        let home_id: Option<u32> = home.and_then(|s| s.parse().ok());
        let mut cached = Vec::new();
        if let Some(h) = home_id {
            for json in self.store.load_nodes(h).await {
                match serde_json::from_str::<NodeCache>(&json) {
                    Ok(c) => cached.push(c),
                    Err(e) => {
                        warn!(network = %n.id, error = %e, "a stored node could not be read; it is interviewed again")
                    }
                }
            }
        }
        let mut opts = DriverOptions::new(PortSpec::parse(n.port.trim()));
        opts.keys = keys;
        opts.soft_reset = n.soft_reset;
        opts.rf_region = n.rf_region_code()?;
        opts.cache_home_id = home_id;
        opts.name = n.id.clone();
        info!(network = %n.id, nodes = cached.len(), port = %n.port, "starting the network");
        let driver = Driver::start(opts, cached).map_err(|e| AppError(e.to_string()))?;
        if let Some(list) = self
            .store
            .setting(&provisioning_key(&n.id))
            .await
            .and_then(|s| serde_json::from_str::<Vec<Provisioning>>(&s).ok())
        {
            driver.set_provisioning_entries(list);
        }
        let net = Arc::new(Net {
            id: n.id.clone(),
            config: n.clone(),
            driver,
            stored_home: home_id,
            fault: Mutex::new(None),
            persist: Mutex::new(None),
        });
        let task = tokio::spawn(persist(Arc::downgrade(self), net.clone()));
        *net.persist.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
        self.nets_lock().insert(n.id.clone(), net.clone());
        self.changed(Change::Started(n.id.clone()));
        Ok(net)
    }

    /// Stores the network's nodes, stops its driver and waits for its port to close.
    async fn stop_net(&self, id: &str) {
        self.refused_lock().remove(id);
        let Some(net) = self.nets_lock().remove(id) else {
            return;
        };
        self.flush_net(&net);
        if !net.driver.shutdown(STOP_WAIT).await {
            warn!(network = %id, "the controller's port did not close in time");
        }
        if let Some(t) = net.persist.lock().unwrap_or_else(|p| p.into_inner()).take() {
            t.abort();
        }
        info!(network = %id, "network stopped");
        self.changed(Change::Stopped(id.to_string()));
    }

    fn save_config(&self, config: Config) -> Result<(), AppError> {
        config.save(&self.config_path)?;
        *self.config_lock() = config;
        Ok(())
    }

    /// Adds a network and starts it when enabled. An empty id is made from the name.
    pub async fn add_network(
        self: &Arc<Self>,
        mut n: NetworkConfig,
        mqtt: MqttChoice,
    ) -> Result<NetworkConfig, AppError> {
        let _admin = self.admin.lock().await;
        let mut config = self.config();
        if n.id.trim().is_empty() {
            n.id = config.free_id(n.title());
        }
        if config.network(&n.id).is_some() {
            return Err(AppError(format!("a network is already called {}", n.id)));
        }
        config.networks.push(n.clone());
        mqtt.apply(&mut config, &n.id);
        self.save_config(config)?;
        self.changed(Change::Listed(n.id.clone()));
        if n.enabled {
            self.start_net(&n).await?;
        }
        Ok(n)
    }

    /// Changes a network's settings (not its id) and restarts it when they changed.
    pub async fn update_network(
        self: &Arc<Self>,
        id: &str,
        mut n: NetworkConfig,
        mqtt: MqttChoice,
    ) -> Result<NetworkConfig, AppError> {
        let _admin = self.admin.lock().await;
        let mut config = self.config();
        let Some(slot) = config.networks.iter_mut().find(|x| x.id == id) else {
            return Err(AppError(format!("no network is called {id}")));
        };
        n.id = id.to_string();
        let restart = *slot != n;
        *slot = n.clone();
        mqtt.apply(&mut config, id);
        self.save_config(config)?;
        self.changed(Change::Listed(id.to_string()));
        if restart || !n.enabled {
            self.stop_net(id).await;
        }
        if n.enabled {
            self.start_net(&n).await?;
        }
        Ok(n)
    }

    /// Starts or stops a network, and keeps that in the configuration.
    pub async fn set_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<(), AppError> {
        let _admin = self.admin.lock().await;
        let mut config = self.config();
        let Some(slot) = config.networks.iter_mut().find(|x| x.id == id) else {
            return Err(AppError(format!("no network is called {id}")));
        };
        slot.enabled = enabled;
        let n = slot.clone();
        self.save_config(config)?;
        if enabled {
            self.start_net(&n).await?;
        } else {
            self.stop_net(id).await;
        }
        Ok(())
    }

    /// Stops a running network and starts it again with its configuration.
    pub async fn restart_network(self: &Arc<Self>, id: &str) -> Result<(), AppError> {
        let _admin = self.admin.lock().await;
        let Some(n) = self.config().network(id).cloned() else {
            return Err(AppError(format!("no network is called {id}")));
        };
        self.stop_net(id).await;
        if n.enabled {
            self.start_net(&n).await?;
        }
        Ok(())
    }

    /// Removes a network from the configuration. Its stored nodes, provisioning list and
    /// generated keys stay (adding a network with the same id takes them again) unless
    /// `forget` is set.
    pub async fn remove_network(&self, id: &str, forget: bool) -> Result<(), AppError> {
        let _admin = self.admin.lock().await;
        let mut config = self.config();
        if config.network(id).is_none() {
            return Err(AppError(format!("no network is called {id}")));
        }
        let home = self.net(id).map(|n| n.home_id()).filter(|h| *h != 0);
        // Out of the configuration first, so that followers see a removed network stop.
        config.networks.retain(|n| n.id != id);
        config.drop_mqtt_settings(id);
        self.save_config(config)?;
        self.stop_net(id).await;
        if forget {
            let home = match home {
                Some(h) => Some(h),
                None => self
                    .store
                    .setting(&home_key(id))
                    .await
                    .and_then(|s| s.parse().ok()),
            };
            if let Some(h) = home {
                self.store.delete_home(h);
            }
            for key in [keys_key(id), home_key(id), provisioning_key(id), own_key(id)] {
                self.store.delete_setting(&key);
            }
            info!(network = %id, "network removed and its stored data deleted");
        } else {
            info!(network = %id, "network removed; its stored data is kept");
        }
        self.changed(Change::Listed(id.to_string()));
        Ok(())
    }

    pub fn save_provisioning(&self, net: &Net) {
        if let Ok(s) = serde_json::to_string(&net.driver.provisioning_entries()) {
            self.store.put_setting(&provisioning_key(&net.id), s);
        }
    }

    fn flush_net(&self, net: &Net) {
        let home = net.home_id();
        if home == 0 || net.fault().is_some() {
            return;
        }
        for id in net.driver.node_ids() {
            if let Some(c) = net.driver.node_cache(id)
                && let Ok(json) = serde_json::to_string(&c)
            {
                self.store.put_node(home, id, json);
            }
        }
    }

    /// Stores every node of every network now.
    pub fn flush(&self) {
        for net in self.nets() {
            self.flush_net(&net);
        }
    }

    /// Stores everything, stops every network and closes the store, waiting for its last write
    /// (process end).
    pub async fn shutdown(&self) {
        let _admin = self.admin.lock().await;
        let ids: Vec<String> = self.nets_lock().keys().cloned().collect();
        for id in ids {
            self.stop_net(&id).await;
        }
        self.store.close().await;
    }
}

/// The nodes whose record in the store is out of date, and when each is written.
#[derive(Default)]
struct Unstored(HashMap<u16, Instant>);

impl Unstored {
    /// The node's structure changed: written soon, also when its values wait already.
    fn structure(&mut self, node: u16, now: Instant) {
        let soon = now + STRUCTURE_FLUSH;
        let at = self.0.entry(node).or_insert(soon);
        *at = (*at).min(soon);
    }

    /// One of the node's values changed.
    fn value(&mut self, node: u16, now: Instant) {
        self.0.entry(node).or_insert(now + VALUE_FLUSH);
    }

    /// Takes in what an event changes in the store. A report that repeats a value changes
    /// nothing: sensors and meters repeat theirs all day.
    fn note(&mut self, event: &Event, now: Instant) {
        match event {
            Event::NodeCacheChanged { node_id }
            | Event::NodeAdded { node_id }
            | Event::InterviewCompleted { node_id } => self.structure(*node_id, now),
            Event::ValueUpdated {
                node_id,
                prev_value,
                new_value,
                ..
            } if prev_value.as_ref() != Some(new_value) => self.value(*node_id, now),
            Event::MetadataUpdated { node_id, .. } | Event::ValueRemoved { node_id, .. } => {
                self.value(*node_id, now)
            }
            Event::NodeRemoved { node_id, .. } => {
                self.0.remove(node_id);
            }
            _ => {}
        }
    }

    /// When the next one is due.
    fn next(&self) -> Option<Instant> {
        self.0.values().min().copied()
    }

    /// Takes the nodes that are due.
    fn due(&mut self, now: Instant) -> Vec<u16> {
        let due: Vec<u16> = self
            .0
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in &due {
            self.0.remove(id);
        }
        due
    }
}

/// Keeps the store current from a network's events: structural changes soon, value changes at
/// most every five minutes per node. It wakes up only for an event or when a node is due.
async fn persist(app: Weak<App>, net: Arc<Net>) {
    let mut events = net.driver.subscribe();
    let mut unstored = Unstored::default();
    loop {
        let next = unstored.next();
        tokio::select! {
            e = events.recv() => {
                let Some(app) = app.upgrade() else { return };
                if let Ok(e) = &e {
                    unstored.note(e, Instant::now());
                }
                match e {
                    Ok(Event::DriverReady) => {
                        let home = net.driver.controller().home_id;
                        let other = app.nets().into_iter().find(|o| o.id != net.id && o.driver.controller().home_id == home);
                        if let Some(o) = other {
                            let why = format!("the controller's home ID 0x{home:08x} is that of network {}; two controllers with one network break it", o.id);
                            error!(network = %net.id, "{why}; stopping");
                            *net.fault.lock().unwrap_or_else(|p| p.into_inner()) = Some(why);
                            net.driver.stop();
                            return;
                        }
                        let key = home_key(&net.id);
                        let before: Option<u32> = app.store.setting(&key).await.and_then(|s| s.parse().ok());
                        if let Some(old) = before.filter(|old| *old != home) {
                            // Another controller (or a reset one): the old nodes are gone with it.
                            info!(network = %net.id, old = format!("0x{old:08x}"), new = format!("0x{home:08x}"), "the controller has another network now");
                            app.store.delete_home(old);
                        }
                        app.store.put_setting(&key, home.to_string());
                        app.store.put_setting(&own_key(&net.id), net.own_node().to_string());
                        for id in net.driver.node_ids() {
                            unstored.structure(id, Instant::now());
                        }
                    }
                    Ok(Event::NodeRemoved { node_id, .. }) => {
                        let home = net.home_id();
                        if home != 0 {
                            app.store.delete_node(home, node_id);
                        }
                    }
                    Ok(Event::Inclusion { .. }) => app.save_provisioning(&net),
                    Ok(Event::ControllerState { .. }) => app.changed(Change::State(net.id.clone())),
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        for id in net.driver.node_ids() {
                            unstored.structure(id, Instant::now());
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
            _ = async {
                match next {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(app) = app.upgrade() else { return };
                let due = unstored.due(Instant::now());
                let home = net.home_id();
                // Without a home ID there is nothing to store under; the controller's start
                // marks every node again.
                if home == 0 || net.fault().is_some() {
                    continue;
                }
                for id in due {
                    if let Some(c) = net.driver.node_cache(id) {
                        match serde_json::to_string(&c) {
                            Ok(json) => app.store.put_node(home, id, json),
                            Err(e) => warn!(network = %net.id, node = id, error = %e, "a node could not be stored"),
                        }
                    }
                }
            }
        }
    }
}

/// What zwsm takes over from a zwave-js-ui `settings.json`: the network keys (its
/// `zwave.securityKeys` and `securityKeysLongRange`), the controller's port and the MQTT
/// prefix (which becomes the network's base topic, so that its topics stay).
pub struct ZwaveJsUiSettings {
    pub security: SecurityConfig,
    pub port: String,
    pub mqtt_prefix: String,
}

pub fn from_zwave_js_ui(json: &str) -> Result<ZwaveJsUiSettings, AppError> {
    let v: Value = serde_json::from_str(json).map_err(|e| AppError(format!("not a settings.json: {e}")))?;
    let z = &v["zwave"];
    let k = |a: &Value, name: &str| a[name].as_str().unwrap_or("").to_string();
    let sk = &z["securityKeys"];
    let lr = &z["securityKeysLongRange"];
    let mut s0 = k(sk, "S0_Legacy");
    if s0.is_empty() {
        s0 = z["networkKey"].as_str().unwrap_or("").to_string();
    }
    let security = SecurityConfig {
        s0_legacy: s0,
        s2_unauthenticated: k(sk, "S2_Unauthenticated"),
        s2_authenticated: k(sk, "S2_Authenticated"),
        s2_access_control: k(sk, "S2_AccessControl"),
        lr_s2_authenticated: k(lr, "S2_Authenticated"),
        lr_s2_access_control: k(lr, "S2_AccessControl"),
    };
    for key in security.all() {
        parse_key(key)?;
    }
    Ok(ZwaveJsUiSettings {
        security,
        port: z["port"].as_str().unwrap_or("").trim().to_string(),
        mqtt_prefix: v["mqtt"]["prefix"]
            .as_str()
            .unwrap_or("")
            .trim()
            .trim_end_matches('/')
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_change_is_stored_and_values_wait() {
        let start = Instant::now();
        let mut u = Unstored::default();
        let report = |prev: Option<Value>, new: Value| Event::ValueUpdated {
            node_id: 5,
            value_id: zwsm_proto::value::ValueId::new(0x31, 0, "Air temperature"),
            prev_value: prev,
            new_value: new,
        };
        u.note(&report(Some(json!(21.5)), json!(21.5)), start);
        assert_eq!(u.next(), None, "a repeated value is nothing to store");
        u.note(&report(Some(json!(21.5)), json!(21.6)), start);
        u.note(
            &report(Some(json!(21.6)), json!(21.7)),
            start + Duration::from_secs(200),
        );
        assert_eq!(u.next(), Some(start + VALUE_FLUSH), "the first change counts");
        assert!(u.due(start + Duration::from_secs(299)).is_empty());
        // A structural change does not wait for the values.
        let later = start + Duration::from_secs(250);
        u.note(&Event::NodeCacheChanged { node_id: 5 }, later);
        assert_eq!(u.next(), Some(later + STRUCTURE_FLUSH));
        assert_eq!(u.due(later + STRUCTURE_FLUSH), vec![5]);
        assert_eq!(u.next(), None);
        u.note(&report(None, json!(1)), later);
        u.note(
            &Event::NodeRemoved {
                node_id: 5,
                reason: String::new(),
            },
            later,
        );
        assert_eq!(u.next(), None);
    }

    #[test]
    fn imports_zwave_js_ui_settings() {
        let json = r#"{"mqtt":{"prefix":"zwave"},"zwave":{"port":"tcp://192.168.1.62:8638","securityKeys":{"S0_Legacy":"0102030405060708090A0B0C0D0E0F10","S2_Unauthenticated":"1102030405060708090A0B0C0D0E0F10","S2_Authenticated":"2102030405060708090A0B0C0D0E0F10","S2_AccessControl":"3102030405060708090A0B0C0D0E0F10"},"securityKeysLongRange":{"S2_Authenticated":"4102030405060708090A0B0C0D0E0F10","S2_AccessControl":"5102030405060708090A0B0C0D0E0F10"}}}"#;
        let s = from_zwave_js_ui(json).unwrap();
        assert_eq!(s.security.s2_access_control, "3102030405060708090A0B0C0D0E0F10");
        assert_eq!(
            s.security.lr_s2_access_control,
            "5102030405060708090A0B0C0D0E0F10"
        );
        assert_eq!(s.port, "tcp://192.168.1.62:8638");
        assert_eq!(s.mqtt_prefix, "zwave");
        assert!(from_zwave_js_ui("{\"zwave\":{\"securityKeys\":{\"S0_Legacy\":\"12\"}}}").is_err());
    }

    /// An emulated controller on a local port: its `tcp://` address.
    async fn controller(emu: zwsm_emulator::Emulator) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(emu.serve(listener));
        format!("tcp://{addr}")
    }

    async fn ready(app: &App, id: &str) -> Arc<Net> {
        let net = app.net(id).unwrap_or_else(|| panic!("network {id} runs"));
        assert!(
            net.driver.wait_ready(Duration::from_secs(15)).await,
            "network {id} became ready"
        );
        net
    }

    fn view(app: &App, id: &str) -> Value {
        app.network_views()
            .into_iter()
            .find(|v| v["id"] == id)
            .unwrap_or(Value::Null)
    }

    /// An application with one network on an emulated controller, its data in `dir`.
    async fn one_network(dir: &std::path::Path) -> Arc<App> {
        let path = dir.join("zwsm.toml");
        if !path.exists() {
            let mut config = Config::default();
            let port = controller(zwsm_emulator::Emulator::new(0x0BAD_F00D)).await;
            config.networks.push(NetworkConfig::new("home", "Home", &port));
            config.save(&path).unwrap();
        }
        App::start(Config::load(&path).unwrap(), path, dir.to_path_buf())
            .await
            .unwrap()
    }

    /// What the database file itself holds, as the next start finds it.
    fn on_disk(dir: &std::path::Path, key: &str) -> Option<String> {
        rusqlite::Connection::open(dir.join("zwsm.sqlite"))
            .unwrap()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .ok()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keys_that_cannot_be_read_are_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let app = one_network(dir.path()).await;
        // Stored before the network started.
        let keys = on_disk(dir.path(), &keys_key("home")).expect("the keys are on the disk");
        ready(&app, "home").await;
        // The network counts as known once its home ID is stored, just after it is ready.
        let stored = tokio::time::timeout(Duration::from_secs(5), async {
            while on_disk(dir.path(), &home_key("home")).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        stored.await.expect("the home ID is stored");
        app.shutdown().await;
        drop(app);

        let db = rusqlite::Connection::open(dir.path().join("zwsm.sqlite")).unwrap();
        let set = |value: Option<&str>| {
            db.execute("DELETE FROM settings WHERE key = ?1", [keys_key("home")])
                .unwrap();
            if let Some(v) = value {
                db.execute("INSERT INTO settings VALUES (?1, ?2)", [&keys_key("home"), v])
                    .unwrap();
            }
        };
        let one = serde_json::from_str::<StoredKeys>(&keys)
            .unwrap()
            .s2_authenticated;
        let some_missing = keys.replace(&one, "");
        // Damaged, a wrong key, one key gone, all gone: the network is known by now.
        let short = keys.replacen("\"s0\":\"", "\"s0\":\"12", 1);
        for broken in [
            Some("{\"s0\":"),
            Some(short.as_str()),
            Some(some_missing.as_str()),
            None,
        ] {
            set(broken);
            let app = one_network(dir.path()).await;
            assert!(app.net("home").is_none(), "{broken:?}: it started");
            let v = view(&app, "home");
            assert_eq!(v["state"], "failed", "{broken:?}: {v}");
            assert!(
                v["detail"].as_str().unwrap_or("").contains("key"),
                "{broken:?}: {v}"
            );
            app.shutdown().await;
            assert_eq!(on_disk(dir.path(), &keys_key("home")).as_deref(), broken);
        }
        // With the keys back it runs again.
        set(Some(&keys));
        let app = one_network(dir.path()).await;
        assert!(app.net("home").is_some());
        assert_eq!(
            view(&app, "home")["detail"]
                .as_str()
                .filter(|d| d.contains("key")),
            None
        );
        app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn several_networks_run_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let home_port = controller(zwsm_emulator::Emulator::demo()).await;
        let barn = zwsm_emulator::Emulator::new(0x0BAD_F00D);
        barn.lock().nodes.insert(
            2,
            zwsm_emulator::VNode::new(2, true, 0x10, 0x01, &[0x25, 0x86, 0x72]),
        );
        let barn_port = controller(barn).await;
        let mut config = Config::default();
        config
            .networks
            .push(NetworkConfig::new("home", "Home", &home_port));
        config
            .networks
            .push(NetworkConfig::new("barn", "Barn", &barn_port));
        let path = dir.path().join("zwsm.toml");
        let app = App::start(config, path.clone(), dir.path().to_path_buf())
            .await
            .unwrap();

        let home = ready(&app, "home").await;
        let barn = ready(&app, "barn").await;
        assert_eq!(home.home_id(), 0xE5D2_45BF);
        assert_eq!(barn.home_id(), 0x0BAD_F00D);
        assert_eq!(barn.driver.node_ids(), vec![1, 2]);
        assert!(home.driver.node_ids().len() > 2);
        assert_eq!(view(&app, "barn")["state"], "ready");
        assert_eq!(view(&app, "barn")["homeId"], 0x0BAD_F00D);

        // A second controller of the home network is refused: it would break it.
        let copy_port = controller(zwsm_emulator::Emulator::new(0xE5D2_45BF)).await;
        app.add_network(NetworkConfig::new("", "Copy", &copy_port), MqttChoice::default())
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while view(&app, "copy")["state"] != "failed" {
            assert!(
                Instant::now() < deadline,
                "the copy was not refused: {}",
                view(&app, "copy")
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            view(&app, "copy")["detail"]
                .as_str()
                .unwrap_or("")
                .contains("home ID")
        );
        assert_eq!(home.driver.controller_state(), ControllerState::Ready);
        app.remove_network("copy", true).await.unwrap();
        assert!(app.config().network("copy").is_none());
        assert!(
            app.add_network(
                NetworkConfig::new("home2", "Again", &home_port),
                MqttChoice::default()
            )
            .await
            .is_err()
        );

        // A restart closes the port first: the emulator serves one host at a time.
        app.restart_network("barn").await.unwrap();
        let barn2 = ready(&app, "barn").await;
        assert!(!Arc::ptr_eq(&barn, &barn2));
        assert_eq!(barn.driver.controller_state(), ControllerState::Stopped);

        // Stopped networks stay configured, stopped.
        app.set_enabled("barn", false).await.unwrap();
        assert!(app.net("barn").is_none());
        assert_eq!(view(&app, "barn")["state"], "stopped");
        assert!(!Config::load(&path).unwrap().network("barn").unwrap().enabled);

        // The nodes are stored: the next start knows them before the controller answers.
        let home_nodes = home.driver.node_ids();
        app.shutdown().await;
        let config = Config::load(&path).unwrap();
        let again = App::start(config, path, dir.path().to_path_buf()).await.unwrap();
        assert_eq!(again.net("home").unwrap().driver.node_ids(), home_nodes);
        assert!(again.net("barn").is_none());
        again.shutdown().await;
    }
}
