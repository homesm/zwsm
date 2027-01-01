//! The link layer: one task owns the port, acknowledges every valid data frame it receives,
//! answers NAK to a checksum error, and sends the host's frames one at a time, waiting for the
//! module's ACK and retransmitting with back-off (Z-Wave Host API Specification, 3.4).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tracing::{debug, trace, warn};
use zwsm_proto::frame::{self, DataFrame, Decoder, Received};

use crate::transport::BoxPort;

/// A sending interface waits 1600 ms or more for the ACK of a data frame.
pub const ACK_TIMEOUT: Duration = Duration::from_millis(1600);
/// A receiving interface aborts a data frame still incomplete 1500 ms after its SOF.
pub const FRAME_TIMEOUT: Duration = Duration::from_millis(1500);
/// Retransmissions after the first attempt.
pub const RETRANSMISSIONS: u32 = 3;
/// Frames received and waiting for the Serial API task.
pub const INBOUND_QUEUE: usize = 256;
/// Frames waiting to be sent.
pub const OUTBOUND_QUEUE: usize = 16;

/// The minimum back-off before retransmission `n` (0 for the first): 100 + n × 1000 ms, plus a
/// random 0–63 ms so that both sides do not retry in step.
pub fn backoff(n: u32) -> Duration {
    let mut b = [0u8; 1];
    let jitter = if getrandom::fill(&mut b).is_ok() {
        u64::from(b[0] & 0x3F)
    } else {
        0
    };
    Duration::from_millis(100 + u64::from(n) * 1000 + jitter)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// No ACK after every retransmission.
    NoAck,
    /// The link stopped (port closed or failed).
    Closed,
    Frame(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::NoAck => f.write_str("the module did not acknowledge the frame"),
            LinkError::Closed => f.write_str("the connection to the module is closed"),
            LinkError::Frame(e) => write!(f, "invalid frame: {e}"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Whether a missing ACK is an error. Frames that make the module restart (Soft Reset, Enter
/// Bootloader) may go unacknowledged; they are still retransmitted after a NAK or CAN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckMode {
    Required,
    Optional,
}

struct Outgoing {
    bytes: Vec<u8>,
    mode: AckMode,
    done: oneshot::Sender<Result<(), LinkError>>,
}

/// Counters for diagnostics.
#[derive(Debug, Default)]
pub struct LinkStats {
    pub frames_tx: AtomicU64,
    pub frames_rx: AtomicU64,
    pub ack_timeouts: AtomicU64,
    pub naks_rx: AtomicU64,
    pub cans_rx: AtomicU64,
    pub naks_tx: AtomicU64,
    pub dropped_rx: AtomicU64,
    pub garbage_bytes: AtomicU64,
}

impl LinkStats {
    fn inc(c: &AtomicU64) {
        c.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub struct LinkHandle {
    tx: mpsc::Sender<Outgoing>,
    pub stats: Arc<LinkStats>,
}

impl LinkHandle {
    /// Sends a frame and waits until the module acknowledged it.
    pub async fn send(&self, frame: &DataFrame, mode: AckMode) -> Result<(), LinkError> {
        let bytes = frame.encode().map_err(|e| LinkError::Frame(e.to_string()))?;
        let (done, wait) = oneshot::channel();
        self.tx
            .send(Outgoing { bytes, mode, done })
            .await
            .map_err(|_| LinkError::Closed)?;
        wait.await.map_err(|_| LinkError::Closed)?
    }
}

/// Why the link task ended.
#[derive(Debug)]
pub enum LinkExit {
    /// Every handle was dropped.
    Stopped,
    /// The port closed or failed.
    PortClosed(String),
}

pub fn spawn(
    port: BoxPort,
    inbound: mpsc::Sender<DataFrame>,
) -> (LinkHandle, tokio::task::JoinHandle<LinkExit>) {
    let (tx, rx) = mpsc::channel(OUTBOUND_QUEUE);
    let stats = Arc::new(LinkStats::default());
    let task = tokio::spawn(tracing::Instrument::in_current_span(run(
        port,
        rx,
        inbound,
        stats.clone(),
    )));
    (LinkHandle { tx, stats }, task)
}

enum Phase {
    Idle,
    /// Waiting for the ACK of `current` until the deadline.
    AwaitAck(Instant),
    /// Waiting to retransmit `current`; `unanswered`: its ACK did not come in time (otherwise
    /// the module refused it with NAK or CAN).
    Backoff {
        until: Instant,
        unanswered: bool,
    },
}

async fn run(
    port: BoxPort,
    mut rx: mpsc::Receiver<Outgoing>,
    inbound: mpsc::Sender<DataFrame>,
    stats: Arc<LinkStats>,
) -> LinkExit {
    let (mut rd, mut wr) = tokio::io::split(port);
    let mut decoder = Decoder::new();
    let mut buf = [0u8; 256];
    let mut sof_at: Option<Instant> = None;
    let mut current: Option<Outgoing> = None;
    let mut attempt: u32 = 0;
    let mut phase = Phase::Idle;

    // The spec asks a host to send NAK first so the module drops any half-received frame.
    if let Err(e) = wr.write_all(&[frame::NAK]).await {
        return LinkExit::PortClosed(e.to_string());
    }

    loop {
        let ack_deadline = match phase {
            Phase::AwaitAck(d) => Some(d),
            _ => None,
        };
        let backoff_until = match phase {
            Phase::Backoff { until, .. } => Some(until),
            _ => None,
        };
        let frame_deadline = sof_at.map(|t| t + FRAME_TIMEOUT);
        let far = Instant::now() + Duration::from_secs(3600);

        tokio::select! {
            biased;
            read = rd.read(&mut buf) => {
                let n = match read {
                    Ok(0) => return LinkExit::PortClosed("the module closed the connection".into()),
                    Ok(n) => n,
                    Err(e) => return LinkExit::PortClosed(e.to_string()),
                };
                trace!(bytes = %hex(&buf[..n]), "«");
                decoder.push(&buf[..n]);
                while let Some(item) = decoder.next_received() {
                    match item {
                        Received::Data(f) => {
                            LinkStats::inc(&stats.frames_rx);
                            if let Err(e) = wr.write_all(&[frame::ACK]).await {
                                return LinkExit::PortClosed(e.to_string());
                            }
                            if inbound.send(f).await.is_err() {
                                return LinkExit::Stopped;
                            }
                        }
                        Received::BadChecksum => {
                            LinkStats::inc(&stats.naks_tx);
                            warn!("frame with a wrong checksum from the module; answered NAK");
                            if let Err(e) = wr.write_all(&[frame::NAK]).await {
                                return LinkExit::PortClosed(e.to_string());
                            }
                        }
                        Received::Ack => {
                            // An ACK in the pause after a missing one is that ACK, late: the
                            // module has the frame. After a NAK or CAN it is not this frame's.
                            let waiting = matches!(
                                phase,
                                Phase::AwaitAck(_) | Phase::Backoff { unanswered: true, .. }
                            );
                            if waiting && let Some(out) = current.take() {
                                let _ = out.done.send(Ok(()));
                                phase = Phase::Idle;
                            } else {
                                debug!("ACK without a frame waiting for it");
                            }
                        }
                        Received::Nak | Received::Can => {
                            if matches!(item, Received::Nak) {
                                LinkStats::inc(&stats.naks_rx);
                            } else {
                                LinkStats::inc(&stats.cans_rx);
                            }
                            if matches!(phase, Phase::AwaitAck(_)) {
                                phase = retry(&mut current, &mut attempt, false);
                            }
                        }
                        Received::Garbage(n) => {
                            stats.garbage_bytes.fetch_add(n as u64, Ordering::Relaxed);
                            debug!(bytes = n, "discarded bytes that start no frame");
                        }
                    }
                }
                if decoder.in_frame() {
                    sof_at.get_or_insert_with(Instant::now);
                } else {
                    sof_at = None;
                }
            }
            _ = tokio::time::sleep_until(frame_deadline.unwrap_or(far)), if frame_deadline.is_some() => {
                // An incomplete frame is dropped without NAK.
                let n = decoder.reset();
                sof_at = None;
                LinkStats::inc(&stats.dropped_rx);
                warn!(bytes = n, "dropped a frame the module did not complete within 1500 ms");
            }
            _ = tokio::time::sleep_until(ack_deadline.unwrap_or(far)), if ack_deadline.is_some() => {
                LinkStats::inc(&stats.ack_timeouts);
                let optional = current.as_ref().is_some_and(|c| c.mode == AckMode::Optional);
                if optional {
                    if let Some(out) = current.take() {
                        let _ = out.done.send(Ok(()));
                    }
                    phase = Phase::Idle;
                } else {
                    phase = retry(&mut current, &mut attempt, true);
                }
            }
            _ = tokio::time::sleep_until(backoff_until.unwrap_or(far)), if backoff_until.is_some() => {
                if let Some(out) = &current {
                    trace!(bytes = %hex(&out.bytes), "» (retransmission)");
                    if let Err(e) = wr.write_all(&out.bytes).await {
                        return LinkExit::PortClosed(e.to_string());
                    }
                    LinkStats::inc(&stats.frames_tx);
                    phase = Phase::AwaitAck(Instant::now() + ACK_TIMEOUT);
                } else {
                    phase = Phase::Idle;
                }
            }
            cmd = rx.recv(), if current.is_none() => {
                let Some(out) = cmd else { return LinkExit::Stopped };
                trace!(bytes = %hex(&out.bytes), "»");
                if let Err(e) = wr.write_all(&out.bytes).await {
                    let _ = out.done.send(Err(LinkError::Closed));
                    return LinkExit::PortClosed(e.to_string());
                }
                LinkStats::inc(&stats.frames_tx);
                attempt = 0;
                current = Some(out);
                phase = Phase::AwaitAck(Instant::now() + ACK_TIMEOUT);
            }
        }
    }
}

/// After a NAK, CAN or missing ACK (`unanswered`): the back-off before the next attempt, or idle
/// when every retransmission is used (the sender is told).
fn retry(current: &mut Option<Outgoing>, attempt: &mut u32, unanswered: bool) -> Phase {
    if *attempt < RETRANSMISSIONS {
        let until = Instant::now() + backoff(*attempt);
        *attempt += 1;
        Phase::Backoff { until, unanswered }
    } else {
        if let Some(out) = current.take() {
            let _ = out.done.send(Err(LinkError::NoAck));
        }
        Phase::Idle
    }
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn port(s: tokio::io::DuplexStream) -> BoxPort {
        Box::pin(s)
    }

    #[tokio::test]
    async fn acks_received_frames_and_completes_on_ack() {
        let (ours, mut module) = duplex(1024);
        let (in_tx, mut in_rx) = mpsc::channel(8);
        let (link, _task) = spawn(port(ours), in_tx);
        let mut b = [0u8; 64];
        // The link starts with a NAK.
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(&b[..n], &[frame::NAK]);

        let send = tokio::spawn({
            let link = link.clone();
            async move {
                link.send(&DataFrame::request(0x15, vec![]), AckMode::Required)
                    .await
            }
        });
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(&b[..n], &[0x01, 0x03, 0x00, 0x15, 0xE9]);
        module.write_all(&[frame::ACK]).await.unwrap();
        assert_eq!(send.await.unwrap(), Ok(()));

        // A response frame from the module is acknowledged and passed on.
        let mut resp = vec![0x01, 0x10, 0x01, 0x15];
        resp.extend_from_slice(b"Z-Wave 7.23\0");
        resp.extend_from_slice(&[0x07, 0x96]);
        module.write_all(&resp).await.unwrap();
        let f = in_rx.recv().await.unwrap();
        assert_eq!(f.function, 0x15);
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(&b[..n], &[frame::ACK]);
    }

    #[tokio::test(start_paused = true)]
    async fn retransmits_after_can_and_gives_up_after_three_retransmissions() {
        let (ours, mut module) = duplex(1024);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let (link, _task) = spawn(port(ours), in_tx);
        let mut b = [0u8; 64];
        let _ = module.read(&mut b).await.unwrap();
        let send = tokio::spawn({
            let link = link.clone();
            async move {
                link.send(&DataFrame::request(0x15, vec![]), AckMode::Required)
                    .await
            }
        });
        // First transmission, answered with CAN: retransmitted after the back-off.
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(n, 5);
        module.write_all(&[frame::CAN]).await.unwrap();
        let started = Instant::now();
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(n, 5);
        assert!(started.elapsed() >= Duration::from_millis(100));
        // Then silence: two more retransmissions after ACK timeouts, then failure.
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(n, 5);
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(n, 5);
        assert_eq!(send.await.unwrap(), Err(LinkError::NoAck));
    }

    #[tokio::test(start_paused = true)]
    async fn an_ack_that_comes_late_still_completes_the_frame() {
        let (ours, mut module) = duplex(1024);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let (link, _task) = spawn(port(ours), in_tx);
        let mut b = [0u8; 64];
        let _ = module.read(&mut b).await.unwrap();
        let send = tokio::spawn({
            let link = link.clone();
            async move {
                link.send(&DataFrame::request(0x15, vec![]), AckMode::Required)
                    .await
            }
        });
        assert_eq!(module.read(&mut b).await.unwrap(), 5);
        // After the ACK's time, in the pause before the retransmission: the module took it.
        tokio::time::sleep(ACK_TIMEOUT + Duration::from_millis(50)).await;
        module.write_all(&[frame::ACK]).await.unwrap();
        assert_eq!(send.await.unwrap(), Ok(()));
        // It is not sent again.
        let again = tokio::time::timeout(Duration::from_secs(5), module.read(&mut b)).await;
        assert!(again.is_err(), "sent again: {again:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_ack_after_a_can_leaves_the_frame_to_its_retransmission() {
        let (ours, mut module) = duplex(1024);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let (link, _task) = spawn(port(ours), in_tx);
        let mut b = [0u8; 64];
        let _ = module.read(&mut b).await.unwrap();
        let send = tokio::spawn({
            let link = link.clone();
            async move {
                link.send(&DataFrame::request(0x15, vec![]), AckMode::Required)
                    .await
            }
        });
        assert_eq!(module.read(&mut b).await.unwrap(), 5);
        // The module dropped the frame (CAN); an ACK now is of something older.
        module.write_all(&[frame::CAN, frame::ACK]).await.unwrap();
        assert_eq!(module.read(&mut b).await.unwrap(), 5);
        module.write_all(&[frame::ACK]).await.unwrap();
        assert_eq!(send.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn answers_nak_to_a_bad_checksum() {
        let (ours, mut module) = duplex(1024);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let (_link, _task) = spawn(port(ours), in_tx);
        let mut b = [0u8; 64];
        let _ = module.read(&mut b).await.unwrap();
        module.write_all(&[0x01, 0x03, 0x00, 0x15, 0x00]).await.unwrap();
        let n = module.read(&mut b).await.unwrap();
        assert_eq!(&b[..n], &[frame::NAK]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_optional_ack_completes_on_timeout() {
        let (ours, mut module) = duplex(1024);
        let (in_tx, _in_rx) = mpsc::channel(8);
        let (link, _task) = spawn(port(ours), in_tx);
        let mut b = [0u8; 64];
        let _ = module.read(&mut b).await.unwrap();
        let r = link
            .send(&DataFrame::request(0x08, vec![]), AckMode::Optional)
            .await;
        assert_eq!(r, Ok(()));
    }
}
