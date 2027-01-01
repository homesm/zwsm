//! Per-node security state: S0 nonces in both directions, S2 SPANs, sequence numbers and
//! temporary keys of an S2 bootstrapping. Lives behind the driver's lock; the cryptography is
//! in `zwsm_proto::security`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use zwsm_proto::security::{CtrDrbg, Key, S0Keys, S2Keys, SecurityClass, mixed_entropy};

/// How long a nonce we handed out stays valid (S0: 3 to 20 s; we keep it 10 s).
pub const S0_NONCE_LIFETIME: Duration = Duration::from_secs(10);
/// S0 nonces we keep per node at most.
pub const S0_NONCES_PER_NODE: usize = 8;
/// Nodes with S0 state at most (bounds the table against a flood of nonce requests).
pub const S0_NODES: usize = 256;
/// SPANs at most (every node of a full Long Range network fits).
pub const S2_SPANS: usize = 4096;

/// The network keys the driver was given.
#[derive(Clone, Default)]
pub struct NetworkKeys {
    pub s0: Option<Key>,
    pub s2_unauthenticated: Option<Key>,
    pub s2_authenticated: Option<Key>,
    pub s2_access_control: Option<Key>,
    pub lr_s2_authenticated: Option<Key>,
    pub lr_s2_access_control: Option<Key>,
}

impl NetworkKeys {
    pub fn get(&self, class: SecurityClass, long_range: bool) -> Option<Key> {
        match (class, long_range) {
            (SecurityClass::S0Legacy, _) => self.s0,
            (SecurityClass::S2Unauthenticated, false) => self.s2_unauthenticated,
            (SecurityClass::S2Authenticated, false) => self.s2_authenticated,
            (SecurityClass::S2AccessControl, false) => self.s2_access_control,
            (SecurityClass::S2Authenticated, true) => self.lr_s2_authenticated.or(self.s2_authenticated),
            (SecurityClass::S2AccessControl, true) => self.lr_s2_access_control.or(self.s2_access_control),
            (SecurityClass::S2Unauthenticated, true) => None,
            (SecurityClass::None, _) => None,
        }
    }
}

struct S0Nonce {
    value: [u8; 8],
    expires: Instant,
}

/// What we know of an S2 peer's singlecast PAN.
pub enum Span {
    /// We sent our entropy (Nonce Report); the peer will send its own in a SPAN extension.
    LocalEi([u8; 16]),
    /// The peer sent its entropy (Nonce Report with SOS); we add ours when sending.
    RemoteEi([u8; 16]),
    /// Established.
    Established {
        class: Option<SecurityClass>,
        drbg: CtrDrbg,
    },
}

pub struct SecurityState {
    pub keys: NetworkKeys,
    s0_keys: Option<S0Keys>,
    s2_keys: HashMap<(SecurityClass, bool), S2Keys>,
    /// Nonces we handed out, by node: the receiver nonce of an S0 message to us.
    s0_ours: HashMap<u16, Vec<S0Nonce>>,
    /// Our random generator for nonces and entropy (seeded from the system).
    rng: CtrDrbg,
    pub spans: HashMap<u16, Span>,
    /// Our next sequence number per peer.
    own_seq: HashMap<u16, u8>,
    /// The peer's last sequence number per peer, to drop duplicates.
    peer_seq: HashMap<u16, u8>,
    /// Temporary keys during an S2 bootstrapping, by node.
    pub temp_keys: HashMap<u16, S2Keys>,
}

impl SecurityState {
    pub fn new(keys: NetworkKeys) -> Result<SecurityState, getrandom::Error> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed)?;
        let s0_keys = keys.s0.as_ref().map(S0Keys::derive);
        let mut s2_keys = HashMap::new();
        for class in SecurityClass::S2 {
            for lr in [false, true] {
                if let Some(k) = keys.get(class, lr) {
                    s2_keys.insert((class, lr), S2Keys::from_network_key(&k));
                }
            }
        }
        Ok(SecurityState {
            keys,
            s0_keys,
            s2_keys,
            s0_ours: HashMap::new(),
            rng: CtrDrbg::new(&seed, None),
            spans: HashMap::new(),
            own_seq: HashMap::new(),
            peer_seq: HashMap::new(),
            temp_keys: HashMap::new(),
        })
    }

    pub fn random16(&mut self) -> [u8; 16] {
        self.rng.generate16()
    }

    pub fn random32(&mut self) -> [u8; 32] {
        let mut b = [0u8; 32];
        self.rng.generate(&mut b);
        b
    }

    pub fn s0_keys(&self) -> Option<&S0Keys> {
        self.s0_keys.as_ref()
    }

    pub fn s2_keys(&self, class: SecurityClass, long_range: bool) -> Option<&S2Keys> {
        self.s2_keys.get(&(class, long_range))
    }

    pub fn has_s2_key(&self, class: SecurityClass, long_range: bool) -> bool {
        self.s2_keys.contains_key(&(class, long_range))
    }

    // --- S0 -----------------------------------------------------------------------------

    /// A fresh nonce for `node` (answering its Nonce Get). The first byte (nonce ID) is unique
    /// among the node's live nonces.
    pub fn s0_new_nonce(&mut self, node: u16) -> [u8; 8] {
        let now = Instant::now();
        if self.s0_ours.len() >= S0_NODES && !self.s0_ours.contains_key(&node) {
            self.s0_ours.retain(|_, v| {
                v.retain(|n| n.expires > now);
                !v.is_empty()
            });
            if self.s0_ours.len() >= S0_NODES {
                // Still full of live nonces: drop an arbitrary node's.
                if let Some(k) = self.s0_ours.keys().next().copied() {
                    self.s0_ours.remove(&k);
                }
            }
        }
        let list = self.s0_ours.entry(node).or_default();
        list.retain(|n| n.expires > now);
        if list.len() >= S0_NONCES_PER_NODE {
            list.remove(0);
        }
        loop {
            let r = self.rng.generate16();
            let mut value = [0u8; 8];
            value.copy_from_slice(&r[..8]);
            let list = self.s0_ours.entry(node).or_default();
            if value[0] != 0 && !list.iter().any(|n| n.value[0] == value[0]) {
                list.push(S0Nonce {
                    value,
                    expires: now + S0_NONCE_LIFETIME,
                });
                return value;
            }
        }
    }

    /// Takes (and forgets) the nonce with this ID we gave `node`.
    pub fn s0_take_nonce(&mut self, node: u16, nonce_id: u8) -> Option<[u8; 8]> {
        let now = Instant::now();
        let list = self.s0_ours.get_mut(&node)?;
        let i = list
            .iter()
            .position(|n| n.value[0] == nonce_id && n.expires > now)?;
        Some(list.remove(i).value)
    }

    // --- S2 -----------------------------------------------------------------------------

    /// Our entropy for a Nonce Report to `node`: remembered until the node's SPAN extension.
    pub fn s2_local_ei(&mut self, node: u16) -> [u8; 16] {
        let ei = self.rng.generate16();
        self.bound_spans(node);
        self.spans.insert(node, Span::LocalEi(ei));
        self.peer_seq.remove(&node);
        ei
    }

    pub fn s2_store_remote_ei(&mut self, node: u16, ei: [u8; 16]) {
        self.bound_spans(node);
        self.spans.insert(node, Span::RemoteEi(ei));
    }

    fn bound_spans(&mut self, node: u16) {
        if self.spans.len() >= S2_SPANS
            && !self.spans.contains_key(&node)
            && let Some(k) = self.spans.keys().next().copied()
        {
            self.spans.remove(&k);
        }
    }

    /// The keys a SPAN of this class uses: the class's permanent keys, or the node's temporary
    /// keys during bootstrapping (`None`).
    fn keys_for(&self, node: u16, class: Option<SecurityClass>, long_range: bool) -> Option<&S2Keys> {
        match class {
            Some(c) => self.s2_keys.get(&(c, long_range)),
            None => self.temp_keys.get(&node),
        }
    }

    /// Establishes the SPAN from both entropies (sender's first) for `class` (`None`: the
    /// temporary keys of a bootstrapping).
    pub fn s2_establish(
        &mut self,
        node: u16,
        class: Option<SecurityClass>,
        long_range: bool,
        sender_ei: &[u8; 16],
        receiver_ei: &[u8; 16],
    ) -> bool {
        let Some(keys) = self.keys_for(node, class, long_range) else {
            return false;
        };
        let mei = mixed_entropy(sender_ei, receiver_ei);
        let drbg = CtrDrbg::new(&mei, Some(&keys.personalization));
        self.spans.insert(node, Span::Established { class, drbg });
        true
    }

    pub fn s2_span_class(&self, node: u16) -> Option<Option<SecurityClass>> {
        match self.spans.get(&node) {
            Some(Span::Established { class, .. }) => Some(*class),
            _ => None,
        }
    }

    /// The next nonce of an established SPAN, with the CCM key of its class.
    pub fn s2_next_nonce(&mut self, node: u16, long_range: bool) -> Option<([u8; 13], [u8; 16])> {
        let class = match self.spans.get(&node) {
            Some(Span::Established { class, .. }) => *class,
            _ => return None,
        };
        let key = self.keys_for(node, class, long_range)?.ccm;
        match self.spans.get_mut(&node) {
            Some(Span::Established { drbg, .. }) => Some((drbg.next_nonce(), key)),
            _ => None,
        }
    }

    pub fn s2_reset(&mut self, node: u16) {
        self.spans.remove(&node);
        self.peer_seq.remove(&node);
    }

    pub fn next_sequence(&mut self, node: u16) -> u8 {
        let next = match self.own_seq.get(&node) {
            Some(s) => s.wrapping_add(1),
            None => self.rng.generate16()[0],
        };
        self.own_seq.insert(node, next);
        next
    }

    /// True when `seq` repeats the peer's previous one (a duplicate to drop).
    pub fn is_duplicate(&self, node: u16, seq: u8) -> bool {
        self.peer_seq.get(&node) == Some(&seq)
    }

    /// False when `seq` repeats the peer's previous one (a duplicate to drop).
    pub fn accept_sequence(&mut self, node: u16, seq: u8) -> bool {
        if self.peer_seq.get(&node) == Some(&seq) {
            return false;
        }
        self.peer_seq.insert(node, seq);
        true
    }

    pub fn forget_node(&mut self, node: u16) {
        self.s0_ours.remove(&node);
        self.spans.remove(&node);
        self.own_seq.remove(&node);
        self.peer_seq.remove(&node);
        self.temp_keys.remove(&node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> SecurityState {
        SecurityState::new(NetworkKeys {
            s0: Some([1; 16]),
            s2_access_control: Some([2; 16]),
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn s0_nonces_are_single_use_and_unique_per_id() {
        let mut s = state();
        let a = s.s0_new_nonce(5);
        let b = s.s0_new_nonce(5);
        assert_ne!(a[0], b[0]);
        assert_eq!(s.s0_take_nonce(5, a[0]), Some(a));
        assert_eq!(s.s0_take_nonce(5, a[0]), None);
        assert_eq!(s.s0_take_nonce(6, b[0]), None);
    }

    #[test]
    fn two_sides_agree_on_span_nonces() {
        let mut a = state();
        let mut b = state();
        let ei_b = b.s2_local_ei(1);
        let ei_a = a.random16();
        assert!(a.s2_establish(2, Some(SecurityClass::S2AccessControl), false, &ei_a, &ei_b));
        assert!(b.s2_establish(1, Some(SecurityClass::S2AccessControl), false, &ei_a, &ei_b));
        assert_eq!(a.s2_next_nonce(2, false), b.s2_next_nonce(1, false));
        assert!(!a.s2_establish(2, Some(SecurityClass::S2Authenticated), false, &ei_a, &ei_b));
    }

    #[test]
    fn duplicates_are_detected() {
        let mut s = state();
        assert!(s.accept_sequence(4, 10));
        assert!(!s.accept_sequence(4, 10));
        assert!(s.accept_sequence(4, 11));
    }
}
