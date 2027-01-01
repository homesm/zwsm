//! Inclusion and exclusion: the controller's Add/Remove Node processes, replacing and removing
//! failed nodes, SmartStart, and the security bootstrapping (S2 key exchange or S0 key
//! transfer) of a node that joined. A person answers through the API: which security classes
//! to grant, and the PIN of an authenticated S2 inclusion.

use std::collections::HashMap;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::oneshot;
use tracing::{info, warn};
use zwsm_proto::cc::id;
use zwsm_proto::frame::DataFrame;
use zwsm_proto::func;
use zwsm_proto::security::{self as sec, KeyPair, S2Keys, SecurityClass};
use zwsm_proto::serialapi::{
    self, ApplicationUpdate, NodeInfo, NodeProgress, SerialApiStarted, add_node, failed_node, remove_node,
};

use crate::driver::{Driver, DriverError, Event};
use crate::node::{InterviewStage, Node};
use crate::serial::{Expect, LONG_CALLBACK_TIMEOUT, Priority, Session};
use crate::tx::{Security, SendOptions};

/// S2 timers (Security 2 Command Class, inclusion timers).
const TA: Duration = Duration::from_secs(10);
const TAI: Duration = Duration::from_secs(240);
const S0_TIMEOUT: Duration = Duration::from_secs(10);
/// An inclusion or exclusion window stays open at most this long.
pub const MAX_WINDOW: Duration = Duration::from_secs(600);
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(60);
/// SmartStart provisioning entries at most.
pub const MAX_PROVISIONING: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// S2 when the node supports it, else S0 when it supports it, else none.
    #[default]
    Default,
    Insecure,
    SecurityS0,
    SecurityS2,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InclusionEvent {
    Started {
        strategy: Strategy,
    },
    Stopped,
    NodeFound {
        node_id: u16,
    },
    NodeAdded {
        node_id: u16,
        security: Option<String>,
        low_security: bool,
    },
    /// A person chooses which of these classes to grant (`grant_security_classes`).
    GrantSecurityClasses {
        node_id: u16,
        requested: Vec<String>,
        client_side_auth: bool,
    },
    /// A person enters the first five digits of the DSK (`validate_dsk`); `dsk` is the rest.
    ValidateDsk {
        node_id: u16,
        dsk: String,
    },
    BootstrapFailed {
        node_id: u16,
        reason: String,
    },
    Failed {
        reason: String,
    },
    ExclusionStarted,
    ExclusionStopped,
    NodeExcluded {
        node_id: u16,
    },
    ExclusionFailed {
        reason: String,
    },
    ReplaceWaiting {
        node_id: u16,
    },
    SmartStartListening,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Idle,
    Including,
    Excluding,
    Replacing(u16),
    SmartStart,
}

/// What a person grants.
#[derive(Debug, Clone)]
pub struct Grant {
    pub classes: Vec<SecurityClass>,
    pub client_side_auth: bool,
}

/// A SmartStart provisioning entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provisioning {
    pub dsk: String,
    pub security_classes: Vec<SecurityClass>,
    #[serde(default)]
    pub requested_security_classes: Vec<SecurityClass>,
    #[serde(default = "yes")]
    pub active: bool,
    #[serde(default)]
    pub node_id: Option<u16>,
    #[serde(default)]
    pub long_range: bool,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub manufacturer_id: Option<u16>,
    #[serde(default)]
    pub product_type: Option<u16>,
    #[serde(default)]
    pub product_id: Option<u16>,
    #[serde(default)]
    pub failures: u8,
}

fn yes() -> bool {
    true
}

#[derive(Default)]
pub struct InclusionState {
    pub mode: Mode,
    pub strategy: Strategy,
    pub session: u8,
    pub found: Option<u16>,
    pub grant: Option<oneshot::Sender<Grant>>,
    pub pin: Option<oneshot::Sender<String>>,
    pub serial_api_started: Option<oneshot::Sender<SerialApiStarted>>,
    pub nif_waiters: HashMap<u16, oneshot::Sender<NodeInfo>>,
    /// The node being bootstrapped (S2 frames from it are accepted before it is known).
    pub bootstrapping: Option<u16>,
    pub provisioning: Vec<Provisioning>,
    /// A SmartStart inclusion in progress: the entry's DSK.
    pub smart_start_dsk: Option<String>,
    /// Stops the window timer.
    pub window: Option<tokio::task::JoinHandle<()>>,
}

/// Whether a frame from a node that is not (yet) in the network is taken: the node being
/// bootstrapped.
pub fn accepts_unknown(d: &Driver, node: u16) -> bool {
    d.lock().inclusion.bootstrapping == Some(node)
}

impl Driver {
    /// Opens the network for inclusion for `window` (at most 10 minutes).
    pub async fn begin_inclusion(&self, strategy: Strategy, window: Duration) -> Result<(), DriverError> {
        {
            let s = self.lock();
            if s.inclusion.mode != Mode::Idle && s.inclusion.mode != Mode::SmartStart {
                return Err(DriverError::Busy(
                    "an inclusion or exclusion is already running".into(),
                ));
            }
        }
        let mode = add_node::ANY | add_node::FLAG_HIGH_POWER | add_node::FLAG_NETWORK_WIDE;
        let r = self
            .api()?
            .request(
                serialapi::add_node_to_network(mode),
                Expect::Ack,
                Priority::Controller,
                Session::Last,
            )
            .await?;
        {
            let mut s = self.lock();
            s.inclusion.mode = Mode::Including;
            s.inclusion.strategy = strategy;
            s.inclusion.session = r.session;
            s.inclusion.found = None;
        }
        self.arm_window(window.min(MAX_WINDOW), false);
        self.emit(Event::Inclusion {
            state: InclusionEvent::Started { strategy },
        });
        Ok(())
    }

    pub async fn stop_inclusion(&self) -> Result<(), DriverError> {
        let mode = self.lock().inclusion.mode;
        if mode != Mode::Including {
            return Ok(());
        }
        self.send_add_stop().await?;
        self.inclusion_idle();
        self.emit(Event::Inclusion {
            state: InclusionEvent::Stopped,
        });
        Ok(())
    }

    async fn send_add_stop(&self) -> Result<(), DriverError> {
        self.api()?
            .request(
                serialapi::add_node_to_network(add_node::STOP),
                Expect::Ack,
                Priority::Controller,
                Session::Last,
            )
            .await?;
        Ok(())
    }

    fn inclusion_idle(&self) {
        let mut s = self.lock();
        s.inclusion.mode = Mode::Idle;
        s.inclusion.found = None;
        if let Some(t) = s.inclusion.window.take() {
            t.abort();
        }
    }

    fn arm_window(&self, window: Duration, exclusion: bool) {
        let d = self.clone();
        let task = self.spawn(async move {
            tokio::time::sleep(window).await;
            let r = if exclusion {
                d.stop_exclusion().await
            } else {
                d.stop_inclusion().await
            };
            if let Err(e) = r {
                warn!(error = %e, "closing the inclusion window failed");
            }
        });
        if let Some(old) = self.lock().inclusion.window.replace(task) {
            old.abort();
        }
    }

    pub async fn begin_exclusion(&self, window: Duration) -> Result<(), DriverError> {
        if self.lock().inclusion.mode != Mode::Idle {
            return Err(DriverError::Busy(
                "an inclusion or exclusion is already running".into(),
            ));
        }
        let mode = remove_node::ANY | remove_node::FLAG_HIGH_POWER | remove_node::FLAG_NETWORK_WIDE;
        let r = self
            .api()?
            .request(
                serialapi::remove_node_from_network(mode),
                Expect::Ack,
                Priority::Controller,
                Session::Last,
            )
            .await?;
        {
            let mut s = self.lock();
            s.inclusion.mode = Mode::Excluding;
            s.inclusion.session = r.session;
        }
        self.arm_window(window.min(MAX_WINDOW), true);
        self.emit(Event::Inclusion {
            state: InclusionEvent::ExclusionStarted,
        });
        Ok(())
    }

    pub async fn stop_exclusion(&self) -> Result<(), DriverError> {
        if self.lock().inclusion.mode != Mode::Excluding {
            return Ok(());
        }
        self.api()?
            .request(
                serialapi::remove_node_from_network(remove_node::STOP),
                Expect::Ack,
                Priority::Controller,
                Session::Last,
            )
            .await?;
        self.inclusion_idle();
        self.emit(Event::Inclusion {
            state: InclusionEvent::ExclusionStopped,
        });
        Ok(())
    }

    /// The answer to `GrantSecurityClasses`.
    pub fn grant_security_classes(&self, grant: Grant) -> Result<(), DriverError> {
        let tx = self.lock().inclusion.grant.take();
        match tx {
            Some(tx) => tx
                .send(grant)
                .map_err(|_| DriverError::Failed("the inclusion ended".into())),
            None => Err(DriverError::InvalidArgument(
                "no inclusion waits for a grant".into(),
            )),
        }
    }

    /// The answer to `ValidateDsk`: the first five digits of the DSK.
    pub fn validate_dsk(&self, pin: &str) -> Result<(), DriverError> {
        if pin.len() != 5 || !pin.chars().all(|c| c.is_ascii_digit()) {
            return Err(DriverError::InvalidArgument("the PIN is five digits".into()));
        }
        let tx = self.lock().inclusion.pin.take();
        match tx {
            Some(tx) => tx
                .send(pin.to_string())
                .map_err(|_| DriverError::Failed("the inclusion ended".into())),
            None => Err(DriverError::InvalidArgument(
                "no inclusion waits for a PIN".into(),
            )),
        }
    }

    /// Cancels a waiting grant or PIN: the bootstrapping fails and the node stays insecure.
    pub fn abort_bootstrapping(&self) {
        let mut s = self.lock();
        s.inclusion.grant = None;
        s.inclusion.pin = None;
    }

    /// Removes a node the controller considers failed (it does not answer).
    pub async fn remove_failed_node(&self, node: u16) -> Result<(), DriverError> {
        let t = self.controller().node_id_type();
        let r = self
            .api()?
            .request(
                serialapi::node_request(func::REMOVE_FAILED_NODE, t, node),
                Expect::ResponseThenCallback {
                    timeout: LONG_CALLBACK_TIMEOUT,
                    until: None,
                },
                Priority::Controller,
                Session::Last,
            )
            .await;
        match r {
            Ok(reply) => {
                let status = reply.last_callback().get(1).copied().unwrap_or(0xFF);
                if status == failed_node::NODE_REMOVED {
                    self.forget_node(node, "removed as failed");
                    Ok(())
                } else {
                    Err(DriverError::Failed(format!(
                        "the controller did not remove node {node} (status {status})"
                    )))
                }
            }
            Err(crate::serial::ApiError::Refused) => Err(DriverError::Failed(format!(
                "the controller refused: node {node} is not failed or not found"
            ))),
            Err(e) => Err(e.into()),
        }
    }

    /// Replaces a failed node: the next node that is included takes its ID.
    pub async fn replace_failed_node(&self, node: u16, strategy: Strategy) -> Result<(), DriverError> {
        if self.lock().inclusion.mode != Mode::Idle {
            return Err(DriverError::Busy(
                "an inclusion or exclusion is already running".into(),
            ));
        }
        let t = self.controller().node_id_type();
        let r = self
            .api()?
            .request(
                serialapi::node_request(func::REPLACE_FAILED_NODE, t, node),
                Expect::Response,
                Priority::Controller,
                Session::Last,
            )
            .await?;
        if r.response().first().copied().unwrap_or(0xFF) != 0 {
            return Err(DriverError::Failed(format!(
                "the controller refused to replace node {node}"
            )));
        }
        let mut s = self.lock();
        s.inclusion.mode = Mode::Replacing(node);
        s.inclusion.strategy = strategy;
        s.inclusion.session = r.session;
        Ok(())
    }

    /// Whether the controller is including a node now (a window open or a node joining).
    pub fn inclusion_active(&self) -> bool {
        self.lock().inclusion.mode == Mode::Including
    }

    pub fn provisioning_entries(&self) -> Vec<Provisioning> {
        self.lock().inclusion.provisioning.clone()
    }

    pub fn set_provisioning_entries(&self, entries: Vec<Provisioning>) {
        self.lock().inclusion.provisioning = entries.into_iter().take(MAX_PROVISIONING).collect();
    }

    pub fn provision(&self, entry: Provisioning) -> Result<(), DriverError> {
        let key =
            sec::parse_dsk(&entry.dsk).ok_or_else(|| DriverError::InvalidArgument("invalid DSK".into()))?;
        let mut s = self.lock();
        s.inclusion
            .provisioning
            .retain(|e| sec::parse_dsk(&e.dsk) != Some(key));
        if s.inclusion.provisioning.len() >= MAX_PROVISIONING {
            return Err(DriverError::Busy("the provisioning list is full".into()));
        }
        s.inclusion.provisioning.push(entry);
        Ok(())
    }

    pub fn unprovision(&self, dsk: &str) -> bool {
        let Some(key) = sec::parse_dsk(dsk) else {
            return false;
        };
        let mut s = self.lock();
        let before = s.inclusion.provisioning.len();
        s.inclusion
            .provisioning
            .retain(|e| sec::parse_dsk(&e.dsk) != Some(key));
        s.inclusion.provisioning.len() != before
    }

    /// Listens for SmartStart inclusion requests while no other inclusion runs.
    pub async fn enable_smart_start(&self) -> Result<(), DriverError> {
        if self.lock().inclusion.mode != Mode::Idle {
            return Ok(());
        }
        if !self
            .lock()
            .inclusion
            .provisioning
            .iter()
            .any(|e| e.active && e.node_id.is_none())
        {
            return Ok(());
        }
        let mode = add_node::SMART_START_LISTEN | add_node::FLAG_HIGH_POWER | add_node::FLAG_NETWORK_WIDE;
        let r = self
            .api()?
            .request(
                serialapi::add_node_to_network(mode),
                Expect::Ack,
                Priority::Controller,
                Session::Last,
            )
            .await?;
        let mut s = self.lock();
        s.inclusion.mode = Mode::SmartStart;
        s.inclusion.session = r.session;
        drop(s);
        self.emit(Event::Inclusion {
            state: InclusionEvent::SmartStartListening,
        });
        Ok(())
    }
}

/// The NWI home ID a SmartStart node with this DSK announces: DSK bytes 8–11 with the top two
/// bits set and the lowest bit cleared.
pub fn nwi_home_id(dsk: &[u8; 16]) -> [u8; 4] {
    [dsk[8] | 0xC0, dsk[9], dsk[10], dsk[11] & 0xFE]
}

/// Callbacks of Add Node, Remove Node, Replace Failed Node and Set Learn Mode.
pub fn on_callback(d: &Driver, f: DataFrame) {
    let t = d.controller().node_id_type();
    let mode = d.lock().inclusion.mode;
    match f.function {
        func::ADD_NODE_TO_NETWORK => {
            let Ok(p) = NodeProgress::parse(&f.payload, t) else {
                return;
            };
            match p.status {
                add_node::STATUS_READY => {}
                add_node::STATUS_NODE_FOUND => {
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::NodeFound {
                            node_id: p.info.node_id,
                        },
                    });
                }
                add_node::STATUS_ADDING_END_NODE | add_node::STATUS_ADDING_CONTROLLER => {
                    let mut s = d.lock();
                    s.inclusion.found = Some(p.info.node_id);
                    let id = p.info.node_id;
                    if id != 0 && !s.nodes.contains_key(&id) && s.nodes.len() < crate::driver::MAX_NODES {
                        let mut n = Node::new(id);
                        crate::interview::apply_nif(&mut n, &p.info);
                        s.nodes.insert(id, n);
                    }
                }
                add_node::STATUS_PROTOCOL_DONE => {
                    let d2 = d.clone();
                    d.spawn(async move {
                        if let Err(e) = d2.send_add_stop().await {
                            warn!(error = %e, "stopping the inclusion failed");
                        }
                    });
                }
                add_node::STATUS_DONE => {
                    let found = d.lock().inclusion.found;
                    let strategy = d.lock().inclusion.strategy;
                    let smart_start = mode == Mode::SmartStart;
                    d.inclusion_idle();
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::Stopped,
                    });
                    if let Some(id) = found.filter(|id| *id != 0) {
                        let d2 = d.clone();
                        d.spawn(async move { d2.after_inclusion(id, strategy, smart_start).await });
                    }
                }
                add_node::STATUS_FAILED | add_node::STATUS_NOT_PRIMARY => {
                    let d2 = d.clone();
                    d.spawn(async move {
                        let _ = d2.send_add_stop().await;
                    });
                    d.inclusion_idle();
                    let reason = if p.status == add_node::STATUS_NOT_PRIMARY {
                        "this controller is not the primary controller"
                    } else {
                        "the inclusion failed"
                    };
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::Failed {
                            reason: reason.into(),
                        },
                    });
                }
                _ => {}
            }
        }
        func::REMOVE_NODE_FROM_NETWORK => {
            let Ok(p) = NodeProgress::parse(&f.payload, t) else {
                return;
            };
            match p.status {
                remove_node::STATUS_REMOVING_END_NODE | remove_node::STATUS_REMOVING_CONTROLLER => {
                    d.lock().inclusion.found = Some(p.info.node_id);
                }
                remove_node::STATUS_DONE => {
                    let found = d
                        .lock()
                        .inclusion
                        .found
                        .filter(|n| *n != 0)
                        .or(Some(p.info.node_id).filter(|n| *n != 0));
                    let d2 = d.clone();
                    d.spawn(async move {
                        if let Ok(api) = d2.api() {
                            let stop = serialapi::remove_node_from_network(remove_node::STOP);
                            if let Err(e) = api
                                .request(stop, Expect::Ack, Priority::Controller, Session::Last)
                                .await
                            {
                                warn!(error = %e, "stopping the exclusion failed");
                            }
                        }
                    });
                    d.inclusion_idle();
                    if let Some(id) = found {
                        d.forget_node(id, "excluded");
                        d.emit(Event::Inclusion {
                            state: InclusionEvent::NodeExcluded { node_id: id },
                        });
                    }
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::ExclusionStopped,
                    });
                }
                remove_node::STATUS_FAILED
                | remove_node::STATUS_NOT_PRIMARY
                | remove_node::STATUS_RESERVED_5 => {
                    d.inclusion_idle();
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::ExclusionFailed {
                            reason: "the exclusion failed".into(),
                        },
                    });
                }
                _ => {}
            }
        }
        func::REPLACE_FAILED_NODE => {
            let status = f.payload.get(1).copied().unwrap_or(0);
            let Mode::Replacing(node) = mode else { return };
            match status {
                failed_node::REPLACE_WAITING => {
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::ReplaceWaiting { node_id: node },
                    });
                }
                failed_node::REPLACE_DONE => {
                    let strategy = d.lock().inclusion.strategy;
                    d.inclusion_idle();
                    {
                        let mut s = d.lock();
                        s.security.forget_node(node);
                        s.nodes.insert(node, Node::new(node));
                    }
                    let d2 = d.clone();
                    d.spawn(async move { d2.after_inclusion(node, strategy, false).await });
                }
                failed_node::REPLACE_FAILED => {
                    d.inclusion_idle();
                    d.emit(Event::Inclusion {
                        state: InclusionEvent::Failed {
                            reason: "replacing the node failed".into(),
                        },
                    });
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// A NIF while including: taken by the inclusion when it belongs to the node being added.
pub fn on_node_info(d: &Driver, info: &NodeInfo) -> bool {
    let s = d.lock();
    s.inclusion.mode == Mode::Including && s.inclusion.found == Some(info.node_id)
}

/// SmartStart: a provisioned node asks to be included.
pub fn on_smart_start(d: &Driver, u: ApplicationUpdate) {
    let ApplicationUpdate::SmartStartPrime {
        nwi_home_id: announced,
        long_range,
        ..
    } = u
    else {
        return;
    };
    let entry = {
        let s = d.lock();
        s.inclusion
            .provisioning
            .iter()
            .find(|e| {
                e.active
                    && e.node_id.is_none()
                    && sec::parse_dsk(&e.dsk).is_some_and(|k| nwi_home_id(&k) == announced)
                    && (e.long_range == long_range || !long_range)
            })
            .cloned()
    };
    let Some(entry) = entry else {
        info!("SmartStart request from a node that is not provisioned; ignored");
        return;
    };
    let Some(dsk) = sec::parse_dsk(&entry.dsk) else {
        return;
    };
    let d2 = d.clone();
    d.spawn(async move {
        let mut auth = [0u8; 4];
        auth.copy_from_slice(&dsk[12..16]);
        let mode = add_node::SMART_START_DSK
            | add_node::FLAG_HIGH_POWER
            | add_node::FLAG_NETWORK_WIDE
            | if long_range { add_node::FLAG_LONG_RANGE } else { 0 };
        let r = match d2.api() {
            Ok(api) => {
                api.request(
                    serialapi::add_node_dsk(mode, announced, auth),
                    Expect::Ack,
                    Priority::Controller,
                    Session::At(1),
                )
                .await
            }
            Err(_) => return,
        };
        if let Ok(r) = r {
            let mut s = d2.lock();
            s.inclusion.mode = Mode::Including;
            s.inclusion.strategy = Strategy::SecurityS2;
            s.inclusion.session = r.session;
            s.inclusion.smart_start_dsk = Some(entry.dsk.clone());
        }
    });
}

impl Driver {
    /// After a node joined: security bootstrapping, then the interview.
    async fn after_inclusion(&self, node: u16, strategy: Strategy, _smart_start: bool) {
        let (supports_s2, supports_s0, is_controller) = self
            .with_node(node, |n| {
                (
                    n.supports(0, id::SECURITY_2),
                    n.supports(0, id::SECURITY),
                    n.is_controller(),
                )
            })
            .unwrap_or((false, false, false));
        let smart_dsk = self.lock().inclusion.smart_start_dsk.take();
        let have_s2 = SecurityClass::S2.iter().any(|c| {
            self.lock()
                .security
                .has_s2_key(*c, serialapi::is_long_range(node))
        });
        let have_s0 = self.lock().security.s0_keys().is_some();
        let use_s2 = match strategy {
            Strategy::Insecure => false,
            Strategy::SecurityS0 => false,
            Strategy::SecurityS2 => true,
            Strategy::Default => supports_s2 && have_s2,
        } || smart_dsk.is_some();
        let use_s0 = !use_s2
            && match strategy {
                Strategy::SecurityS0 => true,
                Strategy::Default => supports_s0 && have_s0,
                _ => false,
            };
        let mut security = None;
        let mut low_security = false;
        if use_s2 {
            match self.bootstrap_s2(node, smart_dsk).await {
                Ok(c) => security = Some(c),
                Err(reason) => {
                    low_security = true;
                    warn!(node, %reason, "S2 bootstrapping failed");
                    self.emit(Event::Inclusion {
                        state: InclusionEvent::BootstrapFailed {
                            node_id: node,
                            reason,
                        },
                    });
                }
            }
        } else if use_s0 {
            match self.bootstrap_s0(node, is_controller).await {
                Ok(()) => security = Some(SecurityClass::S0Legacy),
                Err(reason) => {
                    low_security = true;
                    warn!(node, %reason, "S0 bootstrapping failed");
                    self.emit(Event::Inclusion {
                        state: InclusionEvent::BootstrapFailed {
                            node_id: node,
                            reason,
                        },
                    });
                }
            }
        } else if let Some(n) = self.lock().nodes.get_mut(&node) {
            for c in [
                SecurityClass::S2AccessControl,
                SecurityClass::S2Authenticated,
                SecurityClass::S2Unauthenticated,
                SecurityClass::S0Legacy,
            ] {
                n.set_security_class(c, false);
            }
        }
        self.lock().inclusion.bootstrapping = None;
        self.emit(Event::NodeAdded { node_id: node });
        self.emit(Event::Inclusion {
            state: InclusionEvent::NodeAdded {
                node_id: node,
                security: security.map(|c| c.api_name().to_string()),
                low_security,
            },
        });
        self.cache_changed(node);
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.cache.interview_stage = InterviewStage::None;
        }
        crate::interview::interview(self, node).await;
        let _ = self.enable_smart_start().await;
    }

    /// S2 bootstrapping (KEX), as the including controller. Returns the highest granted class.
    async fn bootstrap_s2(&self, node: u16, smart_dsk: Option<String>) -> Result<SecurityClass, String> {
        self.lock().inclusion.bootstrapping = Some(node);
        let fail = |d: &Driver, kex_fail: Option<u8>, reason: &str| -> String {
            if let Some(code) = kex_fail {
                d.spawn_reply(node, vec![0x9F, 0x07, code]);
            }
            let mut s = d.lock();
            s.security.temp_keys.remove(&node);
            s.security.s2_reset(node);
            if let Some(n) = s.nodes.get_mut(&node) {
                for c in SecurityClass::S2 {
                    n.set_security_class(c, false);
                }
            }
            reason.to_string()
        };
        let long_range = serialapi::is_long_range(node);
        // KEX Get → KEX Report.
        let report = self
            .request(
                node,
                0,
                vec![0x9F, 0x04],
                id::SECURITY_2,
                0x05,
                SendOptions::handshake().timeout(TA).with_security(Security::None),
            )
            .await
            .map_err(|e| fail(self, None, &format!("no KEX Report: {e}")))?;
        if report.len() < 4 {
            return Err(fail(self, Some(0x01), "malformed KEX Report"));
        }
        let (flags, schemes, curves, requested_bits) = (report[0], report[1], report[2], report[3]);
        if flags & 0x01 != 0 {
            return Err(fail(self, Some(0x07), "KEX Report with echo"));
        }
        if schemes & 0x02 == 0 {
            return Err(fail(self, Some(0x01), "no supported KEX scheme"));
        }
        if curves & 0x01 == 0 {
            return Err(fail(self, Some(0x02), "no supported curve"));
        }
        if flags & 0x02 != 0 {
            return Err(fail(
                self,
                Some(0x06),
                "client-side authentication is not supported",
            ));
        }
        // The S0 key is not offered here: the device confirms it with S2 keys made from it,
        // which this driver does not have, and an exchange with one key unconfirmed leaves the
        // device with none.
        let requested: Vec<SecurityClass> = [
            SecurityClass::S2AccessControl,
            SecurityClass::S2Authenticated,
            SecurityClass::S2Unauthenticated,
        ]
        .into_iter()
        .filter(|c| requested_bits & c.key_bit() != 0)
        .filter(|c| {
            !long_range || matches!(c, SecurityClass::S2AccessControl | SecurityClass::S2Authenticated)
        })
        .filter(|c| self.lock().security.has_s2_key(*c, long_range))
        .collect();
        if requested.is_empty() {
            return Err(fail(self, Some(0x03), "no requested key is configured"));
        }
        // The person (or the provisioning entry) grants classes.
        let grant = if let Some(dsk) = &smart_dsk {
            let entry = self
                .lock()
                .inclusion
                .provisioning
                .iter()
                .find(|e| &e.dsk == dsk)
                .cloned();
            let allowed = entry.map(|e| e.security_classes).unwrap_or_default();
            Grant {
                classes: requested
                    .iter()
                    .copied()
                    .filter(|c| allowed.contains(c))
                    .collect(),
                client_side_auth: false,
            }
        } else {
            let (tx, rx) = oneshot::channel();
            self.lock().inclusion.grant = Some(tx);
            self.emit(Event::Inclusion {
                state: InclusionEvent::GrantSecurityClasses {
                    node_id: node,
                    requested: requested.iter().map(|c| c.api_name().to_string()).collect(),
                    client_side_auth: false,
                },
            });
            match tokio::time::timeout(TAI, rx).await {
                Ok(Ok(g)) => g,
                _ => return Err(fail(self, Some(0x05), "no security classes were granted in time")),
            }
        };
        let granted: Vec<SecurityClass> = requested
            .iter()
            .copied()
            .filter(|c| grant.classes.contains(c))
            .collect();
        if granted.is_empty() {
            return Err(fail(self, Some(0x05), "no security class was granted"));
        }
        let granted_bits = granted.iter().fold(0u8, |a, c| a | c.key_bit());
        let kex_set = vec![0x9F, 0x06, 0x00, 0x02, 0x01, granted_bits];
        // The node answers KEX Set with its public key.
        let rx = self
            .register(
                node,
                None,
                id::SECURITY_2,
                Box::new(|cmd, _| cmd == 0x08 || cmd == 0x07),
            )
            .map_err(|e| fail(self, None, &e.to_string()))?;
        if let Err(e) = self
            .transmit(node, 0, kex_set.clone(), &SendOptions::handshake())
            .await
        {
            return Err(fail(self, None, &format!("KEX Set not delivered: {e}")));
        }
        let (cmd, pk) = match tokio::time::timeout(TA, rx).await {
            Ok(Ok(r)) => r,
            _ => return Err(fail(self, None, "no public key from the node")),
        };
        if cmd == 0x07 || pk.len() < 33 || pk[0] & 0x01 != 0 {
            return Err(fail(self, None, "the node cancelled the key exchange"));
        }
        let mut node_pub = [0u8; 32];
        node_pub.copy_from_slice(&pk[1..33]);
        let our = KeyPair::from_private(self.lock().security.random32());
        let mut our_report = vec![0x9F, 0x08, 0x01];
        our_report.extend_from_slice(&our.public);
        if let Err(e) = self
            .transmit(node, 0, our_report, &SendOptions::handshake())
            .await
        {
            return Err(fail(
                self,
                None,
                &format!("our public key was not delivered: {e}"),
            ));
        }
        // Authenticated classes: the node's key travels with its first two bytes hidden; a
        // person enters them (the PIN, the first five digits of the DSK).
        if granted
            .iter()
            .any(|c| matches!(c, SecurityClass::S2AccessControl | SecurityClass::S2Authenticated))
        {
            let pin = match &smart_dsk {
                Some(dsk) => dsk.get(..5).map(str::to_string),
                None => {
                    let (tx, rx) = oneshot::channel();
                    self.lock().inclusion.pin = Some(tx);
                    let shown = sec::dsk_string(&node_pub[..16]);
                    self.emit(Event::Inclusion {
                        state: InclusionEvent::ValidateDsk {
                            node_id: node,
                            dsk: shown.get(5..).unwrap_or("").to_string(),
                        },
                    });
                    tokio::time::timeout(TAI, rx).await.ok().and_then(Result::ok)
                }
            };
            let Some(pin) = pin.and_then(|p| p.parse::<u16>().ok()) else {
                return Err(fail(self, Some(0x05), "no PIN was entered in time"));
            };
            node_pub[..2].copy_from_slice(&pin.to_be_bytes());
        }
        // SmartStart acts with nobody watching: the key has to be that of the awaited device, all
        // of its code, or any device that answers like it would get the network's keys.
        if let Some(dsk) = &smart_dsk
            && sec::parse_dsk(dsk).is_none_or(|code| code != node_pub[..16])
        {
            return Err(fail(
                self,
                Some(0x06),
                "the device's key does not match the device code of the SmartStart entry",
            ));
        }
        let shared = our.shared_secret(&node_pub);
        let temp = S2Keys::temporary(&shared, &our.public, &node_pub);
        {
            let mut s = self.lock();
            s.security.s2_reset(node);
            s.security.temp_keys.insert(node, temp);
        }
        // The node echoes KEX Set under the temporary key; we echo its KEX Report.
        let rx = self
            .register(
                node,
                None,
                id::SECURITY_2,
                Box::new(|cmd, p| cmd == 0x07 || (cmd == 0x06 && p.first().is_some_and(|f| f & 0x01 != 0))),
            )
            .map_err(|e| fail(self, None, &e.to_string()))?;
        let echo = match tokio::time::timeout(TAI, rx).await {
            Ok(Ok(r)) => r,
            _ => return Err(fail(self, None, "no KEX Set echo (wrong PIN?)")),
        };
        if echo.0 == 0x07 || echo.1.get(3) != Some(&granted_bits) {
            return Err(fail(self, Some(0x07), "the KEX Set echo does not match"));
        }
        let mut report_echo = vec![0x9F, 0x05, report[0] | 0x01];
        report_echo.extend_from_slice(&report[1..4]);
        if let Err(e) = self
            .transmit(
                node,
                0,
                report_echo,
                &SendOptions::handshake().with_security(Security::S2Temporary),
            )
            .await
        {
            return Err(fail(
                self,
                None,
                &format!("the KEX Report echo was not delivered: {e}"),
            ));
        }
        // Each granted key: Network Key Get → Report → Verify (under the new key) → Transfer End.
        for _ in 0..granted.len() {
            let rx = self
                .register(
                    node,
                    None,
                    id::SECURITY_2,
                    Box::new(|cmd, _| cmd == 0x09 || cmd == 0x07),
                )
                .map_err(|e| fail(self, None, &e.to_string()))?;
            let (cmd, p) = match tokio::time::timeout(TA, rx).await {
                Ok(Ok(r)) => r,
                _ => return Err(fail(self, None, "the node did not ask for a key")),
            };
            if cmd == 0x07 {
                return Err(fail(self, None, "the node cancelled the key exchange"));
            }
            let bit = *p.first().unwrap_or(&0);
            let Some(class) = granted.iter().copied().find(|c| c.key_bit() == bit) else {
                return Err(fail(
                    self,
                    Some(0x08),
                    "the node asked for a key it was not granted",
                ));
            };
            let key = self.lock().security.keys.get(class, long_range);
            let Some(key) = key else {
                return Err(fail(self, Some(0x03), "a granted key is missing"));
            };
            let mut report = vec![0x9F, 0x0A, bit];
            report.extend_from_slice(&key);
            let rx = self
                .register(
                    node,
                    None,
                    id::SECURITY_2,
                    Box::new(|cmd, _| cmd == 0x0B || cmd == 0x07),
                )
                .map_err(|e| fail(self, None, &e.to_string()))?;
            if let Err(e) = self
                .transmit(
                    node,
                    0,
                    report,
                    &SendOptions::handshake().with_security(Security::S2Temporary),
                )
                .await
            {
                return Err(fail(
                    self,
                    None,
                    &format!("the network key was not delivered: {e}"),
                ));
            }
            match tokio::time::timeout(TA, rx).await {
                Ok(Ok((0x0B, _))) => {}
                _ => return Err(fail(self, None, "the node did not verify the key")),
            }
            // The verify must have come under that key.
            if self.lock().security.s2_span_class(node) != Some(Some(class)) {
                return Err(fail(self, Some(0x07), "the key was verified under the wrong key"));
            }
            self.lock().security.s2_reset(node);
            // Transfer End: key verified.
            if let Err(e) = self
                .transmit(
                    node,
                    0,
                    vec![0x9F, 0x0C, 0x02],
                    &SendOptions::handshake().with_security(Security::S2Temporary),
                )
                .await
            {
                return Err(fail(self, None, &format!("Transfer End not delivered: {e}")));
            }
        }
        // The node's Transfer End: key request complete.
        let rx = self
            .register(
                node,
                None,
                id::SECURITY_2,
                Box::new(|cmd, _| cmd == 0x0C || cmd == 0x07),
            )
            .map_err(|e| fail(self, None, &e.to_string()))?;
        match tokio::time::timeout(TA, rx).await {
            Ok(Ok((0x0C, p))) if p.first().is_some_and(|f| f & 0x01 != 0) => {}
            _ => return Err(fail(self, None, "the node did not complete the key exchange")),
        }
        let highest = {
            let mut s = self.lock();
            s.security.temp_keys.remove(&node);
            s.security.s2_reset(node);
            let n = s.nodes.get_mut(&node);
            if let Some(n) = n {
                for c in [
                    SecurityClass::S2AccessControl,
                    SecurityClass::S2Authenticated,
                    SecurityClass::S2Unauthenticated,
                    SecurityClass::S0Legacy,
                ] {
                    n.set_security_class(c, granted.contains(&c));
                }
                n.endpoint_mut(0).add_supported(id::SECURITY_2, false);
                n.highest_security_class()
            } else {
                None
            }
        };
        info!(node, granted = ?granted, "S2 bootstrapping done");
        highest.ok_or_else(|| "no class recorded".into())
    }

    /// S0 bootstrapping: scheme, then the network key under the temporary all-zero key.
    async fn bootstrap_s0(&self, node: u16, is_controller: bool) -> Result<(), String> {
        self.lock().inclusion.bootstrapping = Some(node);
        let opts = SendOptions::handshake()
            .timeout(S0_TIMEOUT)
            .with_security(Security::None);
        self.request(node, 0, vec![0x98, 0x04, 0x00], id::SECURITY, 0x05, opts)
            .await
            .map_err(|e| format!("no Security Scheme Report: {e}"))?;
        let key = self.lock().security.keys.s0.ok_or("no S0 key")?;
        let mut set = vec![0x98, 0x06];
        set.extend_from_slice(&key);
        let opts = SendOptions::handshake()
            .timeout(S0_TIMEOUT)
            .with_security(Security::S0Temporary);
        self.request(node, 0, set, id::SECURITY, 0x07, opts)
            .await
            .map_err(|e| format!("the node did not verify the S0 key: {e}"))?;
        if is_controller {
            let opts = SendOptions::handshake()
                .timeout(S0_TIMEOUT)
                .with_security(Security::S0);
            let _ = self
                .request(node, 0, vec![0x98, 0x08, 0x00], id::SECURITY, 0x05, opts)
                .await;
        }
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            for c in SecurityClass::S2 {
                n.set_security_class(c, false);
            }
            n.set_security_class(SecurityClass::S0Legacy, true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DriverOptions, NetworkKeys, PortSpec};
    use zwsm_emulator::{Emulator, VNode};

    /// A driver on an emulated network whose node 2 asks for `requested` keys in a key exchange
    /// and gives `public` as its key.
    async fn key_exchange(requested: u8, public: [u8; 32]) -> (Emulator, Driver) {
        let emu = Emulator::new(0x0BAD_F00D);
        let mut n = VNode::new(2, true, 0x10, 0x01, &[0x25, 0x9F, 0x98]);
        let mut key = vec![0x9F, 0x08, 0x00];
        key.extend(public);
        n.answers = vec![
            ((0x9F, 0x04), vec![vec![0x9F, 0x05, 0x00, 0x02, 0x01, requested]]),
            ((0x9F, 0x06), vec![key]),
        ];
        emu.lock().nodes.insert(2, n);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(emu.clone().serve(listener));
        let mut opts = DriverOptions::new(PortSpec::Tcp { address });
        opts.keys = NetworkKeys {
            s0: Some([7; 16]),
            s2_unauthenticated: Some([8; 16]),
            s2_authenticated: Some([9; 16]),
            ..NetworkKeys::default()
        };
        let d = Driver::start(opts, Vec::new()).unwrap();
        assert!(d.wait_ready(Duration::from_secs(10)).await);
        (emu, d)
    }

    /// The keys the controller granted (KEX Set), as the emulator received it.
    fn granted(emu: &Emulator) -> Option<u8> {
        emu.lock().received.iter().rev().find_map(|f| {
            let p = &f.payload;
            p.windows(6)
                .find(|w| w[..5] == [0x9F, 0x06, 0x00, 0x02, 0x01])
                .map(|w| w[5])
        })
    }

    #[tokio::test]
    async fn smart_start_gives_no_key_to_a_device_with_another_code() {
        let awaited = [0x11u8; 16];
        for class in [SecurityClass::S2Unauthenticated, SecurityClass::S2Authenticated] {
            // The first five digits are what the device leaves out for an authenticated class.
            let mut public = [0x11u8; 32];
            public[15] = 0x12;
            if class == SecurityClass::S2Authenticated {
                public[..2].copy_from_slice(&[0, 0]);
            }
            let (emu, d) = key_exchange(class.key_bit(), public).await;
            let dsk = sec::dsk_string(&awaited);
            d.provision(Provisioning {
                dsk: dsk.clone(),
                security_classes: vec![class],
                requested_security_classes: Vec::new(),
                active: true,
                node_id: None,
                long_range: false,
                name: None,
                location: None,
                manufacturer_id: None,
                product_type: None,
                product_id: None,
                failures: 0,
            })
            .unwrap();
            let r = tokio::time::timeout(Duration::from_secs(5), d.bootstrap_s2(2, Some(dsk.clone()))).await;
            let Ok(Err(reason)) = r else {
                panic!("{class:?}: the exchange went on: {r:?}");
            };
            assert!(reason.contains("code"), "{class:?}: {reason}");
            assert_eq!(granted(&emu), Some(class.key_bit()));
            // The awaited device itself goes on to the encrypted part.
            let mut public = [0x11u8; 32];
            if class == SecurityClass::S2Authenticated {
                public[..2].copy_from_slice(&[0, 0]);
            }
            if let Some(n) = emu.lock().nodes.get_mut(&2) {
                let mut key = vec![0x9F, 0x08, 0x00];
                key.extend(public);
                n.answers[1].1 = vec![key];
            }
            let r = tokio::time::timeout(Duration::from_secs(2), d.bootstrap_s2(2, Some(dsk))).await;
            assert!(r.is_err(), "{class:?}: {r:?}");
            d.stop();
        }
    }

    #[tokio::test]
    async fn s0_is_not_granted_in_an_s2_key_exchange() {
        let both = SecurityClass::S2Unauthenticated.key_bit() | SecurityClass::S0Legacy.key_bit();
        let (emu, d) = key_exchange(both, [0x11; 32]).await;
        let mut events = d.subscribe();
        let person = d.clone();
        tokio::spawn(async move {
            while let Ok(e) = events.recv().await {
                if let Event::Inclusion {
                    state: InclusionEvent::GrantSecurityClasses { requested, .. },
                } = e
                {
                    assert_eq!(requested, ["S2_Unauthenticated"]);
                    // Whoever answers may still name it.
                    person
                        .grant_security_classes(Grant {
                            classes: vec![SecurityClass::S2Unauthenticated, SecurityClass::S0Legacy],
                            client_side_auth: false,
                        })
                        .unwrap();
                }
            }
        });
        let _ = tokio::time::timeout(Duration::from_secs(2), d.bootstrap_s2(2, None)).await;
        assert_eq!(granted(&emu), Some(SecurityClass::S2Unauthenticated.key_bit()));
        d.stop();
    }
}
