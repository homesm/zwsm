//! Sending to nodes: encapsulation (Supervision, Multi Channel, S2 or S0), nonce exchanges,
//! transmission with retries, sleeping nodes, and waiting for the report a request asks for.

use std::time::Duration;

use tokio::sync::oneshot;
use tracing::{debug, warn};
use zwsm_proto::cc::id;
use zwsm_proto::security::{self as sec, Extension, SecurityClass};
use zwsm_proto::serialapi::{self, TxCallback, TxStatus, tx_options};

use crate::driver::{Driver, DriverError, MAX_WAITERS, Waiter, now_ms};
use crate::node::{NodeStatus, RouteStats};
use crate::serial::{self, Expect, Priority, Session};

/// How long a node may take to answer a request once it acknowledged it.
pub const REPORT_TIMEOUT: Duration = Duration::from_millis(2000);
/// How long a node may take to answer a nonce request.
pub const NONCE_TIMEOUT: Duration = Duration::from_millis(3000);
/// How long a command waits for a sleeping node to wake up, unless the caller says otherwise.
pub const DEFAULT_WAKE_UP_WAIT: Duration = Duration::from_secs(0);
/// Retransmissions to a listening node that did not acknowledge.
pub const NO_ACK_RETRIES: u32 = 2;

/// Which security a command travels with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Security {
    /// As the node and command class require.
    #[default]
    Auto,
    None,
    /// This S2 class, whatever the node's highest is (the interview probes classes this way).
    S2(SecurityClass),
    /// The temporary keys of an S2 bootstrapping.
    S2Temporary,
    S0,
    /// S0 with the temporary all-zero key (the Network Key Set of an S0 inclusion).
    S0Temporary,
}

#[derive(Debug, Clone)]
pub struct SendOptions {
    pub security: Security,
    /// Ask for a Supervision Report (when the node supports Supervision).
    pub supervision: bool,
    pub priority: Priority,
    /// Do not retransmit after a missing acknowledgement (pings).
    pub no_retry: bool,
    /// For a sleeping node: how long to wait for it to wake up (0: fail at once if asleep).
    pub wake_up_wait: Duration,
    pub report_timeout: Duration,
    pub tx_options: u8,
    /// Skip the node's transaction lock (replies inside another transaction: nonces,
    /// supervision reports).
    pub unlocked: bool,
}

impl Default for SendOptions {
    fn default() -> Self {
        SendOptions {
            security: Security::Auto,
            supervision: false,
            priority: Priority::Normal,
            no_retry: false,
            wake_up_wait: DEFAULT_WAKE_UP_WAIT,
            report_timeout: REPORT_TIMEOUT,
            tx_options: tx_options::DEFAULT,
            unlocked: false,
        }
    }
}

impl SendOptions {
    pub fn handshake() -> Self {
        SendOptions {
            security: Security::None,
            priority: Priority::Handshake,
            unlocked: true,
            no_retry: true,
            ..Default::default()
        }
    }
    pub fn supervised() -> Self {
        SendOptions {
            supervision: true,
            ..Default::default()
        }
    }
    pub fn with_security(mut self, s: Security) -> Self {
        self.security = s;
        self
    }
    pub fn waiting(mut self, d: Duration) -> Self {
        self.wake_up_wait = d;
        self
    }
    pub fn priority(mut self, p: Priority) -> Self {
        self.priority = p;
        self
    }
    pub fn timeout(mut self, d: Duration) -> Self {
        self.report_timeout = d;
        self
    }
}

/// Supervision Report statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisionStatus {
    NoSupport,
    Working,
    Fail,
    Success,
    Other(u8),
}

impl SupervisionStatus {
    pub fn from_byte(b: u8) -> Self {
        match b {
            0x00 => SupervisionStatus::NoSupport,
            0x01 => SupervisionStatus::Working,
            0x02 => SupervisionStatus::Fail,
            0xFF => SupervisionStatus::Success,
            o => SupervisionStatus::Other(o),
        }
    }
}

/// The outcome of a command without a report.
#[derive(Debug, Clone)]
pub struct Sent {
    pub tx: Option<TxCallback>,
    /// When supervised: the node's answer and the remaining duration (Working).
    pub supervision: Option<(SupervisionStatus, u8)>,
}

/// What a report waiter matches: command and an optional extra test on the parameters.
pub type Matcher = Box<dyn Fn(u8, &[u8]) -> bool + Send>;

impl Driver {
    /// Sends a command; with `opts.supervision`, waits for the Supervision Report.
    pub async fn send(
        &self,
        node: u16,
        ep: u8,
        payload: Vec<u8>,
        opts: SendOptions,
    ) -> Result<Sent, DriverError> {
        let lock = self.node_lock(node);
        let _guard = if opts.unlocked {
            None
        } else {
            Some(lock.lock().await)
        };
        self.wait_awake(node, &opts).await?;
        let supervise = opts.supervision
            && self
                .with_node(node, |n| n.supports(0, id::SUPERVISION))
                .unwrap_or(false);
        if !supervise {
            let tx = self.transmit(node, ep, payload, &opts).await?;
            return Ok(Sent {
                tx: Some(tx),
                supervision: None,
            });
        }
        let session = self.next_supervision_session(node);
        let mut sup = vec![0x6C, 0x01, session & 0x3F, payload.len() as u8];
        sup.extend_from_slice(&payload);
        let rx = self.register(
            node,
            Some(ep),
            id::SUPERVISION,
            Box::new(move |cmd, p| cmd == 0x02 && p.first().is_some_and(|b| b & 0x3F == session & 0x3F)),
        )?;
        let tx = match self.transmit(node, ep, sup, &opts).await {
            Ok(tx) => tx,
            Err(e) => {
                self.unregister(node);
                return Err(e);
            }
        };
        match tokio::time::timeout(opts.report_timeout, rx).await {
            Ok(Ok((_, p))) => {
                let status = SupervisionStatus::from_byte(*p.get(1).unwrap_or(&0));
                let duration = *p.get(2).unwrap_or(&0);
                Ok(Sent {
                    tx: Some(tx),
                    supervision: Some((status, duration)),
                })
            }
            _ => {
                self.unregister(node);
                // Acknowledged but not confirmed: the command most likely arrived.
                Ok(Sent {
                    tx: Some(tx),
                    supervision: None,
                })
            }
        }
    }

    /// Sends a command and waits for the report `cc`/`cmd` (and `extra`) from the node; returns
    /// the report's parameters (after the command byte).
    pub async fn request(
        &self,
        node: u16,
        ep: u8,
        payload: Vec<u8>,
        cc: u16,
        cmd: u8,
        opts: SendOptions,
    ) -> Result<Vec<u8>, DriverError> {
        self.request_matching(node, ep, payload, cc, Box::new(move |c, _| c == cmd), opts)
            .await
            .map(|(_, p)| p)
    }

    pub async fn request_matching(
        &self,
        node: u16,
        ep: u8,
        payload: Vec<u8>,
        cc: u16,
        matcher: Matcher,
        opts: SendOptions,
    ) -> Result<(u8, Vec<u8>), DriverError> {
        let lock = self.node_lock(node);
        let _guard = if opts.unlocked {
            None
        } else {
            Some(lock.lock().await)
        };
        self.wait_awake(node, &opts).await?;
        let rx = self.register(node, Some(ep), cc, matcher)?;
        if let Err(e) = self.transmit(node, ep, payload, &opts).await {
            self.unregister(node);
            return Err(e);
        }
        match tokio::time::timeout(opts.report_timeout, rx).await {
            Ok(Ok(r)) => Ok(r),
            _ => {
                self.unregister(node);
                if let Some(n) = self.lock().nodes.get_mut(&node) {
                    n.stats.timeout_response += 1;
                }
                Err(DriverError::Timeout(format!(
                    "node {node} did not answer ({})",
                    zwsm_proto::cc::spec::cc_name(cc)
                )))
            }
        }
    }

    /// Registers a waiter for a report; it is removed when it fires or by `unregister`.
    pub(crate) fn register(
        &self,
        node: u16,
        ep: Option<u8>,
        cc: u16,
        matcher: Matcher,
    ) -> Result<oneshot::Receiver<(u8, Vec<u8>)>, DriverError> {
        let (tx, rx) = oneshot::channel();
        let mut s = self.lock();
        s.waiters.retain(|w| !w.tx.is_closed());
        if s.waiters.len() >= MAX_WAITERS {
            return Err(DriverError::Busy("too many requests wait for reports".into()));
        }
        s.waiters.push(Waiter {
            node,
            endpoint: ep,
            cc,
            matcher,
            tx,
        });
        Ok(rx)
    }

    /// Drops waiters whose receiver is gone.
    pub(crate) fn unregister(&self, _node: u16) {
        self.lock().waiters.retain(|w| !w.tx.is_closed());
    }

    /// Delivers a report to the first waiter it matches; true when one took it.
    pub(crate) fn deliver(&self, node: u16, ep: u8, cc: u16, cmd: u8, params: &[u8]) -> bool {
        let mut s = self.lock();
        let pos = s.waiters.iter().position(|w| {
            w.node == node
                && w.cc == cc
                && w.endpoint.is_none_or(|e| e == ep)
                && !w.tx.is_closed()
                && (w.matcher)(cmd, params)
        });
        match pos {
            Some(i) => {
                let w = s.waiters.swap_remove(i);
                let _ = w.tx.send((cmd, params.to_vec()));
                true
            }
            None => false,
        }
    }

    fn next_supervision_session(&self, node: u16) -> u8 {
        let mut s = self.lock();
        let e = s.supervision_session.entry(node).or_insert(0);
        *e = (*e + 1) & 0x3F;
        *e
    }

    /// For a sleeping node that is not awake: waits for its wake-up, or fails.
    async fn wait_awake(&self, node: u16, opts: &SendOptions) -> Result<(), DriverError> {
        let (exists, sleeps, status) = self
            .with_node(node, |n| (true, n.can_sleep(), n.status))
            .unwrap_or((false, false, NodeStatus::Unknown));
        if !exists {
            return Err(DriverError::UnknownNode(node));
        }
        if !sleeps || matches!(status, NodeStatus::Awake | NodeStatus::Unknown) {
            return Ok(());
        }
        if opts.wake_up_wait.is_zero() {
            return Err(DriverError::Timeout(format!("node {node} is asleep")));
        }
        let signal = self.wakeup_signal(node);
        let notified = signal.notified();
        if self
            .with_node(node, |n| n.status == NodeStatus::Awake)
            .unwrap_or(false)
        {
            return Ok(());
        }
        tokio::time::timeout(opts.wake_up_wait, notified)
            .await
            .map_err(|_| DriverError::Timeout(format!("node {node} did not wake up")))
    }

    /// Encapsulates and transmits one command (with retries after a missing acknowledgement).
    pub(crate) async fn transmit(
        &self,
        node: u16,
        ep: u8,
        payload: Vec<u8>,
        opts: &SendOptions,
    ) -> Result<TxCallback, DriverError> {
        if payload.is_empty() {
            return Err(DriverError::InvalidArgument("empty command".into()));
        }
        let cc = u16::from(payload[0]);
        let mut frame = payload;
        if ep > 0 {
            let mut mc = vec![0x60, 0x0D, 0x00, ep];
            mc.extend_from_slice(&frame);
            frame = mc;
        }
        let security = match opts.security {
            Security::Auto => self.security_for(node, ep, cc),
            other => other,
        };
        let attempts = if opts.no_retry { 1 } else { 1 + NO_ACK_RETRIES };
        let mut last = None;
        for attempt in 0..attempts {
            let wire = match security {
                Security::None | Security::Auto => frame.clone(),
                Security::S2(class) => self.s2_encapsulate(node, &frame, Some(class), opts).await?,
                Security::S2Temporary => self.s2_encapsulate(node, &frame, None, opts).await?,
                Security::S0 => self.s0_encapsulate(node, &frame, opts, false).await?,
                Security::S0Temporary => self.s0_encapsulate(node, &frame, opts, true).await?,
            };
            let tx = self.send_data(node, &wire, opts).await?;
            if tx.status.is_ok() {
                self.after_transmission(node, &tx);
                return Ok(tx);
            }
            debug!(node, attempt, status = ?tx.status, "transmission not acknowledged");
            last = Some(tx);
            if attempt + 1 < attempts {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        let status = last.as_ref().map(|t| t.status).unwrap_or(TxStatus::Fail);
        self.after_failure(node);
        Err(DriverError::Failed(format!(
            "node {node} did not acknowledge ({status:?})"
        )))
    }

    /// The security a command class needs to a node.
    fn security_for(&self, node: u16, ep: u8, cc: u16) -> Security {
        let s = self.lock();
        let Some(n) = s.nodes.get(&node) else {
            return Security::None;
        };
        if !n.is_secure(ep, cc) {
            return Security::None;
        }
        match n.highest_security_class() {
            Some(c) if c.is_s2() => Security::S2(c),
            Some(SecurityClass::S0Legacy) => Security::S0,
            _ => Security::None,
        }
    }

    /// One Send Data with its callback.
    pub(crate) async fn send_data(
        &self,
        node: u16,
        data: &[u8],
        opts: &SendOptions,
    ) -> Result<TxCallback, DriverError> {
        let t = self.controller().node_id_type();
        let frame = serialapi::send_data(t, node, data, opts.tx_options);
        let started = std::time::Instant::now();
        let reply = self
            .api()?
            .request(
                frame,
                Expect::ResponseThenCallback {
                    timeout: serial::SEND_DATA_CALLBACK_TIMEOUT,
                    until: None,
                },
                opts.priority,
                Session::Last,
            )
            .await?;
        let cb = TxCallback::parse(reply.last_callback())?;
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.stats.commands_tx += 1;
            let rtt = started.elapsed().as_secs_f64() * 1000.0;
            n.stats.rtt = Some(match n.stats.rtt {
                Some(prev) => prev * 0.75 + rtt * 0.25,
                None => rtt,
            });
            if let Some(r) = &cb.report {
                n.stats.lwr = Some(RouteStats {
                    repeaters: r.repeaters.clone(),
                    rssi: r.ack_rssi,
                    repeater_rssi: r.repeater_rssi.clone(),
                    protocol_data_rate: r.route_speed,
                });
                if r.ack_rssi.is_some() {
                    n.stats.rssi = r.ack_rssi;
                }
            }
        }
        Ok(cb)
    }

    fn after_transmission(&self, node: u16, _tx: &TxCallback) {
        let listening = self.with_node(node, |n| !n.can_sleep()).unwrap_or(false);
        if listening {
            self.set_status(node, NodeStatus::Alive);
        }
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.stats.last_seen = Some(now_ms());
        }
    }

    fn after_failure(&self, node: u16) {
        let sleeps = self.with_node(node, |n| n.can_sleep()).unwrap_or(false);
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.stats.commands_dropped_tx += 1;
        }
        self.set_status(
            node,
            if sleeps {
                NodeStatus::Asleep
            } else {
                NodeStatus::Dead
            },
        );
    }

    // --- S2 -----------------------------------------------------------------------------

    /// Wraps a command in an S2 Message Encapsulation, exchanging nonces first if no SPAN is
    /// established. `class` None: the temporary keys of a bootstrapping.
    async fn s2_encapsulate(
        &self,
        node: u16,
        payload: &[u8],
        class: Option<SecurityClass>,
        opts: &SendOptions,
    ) -> Result<Vec<u8>, DriverError> {
        let long_range = serialapi::is_long_range(node);
        // A SPAN with another class (or with the temporary keys) cannot be used.
        let established = self.lock().security.s2_span_class(node);
        if established.is_some() && established != Some(class) {
            self.lock().security.s2_reset(node);
        }
        let mut extensions = Vec::new();
        if self.lock().security.s2_span_class(node).is_none() {
            let remote = match self.lock().security.spans.get(&node) {
                Some(crate::security::Span::RemoteEi(ei)) => Some(*ei),
                _ => None,
            };
            let receiver_ei = match remote {
                Some(ei) => ei,
                None => self.s2_nonce_exchange(node, opts).await?,
            };
            let mut s = self.lock();
            let sender_ei = s.security.random16();
            if !s
                .security
                .s2_establish(node, class, long_range, &sender_ei, &receiver_ei)
            {
                return Err(DriverError::Failed(format!("no S2 key for {class:?}")));
            }
            extensions.push(Extension::span(&sender_ei));
        }
        let (home_id, own) = {
            let s = self.lock();
            (s.controller.home_id, s.controller.own_node_id)
        };
        let mut s = self.lock();
        let seq = s.security.next_sequence(node);
        let mut unencrypted = vec![seq, if extensions.is_empty() { 0 } else { 0x01 }];
        let n = extensions.len();
        for (i, e) in extensions.iter().enumerate() {
            e.encode(i + 1 < n, &mut unencrypted);
        }
        let msg_len = (2 + unencrypted.len() + payload.len() + sec::S2_TAG_LEN) as u16;
        let aad = sec::s2_aad(own, node, home_id, msg_len, &unencrypted);
        let (nonce, key) = s
            .security
            .s2_next_nonce(node, long_range)
            .ok_or_else(|| DriverError::Failed(format!("no S2 SPAN with node {node}")))?;
        drop(s);
        let mut ct = payload.to_vec();
        let tag = sec::ccm_encrypt(&key, &nonce, &aad, &mut ct)
            .ok_or_else(|| DriverError::Failed("S2 encryption failed".into()))?;
        let mut out = vec![0x9F, 0x03];
        out.extend_from_slice(&unencrypted);
        out.extend_from_slice(&ct);
        out.extend_from_slice(&tag);
        Ok(out)
    }

    /// Asks the node for a nonce (S2 Nonce Get) and returns its receiver entropy.
    async fn s2_nonce_exchange(&self, node: u16, opts: &SendOptions) -> Result<[u8; 16], DriverError> {
        let seq = self.lock().security.next_sequence(node);
        let rx = self.register(
            node,
            None,
            id::SECURITY_2,
            Box::new(|cmd, p| cmd == 0x02 && p.get(1).is_some_and(|f| f & 0x01 != 0) && p.len() >= 18),
        )?;
        let handshake = SendOptions {
            priority: Priority::Handshake,
            ..opts.clone()
        };
        if let Err(e) = self
            .send_data(node, &[0x9F, 0x01, seq], &handshake)
            .await
            .and_then(|tx| {
                if tx.status.is_ok() {
                    Ok(tx)
                } else {
                    Err(DriverError::Failed(format!(
                        "node {node} did not acknowledge the nonce request"
                    )))
                }
            })
        {
            self.unregister(node);
            return Err(e);
        }
        match tokio::time::timeout(NONCE_TIMEOUT, rx).await {
            Ok(Ok((_, p))) => {
                let mut ei = [0u8; 16];
                ei.copy_from_slice(&p[2..18]);
                Ok(ei)
            }
            _ => {
                self.unregister(node);
                Err(DriverError::Timeout(format!("node {node} sent no S2 nonce")))
            }
        }
    }

    // --- S0 -----------------------------------------------------------------------------

    async fn s0_encapsulate(
        &self,
        node: u16,
        payload: &[u8],
        opts: &SendOptions,
        temporary: bool,
    ) -> Result<Vec<u8>, DriverError> {
        if payload.len() > 26 {
            return Err(DriverError::Unsupported(
                "S0 commands longer than 26 bytes need sequencing".into(),
            ));
        }
        // The receiver's nonce.
        let rx = self.register(
            node,
            None,
            id::SECURITY,
            Box::new(|cmd, p| cmd == 0x80 && p.len() >= 8),
        )?;
        let handshake = SendOptions {
            priority: Priority::Handshake,
            ..opts.clone()
        };
        match self.send_data(node, &[0x98, 0x40], &handshake).await {
            Ok(tx) if tx.status.is_ok() => {}
            Ok(_) => {
                self.unregister(node);
                return Err(DriverError::Failed(format!(
                    "node {node} did not acknowledge the nonce request"
                )));
            }
            Err(e) => {
                self.unregister(node);
                return Err(e);
            }
        }
        let receiver_nonce: [u8; 8] = match tokio::time::timeout(NONCE_TIMEOUT, rx).await {
            Ok(Ok((_, p))) => {
                let mut n = [0u8; 8];
                n.copy_from_slice(&p[..8]);
                n
            }
            _ => {
                self.unregister(node);
                return Err(DriverError::Timeout(format!("node {node} sent no S0 nonce")));
            }
        };
        let (own, sender_nonce, keys) = {
            let mut s = self.lock();
            let own = s.controller.own_node_id;
            let r = s.security.random16();
            let mut sn = [0u8; 8];
            sn.copy_from_slice(&r[..8]);
            let keys = if temporary {
                let k = sec::S0Keys::derive(&[0u8; 16]);
                Some((k.enc, k.auth))
            } else {
                s.security.s0_keys().map(|k| (k.enc, k.auth))
            };
            (own, sn, keys)
        };
        let (enc, auth) = keys.ok_or_else(|| DriverError::Failed("no S0 network key".into()))?;
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(&sender_nonce);
        iv[8..].copy_from_slice(&receiver_nonce);
        let mut plain = vec![0x00];
        plain.extend_from_slice(payload);
        let ct = sec::s0_ofb(&enc, &iv, &plain);
        let mac = sec::s0_mac(&auth, &iv, 0x81, own as u8, node as u8, &ct);
        let mut out = vec![0x98, 0x81];
        out.extend_from_slice(&sender_nonce);
        out.extend_from_slice(&ct);
        out.push(receiver_nonce[0]);
        out.extend_from_slice(&mac);
        Ok(out)
    }

    /// Answers a node's S0 Nonce Get.
    pub(crate) fn reply_s0_nonce(&self, node: u16) {
        let nonce = self.lock().security.s0_new_nonce(node);
        let mut p = vec![0x98, 0x80];
        p.extend_from_slice(&nonce);
        self.spawn_reply(node, p);
    }

    /// Answers a node's S2 Nonce Get (or a failed decryption) with our entropy and SOS.
    pub(crate) fn reply_s2_nonce(&self, node: u16) {
        let (seq, ei) = {
            let mut s = self.lock();
            let seq = s.security.next_sequence(node);
            (seq, s.security.s2_local_ei(node))
        };
        let mut p = vec![0x9F, 0x02, seq, 0x01];
        p.extend_from_slice(&ei);
        self.spawn_reply(node, p);
    }

    /// Sends a handshake reply in its own task, bounded by the receive task limit.
    pub(crate) fn spawn_reply(&self, node: u16, payload: Vec<u8>) {
        let Ok(permit) = self.inner.rx_tasks.clone().try_acquire_owned() else {
            warn!(node, "too many replies pending; dropped one");
            return;
        };
        let d = self.clone();
        self.spawn(async move {
            let _permit = permit;
            if let Err(e) = d.send_data(node, &payload, &SendOptions::handshake()).await {
                debug!(node, error = %e, "handshake reply failed");
            }
        });
    }

    /// Sends a reply that needs the node's usual encapsulation (Supervision Report) in its own
    /// task, without the node's transaction lock.
    pub(crate) fn spawn_encapsulated_reply(&self, node: u16, ep: u8, payload: Vec<u8>, security: Security) {
        let Ok(permit) = self.inner.rx_tasks.clone().try_acquire_owned() else {
            warn!(node, "too many replies pending; dropped one");
            return;
        };
        let d = self.clone();
        self.spawn(async move {
            let _permit = permit;
            let opts = SendOptions {
                security,
                priority: Priority::Handshake,
                unlocked: true,
                no_retry: true,
                ..Default::default()
            };
            if let Err(e) = d.transmit(node, ep, payload, &opts).await {
                debug!(node, error = %e, "reply failed");
            }
        });
    }
}
