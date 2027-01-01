//! The kit's loop: one connection from the core at a time, the module's
//! current state for snapshots, and the stream of changes with cursors.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_base::{Data, Quality};
use homesm_protocol::rpc::Contents;
use homesm_protocol::transport::{Listener, ServerStream, ws_server};
use homesm_protocol::{
    Availability, Cursor, Device, Empty, Events, Gap, GapReason, Health, HelloParams, HelloResult,
    InventoryChanged, InventorySnapshot, MAX_COMMANDS, MAX_READINGS, ModuleInfo, PROTOCOL, Reading, Received,
    RpcError, ShutdownParams, SubscribeParams, ValuesChanged, ValuesSnapshot, ValuesSnapshotParams, code,
    method, rpc,
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::{Args, Note, Request};

/// Set by a [`crate::Notifier`] whose queue was full: changes were lost.
pub(crate) static OVERFLOW: AtomicBool = AtomicBool::new(false);

/// Changes kept for a core that subscribes from an older cursor.
const REPLAY_BYTES: usize = 256 * 1024;
/// How long readings are collected before they are sent.
const BATCH: Duration = Duration::from_millis(100);
/// How often live values (a radar's positions) go out at most: the latest
/// of each, 5 times a second ([`homesm_base::catalogue::LIVE_EVERY_MS`]).
const LIVE_EVERY: Duration = Duration::from_millis(homesm_base::catalogue::LIVE_EVERY_MS);

type Ws = WebSocketStream<ServerStream>;
type Key = (String, String, String, String);

pub struct Runner {
    info: ModuleInfo,
    notes: mpsc::Receiver<Note>,
    requests: mpsc::Sender<Request>,
    devices: BTreeMap<String, Device>,
    readings: HashMap<Key, Reading>,
    health: Health,
    session: String,
    seq: u64,
    subscribed: bool,
    batch: Vec<Reading>,
    flush_at: Option<Instant>,
    /// When readings were last sent: a reading that comes after a quiet
    /// spell goes out at once, so a lone report is not delayed.
    last_flush: Instant,
    /// Live readings held back, the latest of each value: at most one per
    /// live value of the module's devices.
    live: BTreeMap<Key, Reading>,
    /// When the held live readings go out, and when live readings last did.
    live_at: Option<Instant>,
    last_live: Instant,
    /// Sent changes with their sequence numbers, newest last.
    replay: VecDeque<(u64, String)>,
    replay_bytes: usize,
    commands: HashSet<String>,
    out: mpsc::Sender<String>,
    out_rx: Option<mpsc::Receiver<String>>,
    /// Commands the module refused, to be released from `commands` (at
    /// most 64 waiting).
    refused: mpsc::Sender<String>,
    refused_rx: Option<mpsc::Receiver<String>>,
    /// Whether a core is subscribed, for a module that watches it.
    core: watch::Sender<bool>,
    /// The later values the connected core reads (`hello`'s `reads`).
    reads: watch::Sender<Vec<String>>,
}

impl Runner {
    pub(crate) fn new(
        info: ModuleInfo,
        notes: mpsc::Receiver<Note>,
        requests: mpsc::Sender<Request>,
    ) -> Self {
        let (out, out_rx) = mpsc::channel(256);
        let (refused, refused_rx) = mpsc::channel(64);
        Runner {
            info,
            notes,
            requests,
            devices: BTreeMap::new(),
            readings: HashMap::new(),
            health: Health::starting(),
            session: homesm_base::ids::random(12),
            seq: 0,
            subscribed: false,
            batch: Vec::new(),
            flush_at: None,
            last_flush: Instant::now().checked_sub(BATCH).unwrap_or_else(Instant::now),
            live: BTreeMap::new(),
            live_at: None,
            last_live: Instant::now()
                .checked_sub(LIVE_EVERY)
                .unwrap_or_else(Instant::now),
            replay: VecDeque::new(),
            replay_bytes: 0,
            commands: HashSet::new(),
            out,
            out_rx: Some(out_rx),
            refused,
            refused_rx: Some(refused_rx),
            core: watch::Sender::new(false),
            reads: watch::Sender::new(Vec::new()),
        }
    }

    /// The later values the connected core said in `hello` that it reads
    /// (`HelloParams::reads`, such as [`homesm_protocol::reads::STORED`]):
    /// a module that sends one only to a core that reads it watches this.
    /// Empty until a core says hello, and for a core that lists none.
    pub fn core_reads(&self) -> watch::Receiver<Vec<String>> {
        self.reads.subscribe()
    }

    /// Whether a core is subscribed: true from its `subscribe` until its
    /// connection ends. For a module that should do nothing while no core
    /// listens (one a service manager keeps running while the home has it
    /// turned off); other modules need not ask.
    pub fn core_subscribed(&self) -> watch::Receiver<bool> {
        self.core.subscribe()
    }

    fn set_subscribed(&mut self, on: bool) {
        self.subscribed = on;
        self.core.send_if_modified(|was| std::mem::replace(was, on) != on);
    }

    /// Like [`Runner::answer_later`] for a command: one the module refuses
    /// is no longer counted as in progress.
    fn answer_command(&self, id: u64, op: String, rx: oneshot::Receiver<Result<(), RpcError>>) {
        let out = self.out.clone();
        let refused = self.refused.clone();
        tokio::spawn(async move {
            let (line, accepted) = match tokio::time::timeout(Duration::from_millis(5_000), rx).await {
                Ok(Ok(Ok(()))) => (rpc::response(id, &json!({ "op": op, "accepted": true })), true),
                Ok(Ok(Err(e))) => (rpc::error(Some(id), &e), false),
                Ok(Err(_)) => (
                    rpc::error(
                        Some(id),
                        &RpcError::new(code::INTERNAL, "the module dropped the request"),
                    ),
                    false,
                ),
                Err(_) => (
                    rpc::error(
                        Some(id),
                        &RpcError::new(code::BUSY, "the module did not answer in time"),
                    ),
                    false,
                ),
            };
            if !accepted {
                let _ = refused.send(op).await;
            }
            let _ = out.send(line).await;
        });
    }

    fn cursor(&self) -> Cursor {
        Cursor {
            session: self.session.clone(),
            seq: self.seq,
        }
    }

    /// Serves the core until it asks the module to shut down.
    pub async fn run(mut self, args: &Args) -> io::Result<()> {
        let mut listener = Listener::bind(&args.endpoint)?;
        tracing::info!("listening on {}", args.endpoint);
        let mut out_rx = self
            .out_rx
            .take()
            .ok_or_else(|| io::Error::other("the runner runs once"))?;
        let mut refused_rx = self
            .refused_rx
            .take()
            .ok_or_else(|| io::Error::other("the runner runs once"))?;
        let mut conn: Option<Ws> = None;
        loop {
            let flush_at = self.flush_at;
            let live_at = self.live_at;
            // Biased: what the module reported is taken before the answers
            // to requests, so an answer never overtakes a change it caused.
            tokio::select! {
                biased;
                note = self.notes.recv() => match note {
                    Some(note) => self.apply(note, &mut conn).await,
                    None => break,
                },
                Some(op) = refused_rx.recv() => {
                    self.commands.remove(&op);
                }
                Some(line) = out_rx.recv() => {
                    // Readings collected so far go out before the answer,
                    // the live ones held back among them.
                    self.release_live(&mut conn).await;
                    self.flush(&mut conn).await;
                    send(&mut conn, line).await;
                }
                accepted = listener.accept(args.core_uid) => match accepted {
                    Ok(stream) => match ws_server(stream).await {
                        Ok(ws) => {
                            if let Some(mut old) = conn.take() {
                                let _ = old.close(None).await;
                            }
                            tracing::info!("the core connected");
                            self.set_subscribed(false);
                            conn = Some(ws);
                        }
                        Err(e) => tracing::warn!("a connection failed its handshake: {e}"),
                    },
                    Err(e) => {
                        tracing::warn!("accepting a connection failed: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                },
                msg = next_message(&mut conn) => match msg {
                    Some(Ok(Message::Text(text))) => {
                        if self.handle(text.as_str(), &mut conn).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        tracing::info!("the core disconnected");
                        conn = None;
                        self.set_subscribed(false);
                    }
                    Some(Ok(_)) => {}
                },
                _ = sleep_until(flush_at) => self.flush(&mut conn).await,
                _ = sleep_until(live_at) => self.release_live(&mut conn).await,
            }
            // A connection a failed send ended has no core subscribed.
            if conn.is_none() && self.subscribed {
                self.set_subscribed(false);
            }
            // A loss is reported to a subscribed core; before one subscribes
            // it waits, and is reported right after the subscription.
            if self.subscribed && OVERFLOW.swap(false, Ordering::Relaxed) {
                self.gap(GapReason::Overflow, &mut conn).await;
            }
        }
        self.flush(&mut conn).await;
        if let Some(mut ws) = conn {
            let _ = ws.close(None).await;
        }
        Ok(())
    }

    /// Answers one message from the core. Returns true when the module is to
    /// shut down.
    async fn handle(&mut self, text: &str, conn: &mut Option<Ws>) -> bool {
        let msg = match Received::parse(text) {
            Ok(m) => m,
            Err(e) => {
                send(conn, rpc::error(None, &e)).await;
                return false;
            }
        };
        let Received::Request { id, method, params } = msg else {
            return false;
        };
        match method.as_ref() {
            method::HELLO => {
                let answer = match params.read::<HelloParams>() {
                    Ok(p) if p.protocols.contains(&PROTOCOL) => {
                        let reads = p.reads.clone();
                        self.reads.send_if_modified(|was| {
                            let changed = *was != reads;
                            *was = reads;
                            changed
                        });
                        rpc::response(id, &HelloResult::new(PROTOCOL, self.info.clone()))
                    }
                    Ok(p) => rpc::error(
                        Some(id),
                        &RpcError::new(
                            code::NOT_READY,
                            format!("no protocol in common: core {:?}, module {PROTOCOL}", p.protocols),
                        ),
                    ),
                    Err(e) => rpc::error(Some(id), &RpcError::new(code::INVALID_PARAMS, e.to_string())),
                };
                send(conn, answer).await;
            }
            method::HEALTH => send(conn, rpc::response(id, &self.health)).await,
            method::INVENTORY_SNAPSHOT => {
                self.flush(conn).await;
                let snap = InventorySnapshot {
                    cursor: self.cursor(),
                    devices: self.devices.values().cloned().collect(),
                };
                send(conn, rpc::response(id, &snap)).await;
            }
            method::VALUES_SNAPSHOT => {
                self.flush(conn).await;
                let p: ValuesSnapshotParams = params.read().unwrap_or_default();
                let filter: Option<HashSet<String>> = p.devices.map(|d| d.into_iter().collect());
                let mut readings: Vec<Reading> = self
                    .readings
                    .values()
                    .filter(|r| filter.as_ref().is_none_or(|f| f.contains(&r.device)))
                    .cloned()
                    .collect();
                readings.sort_by(|a, b| {
                    (&a.device, &a.part, &a.capability, &a.value).cmp(&(
                        &b.device,
                        &b.part,
                        &b.capability,
                        &b.value,
                    ))
                });
                send(
                    conn,
                    rpc::response(
                        id,
                        &ValuesSnapshot {
                            cursor: self.cursor(),
                            readings,
                        },
                    ),
                )
                .await;
            }
            method::SUBSCRIBE => {
                let p: SubscribeParams = params.read().unwrap_or_default();
                send(conn, rpc::response(id, &Empty {})).await;
                self.set_subscribed(true);
                self.flush(conn).await;
                match p.from {
                    None => {}
                    Some(from) if from.session != self.session => self.gap(GapReason::Restarted, conn).await,
                    Some(from) if from.seq >= self.seq => {}
                    Some(from) => {
                        let oldest = self.replay.front().map(|(s, _)| *s).unwrap_or(u64::MAX);
                        if oldest <= from.seq + 1 {
                            let lines: Vec<String> = self
                                .replay
                                .iter()
                                .filter(|(s, _)| *s > from.seq)
                                .map(|(_, l)| l.clone())
                                .collect();
                            for l in lines {
                                send(conn, l).await;
                            }
                        } else {
                            self.gap(GapReason::UnknownCursor, conn).await;
                        }
                    }
                }
                let health = rpc::notification(method::HEALTH_CHANGED, &self.health);
                send(conn, health).await;
            }
            method::COMMAND => {
                let params = match params.read::<homesm_protocol::CommandParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if !self.devices.contains_key(&params.device) {
                    return self
                        .refuse(
                            id,
                            code::UNKNOWN_DEVICE,
                            format!("no device {}", params.device),
                            conn,
                        )
                        .await;
                }
                if self.commands.len() >= MAX_COMMANDS {
                    return self
                        .refuse(id, code::LIMIT, "64 commands are in progress".into(), conn)
                        .await;
                }
                let op = params.op.clone();
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::Command { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.commands.insert(op.clone());
                self.answer_command(id, op, rx);
            }
            method::OPERATION_START => {
                let params = match params.read::<homesm_protocol::OperationStartParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                let op = params.op.clone();
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::OperationStart { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({ "op": op, "accepted": true }), 5_000);
            }
            method::OPERATION_CANCEL => {
                let op = text_of(&params, "op");
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::OperationCancel { op, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({}), 5_000);
            }
            method::SETUP_START => {
                let params = match params.read::<homesm_protocol::SetupStartParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::SetupStart { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::SETUP_STEP => {
                let params = match params.read::<homesm_protocol::SetupStepParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::SetupStep { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::DEVICE_REMOVE => {
                let device = text_of(&params, "device");
                if !self.devices.contains_key(&device) {
                    return self
                        .refuse(id, code::UNKNOWN_DEVICE, format!("no device {device}"), conn)
                        .await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::RemoveDevice { device, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({}), 5_000);
            }
            method::DEVICE_REFRESH => {
                let device = text_of(&params, "device");
                if !self.devices.contains_key(&device) {
                    return self
                        .refuse(id, code::UNKNOWN_DEVICE, format!("no device {device}"), conn)
                        .await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::RefreshDevice { device, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({}), 5_000);
            }
            method::DEVICE_REPLACED => {
                let params = match params.read::<homesm_protocol::DeviceReplacedParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if let Some(d) = [&params.old, &params.new]
                    .into_iter()
                    .find(|d| !self.devices.contains_key(*d))
                {
                    let msg = format!("no device {d}");
                    return self.refuse(id, code::UNKNOWN_DEVICE, msg, conn).await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::DeviceReplaced { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({}), 5_000);
            }
            method::FIRMWARE_CHECK => {
                let params = match params.read::<homesm_protocol::FirmwareCheckParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if let Some(d) = params.device.as_ref().filter(|d| !self.devices.contains_key(*d)) {
                    let msg = format!("no device {d}");
                    return self.refuse(id, code::UNKNOWN_DEVICE, msg, conn).await;
                }
                let op = params.op.clone();
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::FirmwareCheck { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({ "op": op, "accepted": true }), 5_000);
            }
            method::LIBRARY_BROWSE => {
                let params = match params.read::<homesm_protocol::LibraryBrowseParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if !self.devices.contains_key(&params.device) {
                    let msg = format!("no device {}", params.device);
                    return self.refuse(id, code::UNKNOWN_DEVICE, msg, conn).await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::LibraryBrowse { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::WEATHER_FORECAST => {
                let params = match params.read::<homesm_protocol::WeatherForecastParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if let Err(e) = params.span() {
                    return self.refuse(id, code::INVALID_PARAMS, e, conn).await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::WeatherForecast { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::CALENDAR_RANGE => {
                let params = match params.read::<homesm_protocol::CalendarRangeParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if !self.devices.contains_key(&params.calendar) {
                    let msg = format!("no calendar {}", params.calendar);
                    return self.refuse(id, code::UNKNOWN_DEVICE, msg, conn).await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::CalendarRange { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::CALENDAR_WATCH => {
                let params = match params.read::<homesm_protocol::CalendarWatchParams>() {
                    Ok(p) if !p.calendars.is_empty() && p.calendars.len() <= homesm_protocol::MAX_WATCH => p,
                    Ok(_) => {
                        let msg = format!("1 to {} calendars", homesm_protocol::MAX_WATCH);
                        return self.refuse(id, code::INVALID_PARAMS, msg, conn).await;
                    }
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::CalendarWatch { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({}), 5_000);
            }
            method::CALENDAR_CONFIGURE => {
                let params = match params.read::<homesm_protocol::CalendarConfigureParams>() {
                    Ok(p) => p,
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                if !self.devices.contains_key(&params.calendar) {
                    let msg = format!("no calendar {}", params.calendar);
                    return self.refuse(id, code::UNKNOWN_DEVICE, msg, conn).await;
                }
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::CalendarConfigure { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_later(id, rx, json!({}), 5_000);
            }
            method::CALENDAR_HANDOVER => {
                let params = match params.read::<homesm_protocol::CalendarHandoverParams>() {
                    Ok(p) if p.drop.len() <= homesm_protocol::MAX_HANDOVER => p,
                    Ok(_) => {
                        let msg = format!("at most {} entries", homesm_protocol::MAX_HANDOVER);
                        return self.refuse(id, code::INVALID_PARAMS, msg, conn).await;
                    }
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::CalendarHandover { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::CALENDAR_ADOPT => {
                let params = match params.read::<homesm_protocol::CalendarAdoptParams>() {
                    Ok(p) if !p.entries.is_empty() && p.entries.len() <= homesm_protocol::MAX_HANDOVER => p,
                    Ok(_) => {
                        let msg = format!("1 to {} entries", homesm_protocol::MAX_HANDOVER);
                        return self.refuse(id, code::INVALID_PARAMS, msg, conn).await;
                    }
                    Err(e) => return self.refuse(id, code::INVALID_PARAMS, e.to_string(), conn).await,
                };
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::CalendarAdopt { params, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 5_000);
            }
            method::BACKUP => {
                let folder = text_of(&params, "folder").into();
                let (tx, rx) = oneshot::channel();
                if self
                    .requests
                    .try_send(Request::Backup { folder, reply: tx })
                    .is_err()
                {
                    return self
                        .refuse(id, code::BUSY, "the module is busy".into(), conn)
                        .await;
                }
                self.answer_value_later(id, rx, 60_000);
            }
            method::SHUTDOWN => {
                let params: ShutdownParams = params.read().unwrap_or_default();
                send(conn, rpc::response(id, &Empty {})).await;
                let _ = self
                    .requests
                    .send(Request::Shutdown {
                        reason: params.reason,
                    })
                    .await;
                // The module saves what it must and drops its request channel.
                let _ = tokio::time::timeout(Duration::from_secs(5), self.requests.closed()).await;
                return true;
            }
            other => {
                let e = RpcError::new(code::METHOD_NOT_FOUND, format!("unknown method {other}"));
                send(conn, rpc::error(Some(id), &e)).await;
            }
        }
        false
    }

    async fn refuse(&mut self, id: u64, code: i32, message: String, conn: &mut Option<Ws>) -> bool {
        send(conn, rpc::error(Some(id), &RpcError::new(code, message))).await;
        false
    }

    /// Sends `ok` as the result once the module accepts, or its error.
    fn answer_later(&self, id: u64, rx: oneshot::Receiver<Result<(), RpcError>>, ok: Value, timeout_ms: u64) {
        let out = self.out.clone();
        tokio::spawn(async move {
            let line = match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
                Ok(Ok(Ok(()))) => rpc::response(id, &ok),
                Ok(Ok(Err(e))) => rpc::error(Some(id), &e),
                Ok(Err(_)) => rpc::error(
                    Some(id),
                    &RpcError::new(code::INTERNAL, "the module dropped the request"),
                ),
                Err(_) => rpc::error(
                    Some(id),
                    &RpcError::new(code::BUSY, "the module did not answer in time"),
                ),
            };
            let _ = out.send(line).await;
        });
    }

    fn answer_value_later<T: Serialize + Send + 'static>(
        &self,
        id: u64,
        rx: oneshot::Receiver<Result<T, RpcError>>,
        timeout_ms: u64,
    ) {
        let out = self.out.clone();
        tokio::spawn(async move {
            let line = match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
                Ok(Ok(Ok(v))) => rpc::response(id, &v),
                Ok(Ok(Err(e))) => rpc::error(Some(id), &e),
                Ok(Err(_)) => rpc::error(
                    Some(id),
                    &RpcError::new(code::INTERNAL, "the module dropped the request"),
                ),
                Err(_) => rpc::error(
                    Some(id),
                    &RpcError::new(code::BUSY, "the module did not answer in time"),
                ),
            };
            let _ = out.send(line).await;
        });
    }

    async fn apply(&mut self, note: Note, conn: &mut Option<Ws>) {
        match note {
            Note::Device(device) => {
                self.flush(conn).await;
                let id = device.device.clone();
                let added = !self.devices.contains_key(&id);
                if !added && self.devices.get(&id) == Some(&device) {
                    return;
                }
                let back = device.availability == Availability::Online
                    && self
                        .devices
                        .get(&id)
                        .is_some_and(|d| d.availability != Availability::Online);
                if back {
                    self.back(&id);
                }
                self.devices.insert(id, (*device).clone());
                let mut change = self.inventory_change();
                if added {
                    change.added.push(*device);
                } else {
                    change.updated.push(*device);
                }
                self.emit(method::INVENTORY_CHANGED, &change, conn).await;
            }
            Note::Removed(id) => {
                self.flush(conn).await;
                if self.devices.remove(&id).is_some() {
                    self.readings.retain(|k, _| k.0 != id);
                    let mut change = self.inventory_change();
                    change.removed.push(id);
                    self.emit(method::INVENTORY_CHANGED, &change, conn).await;
                }
            }
            Note::Reconnect(id, reconnect) => {
                let Some(dev) = self.devices.get_mut(&id) else {
                    return;
                };
                if dev.reconnect == reconnect {
                    return;
                }
                dev.reconnect = reconnect;
                let dev = dev.clone();
                self.flush(conn).await;
                let mut change = self.inventory_change();
                change.updated.push(dev);
                self.emit(method::INVENTORY_CHANGED, &change, conn).await;
            }
            Note::Availability(id, availability) => {
                let Some(dev) = self.devices.get_mut(&id) else {
                    return;
                };
                if dev.availability == availability {
                    return;
                }
                dev.availability = availability;
                let dev = dev.clone();
                self.flush(conn).await;
                let mut change = self.inventory_change();
                change.updated.push(dev);
                self.emit(method::INVENTORY_CHANGED, &change, conn).await;
                if availability == Availability::Offline {
                    // The core is told the values cannot be had now; the kit
                    // keeps what the device last said, for when it is back.
                    let now = homesm_base::time::now_ms();
                    let gone: Vec<Reading> = self
                        .readings
                        .values_mut()
                        .filter(|r| r.device == id)
                        .map(|r| {
                            r.quality = Quality::Unavailable;
                            let mut sent = r.clone();
                            sent.data = Data::Null;
                            sent.at = now;
                            sent
                        })
                        .collect();
                    for r in gone {
                        self.push_reading(r, conn).await;
                    }
                } else if availability == Availability::Online {
                    self.back(&id);
                }
            }
            Note::Reading(r) => {
                if !self.devices.contains_key(&r.device) {
                    return;
                }
                let key = (
                    r.device.clone(),
                    r.part.clone(),
                    r.capability.clone(),
                    r.value.clone(),
                );
                self.readings.insert(key, (*r).clone());
                self.push_reading(*r, conn).await;
            }
            Note::Event(e) => {
                self.flush(conn).await;
                let events = Events {
                    cursor: self.next_cursor(),
                    events: vec![*e],
                };
                self.emit(method::EVENTS, &events, conn).await;
            }
            Note::Operation(op) => {
                if op.state.is_final() {
                    self.commands.remove(&op.op);
                }
                self.flush(conn).await;
                if self.subscribed {
                    send(conn, rpc::notification(method::OPERATION_UPDATED, &op)).await;
                }
            }
            Note::Health(h) => {
                if h == self.health {
                    return;
                }
                self.health = h;
                if self.subscribed {
                    send(conn, rpc::notification(method::HEALTH_CHANGED, &self.health)).await;
                }
            }
            Note::CalendarHorizon(h) => {
                // No cursor: a horizon lost on the way shows as a version the
                // core did not expect, and the core asks calendar.range.
                self.flush(conn).await;
                if self.subscribed {
                    send(conn, rpc::notification(method::CALENDAR_HORIZON, &h)).await;
                }
            }
            Note::CalendarState(st) => {
                if self.subscribed {
                    send(conn, rpc::notification(method::CALENDAR_STATE, &st)).await;
                }
            }
            Note::SetupUpdated(step) => {
                if self.subscribed {
                    send(conn, rpc::notification(method::SETUP_UPDATED, &step)).await;
                }
            }
        }
    }

    /// A device is back: what it said before it went away is its last known
    /// state until it reports again, as the core keeps it.
    fn back(&mut self, device: &str) {
        for r in self.readings.values_mut().filter(|r| r.device == device) {
            if r.quality == Quality::Unavailable {
                r.quality = Quality::Stale;
            }
        }
    }

    async fn push_reading(&mut self, r: Reading, conn: &mut Option<Ws>) {
        // A live value waits for its turn, the latest of each kept: a
        // device's positions go out at most every LIVE_EVERY.
        if homesm_base::catalogue::is_live(&r.capability, &r.value) {
            let key = (
                r.device.clone(),
                r.part.clone(),
                r.capability.clone(),
                r.value.clone(),
            );
            self.live.insert(key, r);
            if self.live_at.is_none() {
                let at = self.last_live + LIVE_EVERY;
                if at <= Instant::now() {
                    self.release_live(conn).await;
                } else {
                    self.live_at = Some(at);
                }
            }
            return;
        }
        self.batch.push(r);
        let quiet = self.flush_at.is_none() && self.last_flush.elapsed() >= BATCH;
        if self.batch.len() >= MAX_READINGS || quiet {
            self.flush(conn).await;
        } else if self.flush_at.is_none() {
            self.flush_at = Some(self.last_flush + BATCH);
        }
    }

    /// Sends the live readings held back, with any others collected.
    async fn release_live(&mut self, conn: &mut Option<Ws>) {
        self.live_at = None;
        self.last_live = Instant::now();
        if self.live.is_empty() {
            return;
        }
        let held = std::mem::take(&mut self.live);
        self.batch.extend(held.into_values());
        self.flush(conn).await;
    }

    async fn flush(&mut self, conn: &mut Option<Ws>) {
        self.flush_at = None;
        if self.batch.is_empty() {
            return;
        }
        self.last_flush = Instant::now();
        let mut readings = std::mem::take(&mut self.batch);
        while !readings.is_empty() {
            let later = readings.split_off(readings.len().min(MAX_READINGS));
            let cursor = self.next_cursor();
            self.emit(method::VALUES_CHANGED, &ValuesChanged { cursor, readings }, conn)
                .await;
            readings = later;
        }
    }

    /// The cursor of the next change that carries one.
    fn next_cursor(&mut self) -> Cursor {
        self.seq += 1;
        self.cursor()
    }

    /// A change of the inventory to fill in, with its cursor.
    fn inventory_change(&mut self) -> InventoryChanged {
        InventoryChanged {
            cursor: self.next_cursor(),
            added: Vec::new(),
            updated: Vec::new(),
            removed: Vec::new(),
        }
    }

    /// Sends a change that carries the cursor just taken ([`Self::next_cursor`]),
    /// and keeps it for replay.
    async fn emit(&mut self, method: &str, change: &impl Serialize, conn: &mut Option<Ws>) {
        let line = rpc::notification(method, change);
        self.replay_bytes += line.len();
        self.replay.push_back((self.seq, line.clone()));
        while self.replay_bytes > REPLAY_BYTES {
            match self.replay.pop_front() {
                Some((_, l)) => self.replay_bytes -= l.len(),
                None => break,
            }
        }
        if self.subscribed {
            send(conn, line).await;
        }
    }

    async fn gap(&mut self, reason: GapReason, conn: &mut Option<Ws>) {
        send(conn, rpc::notification(method::GAP, &Gap { reason })).await;
    }
}

/// A text field of a request's `params`; empty when it is not there.
fn text_of(params: &Contents, field: &str) -> String {
    let params: Value = params.read().unwrap_or_default();
    params[field].as_str().unwrap_or_default().to_owned()
}

async fn next_message(
    conn: &mut Option<Ws>,
) -> Option<Result<Message, tokio_tungstenite::tungstenite::Error>> {
    match conn {
        Some(ws) => ws.next().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn send(conn: &mut Option<Ws>, line: String) {
    if let Some(ws) = conn
        && ws.send(Message::text(line)).await.is_err()
    {
        *conn = None;
    }
}
