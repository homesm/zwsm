//! Security S0 and S2 cryptography (Z-Wave Application specification, Security 0 and
//! Security 2 Command Classes). Pure functions and small state machines; the driver keeps the
//! per-node state and decides when to use them.

use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};

pub type Key = [u8; 16];
pub type Block = [u8; 16];

fn cipher(key: &Key) -> Aes128 {
    Aes128::new(&(*key).into())
}

/// One AES-128 block.
pub fn aes_ecb(key: &Key, block: &Block) -> Block {
    let mut b = *block;
    cipher(key).encrypt_block((&mut b).into());
    b
}

fn xor_into(a: &mut [u8], b: &[u8]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x ^= y;
    }
}

/// Increments a big-endian counter in place.
pub fn increment(v: &mut [u8]) {
    for b in v.iter_mut().rev() {
        *b = b.wrapping_add(1);
        if *b != 0 {
            break;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// AES-CMAC (RFC 4493), the base of S2's key derivations.

fn shift_left(b: &Block) -> Block {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = b[i] << 1;
        if i < 15 {
            out[i] |= b[i + 1] >> 7;
        }
    }
    out
}

fn cmac_subkeys(key: &Key) -> (Block, Block) {
    let l = aes_ecb(key, &[0u8; 16]);
    let mut k1 = shift_left(&l);
    if l[0] & 0x80 != 0 {
        k1[15] ^= 0x87;
    }
    let mut k2 = shift_left(&k1);
    if k1[0] & 0x80 != 0 {
        k2[15] ^= 0x87;
    }
    (k1, k2)
}

pub fn cmac(key: &Key, message: &[u8]) -> Block {
    let c = cipher(key);
    let (k1, k2) = cmac_subkeys(key);
    let n = message.len().div_ceil(16).max(1);
    let complete = !message.is_empty() && message.len().is_multiple_of(16);
    let mut x = [0u8; 16];
    for i in 0..n - 1 {
        xor_into(&mut x, &message[i * 16..(i + 1) * 16]);
        c.encrypt_block((&mut x).into());
    }
    let mut last = [0u8; 16];
    let tail = &message[(n - 1) * 16..];
    last[..tail.len()].copy_from_slice(tail);
    if complete {
        xor_into(&mut last, &k1);
    } else {
        last[tail.len()] = 0x80;
        xor_into(&mut last, &k2);
    }
    xor_into(&mut x, &last);
    c.encrypt_block((&mut x).into());
    x
}

// ---------------------------------------------------------------------------------------------
// S0: AES-128 with OFB encryption and a CBC-MAC, keys derived from the network key.

pub struct S0Keys {
    pub auth: Key,
    pub enc: Key,
}

impl S0Keys {
    pub fn derive(network_key: &Key) -> S0Keys {
        S0Keys {
            auth: aes_ecb(network_key, &[0x55; 16]),
            enc: aes_ecb(network_key, &[0xAA; 16]),
        }
    }
}

/// AES-128 OFB with the 16-byte IV (sender nonce ‖ receiver nonce); the same both ways.
pub fn s0_ofb(key: &Key, iv: &Block, data: &[u8]) -> Vec<u8> {
    let c = cipher(key);
    let mut stream = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        c.encrypt_block((&mut stream).into());
        out.extend(chunk.iter().zip(stream.iter()).map(|(a, b)| a ^ b));
    }
    out
}

/// S0's 8-byte MAC: AES CBC-MAC over IV ‖ header ‖ sender ‖ receiver ‖ length ‖ ciphertext,
/// with the IV encrypted first and the data zero-padded to whole blocks.
pub fn s0_mac(
    auth_key: &Key,
    iv: &Block,
    header: u8,
    sender: u8,
    receiver: u8,
    ciphertext: &[u8],
) -> [u8; 8] {
    let c = cipher(auth_key);
    let mut data = Vec::with_capacity(4 + ciphertext.len());
    data.push(header);
    data.push(sender);
    data.push(receiver);
    data.push(ciphertext.len() as u8);
    data.extend_from_slice(ciphertext);
    let mut x = *iv;
    c.encrypt_block((&mut x).into());
    for chunk in data.chunks(16) {
        let mut blk = [0u8; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        xor_into(&mut x, &blk);
        c.encrypt_block((&mut x).into());
    }
    let mut mac = [0u8; 8];
    mac.copy_from_slice(&x[..8]);
    mac
}

// ---------------------------------------------------------------------------------------------
// S2 key derivation (CKDF on AES-CMAC).

const CONST_PRK: Key = [0x33; 16];
const CONST_TE: [u8; 15] = [0x88; 15];
const CONST_NK: [u8; 15] = [0x55; 15];
const CONST_NONCE: Key = [0x26; 16];
const CONST_EI: [u8; 15] = [0x88; 15];

/// The keys one S2 network key (permanent or temporary) yields.
#[derive(Clone)]
pub struct S2Keys {
    pub ccm: Key,
    pub mpan: Key,
    pub personalization: [u8; 32],
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::with_capacity(parts.iter().map(|p| p.len()).sum());
    for p in parts {
        v.extend_from_slice(p);
    }
    v
}

impl S2Keys {
    /// From a permanent network key (CKDF-NetworkKeyExpand).
    pub fn from_network_key(pnk: &Key) -> S2Keys {
        let t1 = cmac(pnk, &cat(&[&CONST_NK, &[0x01]]));
        let t2 = cmac(pnk, &cat(&[&t1, &CONST_NK, &[0x02]]));
        let t3 = cmac(pnk, &cat(&[&t2, &CONST_NK, &[0x03]]));
        let t4 = cmac(pnk, &cat(&[&t3, &CONST_NK, &[0x04]]));
        let mut personalization = [0u8; 32];
        personalization[..16].copy_from_slice(&t2);
        personalization[16..].copy_from_slice(&t3);
        S2Keys {
            ccm: t1,
            mpan: t4,
            personalization,
        }
    }

    /// The temporary keys of a key exchange, from the ECDH shared secret and both public keys,
    /// sender's first (CKDF-TempExtract and CKDF-TempExpand).
    pub fn temporary(shared_secret: &[u8; 32], pub_a: &[u8; 32], pub_b: &[u8; 32]) -> S2Keys {
        let prk = cmac(&CONST_PRK, &cat(&[shared_secret, pub_a, pub_b]));
        let t1 = cmac(&prk, &cat(&[&CONST_TE, &[0x01]]));
        let t2 = cmac(&prk, &cat(&[&t1, &CONST_TE, &[0x02]]));
        let t3 = cmac(&prk, &cat(&[&t2, &CONST_TE, &[0x03]]));
        let mut personalization = [0u8; 32];
        personalization[..16].copy_from_slice(&t2);
        personalization[16..].copy_from_slice(&t3);
        // Temporary keys have no multicast key.
        S2Keys {
            ccm: t1,
            mpan: [0; 16],
            personalization,
        }
    }
}

/// The mixed entropy input of a singlecast nonce: from the sender's and receiver's entropy
/// inputs (CKDF-MEI-Extract and CKDF-MEI-Expand).
pub fn mixed_entropy(sender_ei: &[u8; 16], receiver_ei: &[u8; 16]) -> [u8; 32] {
    let prk = cmac(&CONST_NONCE, &cat(&[sender_ei, receiver_ei]));
    let t1 = cmac(&prk, &cat(&[&CONST_EI, &[0x00], &CONST_EI, &[0x01]]));
    let t2 = cmac(&prk, &cat(&[&t1, &CONST_EI, &[0x02]]));
    let mut mei = [0u8; 32];
    mei[..16].copy_from_slice(&t1);
    mei[16..].copy_from_slice(&t2);
    mei
}

// ---------------------------------------------------------------------------------------------
// CTR_DRBG with AES-128, no derivation function (NIST SP 800-90A), as S2 uses it for nonces.

#[derive(Clone)]
pub struct CtrDrbg {
    key: Key,
    v: Block,
}

impl CtrDrbg {
    /// Instantiates from 32 bytes of entropy, XORed with an optional personalization string.
    pub fn new(entropy: &[u8; 32], personalization: Option<&[u8; 32]>) -> CtrDrbg {
        let mut seed = *entropy;
        if let Some(p) = personalization {
            xor_into(&mut seed, p);
        }
        let mut d = CtrDrbg {
            key: [0; 16],
            v: [0; 16],
        };
        d.update(Some(&seed));
        d
    }

    fn update(&mut self, provided: Option<&[u8; 32]>) {
        let c = cipher(&self.key);
        let mut temp = [0u8; 32];
        for chunk in temp.chunks_mut(16) {
            increment(&mut self.v);
            let mut b = self.v;
            c.encrypt_block((&mut b).into());
            chunk.copy_from_slice(&b);
        }
        if let Some(p) = provided {
            xor_into(&mut temp, p);
        }
        self.key.copy_from_slice(&temp[..16]);
        self.v.copy_from_slice(&temp[16..]);
    }

    pub fn generate(&mut self, out: &mut [u8]) {
        let c = cipher(&self.key);
        for chunk in out.chunks_mut(16) {
            increment(&mut self.v);
            let mut b = self.v;
            c.encrypt_block((&mut b).into());
            chunk.copy_from_slice(&b[..chunk.len()]);
        }
        self.update(None);
    }

    pub fn generate16(&mut self) -> Block {
        let mut b = [0u8; 16];
        self.generate(&mut b);
        b
    }

    /// The next 13-byte singlecast nonce of a SPAN.
    pub fn next_nonce(&mut self) -> [u8; 13] {
        let b = self.generate16();
        let mut n = [0u8; 13];
        n.copy_from_slice(&b[..13]);
        n
    }
}

/// The 13-byte multicast nonce for an MPAN state, which then advances.
pub fn mpan_nonce(mpan_key: &Key, state: &mut Block) -> [u8; 13] {
    let b = aes_ecb(mpan_key, state);
    increment(state);
    let mut n = [0u8; 13];
    n.copy_from_slice(&b[..13]);
    n
}

// ---------------------------------------------------------------------------------------------
// AES-128-CCM with an 8-byte tag and a 13-byte nonce (RFC 3610, L = 2), S2's profile.

pub const S2_TAG_LEN: usize = 8;

/// Encrypts in place and returns the tag.
pub fn ccm_encrypt(key: &Key, nonce: &[u8; 13], aad: &[u8], data: &mut [u8]) -> Option<[u8; 8]> {
    use ccm::aead::array::Array;
    use ccm::aead::inout::InOutBuf;
    use ccm::consts::{U8, U13};
    use ccm::{AeadInOut, Ccm};
    let c = Ccm::<Aes128, U8, U13>::new(&Array::from(*key));
    let n: Array<u8, U13> = Array::from(*nonce);
    let tag = c.encrypt_inout_detached(&n, aad, InOutBuf::from(data)).ok()?;
    let mut t = [0u8; 8];
    t.copy_from_slice(&tag);
    Some(t)
}

/// Decrypts in place; false when the tag does not match (the data is then garbage).
pub fn ccm_decrypt(key: &Key, nonce: &[u8; 13], aad: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
    use ccm::aead::array::Array;
    use ccm::aead::inout::InOutBuf;
    use ccm::consts::{U8, U13};
    use ccm::{AeadInOut, Ccm};
    let Ok(tag) = Array::<u8, U8>::try_from(tag) else {
        return false;
    };
    let c = Ccm::<Aes128, U8, U13>::new(&Array::from(*key));
    let n: Array<u8, U13> = Array::from(*nonce);
    c.decrypt_inout_detached(&n, aad, InOutBuf::from(data), &tag)
        .is_ok()
}

/// The Additional Authenticated Data of an S2 Message Encapsulation: sender, destination
/// (receiver or multicast group), home ID, the command's total length, and its unencrypted part
/// from the sequence number through the unencrypted extensions. Node IDs take two bytes when
/// either is a Long Range ID.
pub fn s2_aad(sender: u16, destination: u16, home_id: u32, message_len: u16, unencrypted: &[u8]) -> Vec<u8> {
    let wide = sender > 255 || destination > 255;
    let mut v = Vec::with_capacity(10 + unencrypted.len());
    if wide {
        v.extend_from_slice(&sender.to_be_bytes());
        v.extend_from_slice(&destination.to_be_bytes());
    } else {
        v.push(sender as u8);
        v.push(destination as u8);
    }
    v.extend_from_slice(&home_id.to_be_bytes());
    v.extend_from_slice(&message_len.to_be_bytes());
    v.extend_from_slice(unencrypted);
    v
}

// ---------------------------------------------------------------------------------------------
// Curve25519 key agreement and DSKs.

pub struct KeyPair {
    secret: x25519_dalek::StaticSecret,
    pub public: [u8; 32],
}

impl KeyPair {
    pub fn from_private(private: [u8; 32]) -> KeyPair {
        let secret = x25519_dalek::StaticSecret::from(private);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        KeyPair { secret, public }
    }

    pub fn private_bytes(&self) -> [u8; 32] {
        self.secret.to_bytes()
    }

    pub fn shared_secret(&self, their_public: &[u8; 32]) -> [u8; 32] {
        self.secret
            .diffie_hellman(&x25519_dalek::PublicKey::from(*their_public))
            .to_bytes()
    }
}

/// A DSK as people read it: eight groups of five digits (`12345-...`), from the first 16 bytes
/// of a public key.
pub fn dsk_string(dsk: &[u8]) -> String {
    dsk.chunks(2)
        .take(8)
        .map(|c| format!("{:05}", u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])))
        .collect::<Vec<_>>()
        .join("-")
}

/// The 16 DSK bytes from `xxxxx-xxxxx-...`.
pub fn parse_dsk(s: &str) -> Option<[u8; 16]> {
    let parts: Vec<&str> = s.trim().split('-').collect();
    if parts.len() != 8 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, p) in parts.iter().enumerate() {
        if p.len() != 5 {
            return None;
        }
        let v: u32 = p.parse().ok()?;
        let v = u16::try_from(v).ok()?;
        out[i * 2..i * 2 + 2].copy_from_slice(&v.to_be_bytes());
    }
    Some(out)
}

/// The security classes and their bits in S2's key bitmask.
pub mod class {
    pub const S2_UNAUTHENTICATED: u8 = 0x01;
    pub const S2_AUTHENTICATED: u8 = 0x02;
    pub const S2_ACCESS_CONTROL: u8 = 0x04;
    pub const S0_LEGACY: u8 = 0x80;
}

/// A node's security class, from the highest down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityClass {
    None,
    S0Legacy,
    S2Unauthenticated,
    S2Authenticated,
    S2AccessControl,
}

impl SecurityClass {
    pub const S2: [SecurityClass; 3] = [
        SecurityClass::S2AccessControl,
        SecurityClass::S2Authenticated,
        SecurityClass::S2Unauthenticated,
    ];

    /// The bit in a KEX key bitmask.
    pub fn key_bit(self) -> u8 {
        match self {
            SecurityClass::None => 0,
            SecurityClass::S0Legacy => class::S0_LEGACY,
            SecurityClass::S2Unauthenticated => class::S2_UNAUTHENTICATED,
            SecurityClass::S2Authenticated => class::S2_AUTHENTICATED,
            SecurityClass::S2AccessControl => class::S2_ACCESS_CONTROL,
        }
    }

    pub fn is_s2(self) -> bool {
        matches!(
            self,
            SecurityClass::S2Unauthenticated
                | SecurityClass::S2Authenticated
                | SecurityClass::S2AccessControl
        )
    }

    /// zwave-js's names (`S2_AccessControl` …), used in the API.
    pub fn api_name(self) -> &'static str {
        match self {
            SecurityClass::None => "None",
            SecurityClass::S0Legacy => "S0_Legacy",
            SecurityClass::S2Unauthenticated => "S2_Unauthenticated",
            SecurityClass::S2Authenticated => "S2_Authenticated",
            SecurityClass::S2AccessControl => "S2_AccessControl",
        }
    }

    /// zwave-js's numbers for the classes (the API's `securityClass`).
    pub fn api_number(self) -> i8 {
        match self {
            SecurityClass::None => -1,
            SecurityClass::S2Unauthenticated => 0,
            SecurityClass::S2Authenticated => 1,
            SecurityClass::S2AccessControl => 2,
            SecurityClass::S0Legacy => 7,
        }
    }
}

/// S2 extensions in a Message Encapsulation.
pub mod ext {
    pub const SPAN: u8 = 0x01;
    pub const MPAN: u8 = 0x02;
    pub const MGRP: u8 = 0x03;
    pub const MOS: u8 = 0x04;
    pub const MORE_TO_FOLLOW: u8 = 0x80;
    pub const CRITICAL: u8 = 0x40;
    pub const TYPE_MASK: u8 = 0x3F;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extension {
    pub ext_type: u8,
    pub critical: bool,
    pub data: Vec<u8>,
}

impl Extension {
    pub fn span(sender_ei: &[u8; 16]) -> Extension {
        Extension {
            ext_type: ext::SPAN,
            critical: true,
            data: sender_ei.to_vec(),
        }
    }
    pub fn mgrp(group: u8) -> Extension {
        Extension {
            ext_type: ext::MGRP,
            critical: true,
            data: vec![group],
        }
    }
    pub fn mos() -> Extension {
        Extension {
            ext_type: ext::MOS,
            critical: false,
            data: Vec::new(),
        }
    }
    pub fn mpan(group: u8, state: &Block) -> Extension {
        let mut d = vec![group];
        d.extend_from_slice(state);
        Extension {
            ext_type: ext::MPAN,
            critical: true,
            data: d,
        }
    }

    /// MPAN travels encrypted; the others in the clear.
    pub fn is_encrypted(&self) -> bool {
        self.ext_type == ext::MPAN
    }

    pub fn encode(&self, more: bool, out: &mut Vec<u8>) {
        out.push((self.data.len() + 2) as u8);
        let mut t = self.ext_type & ext::TYPE_MASK;
        if more {
            t |= ext::MORE_TO_FOLLOW;
        }
        if self.critical {
            t |= ext::CRITICAL;
        }
        out.push(t);
        out.extend_from_slice(&self.data);
    }

    /// Extensions from `p` while "more to follow" is set; returns them and the bytes used.
    pub fn parse_list(p: &[u8]) -> Option<(Vec<Extension>, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        loop {
            let len = *p.get(i)? as usize;
            let t = *p.get(i + 1)?;
            if len < 2 {
                return None;
            }
            let data = p.get(i + 2..i + len)?.to_vec();
            out.push(Extension {
                ext_type: t & ext::TYPE_MASK,
                critical: t & ext::CRITICAL != 0,
                data,
            });
            i += len;
            if t & ext::MORE_TO_FOLLOW == 0 {
                break;
            }
            if out.len() > 8 {
                return None;
            }
        }
        Some((out, i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }
    fn key(s: &str) -> Key {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn cmac_rfc4493_vectors() {
        let k = key("2b7e151628aed2a6abf7158809cf4f3c");
        assert_eq!(cmac(&k, &[]).to_vec(), hex("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(
            cmac(&k, &hex("6bc1bee22e409f96e93d7e117393172a")).to_vec(),
            hex("070a16b46b4d4144f79bdd9dd04a287c")
        );
        let m40 = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411");
        assert_eq!(cmac(&k, &m40).to_vec(), hex("dfa66747de9ae63030ca32611497c827"));
        let m64 = hex(
            "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710",
        );
        assert_eq!(cmac(&k, &m64).to_vec(), hex("51f0bebf7e3b9d92fc49741779363cfe"));
    }

    #[test]
    fn ctr_drbg_nist_vector_without_df() {
        // NIST CAVS CTR_DRBG AES-128 no df, no prediction resistance, count 0
        // (from the vectors zwave-js tests against).
        let entropy: [u8; 32] = hex("ce50f33da5d4c1d3d4004eb35244b7f2cd7f2e5076fbf6780a7ff634b249a5fc")
            .try_into()
            .unwrap();
        let mut d = CtrDrbg::new(&entropy, None);
        let mut out = [0u8; 64];
        d.generate(&mut out);
        d.generate(&mut out);
        assert_eq!(
            out.to_vec(),
            hex(
                "6545c0529d372443b392ceb3ae3a99a30f963eaf313280f1d1a1e87f9db373d361e75d18018266499cccd64d9bbb8de0185f213383080faddec46bae1f784e5a"
            )
        );
    }

    #[test]
    fn s0_round_trip() {
        let nk = [0x11u8; 16];
        let keys = S0Keys::derive(&nk);
        let iv = [7u8; 16];
        let plain = b"\x00\x25\x01\xff";
        let ct = s0_ofb(&keys.enc, &iv, plain);
        assert_ne!(&ct[..], &plain[..]);
        assert_eq!(s0_ofb(&keys.enc, &iv, &ct), plain.to_vec());
        let mac = s0_mac(&keys.auth, &iv, 0x81, 1, 2, &ct);
        assert_ne!(mac, s0_mac(&keys.auth, &iv, 0x81, 1, 3, &ct));
    }

    #[test]
    fn ccm_round_trip_and_tamper() {
        let k = [3u8; 16];
        let n = [9u8; 13];
        let aad = s2_aad(1, 2, 0xe5d245bf, 20, &[0x05, 0x00]);
        let mut data = b"\x25\x01\xff".to_vec();
        let tag = ccm_encrypt(&k, &n, &aad, &mut data).unwrap();
        let mut copy = data.clone();
        assert!(ccm_decrypt(&k, &n, &aad, &mut copy, &tag));
        assert_eq!(copy, b"\x25\x01\xff");
        let mut copy = data.clone();
        assert!(!ccm_decrypt(
            &k,
            &n,
            &s2_aad(1, 3, 0xe5d245bf, 20, &[0x05, 0x00]),
            &mut copy,
            &tag
        ));
    }

    #[test]
    fn both_sides_of_a_span_produce_the_same_nonces() {
        let keys = S2Keys::from_network_key(&[0x42; 16]);
        let sender_ei = [1u8; 16];
        let receiver_ei = [2u8; 16];
        let mei = mixed_entropy(&sender_ei, &receiver_ei);
        let mut a = CtrDrbg::new(&mei, Some(&keys.personalization));
        let mut b = CtrDrbg::new(&mei, Some(&keys.personalization));
        assert_eq!(a.next_nonce(), b.next_nonce());
        assert_eq!(a.next_nonce(), b.next_nonce());
    }

    #[test]
    fn ecdh_agrees_and_dsk_formats() {
        let a = KeyPair::from_private([5u8; 32]);
        let b = KeyPair::from_private([6u8; 32]);
        assert_eq!(a.shared_secret(&b.public), b.shared_secret(&a.public));
        let dsk = dsk_string(&a.public[..16]);
        assert_eq!(dsk.len(), 47);
        assert_eq!(parse_dsk(&dsk).unwrap().to_vec(), a.public[..16].to_vec());
        assert_eq!(parse_dsk("1-2"), None);
    }

    #[test]
    fn extensions_encode_and_parse() {
        let mut out = Vec::new();
        Extension::span(&[0xAB; 16]).encode(true, &mut out);
        Extension::mos().encode(false, &mut out);
        let (list, used) = Extension::parse_list(&out).unwrap();
        assert_eq!(used, out.len());
        assert_eq!(list[0].ext_type, ext::SPAN);
        assert!(list[0].critical);
        assert_eq!(list[1].ext_type, ext::MOS);
    }
}
