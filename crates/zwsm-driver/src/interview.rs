//! Node interviews: protocol information, node information, security classes, then every
//! command class of the node and its endpoints, in the order their dependencies need.

use std::time::Duration;

use tokio::sync::oneshot;
use tracing::{debug, info, warn};
use zwsm_proto::cc::id;
use zwsm_proto::func;
use zwsm_proto::security::SecurityClass;
use zwsm_proto::serialapi::{self, NodeInfo, NodeProtocolInfo};
use zwsm_proto::value::ValueId;

use crate::driver::{Driver, DriverError, Event};
use crate::node::{InterviewStage, Node, NodeStatus};
use crate::serial::{Expect, Priority, Session};
use crate::tx::{Security, SendOptions};

/// Attempts before an interview is given up (it can be started again by a person).
pub const MAX_ATTEMPTS: u8 = 5;
const NIF_TIMEOUT: Duration = Duration::from_secs(10);
const SECURITY_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Command classes interviewed first, in this order; the rest follow by ID.
const FIRST: &[u16] = &[
    id::MANUFACTURER_SPECIFIC,
    id::VERSION,
    id::ZWAVE_PLUS_INFO,
    id::WAKE_UP,
    id::MULTI_CHANNEL,
    id::ASSOCIATION,
    id::MULTI_CHANNEL_ASSOCIATION,
    id::ASSOCIATION_GROUP_INFO,
];

/// Command classes that need no interview of their own.
const SKIP: &[u16] = &[
    id::SECURITY,
    id::SECURITY_2,
    id::TRANSPORT_SERVICE,
    id::CRC16,
    id::MULTI_COMMAND,
    id::SUPERVISION,
    id::NO_OPERATION,
    id::DEVICE_RESET_LOCALLY,
    id::INCLUSION_CONTROLLER,
    id::APPLICATION_STATUS,
    id::HAIL,
    id::MARK,
];

/// Takes a NIF into the node: device classes and command classes of the root.
pub fn apply_nif(n: &mut Node, info: &NodeInfo) {
    let ep = n.endpoint_mut(0);
    if info.generic != 0 {
        ep.generic = info.generic;
        ep.specific = info.specific;
    }
    for cc in &info.supported {
        ep.add_supported(*cc, false);
    }
    for cc in &info.controlled {
        ep.add_controlled(*cc);
    }
    if let Some(p) = n.cache.protocol.as_mut()
        && info.basic != 0
    {
        p.basic = info.basic;
    }
}

/// Interviews a node from where its last interview stopped.
pub async fn interview(d: &Driver, node: u16) {
    {
        let mut s = d.lock();
        let Some(n) = s.nodes.get_mut(&node) else { return };
        if n.interviewing {
            return;
        }
        n.interviewing = true;
    }
    let permit = d.inner.interviews.clone().acquire_owned().await;
    d.emit(Event::InterviewStarted { node_id: node });
    let result = match permit {
        Ok(_permit) => run(d, node).await,
        Err(_) => Err(DriverError::NotReady),
    };
    // An interview that the driver's stop or a lost connection cut short is not the node's
    // failure: it is not counted, and the next start goes on from where it stopped.
    let interrupted = result.is_err()
        && (d.inner.stopping.load(std::sync::atomic::Ordering::SeqCst) || d.api().is_err() || !d.is_ready());
    let attempts = {
        let mut s = d.lock();
        let Some(n) = s.nodes.get_mut(&node) else { return };
        n.interviewing = false;
        if result.is_err() && !interrupted {
            n.cache.interview_attempts = n.cache.interview_attempts.saturating_add(1);
        }
        n.cache.interview_attempts
    };
    match result {
        Err(e) if interrupted => {
            debug!(node, error = %e, "interview interrupted: the controller is not ready; it goes on at the next start");
        }
        Ok(true) => {
            {
                let mut s = d.lock();
                if let Some(n) = s.nodes.get_mut(&node) {
                    n.cache.interview_stage = InterviewStage::Complete;
                    n.cache.interview_attempts = 0;
                    n.cache.failed_interview = None;
                    n.ready = true;
                }
            }
            info!(node, "interview complete");
            d.emit(Event::InterviewStage {
                node_id: node,
                stage: InterviewStage::Complete,
            });
            d.emit(Event::InterviewCompleted { node_id: node });
            d.emit(Event::NodeReady { node_id: node });
        }
        Ok(false) => {
            debug!(node, "interview paused until the node wakes up");
        }
        Err(e) => {
            let is_final = attempts >= MAX_ATTEMPTS;
            warn!(node, attempt = attempts, error = %e, "interview failed");
            if let Some(n) = d.lock().nodes.get_mut(&node) {
                n.cache.failed_interview = Some(e.to_string());
            }
            d.emit(Event::InterviewFailed {
                node_id: node,
                error: e.to_string(),
                is_final,
            });
            let listening = d.with_node(node, |n| !n.can_sleep()).unwrap_or(false);
            if !is_final && listening {
                d.spawn(retry_later(
                    d.clone(),
                    node,
                    Duration::from_secs(30 * u64::from(attempts)),
                ));
            }
        }
    }
    d.cache_changed(node);
}

/// A later attempt; boxed with an explicit `Send` so that the interview may schedule itself.
fn retry_later(
    d: Driver,
    node: u16,
    after: Duration,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        tokio::time::sleep(after).await;
        interview(&d, node).await;
    })
}

fn stage(d: &Driver, node: u16) -> InterviewStage {
    d.with_node(node, |n| n.cache.interview_stage)
        .unwrap_or(InterviewStage::None)
}

fn set_stage(d: &Driver, node: u16, st: InterviewStage) {
    if let Some(n) = d.lock().nodes.get_mut(&node) {
        n.cache.interview_stage = st;
    }
    d.emit(Event::InterviewStage {
        node_id: node,
        stage: st,
    });
    d.cache_changed(node);
}

/// True when complete, false when paused for a sleeping node.
async fn run(d: &Driver, node: u16) -> Result<bool, DriverError> {
    if stage(d, node) < InterviewStage::ProtocolInfo {
        let t = d.controller().node_id_type();
        let r = d
            .call(serialapi::node_request(func::GET_NODE_PROTOCOL_INFO, t, node))
            .await?;
        let info = NodeProtocolInfo::parse(&r, serialapi::is_long_range(node))?;
        if info.basic == 0 {
            return Err(DriverError::Failed(format!(
                "the controller knows no protocol information for node {node}"
            )));
        }
        if let Some(n) = d.lock().nodes.get_mut(&node) {
            // The device class is known from here on, before the node information (a sleeping
            // node sends that only when it wakes up).
            let root = n.endpoint_mut(0);
            if root.generic == 0 {
                root.generic = info.generic;
                root.specific = info.specific;
            }
            n.cache.protocol = Some(info);
        }
        set_stage(d, node, InterviewStage::ProtocolInfo);
    }
    let (sleeps, status) = d
        .with_node(node, |n| (n.can_sleep(), n.status))
        .unwrap_or((false, NodeStatus::Unknown));
    if sleeps && status != NodeStatus::Awake {
        d.set_status(node, NodeStatus::Asleep);
        return Ok(false);
    }
    if !sleeps && status != NodeStatus::Alive && !d.ping(node).await {
        return Err(DriverError::Timeout(format!("node {node} does not answer")));
    }
    if stage(d, node) < InterviewStage::NodeInfo {
        let info = request_node_info(d, node).await?;
        if let Some(n) = d.lock().nodes.get_mut(&node) {
            apply_nif(n, &info);
        }
        set_stage(d, node, InterviewStage::NodeInfo);
    }
    if stage(d, node) < InterviewStage::CommandClasses {
        interview_ccs(d, node).await?;
        set_stage(d, node, InterviewStage::CommandClasses);
    }
    if stage(d, node) < InterviewStage::OverwriteConfig {
        set_stage(d, node, InterviewStage::OverwriteConfig);
    }
    Ok(true)
}

/// Request Node Info and wait for the NIF.
pub async fn request_node_info(d: &Driver, node: u16) -> Result<NodeInfo, DriverError> {
    let (tx, rx) = oneshot::channel();
    d.lock().inclusion.nif_waiters.insert(node, tx);
    let t = d.controller().node_id_type();
    let r = d
        .api()?
        .request(
            serialapi::node_request(func::REQUEST_NODE_INFO, t, node),
            Expect::Response,
            Priority::Normal,
            Session::None,
        )
        .await;
    if let Err(e) = r {
        d.lock().inclusion.nif_waiters.remove(&node);
        return Err(e.into());
    }
    match tokio::time::timeout(NIF_TIMEOUT, rx).await {
        Ok(Ok(info)) => Ok(info),
        _ => {
            d.lock().inclusion.nif_waiters.remove(&node);
            Err(DriverError::Timeout(format!(
                "node {node} sent no node information"
            )))
        }
    }
}

/// Which security classes the node has, by asking under each (S2 first, highest first). A node
/// without a class does not answer, so silence means "not granted" for a class not known yet;
/// for one the node has, it is a lost frame or a node out of reach, and the interview fails and
/// is repeated: going on would send its commands in the clear.
async fn discover_security(d: &Driver, node: u16) -> Result<(), DriverError> {
    let (s2, s0, long_range) = d
        .with_node(node, |n| {
            (
                n.supports(0, id::SECURITY_2),
                n.supports(0, id::SECURITY),
                serialapi::is_long_range(node),
            )
        })
        .unwrap_or((false, false, false));
    if s2 {
        for class in SecurityClass::S2 {
            let have_key = d.lock().security.has_s2_key(class, long_range);
            let known = d.with_node(node, |n| n.has_security_class(class)).flatten();
            if !have_key || known == Some(false) {
                continue;
            }
            let opts = SendOptions::default()
                .with_security(Security::S2(class))
                .timeout(SECURITY_PROBE_TIMEOUT);
            match d
                .request(node, 0, vec![0x9F, 0x0D], id::SECURITY_2, 0x0E, opts)
                .await
            {
                Ok(list) => {
                    let (secure, _) = serialapi::parse_cc_list(&list);
                    if let Some(n) = d.lock().nodes.get_mut(&node) {
                        n.set_security_class(class, true);
                        for lower in SecurityClass::S2.iter().filter(|c| **c < class) {
                            if n.has_security_class(*lower).is_none() {
                                n.set_security_class(*lower, false);
                            }
                        }
                        for cc in secure {
                            n.endpoint_mut(0).add_supported(cc, true);
                        }
                    }
                    info!(node, class = class.api_name(), "security class found");
                    return Ok(());
                }
                Err(e) => {
                    d.lock().security.s2_reset(node);
                    if known == Some(true) {
                        return Err(e);
                    }
                    debug!(node, class = class.api_name(), error = %e, "not granted");
                    if let Some(n) = d.lock().nodes.get_mut(&node) {
                        n.set_security_class(class, false);
                    }
                }
            }
        }
    }
    let known = d
        .with_node(node, |n| n.has_security_class(SecurityClass::S0Legacy))
        .flatten();
    if s0 && d.lock().security.s0_keys().is_some() && known != Some(false) {
        let opts = SendOptions::default()
            .with_security(Security::S0)
            .timeout(SECURITY_PROBE_TIMEOUT);
        match d
            .request(node, 0, vec![0x98, 0x02], id::SECURITY, 0x03, opts)
            .await
        {
            Ok(p) => {
                let (secure, _) = serialapi::parse_cc_list(p.get(1..).unwrap_or(&[]));
                if let Some(n) = d.lock().nodes.get_mut(&node) {
                    n.set_security_class(SecurityClass::S0Legacy, true);
                    for cc in secure {
                        n.endpoint_mut(0).add_supported(cc, true);
                    }
                }
                return Ok(());
            }
            Err(e) if known == Some(true) => return Err(e),
            Err(_) => {
                if let Some(n) = d.lock().nodes.get_mut(&node) {
                    n.set_security_class(SecurityClass::S0Legacy, false);
                }
            }
        }
    }
    if let Some(n) = d.lock().nodes.get_mut(&node) {
        for c in [
            SecurityClass::S2AccessControl,
            SecurityClass::S2Authenticated,
            SecurityClass::S2Unauthenticated,
            SecurityClass::S0Legacy,
        ] {
            if n.has_security_class(c).is_none() {
                n.set_security_class(c, false);
            }
        }
    }
    Ok(())
}

fn ordered(ccs: impl Iterator<Item = u16>) -> Vec<u16> {
    let mut v: Vec<u16> = ccs.filter(|cc| !SKIP.contains(cc)).collect();
    v.sort_by_key(|cc| (FIRST.iter().position(|f| f == cc).unwrap_or(FIRST.len()), *cc));
    v.dedup();
    v
}

async fn interview_ccs(d: &Driver, node: u16) -> Result<(), DriverError> {
    discover_security(d, node).await?;
    let root: Vec<u16> = d
        .with_node(node, |n| {
            ordered(
                n.root()
                    .ccs
                    .iter()
                    .filter(|(_, c)| c.supported)
                    .map(|(cc, _)| *cc),
            )
        })
        .unwrap_or_default();
    for cc in root {
        if d.with_node(node, |n| n.root().ccs.get(&cc).is_some_and(|c| c.interviewed))
            .unwrap_or(false)
        {
            continue;
        }
        match crate::cc::interview(d, node, 0, cc).await {
            Ok(()) => mark_interviewed(d, node, 0, cc),
            Err(e) => {
                warn!(node, cc = %zwsm_proto::cc::spec::cc_name(cc), error = %e, "command class interview failed");
                // A sleeping node that fell asleep pauses the interview.
                if d.with_node(node, |n| n.can_sleep() && n.status == NodeStatus::Asleep)
                    .unwrap_or(false)
                {
                    return Err(e);
                }
            }
        }
    }
    // Endpoints found by the Multi Channel interview.
    let endpoints: Vec<u8> = d
        .with_node(node, |n| {
            n.cache.endpoints.keys().copied().filter(|e| *e > 0).collect()
        })
        .unwrap_or_default();
    for ep in endpoints {
        let ccs: Vec<u16> = d
            .with_node(node, |n| {
                n.endpoint(ep)
                    .map(|e| ordered(e.ccs.iter().filter(|(_, c)| c.supported).map(|(cc, _)| *cc)))
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        for cc in ccs {
            if matches!(
                cc,
                id::VERSION
                    | id::MANUFACTURER_SPECIFIC
                    | id::ZWAVE_PLUS_INFO
                    | id::WAKE_UP
                    | id::MULTI_CHANNEL
            ) {
                continue;
            }
            if d.with_node(node, |n| {
                n.endpoint(ep)
                    .and_then(|e| e.ccs.get(&cc))
                    .is_some_and(|c| c.interviewed)
            })
            .unwrap_or(false)
            {
                continue;
            }
            match crate::cc::interview(d, node, ep, cc).await {
                Ok(()) => mark_interviewed(d, node, ep, cc),
                Err(e) => {
                    warn!(node, ep, cc = %zwsm_proto::cc::spec::cc_name(cc), error = %e, "endpoint interview failed")
                }
            }
        }
    }
    Ok(())
}

fn mark_interviewed(d: &Driver, node: u16, ep: u8, cc: u16) {
    if let Some(n) = d.lock().nodes.get_mut(&node)
        && let Some(c) = n.endpoint_mut(ep).ccs.get_mut(&cc)
    {
        c.interviewed = true;
    }
}

/// Reads the current state of every value of a node (after a restart or on request).
pub async fn refresh_values(d: &Driver, node: u16) {
    let eps: Vec<(u8, Vec<u16>)> = d
        .with_node(node, |n| {
            n.cache
                .endpoints
                .iter()
                .map(|(ep, e)| {
                    (
                        *ep,
                        ordered(e.ccs.iter().filter(|(_, c)| c.supported).map(|(cc, _)| *cc)),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    for (ep, ccs) in eps {
        for cc in ccs {
            if let Err(e) = crate::cc::refresh(d, node, ep, cc).await {
                debug!(node, ep, cc = %zwsm_proto::cc::spec::cc_name(cc), error = %e, "refresh failed");
            }
        }
    }
}

/// What a node's hails (Hail: "I have something new, read me") lead to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HailRead {
    #[default]
    None,
    /// Being read, or in the pause after it.
    Running,
    /// The same, and it hailed again meanwhile.
    Again,
}

/// The pause after a read that a hail asked for.
const HAIL_PAUSE: Duration = Duration::from_secs(10);

/// Reads a node that hailed: at once, one read at a time, with a pause after each. Hails in the
/// meantime are one more read after the pause, whatever their number (a hail is two bytes in the
/// clear, a read dozens of transmissions).
pub(crate) fn read_after_hail(d: &Driver, node: u16) {
    {
        let mut s = d.lock();
        let Some(n) = s.nodes.get_mut(&node) else { return };
        if n.hail != HailRead::None {
            n.hail = HailRead::Again;
            return;
        }
        n.hail = HailRead::Running;
    }
    let task = d.clone();
    d.spawn(async move {
        loop {
            refresh_values(&task, node).await;
            tokio::time::sleep(HAIL_PAUSE).await;
            let mut s = task.lock();
            let Some(n) = s.nodes.get_mut(&node) else { return };
            if n.hail != HailRead::Again {
                n.hail = HailRead::None;
                return;
            }
            n.hail = HailRead::Running;
        }
    });
}

impl Driver {
    /// Starts the interview again from the beginning, keeping security classes.
    pub async fn reinterview(&self, node: u16) -> Result<(), DriverError> {
        {
            let mut s = self.lock();
            let n = s.nodes.get_mut(&node).ok_or(DriverError::UnknownNode(node))?;
            if n.interviewing {
                return Err(DriverError::Busy(format!("node {node} is being interviewed")));
            }
            n.cache.interview_stage = InterviewStage::ProtocolInfo;
            n.cache.interview_attempts = 0;
            n.ready = false;
            for ep in n.cache.endpoints.values_mut() {
                for c in ep.ccs.values_mut() {
                    c.interviewed = false;
                }
            }
            n.cache.endpoints.retain(|k, _| *k == 0);
        }
        // The endpoints are learned again: their values go with them, said aloud.
        let stale: Vec<ValueId> = self
            .with_node(node, |n| {
                n.values.keys().filter(|v| v.endpoint != 0).cloned().collect()
            })
            .unwrap_or_default();
        for vid in stale {
            self.remove_value(node, &vid);
        }
        let d = self.clone();
        self.spawn(async move { interview(&d, node).await });
        Ok(())
    }

    pub async fn refresh_node(&self, node: u16) {
        refresh_values(self, node).await;
    }
}
