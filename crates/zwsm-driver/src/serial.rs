//! The Serial API layer: requests go to the module one at a time, by priority; their responses
//! and callbacks are matched by function ID and session (callback) ID; everything else the
//! module sends (received commands, application updates, restarts, callbacks of long processes)
//! goes to the driver.

use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tracing::{debug, warn};
use zwsm_proto::frame::{DataFrame, FrameType};
use zwsm_proto::func;
use zwsm_proto::serialapi;

use crate::link::{AckMode, LinkError, LinkHandle};

/// How long the module may take to answer a request with its response frame.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
/// A transmission whose callback has not come after this long is aborted (Send Data Abort).
pub const SEND_DATA_ABORT_AFTER: Duration = Duration::from_secs(20);
/// After the abort, the module gets this much longer to deliver the callback.
pub const SEND_DATA_CALLBACK_TIMEOUT: Duration = Duration::from_secs(30);
/// Other callbacks (routes, neighbor updates, NVM) may take longer.
pub const LONG_CALLBACK_TIMEOUT: Duration = Duration::from_secs(65);
/// Requests in a row that the module neither acknowledged nor answered, with nothing else heard
/// from it, after which the connection is given up and opened again.
pub const SILENT_REQUESTS: u32 = 3;
/// Requests waiting for the module.
pub const QUEUE_LIMIT: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// Polls and background work.
    Background = 0,
    Normal = 1,
    /// Network management.
    Controller = 2,
    /// Security handshakes (nonces) that the other side waits for.
    Handshake = 3,
}

/// What a request expects back.
#[derive(Debug, Clone, Copy)]
pub enum Expect {
    /// Only the ACK.
    Ack,
    /// The ACK may never come (the module restarts).
    AckOptional,
    Response,
    /// A callback with the session ID in its first byte; with `until`, every callback is collected
    /// until one whose status byte (the second) satisfies it.
    Callback {
        timeout: Duration,
        until: Option<fn(u8) -> bool>,
    },
    /// A response (refusal when its first byte is 0), then the callback.
    ResponseThenCallback {
        timeout: Duration,
        until: Option<fn(u8) -> bool>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Link(LinkError),
    /// No response within the response time.
    ResponseTimeout,
    /// No callback within its time.
    CallbackTimeout,
    /// The module answered the request with a refusal (response status 0).
    Refused,
    /// The queue is full.
    Busy,
    /// The driver stopped.
    Stopped,
    /// The module does not support this function.
    Unsupported(u8),
    Parse(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Link(e) => e.fmt(f),
            ApiError::ResponseTimeout => f.write_str("the module did not respond in time"),
            ApiError::CallbackTimeout => f.write_str("the module did not report the outcome in time"),
            ApiError::Refused => f.write_str("the module refused the request"),
            ApiError::Busy => f.write_str("too many requests are waiting for the module"),
            ApiError::Stopped => f.write_str("the driver stopped"),
            ApiError::Unsupported(fid) => {
                write!(
                    f,
                    "the module does not support {} (0x{fid:02x})",
                    func::name(*fid)
                )
            }
            ApiError::Parse(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<serialapi::ParseError> for ApiError {
    fn from(e: serialapi::ParseError) -> Self {
        ApiError::Parse(e.to_string())
    }
}

/// Where a request's session ID goes in its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    None,
    /// Appended as the last byte (most requests).
    Last,
    /// Inserted at this index (Add Node with a DSK).
    At(usize),
}

/// What came back for a request.
#[derive(Debug, Default, Clone)]
pub struct Reply {
    /// The session ID the request carried (0: none).
    pub session: u8,
    pub response: Option<Vec<u8>>,
    pub callbacks: Vec<Vec<u8>>,
}

impl Reply {
    pub fn response(&self) -> &[u8] {
        self.response.as_deref().unwrap_or(&[])
    }

    pub fn last_callback(&self) -> &[u8] {
        self.callbacks.last().map(Vec::as_slice).unwrap_or(&[])
    }
}

struct Job {
    priority: Priority,
    seq: u64,
    frame: DataFrame,
    expect: Expect,
    session: Session,
    done: oneshot::Sender<Result<Reply, ApiError>>,
}

impl PartialEq for Job {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}
impl Eq for Job {}
impl PartialOrd for Job {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for Job {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // Higher priority first, then first come first served.
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// Something the module sent that no request was waiting for.
#[derive(Debug, Clone)]
pub enum Unsolicited {
    Frame(DataFrame),
}

#[derive(Debug, Default)]
pub struct ApiStats {
    pub response_timeouts: AtomicU64,
    pub callback_timeouts: AtomicU64,
    pub aborts: AtomicU64,
}

#[derive(Clone)]
pub struct SerialApi {
    tx: mpsc::Sender<Job>,
    seq: Arc<AtomicU64>,
    pub stats: Arc<ApiStats>,
    pub link: LinkHandle,
}

impl SerialApi {
    /// Sends a request and waits for what it expects. The Serial API task chooses the session ID
    /// and puts it where `session` says.
    pub async fn request(
        &self,
        frame: DataFrame,
        expect: Expect,
        priority: Priority,
        session: Session,
    ) -> Result<Reply, ApiError> {
        let (done, wait) = oneshot::channel();
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let job = Job {
            priority,
            seq,
            frame,
            expect,
            session,
            done,
        };
        self.tx.try_send(job).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => ApiError::Busy,
            mpsc::error::TrySendError::Closed(_) => ApiError::Stopped,
        })?;
        wait.await.map_err(|_| ApiError::Stopped)?
    }

    pub async fn call(&self, frame: DataFrame) -> Result<Vec<u8>, ApiError> {
        let r = self
            .request(frame, Expect::Response, Priority::Normal, Session::None)
            .await?;
        Ok(r.response.unwrap_or_default())
    }
}

/// Starts the Serial API task over a link. Frames from the link come in through `from_link`;
/// unsolicited ones go out through `unsolicited`.
pub fn spawn(
    link: LinkHandle,
    from_link: mpsc::Receiver<DataFrame>,
    unsolicited: mpsc::Sender<Unsolicited>,
) -> (SerialApi, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(QUEUE_LIMIT);
    let stats = Arc::new(ApiStats::default());
    let api = SerialApi {
        tx,
        seq: Arc::new(AtomicU64::new(0)),
        stats: stats.clone(),
        link: link.clone(),
    };
    let task = tokio::spawn(tracing::Instrument::in_current_span(run(
        link,
        rx,
        from_link,
        unsolicited,
        stats,
    )));
    (api, task)
}

struct Active {
    function: u8,
    session: u8,
    expect: Expect,
    reply: Reply,
    /// Response received (or none expected).
    response_done: bool,
    deadline: Instant,
    /// Send Data: when to abort the transmission.
    abort_at: Option<Instant>,
    done: oneshot::Sender<Result<Reply, ApiError>>,
}

fn is_send_data(function: u8) -> bool {
    matches!(
        function,
        func::SEND_DATA
            | func::SEND_DATA_BRIDGE
            | func::SEND_DATA_MULTICAST
            | func::SEND_DATA_MULTICAST_BRIDGE
    )
}

async fn run(
    link: LinkHandle,
    mut rx: mpsc::Receiver<Job>,
    mut from_link: mpsc::Receiver<DataFrame>,
    unsolicited: mpsc::Sender<Unsolicited>,
    stats: Arc<ApiStats>,
) {
    let mut queue: BinaryHeap<Job> = BinaryHeap::new();
    let mut active: Option<Active> = None;
    let mut next_session: u8 = 1;
    // Requests in a row without a sign of life from the module.
    let mut silent: u32 = 0;
    // Sessions of requests whose callback stopped being waited for: a late callback is dropped,
    // not mistaken for a new one.
    let mut stale: HashMap<(u8, u8), Instant> = HashMap::new();

    loop {
        // Start the next job when idle.
        if active.is_none() {
            while let Ok(job) = rx.try_recv() {
                queue.push(job);
            }
            if silent >= SILENT_REQUESTS {
                break;
            }
            if let Some(job) = queue.pop() {
                match start(&link, job, &mut next_session).await {
                    Started::Waits(a) => active = Some(a),
                    Started::Done => silent = 0,
                    Started::NoAck => silent += 1,
                }
                continue;
            }
        }
        let deadline = active.as_ref().map(|a| match a.abort_at {
            Some(t) if t < a.deadline => t,
            _ => a.deadline,
        });
        let far = Instant::now() + Duration::from_secs(3600);

        tokio::select! {
            biased;
            frame = from_link.recv() => {
                let Some(frame) = frame else { break };
                silent = 0;
                if let Some(a) = active.as_mut()
                    && matches_active(a, &frame) {
                        if let Some(result) = absorb(a, frame)
                            && let Some(a) = active.take() {
                                let _ = a.done.send(result);
                            }
                        continue;
                    }
                // A late callback of a request that timed out.
                if frame.frame_type == FrameType::Request
                    && let Some(sid) = frame.payload.first()
                        && stale.remove(&(frame.function, *sid)).is_some() {
                            debug!(function = func::name(frame.function), "dropped a late callback");
                            continue;
                        }
                if unsolicited.send(Unsolicited::Frame(frame)).await.is_err() {
                    break;
                }
            }
            _ = tokio::time::sleep_until(deadline.unwrap_or(far)), if deadline.is_some() => {
                let Some(a) = active.as_mut() else { continue };
                let now = Instant::now();
                if let Some(at) = a.abort_at
                    && now >= at && now < a.deadline {
                        // The transmission is stuck: abort it; its callback still comes.
                        a.abort_at = None;
                        stats.aborts.fetch_add(1, Ordering::Relaxed);
                        warn!("transmission not finished after 20 s; aborting it");
                        let _ = link.send(&serialapi::send_data_abort(), AckMode::Required).await;
                        continue;
                    }
                if let Some(a) = active.take() {
                    let err = if a.response_done {
                        stats.callback_timeouts.fetch_add(1, Ordering::Relaxed);
                        if a.session != 0 {
                            stale.insert((a.function, a.session), Instant::now());
                        }
                        ApiError::CallbackTimeout
                    } else {
                        stats.response_timeouts.fetch_add(1, Ordering::Relaxed);
                        silent += 1;
                        ApiError::ResponseTimeout
                    };
                    warn!(function = func::name(a.function), error = %err, "request timed out");
                    let _ = a.done.send(Err(err));
                }
                stale.retain(|_, t| t.elapsed() < Duration::from_secs(120));
            }
            job = rx.recv() => {
                match job {
                    Some(job) => {
                        if queue.len() >= QUEUE_LIMIT {
                            let _ = job.done.send(Err(ApiError::Busy));
                        } else {
                            queue.push(job);
                        }
                    }
                    None => break,
                }
            }
        }
    }
    if let Some(a) = active.take() {
        let _ = a.done.send(Err(ApiError::Stopped));
    }
    for job in queue.drain() {
        let _ = job.done.send(Err(ApiError::Stopped));
    }
}

/// How a request began.
enum Started {
    /// Sent and acknowledged; its response or callback is waited for.
    Waits(Active),
    /// Nothing more to wait for.
    Done,
    /// Never acknowledged.
    NoAck,
}

async fn start(link: &LinkHandle, mut job: Job, next_session: &mut u8) -> Started {
    let session = match job.session {
        Session::None => 0,
        Session::Last | Session::At(_) => {
            let s = *next_session;
            *next_session = if s == 255 { 1 } else { s + 1 };
            match job.session {
                Session::At(i) if i < job.frame.payload.len() => job.frame.payload.insert(i, s),
                _ => job.frame.payload.push(s),
            }
            s
        }
    };
    let ack = match job.expect {
        Expect::AckOptional => AckMode::Optional,
        _ => AckMode::Required,
    };
    if let Err(e) = link.send(&job.frame, ack).await {
        let silent = e == LinkError::NoAck;
        let _ = job.done.send(Err(ApiError::Link(e)));
        return if silent { Started::NoAck } else { Started::Done };
    }
    let now = Instant::now();
    let (response_done, deadline) = match job.expect {
        Expect::Ack | Expect::AckOptional => {
            let _ = job.done.send(Ok(Reply {
                session,
                ..Reply::default()
            }));
            return Started::Done;
        }
        Expect::Response => (false, now + RESPONSE_TIMEOUT),
        Expect::Callback { timeout, .. } => (true, now + timeout),
        Expect::ResponseThenCallback { .. } => (false, now + RESPONSE_TIMEOUT),
    };
    let abort_at = (is_send_data(job.frame.function)
        && matches!(
            job.expect,
            Expect::Callback { .. } | Expect::ResponseThenCallback { .. }
        ))
    .then(|| now + SEND_DATA_ABORT_AFTER);
    Started::Waits(Active {
        function: job.frame.function,
        session,
        expect: job.expect,
        reply: Reply {
            session,
            ..Reply::default()
        },
        response_done,
        deadline,
        abort_at,
        done: job.done,
    })
}

fn matches_active(a: &Active, f: &DataFrame) -> bool {
    if f.function != a.function {
        return false;
    }
    match f.frame_type {
        FrameType::Response => !a.response_done,
        FrameType::Request => {
            a.response_done
                && matches!(
                    a.expect,
                    Expect::Callback { .. } | Expect::ResponseThenCallback { .. }
                )
                && (a.session == 0 || f.payload.first() == Some(&a.session))
        }
    }
}

/// Takes a matching frame into the active request; `Some` when the request is finished.
fn absorb(a: &mut Active, f: DataFrame) -> Option<Result<Reply, ApiError>> {
    match f.frame_type {
        FrameType::Response => {
            a.response_done = true;
            let refused = f.payload.first() == Some(&0);
            a.reply.response = Some(f.payload);
            match a.expect {
                Expect::Response => Some(Ok(std::mem::take(&mut a.reply))),

                Expect::ResponseThenCallback { timeout, .. } => {
                    if refused {
                        Some(Err(ApiError::Refused))
                    } else {
                        a.deadline = Instant::now() + timeout;
                        if is_send_data(a.function) {
                            a.abort_at = Some(Instant::now() + SEND_DATA_ABORT_AFTER);
                        }
                        None
                    }
                }
                _ => None,
            }
        }
        FrameType::Request => {
            let until = match a.expect {
                Expect::Callback { until, .. } | Expect::ResponseThenCallback { until, .. } => until,
                _ => None,
            };
            let status = f.payload.get(1).copied().unwrap_or(0);
            a.reply.callbacks.push(f.payload);
            match until {
                Some(is_final) if !is_final(status) => {
                    // More callbacks follow; each restarts the wait.
                    a.deadline = Instant::now() + LONG_CALLBACK_TIMEOUT;
                    None
                }
                _ => Some(Ok(std::mem::take(&mut a.reply))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
    use zwsm_proto::frame::{self, Decoder, Received};

    struct Module {
        io: tokio::io::DuplexStream,
        dec: Decoder,
    }

    impl Module {
        async fn next_frame(&mut self) -> DataFrame {
            let mut b = [0u8; 256];
            loop {
                while let Some(r) = self.dec.next_received() {
                    if let Received::Data(f) = r {
                        self.io.write_all(&[frame::ACK]).await.unwrap();
                        return f;
                    }
                }
                let n = self.io.read(&mut b).await.unwrap();
                self.dec.push(&b[..n]);
            }
        }

        async fn send(&mut self, t: FrameType, function: u8, payload: Vec<u8>) {
            let f = DataFrame {
                frame_type: t,
                function,
                payload,
            };
            self.io.write_all(&f.encode().unwrap()).await.unwrap();
        }
    }

    fn setup() -> (SerialApi, mpsc::Receiver<Unsolicited>, Module) {
        let (ours, theirs) = duplex(4096);
        let (in_tx, in_rx) = mpsc::channel::<DataFrame>(link::INBOUND_QUEUE);
        let (link, _t) = link::spawn(Box::pin(ours), in_tx);
        let (u_tx, u_rx) = mpsc::channel(16);
        let (api, _t2) = spawn(link, in_rx, u_tx);
        (
            api,
            u_rx,
            Module {
                io: theirs,
                dec: Decoder::new(),
            },
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_that_answers_nothing_is_given_up() {
        let (ours, _module) = duplex(4096);
        let (in_tx, in_rx) = mpsc::channel::<DataFrame>(link::INBOUND_QUEUE);
        let (link, _t) = link::spawn(Box::pin(ours), in_tx);
        let (u_tx, _u_rx) = mpsc::channel(16);
        let (api, task) = spawn(link, in_rx, u_tx);
        for _ in 0..SILENT_REQUESTS {
            assert!(!task.is_finished());
            let r = api.call(serialapi::empty(func::GET_VERSION)).await;
            assert_eq!(r, Err(ApiError::Link(LinkError::NoAck)));
        }
        // The driver sees the task end and opens the connection again.
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        let r = api.call(serialapi::empty(func::GET_VERSION)).await;
        assert_eq!(r, Err(ApiError::Stopped));
    }

    #[tokio::test]
    async fn send_data_waits_for_response_and_matching_callback() {
        let (api, mut unsolicited, mut m) = setup();
        let req = tokio::spawn({
            let api = api.clone();
            async move {
                api.request(
                    serialapi::send_data(serialapi::NodeIdType::Bit8, 2, &[0x20, 0x02], 0x25),
                    Expect::ResponseThenCallback {
                        timeout: SEND_DATA_CALLBACK_TIMEOUT,
                        until: None,
                    },
                    Priority::Normal,
                    Session::Last,
                )
                .await
            }
        });
        // The request arrives with the session ID appended; the module answers with it.
        let f = m.next_frame().await;
        assert_eq!(f.function, func::SEND_DATA);
        let session = *f.payload.last().unwrap();
        assert_ne!(session, 0);
        m.send(FrameType::Response, func::SEND_DATA, vec![0x01]).await;
        // An unrelated report from a node meanwhile goes to the driver.
        m.send(
            FrameType::Request,
            func::APPLICATION_COMMAND_HANDLER,
            vec![0, 3, 2, 0x25, 0x03],
        )
        .await;
        // A callback for another session is not ours.
        m.send(
            FrameType::Request,
            func::SEND_DATA,
            vec![session.wrapping_add(1), 0],
        )
        .await;
        m.send(FrameType::Request, func::SEND_DATA, vec![session, 0])
            .await;
        let reply = req.await.unwrap().unwrap();
        assert_eq!(reply.response(), &[0x01]);
        assert_eq!(reply.last_callback(), &[session, 0]);
        let Unsolicited::Frame(u) = unsolicited.recv().await.unwrap();
        assert_eq!(u.function, func::APPLICATION_COMMAND_HANDLER);
        let Unsolicited::Frame(u) = unsolicited.recv().await.unwrap();
        assert_eq!(u.function, func::SEND_DATA);
    }

    #[tokio::test]
    async fn a_refused_send_data_fails_at_once() {
        let (api, _u, mut m) = setup();
        let req = tokio::spawn({
            let api = api.clone();
            async move {
                api.request(
                    serialapi::send_data(serialapi::NodeIdType::Bit8, 2, &[0x20, 0x02], 0x25),
                    Expect::ResponseThenCallback {
                        timeout: SEND_DATA_CALLBACK_TIMEOUT,
                        until: None,
                    },
                    Priority::Normal,
                    Session::Last,
                )
                .await
            }
        });
        let _ = m.next_frame().await;
        m.send(FrameType::Response, func::SEND_DATA, vec![0x00]).await;
        assert_eq!(req.await.unwrap().unwrap_err(), ApiError::Refused);
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_response_times_out_and_the_next_request_runs() {
        let (api, _u, mut m) = setup();
        let first = tokio::spawn({
            let api = api.clone();
            async move { api.call(serialapi::empty(func::GET_VERSION)).await }
        });
        let _ = m.next_frame().await;
        assert_eq!(first.await.unwrap().unwrap_err(), ApiError::ResponseTimeout);
        let second = tokio::spawn({
            let api = api.clone();
            async move {
                api.call(serialapi::empty(func::GET_CONTROLLER_CAPABILITIES))
                    .await
            }
        });
        let f = m.next_frame().await;
        assert_eq!(f.function, func::GET_CONTROLLER_CAPABILITIES);
        m.send(FrameType::Response, func::GET_CONTROLLER_CAPABILITIES, vec![0x1c])
            .await;
        assert_eq!(second.await.unwrap().unwrap(), vec![0x1c]);
    }

    #[tokio::test]
    async fn neighbor_update_collects_callbacks_until_a_final_status() {
        let (api, _u, mut m) = setup();
        let req = tokio::spawn({
            let api = api.clone();
            async move {
                api.request(
                    serialapi::node_request(
                        func::REQUEST_NODE_NEIGHBOR_UPDATE,
                        serialapi::NodeIdType::Bit8,
                        5,
                    ),
                    Expect::Callback {
                        timeout: LONG_CALLBACK_TIMEOUT,
                        until: Some(|s| s != serialapi::neighbor_update::STARTED),
                    },
                    Priority::Controller,
                    Session::Last,
                )
                .await
            }
        });
        let f = m.next_frame().await;
        let session = *f.payload.last().unwrap();
        m.send(
            FrameType::Request,
            func::REQUEST_NODE_NEIGHBOR_UPDATE,
            vec![session, 0x21],
        )
        .await;
        m.send(
            FrameType::Request,
            func::REQUEST_NODE_NEIGHBOR_UPDATE,
            vec![session, 0x22],
        )
        .await;
        let reply = req.await.unwrap().unwrap();
        assert_eq!(reply.callbacks.len(), 2);
        assert_eq!(reply.last_callback(), &[session, 0x22]);
    }

    #[tokio::test]
    async fn higher_priority_jobs_go_first() {
        let (api, _u, mut m) = setup();
        // Occupy the module with a request that waits for its response.
        let blocker = tokio::spawn({
            let api = api.clone();
            async move { api.call(serialapi::empty(func::GET_VERSION)).await }
        });
        let f = m.next_frame().await;
        assert_eq!(f.function, func::GET_VERSION);
        let low = tokio::spawn({
            let api = api.clone();
            async move {
                api.request(
                    serialapi::empty(func::GET_INIT_DATA),
                    Expect::Response,
                    Priority::Background,
                    Session::None,
                )
                .await
            }
        });
        tokio::task::yield_now().await;
        let high = tokio::spawn({
            let api = api.clone();
            async move {
                api.request(
                    serialapi::empty(func::MEMORY_GET_ID),
                    Expect::Response,
                    Priority::Handshake,
                    Session::None,
                )
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        m.send(
            FrameType::Response,
            func::GET_VERSION,
            b"Z-Wave 7.23\0\x07".to_vec(),
        )
        .await;
        blocker.await.unwrap().unwrap();
        let f = m.next_frame().await;
        assert_eq!(f.function, func::MEMORY_GET_ID);
        m.send(FrameType::Response, func::MEMORY_GET_ID, vec![1, 2, 3, 4, 1])
            .await;
        let f = m.next_frame().await;
        assert_eq!(f.function, func::GET_INIT_DATA);
        m.send(FrameType::Response, func::GET_INIT_DATA, vec![0]).await;
        high.await.unwrap().unwrap();
        low.await.unwrap().unwrap();
    }
}
