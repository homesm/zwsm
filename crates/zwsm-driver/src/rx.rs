//! Receiving from nodes: security, CRC-16, Multi Channel, Supervision, Multi Command and
//! Transport Service are removed, then the command goes to its command class and to whoever
//! waits for it. Nothing here waits for the module.

use tracing::{debug, trace, warn};
use zwsm_proto::cc::id;
use zwsm_proto::security::{self as sec, Extension, SecurityClass};
use zwsm_proto::serialapi::{self, ApplicationCommand, FrameKind};

use crate::driver::{Driver, now_ms};
use crate::tx::Security;

/// How a command arrived, for the handlers and for replies.
#[derive(Debug, Clone, Copy)]
pub struct RxMeta {
    pub node: u16,
    pub endpoint: u8,
    pub kind: FrameKind,
    pub security: Security,
    pub rssi: Option<i8>,
    /// The Supervision session to confirm once handled.
    pub supervision: Option<u8>,
}

/// Nesting at most (encapsulations inside encapsulations).
const MAX_DEPTH: u8 = 6;

/// CRC-16-CCITT (polynomial 0x1021, start 0x1D0F), as CRC-16 Encapsulation uses it.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0x1D0F;
    for b in data {
        crc ^= u16::from(*b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

impl Driver {
    pub(crate) fn on_application_command(&self, cmd: ApplicationCommand) {
        let node = cmd.source;
        if cmd.payload.is_empty() {
            return;
        }
        let known = self.lock().nodes.contains_key(&node);
        let rssi = cmd.rssi.and_then(|r| r.dbm());
        if known {
            if let Some(n) = self.lock().nodes.get_mut(&node) {
                n.stats.commands_rx += 1;
                n.stats.last_seen = Some(now_ms());
                n.cache.last_seen_ms = n.stats.last_seen;
                if rssi.is_some() {
                    n.stats.rssi = rssi;
                }
            }
            self.node_heard(node);
        } else if !crate::inclusion::accepts_unknown(self, node) {
            debug!(node, "command from a node that is not in the network");
            return;
        }
        trace!(node, payload = %crate::link::hex(&cmd.payload), "received");
        let meta = RxMeta {
            node,
            endpoint: 0,
            kind: cmd.kind(),
            security: Security::None,
            rssi,
            supervision: None,
        };
        self.process(meta, &cmd.payload, 0);
    }

    fn process(&self, mut meta: RxMeta, p: &[u8], depth: u8) {
        if depth > MAX_DEPTH || p.len() < 2 {
            if p.len() == 1 && p[0] == 0x00 {
                // No Operation.
                return;
            }
            if p.len() < 2 {
                return;
            }
            warn!(node = meta.node, "too deeply nested encapsulation dropped");
            return;
        }
        let cc = u16::from(p[0]);
        let cmd = p[1];
        match (cc, cmd) {
            // Security 2
            (id::SECURITY_2, 0x01) => self.reply_s2_nonce(meta.node),
            (id::SECURITY_2, 0x02) => self.on_s2_nonce_report(meta.node, &p[2..]),
            (id::SECURITY_2, 0x03) => {
                if let Some((inner, class)) = self.s2_decapsulate(meta.node, &p[2..]) {
                    meta.security = class;
                    self.process(meta, &inner, depth + 1);
                }
            }
            // Security 0
            (id::SECURITY, 0x40) => self.reply_s0_nonce(meta.node),
            (id::SECURITY, 0x81) | (id::SECURITY, 0xC1) => {
                if cmd == 0xC1 {
                    self.reply_s0_nonce(meta.node);
                }
                if let Some(inner) = self.s0_decapsulate(meta.node, &p[2..]) {
                    meta.security = Security::S0;
                    self.process(meta, &inner, depth + 1);
                }
            }
            // CRC-16
            (id::CRC16, 0x01) => {
                if p.len() < 4 {
                    return;
                }
                let (body, crc) = p.split_at(p.len() - 2);
                if crc16(body) == u16::from_be_bytes([crc[0], crc[1]]) {
                    self.process(meta, &body[2..], depth + 1);
                } else {
                    warn!(node = meta.node, "CRC-16 mismatch; dropped");
                    if let Some(n) = self.lock().nodes.get_mut(&meta.node) {
                        n.stats.commands_dropped_rx += 1;
                    }
                }
            }
            // Multi Channel Command Encapsulation
            (id::MULTI_CHANNEL, 0x0D) => {
                if p.len() < 5 {
                    return;
                }
                let source = p[2] & 0x7F;
                // A bit-addressed destination is for several of our endpoints; we have one.
                meta.endpoint = source;
                self.process(meta, &p[4..], depth + 1);
            }
            // Multi Instance (Multi Channel V1) encapsulation
            (id::MULTI_CHANNEL, 0x06) => {
                if p.len() < 4 {
                    return;
                }
                meta.endpoint = p[2];
                self.process(meta, &p[3..], depth + 1);
            }
            // Supervision Get from the node: handle, then confirm.
            (id::SUPERVISION, 0x01) => {
                if p.len() < 4 {
                    return;
                }
                let session = p[2] & 0x3F;
                let len = p[3] as usize;
                let inner = &p[4..(4 + len).min(p.len())];
                meta.supervision = Some(session);
                self.process(meta, inner, depth + 1);
                if meta.kind == FrameKind::Singlecast {
                    self.spawn_encapsulated_reply(
                        meta.node,
                        meta.endpoint,
                        vec![0x6C, 0x02, session, 0xFF, 0x00],
                        meta.security,
                    );
                }
            }
            // Multi Command
            (id::MULTI_COMMAND, 0x01) => {
                let count = p.get(2).copied().unwrap_or(0) as usize;
                let mut i = 3;
                for _ in 0..count {
                    let Some(len) = p.get(i).map(|b| *b as usize) else {
                        break;
                    };
                    let Some(inner) = p.get(i + 1..i + 1 + len) else {
                        break;
                    };
                    self.process(meta, inner, depth + 1);
                    i += 1 + len;
                }
            }
            // Transport Service
            (id::TRANSPORT_SERVICE, c)
                if c & 0xF8 == 0xC0
                    || c & 0xF8 == 0xE0
                    || c & 0xF8 == 0xC8
                    || c & 0xF8 == 0xE8
                    || c & 0xF8 == 0xF0 =>
            {
                if let Some(whole) = crate::transport_service::on_segment(self, meta.node, &p[1..]) {
                    self.process(meta, &whole, depth + 1);
                }
            }
            _ => self.dispatch(meta, cc, cmd, &p[2..]),
        }
    }

    /// The command itself: its command class, then any waiter.
    fn dispatch(&self, meta: RxMeta, cc: u16, cmd: u8, params: &[u8]) {
        // Extended command class IDs (0xF1xx) are two bytes; none is implemented beyond being
        // reported.
        crate::cc::handle(self, &meta, cc, cmd, params);
        self.deliver(meta.node, meta.endpoint, cc, cmd, params);
    }

    fn on_s2_nonce_report(&self, node: u16, p: &[u8]) {
        // seq, flags (SOS 0x01, MOS 0x02), receiver EI when SOS.
        let flags = p.get(1).copied().unwrap_or(0);
        if flags & 0x01 != 0 && p.len() >= 18 {
            let mut ei = [0u8; 16];
            ei.copy_from_slice(&p[2..18]);
            self.lock().security.s2_store_remote_ei(node, ei);
        }
        self.deliver(node, 0, id::SECURITY_2, 0x02, p);
    }

    /// Decrypts an S2 Message Encapsulation (parameters after the command byte). On failure,
    /// asks the node to resynchronize (Nonce Report with SOS).
    fn s2_decapsulate(&self, node: u16, p: &[u8]) -> Option<(Vec<u8>, Security)> {
        if p.len() < 2 + sec::S2_TAG_LEN {
            return None;
        }
        let seq = p[0];
        let flags = p[1];
        let mut offset = 2;
        let mut extensions = Vec::new();
        if flags & 0x01 != 0 {
            let (list, used) = Extension::parse_list(&p[2..])?;
            extensions = list;
            offset += used;
        }
        if p.len() < offset + sec::S2_TAG_LEN {
            return None;
        }
        let unencrypted = &p[..offset];
        let ciphertext = &p[offset..p.len() - sec::S2_TAG_LEN];
        let tag = &p[p.len() - sec::S2_TAG_LEN..];
        let (home_id, own) = {
            let s = self.lock();
            (s.controller.home_id, s.controller.own_node_id)
        };
        let msg_len = (2 + p.len()) as u16;
        let aad = sec::s2_aad(node, own, home_id, msg_len, unencrypted);
        let long_range = serialapi::is_long_range(node);

        if self.lock().security.is_duplicate(node, seq) {
            debug!(node, seq, "duplicate S2 frame dropped");
            return None;
        }

        // A SPAN extension carries the sender's entropy: combine it with ours.
        let span_ei = extensions
            .iter()
            .find(|e| e.ext_type == sec::ext::SPAN && e.data.len() == 16)
            .map(|e| {
                let mut ei = [0u8; 16];
                ei.copy_from_slice(&e.data);
                ei
            });

        // The classes to try: the node's granted S2 class, else every class we have a key for,
        // and the temporary keys during a bootstrapping.
        let candidates: Vec<Option<SecurityClass>> = {
            let s = self.lock();
            let mut c = Vec::new();
            let granted = s
                .nodes
                .get(&node)
                .and_then(|n| n.highest_security_class())
                .filter(|c| c.is_s2());
            if s.security.temp_keys.contains_key(&node) {
                c.push(None);
            }
            match granted {
                Some(g) => c.push(Some(g)),
                None => {
                    for class in SecurityClass::S2 {
                        if s.security.has_s2_key(class, long_range) {
                            c.push(Some(class));
                        }
                    }
                }
            }
            c
        };

        let try_decrypt = |d: &Driver,
                           class: Option<SecurityClass>,
                           fresh: Option<([u8; 16], [u8; 16])>|
         -> Option<Vec<u8>> {
            let mut s = d.lock();
            if let Some((sender_ei, receiver_ei)) = fresh {
                if !s
                    .security
                    .s2_establish(node, class, long_range, &sender_ei, &receiver_ei)
                {
                    return None;
                }
            } else if s.security.s2_span_class(node) != Some(class) {
                return None;
            }
            let (nonce, key) = s.security.s2_next_nonce(node, long_range)?;
            drop(s);
            let mut buf = ciphertext.to_vec();
            sec::ccm_decrypt(&key, &nonce, &aad, &mut buf, tag).then_some(buf)
        };

        let mut plain = None;
        let mut used_class = None;
        if let Some(sender_ei) = span_ei {
            let local = match self.lock().security.spans.get(&node) {
                Some(crate::security::Span::LocalEi(ei)) => Some(*ei),
                _ => None,
            };
            if let Some(receiver_ei) = local {
                for class in &candidates {
                    if let Some(p) = try_decrypt(self, *class, Some((sender_ei, receiver_ei))) {
                        plain = Some(p);
                        used_class = Some(*class);
                        break;
                    }
                }
            }
        } else {
            let established = self.lock().security.s2_span_class(node);
            if let Some(class) = established {
                // The nonce may have advanced by lost frames: try a few.
                for _ in 0..5 {
                    if let Some(p) = try_decrypt(self, class, None) {
                        plain = Some(p);
                        used_class = Some(class);
                        break;
                    }
                }
            }
        }
        if plain.is_some() {
            self.lock().security.accept_sequence(node, seq);
        }
        let Some(mut plain) = plain else {
            debug!(node, "S2 decryption failed; asking the node to resynchronize");
            if let Some(n) = self.lock().nodes.get_mut(&node) {
                n.stats.commands_dropped_rx += 1;
            }
            self.reply_s2_nonce(node);
            return None;
        };
        // Encrypted extensions (MPAN) come first in the plain text.
        if flags & 0x02 != 0 {
            let (list, used) = Extension::parse_list(&plain)?;
            for e in list {
                if e.ext_type == sec::ext::MPAN {
                    trace!(node, "received an MPAN");
                }
            }
            plain.drain(..used);
        }
        let security = match used_class.flatten() {
            Some(c) => Security::S2(c),
            None => Security::S2Temporary,
        };
        Some((plain, security))
    }

    /// Decrypts an S0 Message Encapsulation (parameters after the command byte).
    fn s0_decapsulate(&self, node: u16, p: &[u8]) -> Option<Vec<u8>> {
        // sender nonce (8), ciphertext, receiver nonce ID (1), MAC (8)
        if p.len() < 8 + 1 + 1 + 8 {
            return None;
        }
        let sender_nonce = &p[..8];
        let ct = &p[8..p.len() - 9];
        let nonce_id = p[p.len() - 9];
        let mac = &p[p.len() - 8..];
        let (own, receiver_nonce, keys) = {
            let mut s = self.lock();
            let own = s.controller.own_node_id;
            let rn = s.security.s0_take_nonce(node, nonce_id);
            let keys = s.security.s0_keys().map(|k| (k.enc, k.auth));
            (own, rn, keys)
        };
        let Some(receiver_nonce) = receiver_nonce else {
            debug!(node, "S0 frame with an unknown or expired nonce dropped");
            return None;
        };
        let (enc, auth) = keys?;
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(sender_nonce);
        iv[8..].copy_from_slice(&receiver_nonce);
        let expected = sec::s0_mac(&auth, &iv, 0x81, node as u8, own as u8, ct);
        // The MAC covers the header the node used (0x81 or 0xC1).
        let expected_c1 = sec::s0_mac(&auth, &iv, 0xC1, node as u8, own as u8, ct);
        if expected.as_slice() != mac && expected_c1.as_slice() != mac {
            warn!(node, "S0 MAC mismatch; dropped");
            return None;
        }
        let plain = sec::s0_ofb(&enc, &iv, ct);
        // The first byte is sequencing; two-frame sequences are not reassembled.
        let seq = *plain.first()?;
        if seq & 0x10 != 0 {
            debug!(node, "sequenced S0 frame (two parts) not supported; dropped");
            return None;
        }
        Some(plain[1..].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_is_crc16_aug_ccitt() {
        // The catalogued check value of CRC-16/AUG-CCITT (poly 0x1021, init 0x1D0F).
        assert_eq!(crc16(b"123456789"), 0xE5CC);
    }
}
