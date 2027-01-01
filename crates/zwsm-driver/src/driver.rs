//! The driver: owns the connection to the controller, the network's nodes and their values,
//! the security state, and the tasks that interview nodes and process what they send.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot, watch};
use tracing::{debug, error, info, warn};
use zwsm_proto::cc::id;
use zwsm_proto::frame::{DataFrame, FrameType};
use zwsm_proto::func;
use zwsm_proto::serialapi::{
    self, ApplicationCommand, ApplicationUpdate, ControllerCapabilities, ControllerId, ControllerVersion,
    InitData, NodeIdType, ProtocolVersion, SerialApiCapabilities, SerialApiStarted,
};
use zwsm_proto::value::{Metadata, ValueId};

use crate::link;
use crate::node::{InterviewStage, Node, NodeCache, NodeStatus};
use crate::security::{NetworkKeys, SecurityState};
use crate::serial::{self, ApiError, Expect, Priority, SerialApi, Session, Unsolicited};
use crate::transport::{self, PortSpec};

/// Events kept for subscribers that read slowly; a subscriber that falls further behind is told
/// it lagged and reloads the state.
pub const EVENT_QUEUE: usize = 2048;
/// Tasks handling received frames at once (replies to nonces, supervision, wake-ups).
pub const RX_TASKS: usize = 64;
/// Node interviews running at once.
pub const INTERVIEWS_AT_ONCE: usize = 4;
/// Nodes at most: every classic and Long Range node ID.
pub const MAX_NODES: usize = 232 + 4000;
/// Values of one node at most. A device with several sockets and hundreds of parameters has a
/// few hundred; one that reports more is faulty or hostile.
pub const MAX_VALUES: usize = 2048;
/// Waiters for reports at once.
pub const MAX_WAITERS: usize = 512;

#[derive(Clone)]
pub struct DriverOptions {
    pub port: PortSpec,
    pub keys: NetworkKeys,
    /// Restart the module once at start (learns Long Range support from Serial API Started).
    pub soft_reset: bool,
    /// The RF region to set when the module reports another one.
    pub rf_region: Option<u8>,
    /// The normal and 0 dBm-measured power levels (dBm) to set.
    pub powerlevel: Option<(f32, f32)>,
    /// The maximum Long Range power level (dBm) to set.
    pub lr_max_power: Option<f32>,
    /// The home ID the cached nodes belong to; another network's nodes are dropped.
    pub cache_home_id: Option<u32>,
    /// The network's name in log lines (a `network` span around all of the driver's work).
    pub name: String,
}

impl DriverOptions {
    pub fn new(port: PortSpec) -> DriverOptions {
        DriverOptions {
            port,
            keys: NetworkKeys::default(),
            soft_reset: true,
            rf_region: None,
            powerlevel: None,
            lr_max_power: None,
            cache_home_id: None,
            name: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerState {
    Connecting,
    Initializing,
    Ready,
    Failed,
    /// Stopped by the application; the port is closed.
    Stopped,
}

/// What the driver learned about the controller.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerInfo {
    pub home_id: u32,
    pub own_node_id: u16,
    pub firmware_version: Option<String>,
    pub manufacturer_id: Option<u16>,
    pub product_type: Option<u16>,
    pub product_id: Option<u16>,
    pub library_version: Option<String>,
    pub library_type: Option<u8>,
    pub protocol_version: Option<String>,
    pub sdk_build: Option<u16>,
    pub chip: Option<String>,
    pub api_version: Option<u8>,
    pub is_primary: bool,
    pub is_suc: bool,
    pub is_sis: bool,
    pub sis_present: bool,
    pub was_real_primary: bool,
    pub suc_node_id: u16,
    pub supported_functions: Vec<u8>,
    pub setup_commands: Vec<u8>,
    pub max_payload: Option<u8>,
    pub max_payload_lr: Option<u8>,
    pub rf_region: Option<u8>,
    pub supported_regions: Vec<u8>,
    /// dBm, read in tenths: f64 so that 9.9 is reported as 9.9 and not 9.899999618530273.
    pub powerlevel: Option<f64>,
    pub measured_0dbm: Option<f64>,
    pub lr_max_power: Option<f64>,
    pub supports_long_range: bool,
    pub lr_channel: Option<u8>,
    pub lr_auto_channel: bool,
    pub watchdog: bool,
    pub node_id_16bit: bool,
}

impl ControllerInfo {
    pub fn supports(&self, function: u8) -> bool {
        self.supported_functions.contains(&function)
    }

    pub fn supports_setup(&self, sub: u8) -> bool {
        self.setup_commands.contains(&sub)
    }

    pub fn node_id_type(&self) -> NodeIdType {
        if self.node_id_16bit {
            NodeIdType::Bit16
        } else {
            NodeIdType::Bit8
        }
    }
}

/// What subscribers hear.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Event {
    #[serde(rename_all = "camelCase")]
    ControllerState {
        state: ControllerState,
        detail: Option<String>,
    },
    DriverReady,
    #[serde(rename_all = "camelCase")]
    NodeAdded {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    NodeRemoved {
        node_id: u16,
        reason: String,
    },
    #[serde(rename_all = "camelCase")]
    NodeStatus {
        node_id: u16,
        status: NodeStatus,
    },
    #[serde(rename_all = "camelCase")]
    NodeReady {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    InterviewStarted {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    InterviewStage {
        node_id: u16,
        stage: InterviewStage,
    },
    #[serde(rename_all = "camelCase")]
    InterviewCompleted {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    InterviewFailed {
        node_id: u16,
        error: String,
        is_final: bool,
    },
    #[serde(rename_all = "camelCase")]
    ValueUpdated {
        node_id: u16,
        value_id: ValueId,
        prev_value: Option<serde_json::Value>,
        new_value: serde_json::Value,
    },
    #[serde(rename_all = "camelCase")]
    ValueRemoved {
        node_id: u16,
        value_id: ValueId,
    },
    /// A value that is an event (a scene press, a button), not a state.
    #[serde(rename_all = "camelCase")]
    ValueNotification {
        node_id: u16,
        value_id: ValueId,
        value: serde_json::Value,
    },
    #[serde(rename_all = "camelCase")]
    MetadataUpdated {
        node_id: u16,
        value_id: ValueId,
        metadata: Metadata,
    },
    /// A command-class notification (Notification CC events, Entry Control, Power level tests).
    #[serde(rename_all = "camelCase")]
    Notification {
        node_id: u16,
        endpoint: u8,
        command_class: u16,
        args: serde_json::Value,
    },
    #[serde(rename_all = "camelCase")]
    WakeUp {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    NodeInfoReceived {
        node_id: u16,
    },
    /// The node's cached state changed; the application stores it.
    #[serde(rename_all = "camelCase")]
    NodeCacheChanged {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    Statistics {
        node_id: u16,
    },
    #[serde(rename_all = "camelCase")]
    Inclusion {
        state: crate::inclusion::InclusionEvent,
    },
    #[serde(rename_all = "camelCase")]
    RebuildRoutes {
        node_id: Option<u16>,
        state: String,
        progress: Option<serde_json::Value>,
    },
    #[serde(rename_all = "camelCase")]
    FirmwareUpdate {
        node_id: u16,
        progress: serde_json::Value,
    },
}

/// Whether a received command (its number and payload) is the one a waiter waits for.
pub(crate) type Matcher = Box<dyn Fn(u8, &[u8]) -> bool + Send>;

pub(crate) struct Waiter {
    pub node: u16,
    pub endpoint: Option<u8>,
    pub cc: u16,
    pub matcher: Matcher,
    pub tx: oneshot::Sender<(u8, Vec<u8>)>,
}

pub(crate) struct State {
    pub controller: ControllerInfo,
    pub controller_state: ControllerState,
    /// Why the controller is in its state (the error while it fails).
    pub controller_detail: Option<String>,
    pub nodes: BTreeMap<u16, Node>,
    pub security: SecurityState,
    pub waiters: Vec<Waiter>,
    /// Per-node transaction locks.
    pub node_locks: HashMap<u16, Arc<tokio::sync::Mutex<()>>>,
    /// Per-node wake-up signals for queued commands of sleeping nodes.
    pub wakeups: HashMap<u16, Arc<Notify>>,
    pub inclusion: crate::inclusion::InclusionState,
    /// Supervision session IDs per node.
    pub supervision_session: HashMap<u16, u8>,
    pub transport_rx: HashMap<u16, crate::transport_service::Reassembly>,
}

pub(crate) struct Inner {
    pub opts: DriverOptions,
    pub state: Mutex<State>,
    pub api: Mutex<Option<SerialApi>>,
    pub events: broadcast::Sender<Event>,
    pub rx_tasks: Arc<Semaphore>,
    pub interviews: Arc<Semaphore>,
    pub stopping: AtomicBool,
    /// Set once to stop: every wait of the connection loop ends on it.
    pub stop: watch::Sender<bool>,
    /// Set when the controller does not start on this connection: it is closed and opened again.
    pub give_up: watch::Sender<bool>,
    /// Set when the connection loop has ended and the port is closed.
    pub finished: watch::Sender<bool>,
    pub ready: Notify,
    pub started_ms: AtomicU64,
    /// Every task of this driver runs in it, so log lines name the network.
    pub span: tracing::Span,
    /// The last inclusion event, for a client that connects in the middle of an inclusion
    /// (a pending grant or PIN question must still be answerable).
    pub last_inclusion: Mutex<Option<crate::inclusion::InclusionEvent>>,
}

/// A handle to the driver; cheap to clone.
#[derive(Clone)]
pub struct Driver {
    pub(crate) inner: Arc<Inner>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverError {
    NotReady,
    Api(ApiError),
    UnknownNode(u16),
    Unsupported(String),
    InvalidArgument(String),
    Timeout(String),
    Failed(String),
    Busy(String),
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DriverError::NotReady => f.write_str("the controller is not ready"),
            DriverError::Api(e) => e.fmt(f),
            DriverError::UnknownNode(n) => write!(f, "node {n} is not in the network"),
            DriverError::Unsupported(s)
            | DriverError::InvalidArgument(s)
            | DriverError::Timeout(s)
            | DriverError::Failed(s)
            | DriverError::Busy(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for DriverError {}

impl From<ApiError> for DriverError {
    fn from(e: ApiError) -> Self {
        DriverError::Api(e)
    }
}

impl From<serialapi::ParseError> for DriverError {
    fn from(e: serialapi::ParseError) -> Self {
        DriverError::Failed(e.to_string())
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Driver {
    /// Creates the driver with the nodes the application stored, and starts connecting.
    pub fn start(opts: DriverOptions, cached: Vec<NodeCache>) -> Result<Driver, DriverError> {
        let security = SecurityState::new(opts.keys.clone())
            .map_err(|e| DriverError::Failed(format!("no random numbers: {e}")))?;
        let mut nodes = BTreeMap::new();
        for c in cached.into_iter().take(MAX_NODES) {
            nodes.insert(c.id, Node::from_cache(c));
        }
        let (events, _) = broadcast::channel(EVENT_QUEUE);
        let span = if opts.name.is_empty() {
            tracing::Span::none()
        } else {
            tracing::info_span!("network", id = %opts.name)
        };
        let inner = Arc::new(Inner {
            opts,
            state: Mutex::new(State {
                controller: ControllerInfo::default(),
                controller_state: ControllerState::Connecting,
                controller_detail: None,
                nodes,
                security,
                waiters: Vec::new(),
                node_locks: HashMap::new(),
                wakeups: HashMap::new(),
                inclusion: crate::inclusion::InclusionState::default(),
                supervision_session: HashMap::new(),
                transport_rx: HashMap::new(),
            }),
            api: Mutex::new(None),
            events,
            rx_tasks: Arc::new(Semaphore::new(RX_TASKS)),
            interviews: Arc::new(Semaphore::new(INTERVIEWS_AT_ONCE)),
            stopping: AtomicBool::new(false),
            stop: watch::Sender::new(false),
            give_up: watch::Sender::new(false),
            finished: watch::Sender::new(false),
            ready: Notify::new(),
            started_ms: AtomicU64::new(now_ms()),
            span,
            last_inclusion: Mutex::new(None),
        });
        let driver = Driver { inner };
        driver.spawn(driver.clone().run());
        Ok(driver)
    }

    /// Runs a task of this driver in its network's log span.
    pub(crate) fn spawn<F>(&self, task: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        tokio::spawn(tracing::Instrument::instrument(task, self.inner.span.clone()))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    pub(crate) fn emit(&self, e: Event) {
        if let Event::Inclusion { state } = &e {
            *self
                .inner
                .last_inclusion
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(state.clone());
        }
        let _ = self.inner.events.send(e);
    }

    /// The last inclusion event (none since the start): what an inclusion page shows.
    pub fn last_inclusion(&self) -> Option<crate::inclusion::InclusionEvent> {
        self.inner
            .last_inclusion
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock is impossible (no unwrap or panic in the driver), but
        // a poisoned lock must not take the whole driver down: take the state as it is.
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn api(&self) -> Result<SerialApi, DriverError> {
        self.inner
            .api
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(DriverError::NotReady)
    }

    pub fn controller(&self) -> ControllerInfo {
        self.lock().controller.clone()
    }

    pub fn controller_state(&self) -> ControllerState {
        self.lock().controller_state
    }

    /// Why the controller is in its state: the last error while it fails, else nothing.
    pub fn controller_detail(&self) -> Option<String> {
        self.lock().controller_detail.clone()
    }

    pub fn is_ready(&self) -> bool {
        self.controller_state() == ControllerState::Ready
    }

    /// Waits until the controller is ready, at most `timeout`.
    pub async fn wait_ready(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.is_ready() {
                return true;
            }
            let notified = self.inner.ready.notified();
            if self.is_ready() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.is_ready();
            }
        }
    }

    pub fn node_ids(&self) -> Vec<u16> {
        self.lock().nodes.keys().copied().collect()
    }

    /// A copy of a node.
    pub fn node(&self, id: u16) -> Option<Node> {
        self.lock().nodes.get(&id).cloned()
    }

    pub fn with_node<R>(&self, id: u16, f: impl FnOnce(&Node) -> R) -> Option<R> {
        self.lock().nodes.get(&id).map(f)
    }

    pub fn node_cache(&self, id: u16) -> Option<NodeCache> {
        self.lock().nodes.get(&id).map(Node::to_cache)
    }

    /// Stops the driver: the connection loop ends and closes the port.
    pub fn stop(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.stop.send_replace(true);
        *self.inner.api.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Stops the driver and waits, at most `timeout`, until its port is closed (so that the
    /// same port can be opened again). Returns whether it closed in time.
    pub async fn shutdown(&self, timeout: Duration) -> bool {
        self.stop();
        let mut finished = self.inner.finished.subscribe();
        tokio::time::timeout(timeout, finished.wait_for(|f| *f))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// Sets the controller's state; an unchanged state (a retry that failed again) is not
    /// reported again.
    pub(crate) fn set_controller_state(&self, state: ControllerState, detail: Option<String>) {
        let changed = {
            let mut st = self.lock();
            let changed = st.controller_state != state || st.controller_detail != detail;
            st.controller_state = state;
            st.controller_detail.clone_from(&detail);
            changed
        };
        if state == ControllerState::Ready {
            self.inner.ready.notify_waiters();
        }
        if changed {
            self.emit(Event::ControllerState { state, detail });
        }
    }

    /// Connects, initializes, processes what the controller sends, and reconnects when the
    /// connection drops, until stopped.
    async fn run(self) {
        self.connect_loop().await;
        self.lock().waiters.clear();
        self.set_controller_state(ControllerState::Stopped, None);
        self.inner.finished.send_replace(true);
    }

    async fn connect_loop(&self) {
        let mut stop = self.inner.stop.subscribe();
        let mut give_up = self.inner.give_up.subscribe();
        let mut delay = Duration::from_secs(1);
        while !self.inner.stopping.load(Ordering::SeqCst) {
            // While the port cannot be opened the network stays failed, with the reason, until
            // an attempt gets through.
            if self.controller_state() != ControllerState::Failed {
                self.set_controller_state(ControllerState::Connecting, Some(self.inner.opts.port.describe()));
            }
            let opened = tokio::select! {
                r = transport::open(&self.inner.opts.port) => r,
                _ = stop.wait_for(|s| *s) => return,
            };
            let port = match opened {
                Ok(p) => p,
                Err(e) => {
                    warn!(error = %e, "cannot open the controller's port; retrying in {:?}", delay);
                    self.set_controller_state(ControllerState::Failed, Some(e.to_string()));
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = stop.wait_for(|s| *s) => return,
                    }
                    delay = (delay * 2).min(Duration::from_secs(30));
                    continue;
                }
            };
            let (link_tx, link_rx) = mpsc::channel::<DataFrame>(link::INBOUND_QUEUE);
            let (link_handle, mut link_task) = link::spawn(port, link_tx);
            let (u_tx, mut u_rx) = mpsc::channel::<Unsolicited>(link::INBOUND_QUEUE);
            let (api, mut api_task) = serial::spawn(link_handle, link_rx, u_tx);
            self.inner.give_up.send_replace(false);
            *self.inner.api.lock().unwrap_or_else(|p| p.into_inner()) = Some(api);

            // Frames arrive during initialization too (Serial API Started after the reset).
            let rx_driver = self.clone();
            let rx_loop = self.spawn(async move {
                while let Some(Unsolicited::Frame(f)) = u_rx.recv().await {
                    rx_driver.on_unsolicited(f);
                }
            });

            self.set_controller_state(ControllerState::Initializing, None);
            let stopped = tokio::select! {
                r = self.init_controller() => {
                    match r {
                        Ok(()) => {
                            delay = Duration::from_secs(1);
                            self.set_controller_state(ControllerState::Ready, None);
                            self.emit(Event::DriverReady);
                            self.after_ready();
                        }
                        Err(e) => self.initialization_failed(&e),
                    }
                    false
                }
                _ = stop.wait_for(|s| *s) => true,
            };
            // Runs until the connection ends, the controller does not start or does not answer
            // any more, or the driver is stopped.
            let mut link_ended = false;
            if !stopped {
                tokio::select! {
                    exit = &mut link_task => {
                        link_ended = true;
                        info!(?exit, "the connection to the controller ended");
                    }
                    _ = &mut api_task => {
                        warn!("the controller answers nothing; opening the connection again");
                    }
                    _ = give_up.wait_for(|g| *g) => {}
                    _ = stop.wait_for(|s| *s) => {}
                }
            }
            *self.inner.api.lock().unwrap_or_else(|p| p.into_inner()) = None;
            if !link_ended {
                // Aborting the link task drops the port, which closes it.
                link_task.abort();
                let _ = link_task.await;
            }
            api_task.abort();
            rx_loop.abort();
            self.lock().waiters.clear();
            if self.inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            // A controller that did not start keeps its reason.
            if self.controller_state() != ControllerState::Failed {
                self.set_controller_state(
                    ControllerState::Failed,
                    Some("the connection to the controller ended".into()),
                );
            }
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }

    /// The controller did not start: the reason is told, and the connection is opened again after
    /// the usual pause (a stick still starting, a lost answer).
    fn initialization_failed(&self, e: &DriverError) {
        error!(error = %e, "the controller did not initialize");
        self.set_controller_state(ControllerState::Failed, Some(e.to_string()));
        self.inner.give_up.send_replace(true);
    }

    /// A request with a response.
    pub(crate) async fn call(&self, frame: DataFrame) -> Result<Vec<u8>, DriverError> {
        Ok(self.api()?.call(frame).await?)
    }

    pub(crate) async fn setup_call(&self, sub: u8, payload: &[u8]) -> Result<Vec<u8>, DriverError> {
        let r = self.call(serialapi::serial_api_setup(sub, payload)).await?;
        // The response repeats the sub-command (0 when it is not supported).
        match r.first() {
            Some(s) if *s == sub => Ok(r[1..].to_vec()),
            _ => Err(DriverError::Unsupported(format!(
                "Serial API Setup 0x{sub:02x} is not supported"
            ))),
        }
    }

    /// Learns everything about the controller and prepares it, in the order the module expects.
    async fn init_controller(&self) -> Result<(), DriverError> {
        let caps = SerialApiCapabilities::parse(&self.call(serialapi::empty(func::GET_CAPABILITIES)).await?)?;
        {
            let mut s = self.lock();
            let c = &mut s.controller;
            c.firmware_version = Some(format!("{}.{}", caps.app_version, caps.app_revision));
            c.manufacturer_id = Some(caps.manufacturer_id);
            c.product_type = Some(caps.product_type);
            c.product_id = Some(caps.product_id);
            c.supported_functions = caps.supported_functions();
        }
        let init = InitData::parse(&self.call(serialapi::empty(func::GET_INIT_DATA)).await?)?;
        let version = ControllerVersion::parse(&self.call(serialapi::empty(func::GET_VERSION)).await?)?;
        let protocol = if self.controller().supports(func::GET_PROTOCOL_VERSION) {
            Some(ProtocolVersion::parse(
                &self.call(serialapi::empty(func::GET_PROTOCOL_VERSION)).await?,
            )?)
        } else {
            None
        };
        let ccaps = ControllerCapabilities(
            *self
                .call(serialapi::empty(func::GET_CONTROLLER_CAPABILITIES))
                .await?
                .first()
                .unwrap_or(&0),
        );
        {
            let mut s = self.lock();
            let c = &mut s.controller;
            c.api_version = Some(init.api_version);
            c.chip = match (init.chip_type, init.chip_version) {
                (Some(t), Some(v)) => Some(serialapi::chip_name(t, v)),
                _ => None,
            };
            c.is_sis = init.is_sis();
            c.library_version = Some(version.library_version.clone());
            c.library_type = Some(version.library_type);
            c.protocol_version = protocol.as_ref().map(ProtocolVersion::version);
            c.sdk_build = protocol.as_ref().and_then(|p| p.build);
            c.is_primary = !ccaps.is_secondary();
            c.is_suc = ccaps.is_suc();
            c.sis_present = ccaps.sis_present();
            c.was_real_primary = ccaps.was_real_primary();
        }
        info!(
            library = %version.library_version,
            kind = serialapi::library_type_name(version.library_type),
            protocol = ?protocol.as_ref().map(ProtocolVersion::version),
            "controller"
        );

        if self.controller().supports(func::SERIAL_API_SETUP) {
            let r = self.setup_call(func::setup::GET_SUPPORTED_COMMANDS, &[]).await?;
            // The first byte is a bitmask of the original sub-commands; an extended bitmask
            // (bit n = sub-command n + 1) may follow.
            let mut subs: Vec<u8> = Vec::new();
            if let Some(b) = r.first() {
                for bit in 0..8u8 {
                    if b & (1 << bit) != 0 {
                        subs.push(1 << bit);
                    }
                }
            }
            if r.len() > 1 {
                subs.extend(
                    serialapi::parse_node_mask(&r[1..], 1)
                        .into_iter()
                        .map(|v| v as u8),
                );
            }
            subs.sort_unstable();
            subs.dedup();
            self.lock().controller.setup_commands = subs;
            self.read_rf_settings().await;
        }

        // The controller's own node information: what it supports for the nodes that ask.
        let nif = serialapi::set_application_node_information(
            true,
            0x02, // Static Controller
            0x07, // Gateway
            &[
                id::ZWAVE_PLUS_INFO,
                id::SECURITY,
                id::SECURITY_2,
                id::TRANSPORT_SERVICE,
                id::SUPERVISION,
                id::CRC16,
                id::MULTI_COMMAND,
                id::INCLUSION_CONTROLLER,
            ],
        );
        self.api()?
            .request(nif, Expect::Ack, Priority::Controller, Session::None)
            .await?;

        if self.inner.opts.soft_reset && self.controller().supports(func::SOFT_RESET) {
            self.soft_reset().await?;
        }

        // Long Range needs 16-bit node IDs.
        if self.controller().supports_setup(func::setup::SET_NODE_ID_TYPE) {
            let r = self.setup_call(func::setup::SET_NODE_ID_TYPE, &[2]).await;
            let ok = matches!(r.as_deref(), Ok([1, ..]));
            self.lock().controller.node_id_16bit = ok;
            if !ok {
                debug!("the module keeps 8-bit node IDs");
            }
        }
        let t = self.controller().node_id_type();

        let ids = ControllerId::parse(&self.call(serialapi::empty(func::MEMORY_GET_ID)).await?, t)?;
        {
            let mut s = self.lock();
            s.controller.home_id = ids.home_id;
            s.controller.own_node_id = ids.node_id;
        }
        info!(
            home_id = format!("0x{:08x}", ids.home_id),
            node_id = ids.node_id,
            "network"
        );
        if let Some(cached) = self.inner.opts.cache_home_id
            && cached != ids.home_id
        {
            let n = {
                let mut s = self.lock();
                let n = s.nodes.len();
                s.nodes.clear();
                n
            };
            if n > 0 {
                warn!(
                    cached = format!("0x{cached:08x}"),
                    "the controller runs another network; {n} cached nodes dropped"
                );
            }
        }

        // Long Range nodes come in segments of 1024 IDs.
        let mut node_ids = init.node_ids.clone();
        if self.controller().supports(func::GET_LR_NODES) {
            for segment in 0..4u8 {
                let (more, ids) =
                    serialapi::parse_lr_nodes(&self.call(serialapi::get_lr_nodes(segment)).await?)?;
                node_ids.extend(ids);
                if !more {
                    break;
                }
            }
            if self
                .controller()
                .supports_setup(func::setup::GET_LR_MAX_PAYLOAD_SIZE)
                && let Ok(r) = self.setup_call(func::setup::GET_LR_MAX_PAYLOAD_SIZE, &[]).await
            {
                self.lock().controller.max_payload_lr = r.first().copied();
            }
        }

        if self
            .controller()
            .supports_setup(func::setup::SET_TX_STATUS_REPORT)
        {
            let _ = self.setup_call(func::setup::SET_TX_STATUS_REPORT, &[0xFF]).await;
        }

        // The SUC/SIS: if nobody has the role, this controller takes it so that nodes can
        // ask it for routes and other controllers can include through it.
        let suc = self.call(serialapi::empty(func::GET_SUC_NODE_ID)).await?;
        let suc_id = match t {
            NodeIdType::Bit8 => u16::from(*suc.first().unwrap_or(&0)),
            NodeIdType::Bit16 => match suc.as_slice() {
                [a, b, ..] => u16::from_be_bytes([*a, *b]),
                [a] => u16::from(*a),
                [] => 0,
            },
        };
        self.lock().controller.suc_node_id = suc_id;
        if suc_id == 0 && self.controller().is_primary {
            let r = self
                .api()?
                .request(
                    serialapi::set_suc_node_id(t, ids.node_id, true, true),
                    Expect::ResponseThenCallback {
                        timeout: serial::LONG_CALLBACK_TIMEOUT,
                        until: None,
                    },
                    Priority::Controller,
                    Session::Last,
                )
                .await;
            match r {
                Ok(_) => {
                    let mut s = self.lock();
                    s.controller.suc_node_id = ids.node_id;
                    s.controller.is_suc = true;
                    s.controller.is_sis = true;
                    info!("this controller is now the network's SIS");
                }
                Err(e) => warn!(error = %e, "could not become the SIS"),
            }
        }

        // The node list: forget nodes the controller no longer has, add new ones.
        let own = ids.node_id;
        let mut removed = Vec::new();
        let mut added = Vec::new();
        {
            let mut s = self.lock();
            let known: Vec<u16> = s.nodes.keys().copied().collect();
            for n in known {
                if !node_ids.contains(&n) {
                    s.nodes.remove(&n);
                    removed.push(n);
                }
            }
            for n in &node_ids {
                if !s.nodes.contains_key(n) && s.nodes.len() < MAX_NODES {
                    s.nodes.insert(*n, Node::new(*n));
                    added.push(*n);
                }
            }
        }
        // The controller is node `own`: its protocol information and identity, and ready.
        let own_info = self
            .call(serialapi::node_request(func::GET_NODE_PROTOCOL_INFO, t, own))
            .await
            .ok()
            .and_then(|r| serialapi::NodeProtocolInfo::parse(&r, false).ok());
        {
            let mut s = self.lock();
            let (m, pt, pi, fw) = (
                caps.manufacturer_id,
                caps.product_type,
                caps.product_id,
                format!("{}.{}", caps.app_version, caps.app_revision),
            );
            if let Some(me) = s.nodes.get_mut(&own) {
                me.status = NodeStatus::Alive;
                me.ready = true;
                me.cache.protocol = own_info;
                me.cache.manufacturer_id = Some(m);
                me.cache.product_type = Some(pt);
                me.cache.product_id = Some(pi);
                me.cache.firmware_versions = vec![fw];
                me.cache.interview_stage = InterviewStage::Complete;
                let root = me.endpoint_mut(0);
                root.generic = 0x02;
                root.specific = 0x07;
            }
        }
        // A stored node whose protocol information is not the controller's any more is another
        // device under the same node ID (a restored, replaced or reset controller): its stored
        // interview goes, and it is interviewed as a new node. The check reads the controller
        // only; nothing is sent to the nodes.
        let stored: Vec<(u16, serialapi::NodeProtocolInfo)> = self
            .lock()
            .nodes
            .iter()
            .filter(|(id, _)| **id != own && !added.contains(id))
            .filter_map(|(id, n)| n.cache.protocol.clone().map(|p| (*id, p)))
            .collect();
        let mut replaced = Vec::new();
        for (id, old) in stored {
            let Ok(r) = self
                .call(serialapi::node_request(func::GET_NODE_PROTOCOL_INFO, t, id))
                .await
            else {
                continue;
            };
            let Ok(now) = serialapi::NodeProtocolInfo::parse(&r, serialapi::is_long_range(id)) else {
                continue;
            };
            let key =
                |p: &serialapi::NodeProtocolInfo| (p.basic, p.generic, p.specific, p.listening, p.flirs);
            if now.basic == 0 || key(&now) == key(&old) {
                continue;
            }
            info!(
                node = id,
                "the controller has another device under this node ID; it is interviewed again"
            );
            let mut fresh = Node::new(id);
            let root = fresh.endpoint_mut(0);
            root.generic = now.generic;
            root.specific = now.specific;
            fresh.cache.protocol = Some(now);
            fresh.cache.interview_stage = InterviewStage::ProtocolInfo;
            self.lock().nodes.insert(id, fresh);
            replaced.push(id);
        }
        // A node new to zwsm: its protocol information from the controller before it is
        // reported, so that its device class and whether it sleeps are known from the first
        // report on (an application names a new device after its class; a sleeping node is
        // interviewed only when it wakes up). Nothing is sent to the node.
        for &id in added.iter().filter(|id| **id != own) {
            let Ok(r) = self
                .call(serialapi::node_request(func::GET_NODE_PROTOCOL_INFO, t, id))
                .await
            else {
                continue;
            };
            let Ok(info) = serialapi::NodeProtocolInfo::parse(&r, serialapi::is_long_range(id)) else {
                continue;
            };
            if info.basic == 0 {
                continue;
            }
            if let Some(n) = self.lock().nodes.get_mut(&id) {
                let root = n.endpoint_mut(0);
                root.generic = info.generic;
                root.specific = info.specific;
                n.cache.protocol = Some(info);
                n.cache.interview_stage = InterviewStage::ProtocolInfo;
            }
        }
        for n in removed {
            self.emit(Event::NodeRemoved {
                node_id: n,
                reason: "not in the controller's node list".into(),
            });
        }
        for n in replaced {
            self.emit(Event::NodeRemoved {
                node_id: n,
                reason: "another device has this node ID".into(),
            });
            self.emit(Event::NodeAdded { node_id: n });
            self.emit(Event::NodeCacheChanged { node_id: n });
        }
        for n in added {
            self.emit(Event::NodeAdded { node_id: n });
            self.emit(Event::NodeCacheChanged { node_id: n });
        }
        Ok(())
    }

    async fn read_rf_settings(&self) {
        let c = self.controller();
        if c.supports_setup(func::setup::GET_MAX_PAYLOAD_SIZE)
            && let Ok(r) = self.setup_call(func::setup::GET_MAX_PAYLOAD_SIZE, &[]).await
        {
            self.lock().controller.max_payload = r.first().copied();
        }
        if c.supports_setup(func::setup::GET_SUPPORTED_REGIONS)
            && let Ok(r) = self.setup_call(func::setup::GET_SUPPORTED_REGIONS, &[]).await
        {
            // Count, then the regions.
            let n = *r.first().unwrap_or(&0) as usize;
            self.lock().controller.supported_regions = r.iter().skip(1).take(n).copied().collect();
        }
        if c.supports_setup(func::setup::GET_RF_REGION)
            && let Ok(r) = self.setup_call(func::setup::GET_RF_REGION, &[]).await
        {
            let region = r.first().copied();
            self.lock().controller.rf_region = region;
            if let (Some(want), Some(have)) = (self.inner.opts.rf_region, region)
                && want != have
                && c.supports_setup(func::setup::SET_RF_REGION)
            {
                info!(
                    from = serialapi::rf_region_name(have),
                    to = serialapi::rf_region_name(want),
                    "setting the RF region"
                );
                if let Ok([1, ..]) = self
                    .setup_call(func::setup::SET_RF_REGION, &[want])
                    .await
                    .as_deref()
                {
                    self.lock().controller.rf_region = Some(want);
                }
            }
        }
        if c.supports_setup(func::setup::GET_POWERLEVEL_16BIT) {
            if let Ok(r) = self.setup_call(func::setup::GET_POWERLEVEL_16BIT, &[]).await
                && r.len() >= 4
            {
                let p = f64::from(i16::from_be_bytes([r[0], r[1]])) / 10.0;
                let m = f64::from(i16::from_be_bytes([r[2], r[3]])) / 10.0;
                let mut s = self.lock();
                s.controller.powerlevel = Some(p);
                s.controller.measured_0dbm = Some(m);
            }
        } else if c.supports_setup(func::setup::GET_POWERLEVEL)
            && let Ok(r) = self.setup_call(func::setup::GET_POWERLEVEL, &[]).await
            && r.len() >= 2
        {
            let mut s = self.lock();
            s.controller.powerlevel = Some(f64::from(r[0] as i8) / 10.0);
            s.controller.measured_0dbm = Some(f64::from(r[1] as i8) / 10.0);
        }
        if c.supports_setup(func::setup::GET_LR_MAX_TX_POWER)
            && let Ok(r) = self.setup_call(func::setup::GET_LR_MAX_TX_POWER, &[]).await
            && r.len() >= 2
        {
            self.lock().controller.lr_max_power = Some(f64::from(i16::from_be_bytes([r[0], r[1]])) / 10.0);
        }
        if c.supports(func::GET_LR_CHANNEL)
            && let Ok(r) = self.call(serialapi::empty(func::GET_LR_CHANNEL)).await
        {
            let mut s = self.lock();
            s.controller.lr_channel = r.first().copied();
            s.controller.lr_auto_channel = r.get(1).is_some_and(|b| b & 0x10 != 0);
        }
    }

    /// Restarts the module and waits for Serial API Started (at most 5 s, then it is asked).
    pub async fn soft_reset(&self) -> Result<(), DriverError> {
        let (tx, rx) = oneshot::channel();
        self.lock().inclusion.serial_api_started = Some(tx);
        self.api()?
            .request(
                serialapi::empty(func::SOFT_RESET),
                Expect::AckOptional,
                Priority::Controller,
                Session::None,
            )
            .await?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(started)) => {
                info!(
                    reason = started.reason(),
                    long_range = started.supports_long_range,
                    "the module restarted"
                );
                let mut s = self.lock();
                s.controller.supports_long_range = started.supports_long_range;
                s.controller.watchdog = started.watchdog_enabled;
            }
            _ => {
                self.lock().inclusion.serial_api_started = None;
                // Older modules do not announce the restart; ask whether it answers.
                tokio::time::sleep(Duration::from_millis(1500)).await;
                self.call(serialapi::empty(func::GET_VERSION)).await?;
            }
        }
        // A reset brings 8-bit node IDs back.
        self.lock().controller.node_id_16bit = false;
        Ok(())
    }

    /// Runs after every successful initialization: interviews and node status checks.
    fn after_ready(&self) {
        let ids = self.node_ids();
        let own = self.controller().own_node_id;
        for n in ids {
            if n == own {
                continue;
            }
            let d = self.clone();
            self.spawn(async move { d.node_startup(n).await });
        }
    }

    /// Unsolicited frames from the module. Never waits for the module: anything that sends runs
    /// in its own task, bounded by `RX_TASKS`.
    fn on_unsolicited(&self, f: DataFrame) {
        if f.frame_type != FrameType::Request {
            debug!(function = func::name(f.function), "unexpected response frame");
            return;
        }
        let t = self.controller().node_id_type();
        match f.function {
            func::APPLICATION_COMMAND_HANDLER => match ApplicationCommand::parse(&f.payload, t) {
                Ok(cmd) => self.on_application_command(cmd),
                Err(e) => warn!(error = %e, "malformed ApplicationCommandHandler"),
            },
            func::BRIDGE_APPLICATION_COMMAND_HANDLER => match ApplicationCommand::parse_bridge(&f.payload, t)
            {
                Ok(cmd) => self.on_application_command(cmd),
                Err(e) => warn!(error = %e, "malformed BridgeApplicationCommandHandler"),
            },
            func::APPLICATION_UPDATE => match ApplicationUpdate::parse(&f.payload, t) {
                Ok(u) => self.on_application_update(u),
                Err(e) => warn!(error = %e, "malformed ApplicationUpdate"),
            },
            func::SERIAL_API_STARTED => match SerialApiStarted::parse(&f.payload) {
                Ok(started) => {
                    let waiting = self.lock().inclusion.serial_api_started.take();
                    match waiting {
                        Some(tx) => {
                            let _ = tx.send(started);
                        }
                        None => {
                            // An unexpected restart: the module lost its 16-bit setting and any
                            // inclusion; reinitialize as after a reconnection.
                            warn!(reason = started.reason(), "the module restarted unexpectedly");
                            let d = self.clone();
                            self.spawn(async move { d.recover_after_restart().await });
                        }
                    }
                }
                Err(e) => warn!(error = %e, "malformed SerialApiStarted"),
            },
            func::ADD_NODE_TO_NETWORK
            | func::REMOVE_NODE_FROM_NETWORK
            | func::REPLACE_FAILED_NODE
            | func::SET_LEARN_MODE => {
                crate::inclusion::on_callback(self, f);
            }
            other => {
                debug!(function = func::name(other), payload = %link::hex(&f.payload), "unhandled frame")
            }
        }
    }

    async fn recover_after_restart(&self) {
        self.set_controller_state(ControllerState::Initializing, Some("the module restarted".into()));
        match self.init_controller().await {
            Ok(()) => self.set_controller_state(ControllerState::Ready, None),
            Err(e) => self.initialization_failed(&e),
        }
    }

    fn on_application_update(&self, u: ApplicationUpdate) {
        match u {
            ApplicationUpdate::NodeInfoReceived(info) => {
                let node_id = info.node_id;
                let known = {
                    let mut s = self.lock();
                    match s.nodes.get_mut(&node_id) {
                        Some(n) => {
                            crate::interview::apply_nif(n, &info);
                            n.stats.last_seen = Some(now_ms());
                            true
                        }
                        None => false,
                    }
                };
                if crate::inclusion::on_node_info(self, &info) {
                    return;
                }
                if known {
                    self.node_heard(node_id);
                    self.emit(Event::NodeInfoReceived { node_id });
                    let waiting = self.lock().inclusion.nif_waiters.remove(&node_id);
                    if let Some(tx) = waiting {
                        let _ = tx.send(info);
                    } else {
                        // An unsolicited NIF from a sleeping node means it is awake.
                        let d = self.clone();
                        self.spawn(async move { d.on_wake_up(node_id).await });
                    }
                }
            }
            ApplicationUpdate::NodeInfoRequestFailed => {
                let mut s = self.lock();
                let ids: Vec<u16> = s.inclusion.nif_waiters.keys().copied().collect();
                // The module does not say which node; fail the oldest request (only one runs).
                if let Some(id) = ids.first() {
                    s.inclusion.nif_waiters.remove(id);
                }
            }
            ApplicationUpdate::NodeAdded(info) => {
                // Added by another controller while we are SIS.
                let id = info.node_id;
                let added = {
                    let mut s = self.lock();
                    if s.nodes.contains_key(&id) || s.nodes.len() >= MAX_NODES {
                        false
                    } else {
                        let mut n = Node::new(id);
                        crate::interview::apply_nif(&mut n, &info);
                        s.nodes.insert(id, n);
                        true
                    }
                };
                if added {
                    self.emit(Event::NodeAdded { node_id: id });
                    let d = self.clone();
                    self.spawn(async move { d.node_startup(id).await });
                }
            }
            ApplicationUpdate::NodeRemoved(id) => {
                self.forget_node(id, "removed by another controller");
            }
            ApplicationUpdate::SucIdChanged(id) => {
                self.lock().controller.suc_node_id = id;
            }
            ApplicationUpdate::SmartStartPrime { .. }
            | ApplicationUpdate::SmartStartIncludedNodeInfo { .. } => {
                crate::inclusion::on_smart_start(self, u);
            }
            other => debug!(update = ?other, "application update"),
        }
    }

    pub(crate) fn forget_node(&self, id: u16, reason: &str) {
        let existed = {
            let mut s = self.lock();
            s.security.forget_node(id);
            s.node_locks.remove(&id);
            s.wakeups.remove(&id);
            s.waiters.retain(|w| w.node != id);
            s.nodes.remove(&id).is_some()
        };
        if existed {
            self.emit(Event::NodeRemoved {
                node_id: id,
                reason: reason.to_string(),
            });
        }
    }

    /// Records that the node was heard; a dead or asleep node becomes alive or awake.
    pub(crate) fn node_heard(&self, id: u16) {
        let change = {
            let mut s = self.lock();
            let Some(n) = s.nodes.get_mut(&id) else { return };
            n.stats.last_seen = Some(now_ms());
            n.cache.last_seen_ms = n.stats.last_seen;
            let new = if n.can_sleep() {
                if n.status == NodeStatus::Awake {
                    None
                } else {
                    Some(NodeStatus::Awake)
                }
            } else if n.status == NodeStatus::Alive {
                None
            } else {
                Some(NodeStatus::Alive)
            };
            if let Some(st) = new {
                // A sleeping node heard without a wake-up notification is not necessarily
                // awake for long: only a wake-up notification marks it awake. Mark it awake
                // only if its status was unknown.
                if n.can_sleep() && n.status == NodeStatus::Asleep {
                    None
                } else {
                    n.status = st;
                    Some(st)
                }
            } else {
                None
            }
        };
        if let Some(status) = change {
            self.emit(Event::NodeStatus { node_id: id, status });
        }
    }

    pub(crate) fn set_status(&self, id: u16, status: NodeStatus) {
        let changed = {
            let mut s = self.lock();
            match s.nodes.get_mut(&id) {
                Some(n) if n.status != status => {
                    n.status = status;
                    if status == NodeStatus::Awake {
                        n.awake_since_ms = Some(now_ms());
                    } else if status == NodeStatus::Asleep {
                        n.awake_since_ms = None;
                    }
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.emit(Event::NodeStatus { node_id: id, status });
            if status == NodeStatus::Awake {
                let n = self.lock().wakeups.get(&id).cloned();
                if let Some(n) = n {
                    n.notify_waiters();
                }
            }
        }
    }

    /// Stores a value and tells subscribers; `None` metadata keeps what is there.
    pub(crate) fn update_value(
        &self,
        node: u16,
        vid: ValueId,
        value: serde_json::Value,
        meta: Option<Metadata>,
    ) {
        let mut events = Vec::with_capacity(2);
        {
            let mut s = self.lock();
            let Some(n) = s.nodes.get_mut(&node) else { return };
            let Some(slot) = n.slot(&vid) else { return };
            if let Some(m) = meta
                && slot.metadata.as_ref() != Some(&m)
            {
                slot.metadata = Some(m.clone());
                events.push(Event::MetadataUpdated {
                    node_id: node,
                    value_id: vid.clone(),
                    metadata: m,
                });
            }
            let prev = slot.value.replace(value.clone());
            slot.updated_ms = now_ms();
            events.push(Event::ValueUpdated {
                node_id: node,
                value_id: vid,
                prev_value: prev,
                new_value: value,
            });
        }
        for e in events {
            self.emit(e);
        }
    }

    /// Keeps something a command class needs later among the node's values, without metadata
    /// (never shown, no event).
    pub(crate) fn store_internal(&self, node: u16, vid: ValueId, value: serde_json::Value) {
        if let Some(slot) = self.lock().nodes.get_mut(&node).and_then(|n| n.slot(&vid)) {
            slot.value = Some(value);
            slot.metadata = None;
            slot.updated_ms = now_ms();
        }
    }

    /// Defines a value's metadata without a value.
    pub(crate) fn define_value(&self, node: u16, vid: ValueId, meta: Metadata) {
        let changed = {
            let mut s = self.lock();
            let Some(n) = s.nodes.get_mut(&node) else { return };
            let Some(slot) = n.slot(&vid) else { return };
            if slot.metadata.as_ref() == Some(&meta) {
                false
            } else {
                slot.metadata = Some(meta.clone());
                true
            }
        };
        if changed {
            self.emit(Event::MetadataUpdated {
                node_id: node,
                value_id: vid,
                metadata: meta,
            });
        }
    }

    pub(crate) fn remove_value(&self, node: u16, vid: &ValueId) {
        let removed = {
            let mut s = self.lock();
            s.nodes
                .get_mut(&node)
                .and_then(|n| n.values.remove(vid))
                .is_some()
        };
        if removed {
            self.emit(Event::ValueRemoved {
                node_id: node,
                value_id: vid.clone(),
            });
        }
    }

    pub(crate) fn notify_value(
        &self,
        node: u16,
        vid: ValueId,
        value: serde_json::Value,
        meta: Option<Metadata>,
    ) {
        if let Some(m) = meta {
            self.define_value(node, vid.clone(), m);
        }
        self.emit(Event::ValueNotification {
            node_id: node,
            value_id: vid,
            value,
        });
    }

    pub(crate) fn cache_changed(&self, node: u16) {
        self.emit(Event::NodeCacheChanged { node_id: node });
    }

    pub fn value(&self, node: u16, vid: &ValueId) -> Option<serde_json::Value> {
        self.lock().nodes.get(&node).and_then(|n| n.value(vid).cloned())
    }

    pub(crate) fn node_lock(&self, node: u16) -> Arc<tokio::sync::Mutex<()>> {
        self.lock()
            .node_locks
            .entry(node)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub(crate) fn wakeup_signal(&self, node: u16) -> Arc<Notify> {
        self.lock()
            .wakeups
            .entry(node)
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone()
    }

    /// On every start: a node interviewed before is checked (ping or wake-up), one that is not
    /// is interviewed.
    async fn node_startup(&self, id: u16) {
        let (complete, sleeps) = match self.with_node(id, |n| {
            (n.cache.interview_stage == InterviewStage::Complete, n.can_sleep())
        }) {
            Some(x) => x,
            None => return,
        };
        if complete {
            if sleeps {
                self.set_status(id, NodeStatus::Asleep);
            } else {
                let alive = self.ping(id).await;
                self.set_status(
                    id,
                    if alive {
                        NodeStatus::Alive
                    } else {
                        NodeStatus::Dead
                    },
                );
                if alive {
                    self.emit(Event::NodeReady { node_id: id });
                    let d = self.clone();
                    self.spawn(async move { crate::interview::refresh_values(&d, id).await });
                }
            }
            if let Some(n) = self.lock().nodes.get_mut(&id) {
                n.ready = true;
            }
            self.emit(Event::NodeReady { node_id: id });
        } else {
            crate::interview::interview(self, id).await;
        }
    }

    /// A sleeping node woke up: send what waits for it, then send it back to sleep.
    pub(crate) async fn on_wake_up(&self, id: u16) {
        let sleeps = self.with_node(id, |n| n.can_sleep()).unwrap_or(false);
        if !sleeps {
            return;
        }
        self.set_status(id, NodeStatus::Awake);
        self.emit(Event::WakeUp { node_id: id });
        let complete = self
            .with_node(id, |n| n.cache.interview_stage == InterviewStage::Complete)
            .unwrap_or(false);
        if !complete {
            let interviewing = self.with_node(id, |n| n.interviewing).unwrap_or(false);
            if !interviewing {
                crate::interview::interview(self, id).await;
            }
        }
        crate::cc::wake_up::after_wake_up(self, id).await;
    }

    /// A No Operation to a node: whether it acknowledged.
    pub async fn ping(&self, id: u16) -> bool {
        let opts = crate::tx::SendOptions {
            no_retry: true,
            ..crate::tx::SendOptions::default()
        };
        self.send(id, 0, vec![0x00], opts).await.is_ok()
    }

    pub fn started_ms(&self) -> u64 {
        self.inner.started_ms.load(Ordering::Relaxed)
    }
}
