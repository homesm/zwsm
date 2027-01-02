//! The `module` role: zwsm as HomeSM's Z-Wave module (feature `homesm-module`).
//!
//! `zwsm module --endpoint <socket or pipe> --data <folder> [--memory-mib n] [--core-uid uid]`
//! runs zwsm's networks in this process and speaks HomeSM's module protocol to the core through
//! HomeSM's module kit, which owns the transport, `hello`, snapshots, cursors, subscriptions,
//! gaps and batching. No HTTP API, web UI, MQTT or credentials run in this role, and no names,
//! rooms or rights are kept: the core owns them.
//!
//! The module runs several networks, each on its own controller (a building each, for example):
//! `health` lists them, the set-up conversation `network` adds one, each network lists the
//! conversations that change it, and a pairing window opens on the network the core names. The
//! data folder holds `zwsm.toml` (the networks, written by the set-up conversations) and
//! `zwsm.sqlite` (each network's keys, nodes and SmartStart list).

mod control;
mod setup;
mod translate;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use homesm_base::{Data, Quality};
use homesm_modkit::{Notifier, Reply, Request};
use homesm_protocol::{
    Availability, BackupResult, CommandParams, Device, Health, HealthState, ModuleInfo, Network as NetHealth,
    NetworkState, OpState, Operation, OperationKind, OperationStartParams, Radio, Reading, RpcError,
    SetupFlow, code, offer, purpose,
};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{error, info, warn};
use zwsm_driver::cc::{SetOptions, SetOutcome, set_value};
use zwsm_driver::inclusion::{Grant, InclusionEvent, Strategy};
use zwsm_driver::{ControllerState, Event, Node, NodeStatus};
use zwsm_proto::security::SecurityClass;
use zwsm_proto::value::ValueId;

use crate::app::{App, Change, Net, StoredNetwork};
use crate::config::Config;

/// How long a command that the device acknowledged waits for its report.
const REPORT_WAIT: Duration = Duration::from_secs(3);
/// A device's signal reading is sent with its reports at most this often.
const SIGNAL_EVERY: Duration = Duration::from_secs(300);
/// Changed devices are reported again at most this often.
const DEVICE_FLUSH: Duration = Duration::from_secs(1);
/// Commands and operations the module follows at once.
const MAX_PENDING: usize = 256;
/// Driver events waiting for the module loop, over all networks.
const EVENT_QUEUE: usize = 1024;
/// How often an open pairing window reports its progress.
const PROGRESS_EVERY: Duration = Duration::from_secs(10);
/// A pairing window with less than this left is not opened again after a device joined.
const REOPEN_MIN: Duration = Duration::from_secs(5);
/// Set-up conversations open at once.
const MAX_SETUPS: usize = 8;
/// An exclusion window opened to remove a device that still answers.
const EXCLUSION_WINDOW: Duration = Duration::from_secs(120);

/// Runs the role until the core asks it to shut down or the process is stopped.
pub fn run(args: &[String]) -> ExitCode {
    let args = match homesm_modkit::Args::parse(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    homesm_modkit::init_logging("zwave");
    if let Some(mib) = args.memory_mib
        && !homesm_modkit::limit_memory(mib)
    {
        info!("this system holds the module to no memory cap");
    }
    if let Err(e) = std::fs::create_dir_all(&args.data_dir) {
        error!("cannot create the data folder {}: {e}", args.data_dir.display());
        return ExitCode::FAILURE;
    }
    let lock = match lock(&args.data_dir) {
        Ok(l) => l,
        Err(e) => {
            error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // One thread: the networks' traffic is small; one thread uses the least memory.
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            error!("cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    // The core holds the module's standard input open; when it closes, the core has gone and
    // the module stops in order (a hard exit follows if that takes too long).
    let (gone_tx, gone_rx) = oneshot::channel::<()>();
    std::thread::spawn(move || {
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin();
        loop {
            match std::io::Read::read(&mut stdin, &mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = gone_tx.send(());
        std::thread::sleep(Duration::from_secs(10));
        std::process::exit(0);
    });
    let result = rt.block_on(serve(args, gone_rx));
    rt.shutdown_timeout(Duration::from_millis(200));
    drop(lock);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Holds the data folder for this process, so that no second zwsm opens it.
fn lock(data: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join("module.lock"))
        .map_err(|e| format!("cannot open the data folder's lock: {e}"))?;
    file.try_lock()
        .map_err(|_| "another zwsm uses this data folder".to_string())?;
    Ok(file)
}

fn info() -> ModuleInfo {
    ModuleInfo::new("zwave", "Z-Wave", env!("CARGO_PKG_VERSION"))
        .offers(&[
            offer::SETUP,
            offer::PAIRING,
            offer::REMOVE,
            offer::INTERVIEW,
            offer::DIAGNOSTICS,
            offer::REFRESH,
        ])
        .setup(vec![
            SetupFlow::new(setup::NETWORK_FLOW, "Add a Z-Wave network").purpose(purpose::NETWORK),
            SetupFlow::new(setup::SETTINGS_FLOW, "Change the Z-Wave network"),
            SetupFlow::new(setup::CODE_FLOW, "Add a device with its QR code or DSK"),
        ])
        .connects(&["zwave"])
}

async fn serve(args: homesm_modkit::Args, gone: oneshot::Receiver<()>) -> Result<(), String> {
    let data = args.data_dir.clone();
    let config_path = data.join("zwsm.toml");
    let mut config = Config::load(&config_path).map_err(|e| e.0)?;
    // Nothing of the standalone role runs here.
    config.mqtt.enabled = false;
    let app = App::start(config, config_path, data).await.map_err(|e| e.0)?;
    let (notifier, requests, runner) = homesm_modkit::start(info());
    let module = Module::new(app.clone(), notifier);
    let (stop_tx, stop_rx) = oneshot::channel();
    let task = tokio::spawn(module.serve(requests, stop_rx));
    tokio::select! {
        r = runner.run(&args) => {
            if let Err(e) = r {
                error!("the module endpoint failed: {e}");
            }
        }
        _ = stop_signal() => info!("stopping"),
        _ = gone => info!("the core has gone; stopping"),
    }
    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    // The networks store their nodes and close their controllers.
    app.shutdown().await;
    Ok(())
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {_ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {}}
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn now_ms() -> i64 {
    homesm_base::time::now_ms()
}

/// Aborts a task when dropped.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a network's forwarding task passes to the module loop.
enum Fwd {
    /// Boxed: queued events take a pointer each, not the largest event's size.
    Event(String, Box<Event>),
    /// The module fell behind this network's events: everything is reported again.
    Lagged(String),
}

/// Work done on tasks of its own, reported back to the module loop.
pub(crate) enum Internal {
    CommandDone {
        op: String,
        wanted: Wanted,
        result: Result<SetOutcome, String>,
    },
    /// A long operation ended (diagnostics, a failed removal).
    Operation(Operation),
    /// A network's stop, start or restart ended.
    Control {
        net: String,
        end: Operation,
    },
    SetupEnded(String),
}

/// The networks a set-up conversation is changing now; a stop or start of one is refused
/// meanwhile. At most one entry per conversation.
#[derive(Clone, Default)]
pub(crate) struct Changing(Arc<Mutex<HashSet<String>>>);

impl Changing {
    /// Marks the network as being changed until the guard is dropped.
    pub(crate) fn hold(&self, net: &str) -> ChangeGuard {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(net.to_string());
        ChangeGuard {
            set: self.clone(),
            net: net.to_string(),
        }
    }

    fn holds(&self, net: &str) -> bool {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).contains(net)
    }
}

pub(crate) struct ChangeGuard {
    set: Changing,
    net: String,
}

impl Drop for ChangeGuard {
    fn drop(&mut self) {
        self.set
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.net);
    }
}

/// What a command asked for, to recognise the report that confirms it.
pub(crate) struct Wanted {
    device: String,
    net: String,
    node: u16,
    vid: ValueId,
    value: Value,
    deadline: Instant,
}

/// A command waiting for its confirmation.
struct Awaiting {
    op: String,
    wanted: Wanted,
    /// Until when a report is waited for.
    until: Instant,
    /// The device sleeps: the command goes out when it wakes up.
    asleep: bool,
}

/// An open pairing window on one network.
struct Window {
    op: String,
    until: Instant,
    progress_at: Instant,
    started: Instant,
    joined: u32,
}

struct Module {
    app: Arc<App>,
    notifier: Notifier,
    events_tx: mpsc::Sender<Fwd>,
    events_rx: mpsc::Receiver<Fwd>,
    internal_tx: mpsc::Sender<Internal>,
    internal_rx: mpsc::Receiver<Internal>,
    /// The running networks the module follows, with the task forwarding their events.
    followed: HashMap<String, (Arc<Net>, AbortOnDrop)>,
    /// Devices reported, by device id: the network and node.
    devices: HashMap<String, (String, u16)>,
    /// The home ID each network's devices were reported under.
    homes: HashMap<String, u32>,
    /// The last record reported per device, so that only changes are sent.
    reported: HashMap<String, Device>,
    /// Nodes to report again at the next flush.
    dirty: HashSet<(String, u16)>,
    flush_at: Option<Instant>,
    signal_at: HashMap<String, Instant>,
    awaiting: Vec<Awaiting>,
    windows: HashMap<String, Window>,
    interviews: HashMap<(String, u16), String>,
    setups: HashMap<String, setup::Handle>,
    /// Networks set-up conversations are changing.
    changing: Changing,
    /// The stop, start or restart running per network: its operation and task.
    controls: HashMap<String, (String, AbortOnDrop)>,
    last_health: Option<Health>,
}

impl Module {
    fn new(app: Arc<App>, notifier: Notifier) -> Module {
        let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
        let (internal_tx, internal_rx) = mpsc::channel(MAX_PENDING);
        Module {
            app,
            notifier,
            events_tx,
            events_rx,
            internal_tx,
            internal_rx,
            followed: HashMap::new(),
            devices: HashMap::new(),
            homes: HashMap::new(),
            reported: HashMap::new(),
            dirty: HashSet::new(),
            flush_at: None,
            signal_at: HashMap::new(),
            awaiting: Vec::new(),
            windows: HashMap::new(),
            interviews: HashMap::new(),
            setups: HashMap::new(),
            changing: Changing::default(),
            controls: HashMap::new(),
            last_health: None,
        }
    }

    async fn serve(mut self, mut requests: mpsc::Receiver<Request>, mut stop: oneshot::Receiver<()>) {
        let mut changes = self.app.subscribe();
        self.follow();
        // A network that does not run (stopped on request) has its devices reported offline
        // from what is stored of it.
        for n in self.app.config().networks {
            if !self.followed.contains_key(&n.id)
                && let Some(stored) = self.app.stored_network(&n.id).await
            {
                self.report_stored(&n.id, stored);
            }
        }
        self.report_health();
        loop {
            let next = self.next_timer();
            tokio::select! {
                r = requests.recv() => match r {
                    Some(Request::Shutdown { reason }) => {
                        info!(?reason, "the core asks the module to stop");
                        break;
                    }
                    Some(r) => self.request(r).await,
                    None => break,
                },
                f = self.events_rx.recv() => match f {
                    Some(Fwd::Event(net, e)) => self.on_event(&net, *e),
                    Some(Fwd::Lagged(net)) => self.report_network(&net),
                    None => break,
                },
                w = self.internal_rx.recv() => {
                    if let Some(w) = w {
                        self.internal(w);
                    }
                }
                c = changes.recv() => {
                    match c {
                        Ok(Change::State(_)) => {}
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => self.follow(),
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                    self.report_health();
                }
                _ = sleep_until(next) => self.timers().await,
                _ = &mut stop => break,
            }
        }
        for (_, h) in self.setups.drain() {
            h.abort();
        }
        // A stop or start still running ends with the module; the networks stop with it.
        self.controls.clear();
    }

    // ------------------------------------------------------------------ networks and devices

    /// Follows the running networks: new ones are reported, gone ones go offline or away.
    fn follow(&mut self) {
        let config = self.app.config();
        let running: HashMap<String, Arc<Net>> =
            self.app.nets().into_iter().map(|n| (n.id.clone(), n)).collect();
        let gone: Vec<String> = self
            .followed
            .iter()
            .filter(|(id, (net, _))| running.get(*id).is_none_or(|r| !Arc::ptr_eq(r, net)))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.followed.remove(&id);
            if let Some(w) = self.windows.remove(&id) {
                self.notifier.operation(
                    Operation::new(&w.op, OpState::Failed)
                        .error("The network stopped; the pairing window closed."),
                );
            }
            let cut: Vec<(String, u16)> = self
                .interviews
                .keys()
                .filter(|(net, _)| *net == id)
                .cloned()
                .collect();
            for key in cut {
                if let Some(op) = self.interviews.remove(&key) {
                    self.notifier.operation(
                        Operation::new(&op, OpState::Failed)
                            .error("The network stopped before the interview ended; it goes on when the network starts again."),
                    );
                }
            }
            if config.network(&id).is_none() {
                // Removed: its devices leave the module.
                self.forget_network(&id);
            } else if !running.contains_key(&id) {
                self.devices_offline(&id);
            }
        }
        for (id, net) in running {
            if self.followed.contains_key(&id) {
                continue;
            }
            let tx = self.events_tx.clone();
            let mut rx = net.driver.subscribe();
            let name = id.clone();
            let task = tokio::spawn(async move {
                loop {
                    let fwd = match rx.recv().await {
                        Ok(e) => Fwd::Event(name.clone(), Box::new(e)),
                        Err(broadcast::error::RecvError::Lagged(_)) => Fwd::Lagged(name.clone()),
                        Err(broadcast::error::RecvError::Closed) => return,
                    };
                    if tx.send(fwd).await.is_err() {
                        return;
                    }
                }
            });
            self.followed.insert(id.clone(), (net, AbortOnDrop(task)));
            self.report_network(&id);
        }
    }

    fn forget_network(&mut self, net: &str) {
        let ids: Vec<String> = self
            .devices
            .iter()
            .filter(|(_, (n, _))| n == net)
            .map(|(d, _)| d.clone())
            .collect();
        for d in ids {
            self.forget_device(&d);
        }
        self.homes.remove(net);
    }

    fn forget_device(&mut self, device: &str) {
        self.devices.remove(device);
        self.reported.remove(device);
        self.signal_at.remove(device);
        self.notifier.removed(device);
    }

    fn net(&self, id: &str) -> Option<Arc<Net>> {
        self.followed.get(id).map(|(n, _)| n.clone())
    }

    /// Reports every node of a network with its values (at start, after a gap, for another
    /// controller).
    fn report_network(&mut self, id: &str) {
        let Some(net) = self.net(id) else { return };
        let home = net.home_id();
        if home == 0 {
            // A new network: its devices are reported once its controller answered.
            return;
        }
        if let Some(old) = self.homes.insert(id.to_string(), home).filter(|old| *old != home) {
            // Another controller: the devices of the old one are gone with it.
            info!(network = %id, old = format!("0x{old:08x}"), "the network has another controller now");
            let stale: Vec<String> = self
                .devices
                .iter()
                .filter(|(_, (n, _))| n == id)
                .map(|(d, _)| d.clone())
                .collect();
            for d in stale {
                self.forget_device(&d);
            }
        }
        let own = net.own_node();
        for node in net.driver.node_ids() {
            if node == own {
                continue;
            }
            self.report_device(&net, node, None);
            self.report_values(&net, node, true);
        }
    }

    /// Reports the stored devices of a network that does not run: offline, their values
    /// unavailable.
    fn report_stored(&mut self, id: &str, stored: StoredNetwork) {
        let home = stored.home_id;
        self.homes.insert(id.to_string(), home);
        let now = now_ms();
        for cache in stored.nodes {
            if cache.id == stored.own_node {
                continue;
            }
            let n = Node::from_cache(cache);
            let mut d = translate::device(&n, home, id);
            d.availability = Availability::Offline;
            let device = d.device.clone();
            self.devices.insert(device.clone(), (id.to_string(), n.id()));
            self.notifier.device(d.clone());
            self.reported.insert(device.clone(), d);
            for (vid, slot) in &n.values {
                let Some(value) = &slot.value else { continue };
                for (part, cap, val, _) in translate::readings(&n, vid, value) {
                    self.notifier.reading(
                        Reading::new(&device, part, cap, val, Data::Null)
                            .at(now)
                            .quality(Quality::Unavailable),
                    );
                }
            }
        }
    }

    /// The devices of a network that does not run, or whose controller cannot be reached, cannot
    /// be reached either: offline, their values unavailable (the module kit sends those).
    fn devices_offline(&mut self, net_id: &str) {
        for (device, (net, _)) in &self.devices {
            if net == net_id {
                self.notifier.availability(device, Availability::Offline);
                if let Some(d) = self.reported.get_mut(device) {
                    d.availability = Availability::Offline;
                }
            }
        }
    }

    /// Reports a node's device record when it changed.
    fn report_device(&mut self, net: &Arc<Net>, node: u16, joined_at: Option<i64>) {
        if node == net.own_node() {
            return;
        }
        let home = net.home_id();
        let Some(n) = net.driver.node(node) else { return };
        let id = translate::device_id(home, node);
        let mut d = translate::device(&n, home, &net.id);
        if unreachable(net) {
            d.availability = Availability::Offline;
        }
        if let Some(at) = joined_at {
            d = d.joined_at(at);
        } else if let Some(prev) = self.reported.get(&id) {
            d.joined_at = prev.joined_at;
        }
        self.devices.insert(id.clone(), (net.id.clone(), node));
        if self.reported.get(&id) != Some(&d) {
            self.notifier.device(d.clone());
            self.reported.insert(id, d);
        }
    }

    /// Reports a node's current values: stale (last known) for stored ones.
    fn report_values(&self, net: &Arc<Net>, node: u16, stored: bool) {
        let Some(n) = net.driver.node(node) else { return };
        let device = translate::device_id(net.home_id(), node);
        for (vid, slot) in &n.values {
            let Some(value) = &slot.value else { continue };
            for (part, cap, val, data) in translate::readings(&n, vid, value) {
                let mut r = Reading::new(&device, part, cap, val, data);
                if slot.updated_ms > 0 {
                    r = r.at(slot.updated_ms as i64);
                }
                if stored {
                    r = r.quality(Quality::Stale);
                }
                self.notifier.reading(r);
            }
        }
    }

    fn mark(&mut self, net: &str, node: u16) {
        self.dirty.insert((net.to_string(), node));
        if self.flush_at.is_none() {
            self.flush_at = Some(Instant::now() + DEVICE_FLUSH);
        }
    }

    fn on_event(&mut self, net_id: &str, e: Event) {
        let Some(net) = self.net(net_id) else { return };
        let home = net.home_id();
        match e {
            Event::DriverReady => {
                self.report_network(net_id);
                self.report_health();
            }
            Event::ControllerState { state, .. } => {
                if state != ControllerState::Ready {
                    self.report_health();
                }
                // Its devices are back with the controller (DriverReady reports them again).
                if unreachable(&net) {
                    self.devices_offline(net_id);
                }
            }
            Event::NodeAdded { node_id } => {
                // Found on the controller at start, or joining now.
                let joining = self.windows.contains_key(net_id) || net.driver.inclusion_active();
                if home != 0 {
                    self.report_device(&net, node_id, joining.then(now_ms));
                }
                self.report_health();
            }
            Event::NodeRemoved { node_id, .. } => {
                let id = translate::device_id(home, node_id);
                if self.devices.contains_key(&id) {
                    self.forget_device(&id);
                }
                self.report_health();
            }
            Event::NodeStatus { node_id, status } => {
                let a = match status {
                    NodeStatus::Alive | NodeStatus::Awake | NodeStatus::Asleep => Availability::Online,
                    NodeStatus::Dead => Availability::Offline,
                    NodeStatus::Unknown => Availability::Unknown,
                };
                let id = translate::device_id(home, node_id);
                if self.devices.contains_key(&id) {
                    self.notifier.availability(&id, a);
                    if let Some(d) = self.reported.get_mut(&id) {
                        d.availability = a;
                    }
                }
            }
            Event::InterviewStage { node_id, stage } => {
                if let Some(op) = self.interviews.get(&(net_id.to_string(), node_id)) {
                    self.notifier.operation(
                        Operation::new(op, OpState::Running)
                            .evidence(format!("Interview: {}", stage.label())),
                    );
                }
                self.mark(net_id, node_id);
            }
            Event::InterviewCompleted { node_id } | Event::NodeReady { node_id } => {
                if let Some(op) = self.interviews.remove(&(net_id.to_string(), node_id)) {
                    self.notifier.operation(
                        Operation::new(&op, OpState::Done)
                            .progress(100.0)
                            .evidence("The device was interviewed again."),
                    );
                }
                self.mark(net_id, node_id);
                self.report_values(&net, node_id, false);
            }
            Event::InterviewFailed {
                node_id,
                error,
                is_final,
            } => {
                if is_final && let Some(op) = self.interviews.remove(&(net_id.to_string(), node_id)) {
                    self.notifier
                        .operation(Operation::new(&op, OpState::Failed).error(error));
                }
            }
            Event::MetadataUpdated { node_id, .. }
            | Event::NodeCacheChanged { node_id }
            | Event::ValueRemoved { node_id, .. } => {
                self.mark(net_id, node_id);
            }
            Event::ValueUpdated {
                node_id,
                value_id,
                new_value,
                ..
            } => {
                self.on_value(&net, node_id, &value_id, &new_value);
            }
            Event::ValueNotification {
                node_id,
                value_id,
                value,
            } => {
                let id = translate::device_id(home, node_id);
                if let Some((part, event, data)) = translate::button_event(&value_id, &value) {
                    self.notifier.event(&id, &part, "button", event, data);
                } else {
                    self.on_value(&net, node_id, &value_id, &value);
                }
            }
            Event::WakeUp { node_id } => {
                for a in self
                    .awaiting
                    .iter_mut()
                    .filter(|a| a.asleep && a.wanted.net == net_id && a.wanted.node == node_id)
                {
                    a.asleep = false;
                    a.until = Instant::now() + REPORT_WAIT;
                    self.notifier.operation(
                        Operation::new(&a.op, OpState::Running)
                            .evidence("The device woke up; the command is being sent."),
                    );
                }
            }
            Event::Inclusion { state } => self.on_inclusion(&net, state),
            _ => {}
        }
    }

    fn on_value(&mut self, net: &Arc<Net>, node: u16, vid: &ValueId, value: &Value) {
        let Some(n) = net.driver.node(node) else { return };
        let id = translate::device_id(net.home_id(), node);
        if !self.devices.contains_key(&id) {
            return;
        }
        for (part, cap, val, data) in translate::readings(&n, vid, value) {
            self.notifier.reading(Reading::new(&id, part, cap, val, data));
        }
        // Commands this report confirms.
        let mut i = 0;
        while i < self.awaiting.len() {
            let a = &self.awaiting[i];
            if a.wanted.device == id && translate::confirms(&a.wanted.vid, &a.wanted.value, vid, value) {
                let a = self.awaiting.swap_remove(i);
                self.notifier.operation(
                    Operation::new(&a.op, OpState::Confirmed).evidence("The device reported the new state."),
                );
            } else {
                i += 1;
            }
        }
        // The signal, with the device's reports, now and then.
        if let Some(rssi) = n.stats.rssi {
            let due = self
                .signal_at
                .get(&id)
                .is_none_or(|at| at.elapsed() >= SIGNAL_EVERY);
            if due {
                self.signal_at.insert(id.clone(), Instant::now());
                self.notifier.reading(Reading::new(
                    &id,
                    "main",
                    "signal",
                    "strength",
                    Data::Number(f64::from(rssi)),
                ));
            }
        }
    }

    fn on_inclusion(&mut self, net: &Arc<Net>, state: InclusionEvent) {
        match state {
            InclusionEvent::NodeAdded { node_id, .. } => {
                if net.home_id() != 0 {
                    self.report_device(net, node_id, Some(now_ms()));
                }
                if let Some(w) = self.windows.get_mut(&net.id) {
                    w.joined += 1;
                }
            }
            InclusionEvent::GrantSecurityClasses {
                node_id, requested, ..
            } => {
                // Nobody can answer here: authenticated classes only for a device whose DSK the
                // person gave (its PIN comes from it); otherwise the classes that need none.
                let known = !net.driver.provisioning_entries().is_empty();
                let classes: Vec<SecurityClass> = requested
                    .iter()
                    .filter_map(|r| security_class(r))
                    .filter(|c| {
                        known || matches!(c, SecurityClass::S2Unauthenticated | SecurityClass::S0Legacy)
                    })
                    .collect();
                info!(network = %net.id, node = node_id, ?classes, "granting security classes");
                if let Err(e) = net.driver.grant_security_classes(Grant {
                    classes,
                    client_side_auth: false,
                }) {
                    warn!(network = %net.id, error = %e, "the grant was not taken");
                }
            }
            InclusionEvent::ValidateDsk { node_id, dsk } => {
                let pin = net
                    .driver
                    .provisioning_entries()
                    .into_iter()
                    .find(|e| e.dsk.get(5..) == Some(dsk.as_str()))
                    .and_then(|e| e.dsk.get(..5).map(str::to_string));
                match pin {
                    Some(pin) => {
                        if let Err(e) = net.driver.validate_dsk(&pin) {
                            warn!(network = %net.id, node = node_id, error = %e, "the PIN was not taken");
                        }
                    }
                    None => {
                        warn!(network = %net.id, node = node_id, "no DSK is known for this device; it joins without S2 authentication");
                        net.driver.abort_bootstrapping();
                    }
                }
            }
            InclusionEvent::Stopped | InclusionEvent::Failed { .. } => {
                // A window still open goes on: Z-Wave includes one device per inclusion.
                if let Some(w) = self.windows.get(&net.id) {
                    let left = w.until.saturating_duration_since(Instant::now());
                    if left >= REOPEN_MIN {
                        let d = net.driver.clone();
                        let tx = self.internal_tx.clone();
                        let op = w.op.clone();
                        tokio::spawn(async move {
                            if let Err(e) = d.begin_inclusion(Strategy::Default, left).await {
                                let _ = tx
                                    .send(Internal::Operation(
                                        Operation::new(&op, OpState::Failed)
                                            .error(format!("The controller did not open again: {e}")),
                                    ))
                                    .await;
                            }
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------ timers

    fn next_timer(&self) -> Option<Instant> {
        let mut next = self.flush_at;
        let mut at = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        for a in &self.awaiting {
            at(if a.asleep {
                a.wanted.deadline
            } else {
                a.until.min(a.wanted.deadline)
            });
        }
        for w in self.windows.values() {
            at(w.until.min(w.progress_at));
        }
        next
    }

    async fn timers(&mut self) {
        let now = Instant::now();
        if self.flush_at.is_some_and(|t| t <= now) {
            self.flush_at = None;
            for (net, node) in std::mem::take(&mut self.dirty) {
                if let Some(n) = self.net(&net)
                    && n.home_id() != 0
                {
                    self.report_device(&n, node, None);
                }
            }
        }
        let mut i = 0;
        while i < self.awaiting.len() {
            let a = &self.awaiting[i];
            let expired = if a.asleep {
                a.wanted.deadline <= now
            } else {
                a.until.min(a.wanted.deadline) <= now
            };
            if !expired {
                i += 1;
                continue;
            }
            let a = self.awaiting.swap_remove(i);
            let op = if a.asleep {
                Operation::new(&a.op, OpState::Unknown)
                    .evidence("The device did not wake up before the command's deadline.")
            } else {
                Operation::new(&a.op, OpState::Sent)
                    .evidence("The device acknowledged the command; it reported no new state.")
            };
            self.notifier.operation(op);
        }
        let ended: Vec<String> = self
            .windows
            .iter()
            .filter(|(_, w)| w.until <= now)
            .map(|(n, _)| n.clone())
            .collect();
        for net in ended {
            if let Some(w) = self.windows.remove(&net) {
                if let Some(n) = self.net(&net) {
                    let _ = n.driver.stop_inclusion().await;
                }
                let secs = w.until.saturating_duration_since(w.started).as_secs();
                self.notifier
                    .operation(
                        Operation::new(&w.op, OpState::Done)
                            .progress(100.0)
                            .evidence(format!(
                                "The network was open for pairing for {secs} s; {} joined.",
                                match w.joined {
                                    0 => "no new device".to_string(),
                                    n => format!("{} new", translate::devices(n as usize)),
                                }
                            )),
                    );
            }
        }
        for w in self.windows.values_mut().filter(|w| w.progress_at <= now) {
            w.progress_at = now + PROGRESS_EVERY;
            let total = w
                .until
                .saturating_duration_since(w.started)
                .as_secs_f64()
                .max(1.0);
            let done = now.saturating_duration_since(w.started).as_secs_f64();
            self.notifier.operation(
                Operation::new(&w.op, OpState::Running)
                    .progress((done / total * 100.0).clamp(0.0, 99.0).round()),
            );
        }
    }

    // ------------------------------------------------------------------ requests

    async fn request(&mut self, r: Request) {
        match r {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params));
            }
            Request::OperationStart { params, reply } => {
                let _ = reply.send(self.operation_start(params).await);
            }
            Request::OperationCancel { op, reply } => {
                let _ = reply.send(self.cancel(&op).await);
            }
            Request::SetupStart { params, reply } => self.setup_start(params, reply),
            Request::SetupStep { params, reply } => match self.setups.get(&params.flow_id) {
                Some(h) if !h.finished() => h.step(params.input, reply).await,
                _ => {
                    let _ = reply.send(Err(RpcError::new(
                        code::INVALID_PARAMS,
                        "this set-up conversation has ended",
                    )));
                }
            },
            Request::RemoveDevice { device, reply } => {
                let _ = reply.send(self.remove(&device));
            }
            Request::RefreshDevice { device, reply } => {
                let _ = reply.send(self.refresh(&device));
            }
            Request::Backup { folder, reply } => {
                let _ = reply.send(self.backup(&folder).await);
            }
            Request::Shutdown { .. } => {}
            other => other.refuse(),
        }
    }

    /// The device's network and node, running and ready.
    fn target(&self, device: &str) -> Result<(Arc<Net>, u16), RpcError> {
        let (net, node) = self
            .devices
            .get(device)
            .cloned()
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")))?;
        let n = self
            .net(&net)
            .ok_or_else(|| RpcError::new(code::NOT_READY, "the device's network is not running"))?;
        if !n.driver.is_ready() {
            return Err(RpcError::new(
                code::NOT_READY,
                "the device's network is not ready",
            ));
        }
        Ok((n, node))
    }

    fn command(&mut self, p: CommandParams) -> Result<(), RpcError> {
        let (net, node) = self.target(&p.device)?;
        let ep = translate::command_endpoint(&p.part, &p.capability, &p.command)
            .map_err(|(c, m)| RpcError::new(c, m))?;
        let n = net
            .driver
            .node(node)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        let (vid, value) = translate::command(&n, ep, &p.capability, &p.command, &p.args)
            .map_err(|(c, m)| RpcError::new(c, m))?;
        if self.awaiting.len() >= MAX_PENDING {
            return Err(RpcError::new(
                code::BUSY,
                "too many commands wait for their devices",
            ));
        }
        let deadline = Instant::now() + Duration::from_millis(p.deadline_ms.clamp(1_000, 600_000));
        let mut opts = SetOptions::default();
        if let Some(t) = p.args.get("transition").and_then(Data::as_f64) {
            opts.transition = Some(zwsm_proto::value::Duration::Seconds {
                value: t.clamp(0.0, 7_620.0) as u32,
            });
        }
        let wanted = Wanted {
            device: p.device.clone(),
            net: net.id.clone(),
            node,
            vid,
            value,
            deadline,
        };
        let tx = self.internal_tx.clone();
        let op = p.op;
        let d = net.driver.clone();
        tokio::spawn(async move {
            let result = match tokio::time::timeout_at(
                deadline,
                set_value(&d, node, &wanted.vid, &wanted.value, &opts),
            )
            .await
            {
                Ok(Ok(r)) => Ok(r),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("the device did not answer before the command's deadline".into()),
            };
            let _ = tx.send(Internal::CommandDone { op, wanted, result }).await;
        });
        Ok(())
    }

    fn internal(&mut self, w: Internal) {
        match w {
            Internal::CommandDone { op, wanted, result } => {
                let now = Instant::now();
                match result {
                    Ok(SetOutcome::Success) => self.notifier.operation(
                        Operation::new(&op, OpState::Confirmed)
                            .evidence("The device confirmed the command (Supervision)."),
                    ),
                    Ok(SetOutcome::Working { duration_s }) => {
                        self.notifier.operation(
                            Operation::new(&op, OpState::Running)
                                .evidence(format!("The device is carrying it out ({duration_s} s).")),
                        );
                        let until = now + Duration::from_secs(u64::from(duration_s)) + REPORT_WAIT;
                        self.awaiting.push(Awaiting {
                            op,
                            wanted,
                            until,
                            asleep: false,
                        });
                    }
                    Ok(SetOutcome::Sent) => {
                        // A report that came before this answer confirms it already.
                        let confirmed = self
                            .net(&wanted.net)
                            .and_then(|n| n.driver.node(wanted.node))
                            .is_some_and(|n| {
                                let current = translate::current_of(&wanted.vid);
                                n.value(&current).is_some_and(|v| {
                                    translate::confirms(&wanted.vid, &wanted.value, &current, v)
                                })
                            });
                        if confirmed {
                            self.notifier.operation(
                                Operation::new(&op, OpState::Confirmed)
                                    .evidence("The device reported the new state."),
                            );
                        } else {
                            self.awaiting.push(Awaiting {
                                op,
                                wanted,
                                until: now + REPORT_WAIT,
                                asleep: false,
                            });
                        }
                    }
                    Ok(SetOutcome::Queued) => {
                        self.notifier.operation(
                            Operation::new(&op, OpState::Queued)
                                .evidence("The device sleeps; the command goes out when it wakes up."),
                        );
                        self.awaiting.push(Awaiting {
                            op,
                            wanted,
                            until: now,
                            asleep: true,
                        });
                    }
                    Ok(SetOutcome::Fail { reason }) => {
                        self.notifier
                            .operation(Operation::new(&op, OpState::Failed).error(reason));
                    }
                    Err(e) => self
                        .notifier
                        .operation(Operation::new(&op, OpState::Failed).error(e)),
                }
            }
            Internal::Operation(op) => {
                if op.state == OpState::Failed {
                    self.windows.retain(|_, w| w.op != op.op);
                }
                self.notifier.operation(op);
            }
            Internal::Control { net, end } => {
                self.controls.remove(&net);
                self.notifier.operation(end);
                self.report_health();
            }
            Internal::SetupEnded(flow) => {
                self.setups.remove(&flow);
            }
        }
    }

    /// The network an operation is for: the one the core names, else the only one.
    fn pick_network(&self, named: Option<&str>) -> Result<Arc<Net>, RpcError> {
        match named {
            Some(id) => self.net(id).ok_or_else(|| match self.app.config().network(id) {
                Some(n) if !n.enabled => RpcError::new(
                    code::NOT_READY,
                    format!("the Z-Wave network {} is stopped: start it first", n.title()),
                ),
                _ => RpcError::new(code::NOT_READY, format!("the Z-Wave network {id} is not running")),
            }),
            None => {
                let nets: Vec<Arc<Net>> = self.followed.values().map(|(n, _)| n.clone()).collect();
                match nets.len() {
                    0 => Err(RpcError::new(
                        code::NOT_READY,
                        "no Z-Wave network runs; set one up first",
                    )),
                    1 => Ok(nets[0].clone()),
                    _ => Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "several Z-Wave networks run: name one (options.network)",
                    )),
                }
            }
        }
    }

    async fn operation_start(&mut self, p: OperationStartParams) -> Result<(), RpcError> {
        if self.windows.values().any(|w| w.op == p.op)
            || self.interviews.values().any(|o| *o == p.op)
            || self.controls.values().any(|(o, _)| *o == p.op)
        {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("operation {} is running already", p.op),
            ));
        }
        if let Some(ask) = control::Ask::of(&p.kind) {
            return self.control_start(p, ask);
        }
        match p.kind {
            OperationKind::PairingWindow => {
                let net = self.pick_network(p.network_id())?;
                if !net.driver.is_ready() {
                    return Err(RpcError::new(code::NOT_READY, "the Z-Wave network is not ready"));
                }
                let seconds = p
                    .duration_s
                    .unwrap_or(180)
                    .clamp(1, homesm_protocol::MAX_PAIRING_S);
                let window = Duration::from_secs(u64::from(seconds));
                if let Some(previous) = self.windows.remove(&net.id) {
                    self.notifier.operation(
                        Operation::new(&previous.op, OpState::Cancelled)
                            .evidence("A new pairing window replaced this one."),
                    );
                    let _ = net.driver.stop_inclusion().await;
                }
                net.driver
                    .begin_inclusion(Strategy::Default, window)
                    .await
                    .map_err(|e| RpcError::new(code::BUSY, format!("the controller did not open: {e}")))?;
                let now = Instant::now();
                self.windows.insert(
                    net.id.clone(),
                    Window {
                        op: p.op.clone(),
                        until: now + window,
                        progress_at: now + PROGRESS_EVERY,
                        started: now,
                        joined: 0,
                    },
                );
                self.notifier.operation(
                    Operation::new(&p.op, OpState::Running).progress(0.0).evidence(format!(
                        "The network {} is open for pairing for {seconds} s: put the device in its inclusion mode.",
                        net.title()
                    )),
                );
                Ok(())
            }
            OperationKind::Interview => {
                let device = p
                    .device
                    .ok_or_else(|| RpcError::new(code::INVALID_PARAMS, "an interview names a device"))?;
                let (net, node) = self.target(&device)?;
                net.driver
                    .reinterview(node)
                    .await
                    .map_err(|e| RpcError::new(code::BUSY, e.to_string()))?;
                self.interviews.insert((net.id.clone(), node), p.op.clone());
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Running).progress(0.0));
                Ok(())
            }
            OperationKind::Diagnostics => {
                let tx = self.internal_tx.clone();
                let op = p.op.clone();
                match p.device {
                    Some(device) => {
                        let (net, node) = self.target(&device)?;
                        tokio::spawn(async move {
                            let o = diagnose_device(&net, node, &op).await;
                            let _ = tx.send(Internal::Operation(o)).await;
                        });
                    }
                    None => {
                        let net = self.pick_network(p.network_id())?;
                        tokio::spawn(async move {
                            let o = diagnose_network(&net, &op).await;
                            let _ = tx.send(Internal::Operation(o)).await;
                        });
                    }
                }
                self.notifier
                    .operation(Operation::new(&p.op, OpState::Running).progress(0.0));
                Ok(())
            }
            _ => Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "this module does not update device firmware",
            )),
        }
    }

    /// `network_stop`, `network_start` or `network_restart`: accepted at once and carried out on
    /// a task of its own; refused with 1001 for a network the module does not have and 1004
    /// while another stop or start, or a set-up conversation, works on it.
    fn control_start(&mut self, p: OperationStartParams, ask: control::Ask) -> Result<(), RpcError> {
        let config = self.app.config();
        let n = match p.network_id() {
            Some(id) => config.network(id).ok_or_else(|| {
                RpcError::new(
                    code::UNKNOWN_DEVICE,
                    format!("the module has no Z-Wave network {id}"),
                )
            })?,
            None => match config.networks.as_slice() {
                [one] => one,
                [] => {
                    return Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        "no Z-Wave network is set up yet",
                    ));
                }
                _ => {
                    return Err(RpcError::new(
                        code::INVALID_ARGUMENTS,
                        "the module has several Z-Wave networks: name one (options.network)",
                    ));
                }
            },
        };
        let title = n.title().to_string();
        if self.controls.contains_key(&n.id) {
            return Err(RpcError::new(
                code::BUSY,
                format!("the Z-Wave network {title} is being stopped or started already: wait for it"),
            ));
        }
        if self.changing.holds(&n.id) {
            return Err(RpcError::new(
                code::BUSY,
                format!("a set-up conversation is changing the Z-Wave network {title}: wait for it"),
            ));
        }
        let id = n.id.clone();
        info!(network = %id, op = %p.op, ?ask, "the core asks to stop or start the network");
        self.notifier.operation(
            Operation::new(&p.op, OpState::Running)
                .progress(0.0)
                .evidence(ask.working(&title)),
        );
        let (app, tx, op, net) = (
            self.app.clone(),
            self.internal_tx.clone(),
            p.op.clone(),
            id.clone(),
        );
        let task = tokio::spawn(async move {
            let end = control::run(app, net.clone(), title, op, ask).await;
            let _ = tx.send(Internal::Control { net, end }).await;
        });
        self.controls.insert(id, (p.op, AbortOnDrop(task)));
        Ok(())
    }

    async fn cancel(&mut self, op: &str) -> Result<(), RpcError> {
        if self.controls.values().any(|(o, _)| o == op) {
            return Err(RpcError::new(
                code::BUSY,
                "a network's stop, start or restart goes on until it ends",
            ));
        }
        let Some(net) = self
            .windows
            .iter()
            .find(|(_, w)| w.op == op)
            .map(|(n, _)| n.clone())
        else {
            return Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("operation {op} cannot be cancelled"),
            ));
        };
        self.windows.remove(&net);
        if let Some(n) = self.net(&net) {
            let _ = n.driver.stop_inclusion().await;
        }
        self.notifier
            .operation(Operation::new(op, OpState::Cancelled).evidence("The pairing window was closed."));
        Ok(())
    }

    /// A device that does not answer is removed from the controller at once; one that does
    /// leaves when the person presses its button: an exclusion window opens for it.
    fn remove(&mut self, device: &str) -> Result<(), RpcError> {
        let (net_id, node) = self
            .devices
            .get(device)
            .cloned()
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {device}")))?;
        let Some(net) = self.net(&net_id) else {
            return Err(RpcError::new(
                code::NOT_READY,
                "the device's network is not running",
            ));
        };
        if !net.driver.is_ready() {
            return Err(RpcError::new(
                code::NOT_READY,
                "the device's network is not ready",
            ));
        }
        let device = device.to_string();
        tokio::spawn(async move {
            // The controller removes a node only after checking that it does not answer.
            match net.driver.remove_failed_node(node).await {
                Ok(()) => info!(network = %net.id, node, "removed from the controller"),
                Err(e) => {
                    info!(network = %net.id, node, reason = %e, "the device answers; it leaves when its button is pressed");
                    if let Err(e) = net.driver.begin_exclusion(EXCLUSION_WINDOW).await {
                        warn!(network = %net.id, %device, error = %e, "the exclusion window did not open");
                    }
                }
            }
        });
        Ok(())
    }

    fn refresh(&self, device: &str) -> Result<(), RpcError> {
        let (net, node) = self.target(device)?;
        if net.driver.with_node(node, |n| n.can_sleep()).unwrap_or(false) {
            return Err(RpcError::new(
                code::UNSUPPORTED_COMMAND,
                "the device sleeps; it reports when it wakes up",
            ));
        }
        tokio::spawn(async move { net.driver.refresh_node(node).await });
        Ok(())
    }

    /// The database (a consistent copy) and the settings, written into `folder`.
    async fn backup(&self, folder: &Path) -> Result<BackupResult, RpcError> {
        let fail = |e: String| RpcError::new(code::INTERNAL, format!("the backup failed: {e}"));
        self.app.flush();
        let staging = self.app.data.join("backup.tmp");
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| fail(e.to_string()))?;
        let result = async {
            self.app
                .store
                .backup(staging.join("zwsm.sqlite"))
                .await
                .map_err(|e| e.0)?;
            if self.app.config_path.exists() {
                std::fs::copy(&self.app.config_path, staging.join("zwsm.toml")).map_err(|e| e.to_string())?;
            }
            homesm_modkit::copy_for_backup(&staging, folder).map_err(|e| e.to_string())
        }
        .await;
        let _ = std::fs::remove_dir_all(&staging);
        result.map_err(fail)
    }

    fn setup_start(
        &mut self,
        params: homesm_protocol::SetupStartParams,
        reply: Reply<homesm_protocol::SetupStep>,
    ) {
        self.setups.retain(|_, h| !h.finished());
        if self.setups.len() >= MAX_SETUPS {
            let _ = reply.send(Err(RpcError::new(
                code::LIMIT,
                "too many set-up conversations are open",
            )));
            return;
        }
        let ctx = setup::Context {
            app: self.app.clone(),
            notifier: self.notifier.clone(),
            ended: self.internal_tx.clone(),
            changing: self.changing.clone(),
        };
        if let Some(h) = setup::start(&params, ctx, reply) {
            self.setups.insert(h.flow_id().to_string(), h);
        }
    }

    // ------------------------------------------------------------------ health

    fn report_health(&mut self) {
        let h = self.health();
        if self.last_health.as_ref() != Some(&h) {
            self.notifier.health(h.clone());
            self.last_health = Some(h);
        }
    }

    fn health(&self) -> Health {
        let config = self.app.config();
        let mut nets = Vec::new();
        let mut held = Vec::new();
        for n in &config.networks {
            let running = self.app.net(&n.id);
            let (state, detail) = match &running {
                None if !n.enabled => (
                    NetworkState::Stopped,
                    Some("The network is stopped; its controller is free until it is started.".to_string()),
                ),
                None => match self.app.refused(&n.id) {
                    Some(why) => (NetworkState::Failed, Some(why)),
                    None => (NetworkState::Stopped, None),
                },
                Some(net) => match net.fault() {
                    Some(f) => (NetworkState::Failed, Some(f)),
                    None => match net.driver.controller_state() {
                        ControllerState::Ready => (NetworkState::Running, None),
                        ControllerState::Connecting | ControllerState::Initializing => {
                            (NetworkState::Starting, net.driver.controller_detail())
                        }
                        ControllerState::Failed => (NetworkState::Failed, net.driver.controller_detail()),
                        ControllerState::Stopped => (NetworkState::Stopped, None),
                    },
                },
            };
            let devices = match &running {
                Some(net) => Some(net.driver.node_ids().len().saturating_sub(1) as u32),
                // Those reported from the store.
                None => {
                    let stored = self.devices.values().filter(|(net, _)| *net == n.id).count() as u32;
                    (stored > 0).then_some(stored)
                }
            };
            let radio_title = running
                .as_ref()
                .map(|net| {
                    let c = net.driver.controller();
                    let mut t = format!("Z-Wave controller at {}", n.port);
                    if let Some(chip) = c.chip {
                        t.push_str(&format!(" ({chip}"));
                        if let Some(v) = c.firmware_version {
                            t.push_str(&format!(", firmware {v}"));
                        }
                        t.push(')');
                    }
                    t
                })
                .unwrap_or_else(|| format!("Z-Wave controller at {}", n.port));
            let mut title: String = n.title().chars().take(60).collect();
            if title.is_empty() {
                title = "Z-Wave".into();
            }
            nets.push(
                NetHealth::new(&n.id, state)
                    .kind("zwave", title)
                    .detail(detail.map(clip))
                    .radio(Radio::new("controller", clip_to(radio_title, 100), state))
                    .devices(devices)
                    .pairing(true)
                    .backup(true)
                    .control(true)
                    .setup(&[setup::SETTINGS_FLOW, setup::CODE_FLOW]),
            );
            held.push(running.is_none() && !n.enabled);
        }
        let states: Vec<(NetworkState, bool)> =
            nets.iter().zip(&held).map(|(n, held)| (n.state, *held)).collect();
        let state = module_state(&states);
        // A network stopped on request: its detail is not the module's.
        let detail = if nets.is_empty() {
            Some("No Z-Wave network is set up yet.".to_string())
        } else {
            nets.iter()
                .zip(&held)
                .filter(|(_, held)| !**held)
                .find_map(|(n, _)| n.detail.clone())
        };
        Health::new(state).detail(detail).networks(nets)
    }
}

/// Whether a network's controller cannot be reached: it failed (the port does not open, the
/// connection ended, it did not answer), or zwsm stopped it with a fault. A controller that is
/// still connecting is not: its devices stay as they were for the few seconds a start takes.
fn unreachable(net: &Net) -> bool {
    net.fault().is_some() || net.driver.controller_state() == ControllerState::Failed
}

/// The module's state from its networks' states, each with whether it was stopped on request.
/// A network stopped on request is as it was asked to be: it does not make the module degraded.
/// The module fails only when every network failed, as zeesm reports it: a stopped network beside
/// a failed one keeps it degraded.
fn module_state(nets: &[(NetworkState, bool)]) -> HealthState {
    if nets
        .iter()
        .all(|(state, held)| *state == NetworkState::Running || *held)
    {
        HealthState::Ok
    } else if nets.iter().any(|(state, _)| *state == NetworkState::Starting) {
        HealthState::Starting
    } else if nets.iter().all(|(state, _)| *state == NetworkState::Failed) {
        HealthState::Failing
    } else {
        HealthState::Degraded
    }
}

fn clip(text: String) -> String {
    clip_to(text, 200)
}

fn clip_to(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        text
    } else {
        text.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

fn security_class(name: &str) -> Option<SecurityClass> {
    Some(match name {
        "S2_AccessControl" => SecurityClass::S2AccessControl,
        "S2_Authenticated" => SecurityClass::S2Authenticated,
        "S2_Unauthenticated" => SecurityClass::S2Unauthenticated,
        "S0_Legacy" => SecurityClass::S0Legacy,
        _ => return None,
    })
}

/// A device's check: whether it answers now, its signal and route, its traffic.
async fn diagnose_device(net: &Net, node: u16, op: &str) -> Operation {
    let alive = net.driver.ping(node).await;
    let Some(n) = net.driver.node(node) else {
        return Operation::new(op, OpState::Failed).error("The device is no longer on the network.");
    };
    let s = &n.stats;
    let mut text = if alive {
        "The device answered.".to_string()
    } else {
        "The device did not answer.".to_string()
    };
    if let Some(rssi) = s.rssi {
        text.push_str(&format!(" Signal {rssi} dBm."));
    }
    if let Some(r) = &s.lwr {
        if r.repeaters.is_empty() {
            text.push_str(" It is reached directly.");
        } else {
            let hops: Vec<String> = r.repeaters.iter().map(u16::to_string).collect();
            text.push_str(&format!(" It is reached through node(s) {}.", hops.join(", ")));
        }
    }
    if let Some(rtt) = s.rtt {
        text.push_str(&format!(" Round trip {rtt:.0} ms."));
    }
    text.push_str(&format!(
        " Sent {}, received {}, not delivered {}, no answer {}.",
        s.commands_tx, s.commands_rx, s.commands_dropped_tx, s.timeout_response
    ));
    let state = if alive { OpState::Done } else { OpState::Failed };
    let o = Operation::new(op, state).progress(100.0);
    if alive {
        o.evidence(clip(text))
    } else {
        o.error(clip(text))
    }
}

/// A network's check: its devices' states and the radio noise on its channels.
async fn diagnose_network(net: &Net, op: &str) -> Operation {
    if !net.driver.is_ready() {
        return Operation::new(op, OpState::Failed).error("The network's controller is not ready.");
    }
    let own = net.own_node();
    let (mut alive, mut asleep, mut dead, mut other) = (0u32, 0u32, 0u32, 0u32);
    for id in net.driver.node_ids().into_iter().filter(|id| *id != own) {
        match net.driver.with_node(id, |n| n.status) {
            Some(NodeStatus::Alive | NodeStatus::Awake) => alive += 1,
            Some(NodeStatus::Asleep) => asleep += 1,
            Some(NodeStatus::Dead) => dead += 1,
            _ => other += 1,
        }
    }
    let mut text = format!(
        "Answering: {alive}; asleep: {asleep}; not answering: {dead}; not heard from yet: {other} (of {}).",
        translate::devices((alive + asleep + dead + other) as usize)
    );
    if let Ok(noise) = net.driver.background_rssi().await {
        let channels: Vec<String> = noise
            .iter()
            .map(|r| r.map_or("—".to_string(), |v| format!("{v} dBm")))
            .collect();
        text.push_str(&format!(
            " Background noise per channel: {}.",
            channels.join(", ")
        ));
    }
    Operation::new(op, OpState::Done)
        .progress(100.0)
        .evidence(clip(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_network_stopped_on_request_neither_degrades_nor_fails_the_module() {
        use NetworkState::{Failed, Running, Starting, Stopped};
        assert_eq!(module_state(&[]), HealthState::Ok);
        assert_eq!(
            module_state(&[(Running, false), (Stopped, true)]),
            HealthState::Ok
        );
        assert_eq!(module_state(&[(Stopped, true)]), HealthState::Ok);
        // A network that should run and does not.
        assert_eq!(
            module_state(&[(Running, false), (Stopped, false)]),
            HealthState::Degraded
        );
        assert_eq!(
            module_state(&[(Starting, false), (Failed, false)]),
            HealthState::Starting
        );
        // A stopped network beside a failed one keeps the module degraded, as in zeesm.
        assert_eq!(
            module_state(&[(Stopped, true), (Failed, false)]),
            HealthState::Degraded
        );
        assert_eq!(
            module_state(&[(Failed, false), (Failed, false)]),
            HealthState::Failing
        );
    }
}
