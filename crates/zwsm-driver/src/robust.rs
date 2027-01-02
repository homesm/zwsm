//! Broken and hostile frames: whatever a radio sends, the driver goes on. A release build ends
//! the whole process, with every network it carries, on a panic. Every command of the
//! specification with random parameters, wrapped in every encapsulation and changed with a
//! fixed seed, goes the way of a received frame.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use zwsm_proto::cc::id;
use zwsm_proto::security::{self as sec, Extension, SecurityClass};
use zwsm_proto::serialapi::ApplicationCommand;
use zwsm_proto::value::ValueId;

use crate::driver::{Driver, DriverOptions, Event, MAX_VALUES};
use crate::node::{Node, NodeCache};
use crate::rx::crc16;
use crate::security::{NetworkKeys, SecurityState, Span};
use crate::transport::PortSpec;

const NODE: u16 = 5;
const HOME: u32 = 0xE5D2_45BF;

fn keys() -> NetworkKeys {
    NetworkKeys {
        s0: Some([7; 16]),
        s2_unauthenticated: Some([8; 16]),
        ..NetworkKeys::default()
    }
}

/// A driver without a controller (nothing listens at its port) that knows node 5.
fn driver() -> Driver {
    let mut opts = DriverOptions::new(PortSpec::Tcp {
        address: "127.0.0.1:1".into(),
    });
    opts.keys = keys();
    let cache = NodeCache {
        id: NODE,
        ..NodeCache::default()
    };
    let d = Driver::start(opts, vec![cache]).unwrap();
    let mut s = d.lock();
    s.controller.home_id = HOME;
    s.controller.own_node_id = 1;
    drop(s);
    d
}

fn hear(d: &Driver, payload: Vec<u8>) {
    d.on_application_command(ApplicationCommand {
        rx_status: 0,
        source: NODE,
        destination: None,
        payload,
        multicast_targets: Vec::new(),
        rssi: None,
    });
}

/// Counts the panics of this test's thread, also those in tasks (tokio catches them there; a
/// release build does not).
fn count_panics() -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let (seen, me) = (count.clone(), std::thread::current().id());
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == me {
            seen.fetch_add(1, Ordering::SeqCst);
        }
        before(info);
    }));
    count
}

/// xorshift64*: fixed and small, so a failure is the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    /// Small numbers and the edges more often than the rest: counts, lengths, "unknown".
    fn byte(&mut self) -> u8 {
        match self.below(4) {
            0 => self.below(8) as u8,
            1 => [0x00, 0x01, 0x7F, 0x80, 0xFE, 0xFF][self.below(6)],
            _ => self.next() as u8,
        }
    }

    fn bytes(&mut self, most: usize) -> Vec<u8> {
        (0..self.below(most + 1)).map(|_| self.byte()).collect()
    }
}

/// A command of the specification with random parameters.
fn command(rng: &mut Rng) -> Vec<u8> {
    let ccs = zwsm_proto::cc::CCS;
    let cc = &ccs[rng.below(ccs.len())];
    let mut p = vec![cc.id as u8];
    if !cc.commands.is_empty() {
        p.push(cc.commands[rng.below(cc.commands.len())].id);
    }
    p.extend(rng.bytes(24));
    p
}

fn segment(head: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x55];
    p.extend_from_slice(head);
    p.extend_from_slice(payload);
    let crc = crc16(&p);
    p.extend(crc.to_be_bytes());
    p
}

fn first_segment(session: u8, size: usize, payload: &[u8]) -> Vec<u8> {
    segment(
        &[0xC0 | (size >> 8) as u8 & 0x07, size as u8, session << 4],
        payload,
    )
}

fn next_segment(session: u8, size: usize, offset: usize, payload: &[u8]) -> Vec<u8> {
    segment(
        &[
            0xE0 | (size >> 8) as u8 & 0x07,
            size as u8,
            session << 4 | (offset >> 8) as u8 & 0x07,
            offset as u8,
        ],
        payload,
    )
}

/// The node's S2 Message Encapsulation of `plain`, under the network key, with a new SPAN.
fn s2(d: &Driver, rng: &mut Rng, plain: &[u8], flags: u8) -> Vec<u8> {
    let class = SecurityClass::S2Unauthenticated;
    let (ours, theirs) = ([rng.next() as u8; 16], [rng.next() as u8; 16]);
    d.lock().security.s2_reset(NODE);
    d.lock().security.spans.insert(NODE, Span::LocalEi(ours));
    let mut peer = SecurityState::new(keys()).unwrap();
    assert!(peer.s2_establish(1, Some(class), false, &theirs, &ours));
    let (nonce, key) = peer.s2_next_nonce(1, false).unwrap();
    let mut open = vec![rng.next() as u8, 0x01 | flags];
    Extension::span(&theirs).encode(false, &mut open);
    let len = (2 + open.len() + plain.len() + sec::S2_TAG_LEN) as u16;
    let aad = sec::s2_aad(NODE, 1, HOME, len, &open);
    let mut ct = plain.to_vec();
    let tag = sec::ccm_encrypt(&key, &nonce, &aad, &mut ct).unwrap();
    let mut p = vec![0x9F, 0x03];
    p.extend(open);
    p.extend(ct);
    p.extend(tag);
    p
}

/// The node's S0 Message Encapsulation of `plain` (its sequencing byte first).
fn s0(d: &Driver, rng: &mut Rng, plain: &[u8]) -> Vec<u8> {
    let ours = d.lock().security.s0_new_nonce(NODE);
    let theirs = [rng.next() as u8; 8];
    let mut iv = [0u8; 16];
    iv[..8].copy_from_slice(&theirs);
    iv[8..].copy_from_slice(&ours);
    let k = sec::S0Keys::derive(&[7; 16]);
    let ct = sec::s0_ofb(&k.enc, &iv, plain);
    let mac = sec::s0_mac(&k.auth, &iv, 0x81, NODE as u8, 1, &ct);
    let mut p = vec![0x98, 0x81];
    p.extend(theirs);
    p.extend(ct);
    p.push(ours[0]);
    p.extend(mac);
    p
}

/// `inner` in one more encapsulation.
fn wrap(d: &Driver, rng: &mut Rng, inner: Vec<u8>) -> Vec<u8> {
    match rng.below(8) {
        0 => {
            let mut p = vec![0x56, 0x01];
            p.extend(inner);
            let crc = crc16(&p);
            p.extend(crc.to_be_bytes());
            p
        }
        1 => [vec![0x60, 0x0D, rng.byte(), rng.byte()], inner].concat(),
        2 => [vec![0x60, 0x06, rng.byte()], inner].concat(),
        3 => [vec![0x6C, 0x01, rng.byte(), inner.len() as u8], inner].concat(),
        4 => [vec![0x8F, 0x01, 1 + rng.below(3) as u8, inner.len() as u8], inner].concat(),
        5 => {
            // Flag 0x02: an encrypted extension comes first in the plain text.
            let flags = [0x00, 0x00, 0x02][rng.below(3)];
            s2(d, rng, &inner, flags)
        }
        6 => {
            let sequencing = [0x00, 0x00, 0x10][rng.below(3)];
            s0(d, rng, &[vec![sequencing], inner].concat())
        }
        _ => first_segment(rng.below(16) as u8, inner.len(), &inner),
    }
}

fn mutate(rng: &mut Rng, b: &mut Vec<u8>) {
    for _ in 0..=rng.below(3) {
        let at = rng.below(b.len() + 1);
        match rng.below(5) {
            0 if at < b.len() => b[at] ^= 1 << rng.below(8),
            1 if at < b.len() => b[at] = rng.byte(),
            2 => b.truncate(at),
            3 => b.insert(at, rng.byte()),
            _ => {
                let more = rng.bytes(6);
                b.splice(at..at, more);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn broken_frames_never_panic() {
    let panics = count_panics();
    let d = driver();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..150_000 {
        // The versions the node claims choose the readers' branches.
        if round % 64 == 0 {
            let versions: Vec<u8> = (0..=255).map(|_| rng.below(12) as u8).collect();
            let mut s = d.lock();
            let n = s.nodes.get_mut(&NODE).unwrap();
            for (cc, version) in versions.into_iter().enumerate() {
                let e = n.endpoint_mut(0);
                e.add_supported(cc as u16, false);
                if let Some(c) = e.ccs.get_mut(&(cc as u16)) {
                    c.version = version;
                }
            }
            n.interviewing = round % 128 == 0;
        }
        let mut p = command(&mut rng);
        if rng.below(4) == 0 {
            mutate(&mut rng, &mut p);
        }
        for _ in 0..rng.below(3) {
            p = wrap(&d, &mut rng, p);
        }
        if rng.below(3) == 0 {
            mutate(&mut rng, &mut p);
        }
        hear(&d, p);
        // Segmented messages in every order, each with its checksum right.
        if rng.below(8) == 0 {
            let size = 1 + rng.below(300);
            let (session, part) = (rng.below(2) as u8, rng.bytes(40));
            let p = if rng.below(2) == 0 {
                first_segment(session, size, &part)
            } else {
                next_segment(session, size, rng.below(size), &part)
            };
            hear(&d, p);
        }
        if round % 32 == 0 {
            // The timers and tasks the frames started.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(panics.load(Ordering::SeqCst), 0, "round {round}");
    }
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(panics.load(Ordering::SeqCst), 0);
    assert!(d.with_node(NODE, |n| n.values.len()).unwrap() <= MAX_VALUES);
}

#[tokio::test(start_paused = true)]
async fn the_timer_of_a_segmented_message_leaves_the_next_message_alone() {
    let panics = count_panics();
    let d = driver();
    // 10 bytes of 100, then within the timer's time a new message of 8 bytes with the same
    // session: the first one's missing byte 10 does not exist in it.
    hear(&d, first_segment(1, 100, &[0; 10]));
    tokio::time::sleep(Duration::from_millis(100)).await;
    hear(&d, first_segment(1, 8, &[0; 1]));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(panics.load(Ordering::SeqCst), 0);
    // The second message still completes.
    let mut events = d.subscribe();
    hear(&d, next_segment(1, 8, 0, &[0x25, 0x03, 0xFF, 0xFF, 0, 0, 0, 0]));
    assert!(matches!(events.try_recv(), Ok(Event::MetadataUpdated { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_node_has_a_limited_number_of_values() {
    let d = driver();
    // Nobody asked: a description of a parameter outside the interview is not taken.
    hear(&d, vec![0x70, 0x0F, 0x12, 0x34, 0x01, 0, 1, 0, 0, 0]);
    let count = |d: &Driver| d.with_node(NODE, |n: &Node| n.values.len()).unwrap();
    assert_eq!(count(&d), 0);
    d.lock().nodes.get_mut(&NODE).unwrap().interviewing = true;
    let describe = |param: u16| {
        let b = param.to_be_bytes();
        vec![0x70, 0x0F, b[0], b[1], 0x01, 0, 1, 0, 0, 0]
    };
    hear(&d, describe(7));
    assert_eq!(count(&d), 1);
    for param in 0..=u16::MAX {
        hear(&d, describe(param));
        // An unfinished name ("1 report follows").
        let b = param.to_be_bytes();
        hear(&d, vec![0x70, 0x0B, b[0], b[1], 1, b'n']);
    }
    assert_eq!(count(&d), MAX_VALUES);
    let parts = d
        .value(NODE, &ValueId::new(id::CONFIGURATION, 0, "nameParts"))
        .and_then(|v| v.as_object().map(|o| o.len()));
    assert!(parts.unwrap_or(0) <= 1, "{parts:?}");
    // What is there goes on changing.
    let vid = ValueId::new(id::CONFIGURATION, 0, 7u32);
    hear(&d, vec![0x70, 0x06, 7, 1, 42]);
    assert_eq!(d.value(NODE, &vid), Some(serde_json::json!(42)));
}

#[tokio::test(start_paused = true)]
async fn a_colour_that_is_not_six_hexadecimal_digits_is_refused() {
    let d = driver();
    d.lock()
        .nodes
        .get_mut(&NODE)
        .unwrap()
        .endpoint_mut(0)
        .add_supported(id::COLOR_SWITCH, false);
    let hex = ValueId::new(id::COLOR_SWITCH, 0, "hexColor");
    // Six bytes each: one is cut inside a letter, the others are read as numbers by some.
    for text in ["a\u{e9}aaa", "+1+2+3", "gg0000"] {
        let r = crate::cc::set_value(&d, NODE, &hex, &serde_json::json!(text), &Default::default()).await;
        assert!(
            matches!(r, Err(crate::DriverError::InvalidArgument(_))),
            "{text}: {r:?}"
        );
    }
}
