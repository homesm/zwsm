//! Transport Service (version 2): reassembles datagrams a node sends in segments, confirms
//! them, and asks again for a missing segment.

use std::time::{Duration, Instant};

use tracing::debug;

use crate::driver::Driver;
use crate::rx::crc16;

/// A datagram is at most 2047 bytes (11 bits of size).
const MAX_DATAGRAM: usize = 2047;
/// A reassembly not completed within this time is dropped.
const REASSEMBLY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Reassembly {
    session: u8,
    size: usize,
    data: Vec<u8>,
    received: Vec<bool>,
    started: Instant,
}

/// Takes one Transport Service command (`cmd` byte first); returns the whole datagram once all
/// of it arrived.
pub fn on_segment(d: &Driver, node: u16, p: &[u8]) -> Option<Vec<u8>> {
    let cmd = *p.first()?;
    let kind = cmd & 0xF8;
    // The CRC covers the command class byte (0x55) and everything up to the checksum.
    let check = |p: &[u8]| -> bool {
        if p.len() < 3 {
            return false;
        }
        let mut whole = vec![0x55];
        whole.extend_from_slice(&p[..p.len() - 2]);
        crc16(&whole) == u16::from_be_bytes([p[p.len() - 2], p[p.len() - 1]])
    };
    match kind {
        // First Segment: size (11 bits), session, [header extension], payload, CRC.
        0xC0 => {
            if !check(p) || p.len() < 5 {
                return None;
            }
            let size = (usize::from(cmd & 0x07) << 8) | usize::from(p[1]);
            let session = p[2] >> 4;
            let mut off = 3;
            if p[2] & 0x08 != 0 {
                let ext_len = *p.get(3)? as usize;
                off += 1 + ext_len;
            }
            let payload = p.get(off..p.len() - 2)?;
            if size == 0 || size > MAX_DATAGRAM || payload.len() > size {
                return None;
            }
            let mut r = Reassembly {
                session,
                size,
                data: vec![0; size],
                received: vec![false; size],
                started: Instant::now(),
            };
            r.data[..payload.len()].copy_from_slice(payload);
            for x in &mut r.received[..payload.len()] {
                *x = true;
            }
            finish_or_store(d, node, r)
        }
        // Subsequent Segment: size, session and offset (11 bits), [ext], payload, CRC.
        0xE0 => {
            if !check(p) || p.len() < 6 {
                return None;
            }
            let session = p[2] >> 4;
            let offset = (usize::from(p[2] & 0x07) << 8) | usize::from(p[3]);
            let mut off = 4;
            if p[2] & 0x08 != 0 {
                let ext_len = *p.get(4)? as usize;
                off += 1 + ext_len;
            }
            let payload = p.get(off..p.len() - 2)?;
            let r = {
                let mut s = d.lock();
                let r = s.transport_rx.remove(&node)?;
                if r.session != session || r.started.elapsed() > REASSEMBLY_TIMEOUT {
                    debug!(
                        node,
                        "Transport Service segment of another or an expired session dropped"
                    );
                    return None;
                }
                r
            };
            let mut r = r;
            let end = offset.checked_add(payload.len())?;
            if end > r.size {
                return None;
            }
            r.data[offset..end].copy_from_slice(payload);
            for x in &mut r.received[offset..end] {
                *x = true;
            }
            finish_or_store(d, node, r)
        }
        // Segment Request / Complete / Wait: for datagrams we send (we send none segmented).
        _ => None,
    }
}

fn finish_or_store(d: &Driver, node: u16, r: Reassembly) -> Option<Vec<u8>> {
    if r.received.iter().all(|x| *x) {
        // Segment Complete.
        d.spawn_reply(node, vec![0x55, 0xE8, r.session << 4]);
        Some(r.data)
    } else {
        // Ask for the first missing part once the sender paused (it sends back to back).
        let missing = r.received.iter().position(|x| !*x).unwrap_or(0);
        let (session, started) = (r.session, r.started);
        d.lock().transport_rx.insert(node, r);
        let d2 = d.clone();
        d.spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            // By now another message may be stored, also one with the same session.
            let still = d2.lock().transport_rx.get(&node).is_some_and(|r| {
                r.session == session && r.started == started && r.received.get(missing) == Some(&false)
            });
            if still {
                d2.spawn_reply(
                    node,
                    vec![
                        0x55,
                        0xC8,
                        (session << 4) | ((missing >> 8) as u8 & 0x07),
                        missing as u8,
                    ],
                );
            }
        });
        None
    }
}
