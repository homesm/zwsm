//! homesm-tls: the rules of every TLS connection HomeSM makes or answers,
//! by the kind of link ([`Link`]), in one place (docs/development/security.md,
//! "Connections"). Every TLS configuration in HomeSM takes its provider and
//! its protocol versions from here; nothing else names rustls's provider.
//!
//! The provider is rustls's `aws-lc-rs`, the one with the hybrid key
//! exchange X25519MLKEM768: X25519 and ML-KEM-768 (FIPS 203) together, so a
//! recorded connection opens only to someone who breaks both.
//!
//! | Link | TLS | Key exchange, in order | Cipher suites |
//! |---|---|---|---|
//! | [`Link::Own`] | 1.3 | X25519MLKEM768 | AES-256-GCM, ChaCha20-Poly1305 |
//! | [`Link::Visitors`], not strict | 1.3 | X25519MLKEM768, P-384 | the same two |
//! | [`Link::Visitors`], strict | 1.3 | X25519MLKEM768 | the same two |
//! | [`Link::Outside`] | 1.2, 1.3 | the provider's, the hybrid first | the provider's |
//! | [`Link::DeviceClient`] | 1.2, 1.3 | X25519, P-256, P-384 | the provider's |
//!
//! A configuration that cannot be made fails: nothing here falls back to a
//! weaker rule.

use std::sync::{Arc, OnceLock};

use rustls::client::WantsClientCert;
use rustls::crypto::aws_lc_rs::{self, cipher_suite, kx_group};
use rustls::crypto::{CryptoProvider, SupportedKxGroup, WebPkiSupportedAlgorithms};
use rustls::pki_types::PrivateKeyDer;
use rustls::sign::SigningKey;
use rustls::{
    ClientConfig, CommonState, ConfigBuilder, NamedGroup, ServerConfig, SupportedCipherSuite,
    SupportedProtocolVersion, WantsVerifier,
};

pub use rustls;

/// The kind of a TLS link, which decides its rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Link {
    /// A link that is ours at both ends: the home and the relay, the home
    /// and the account service, the relay and the account service, the app
    /// and its home. TLS 1.3, the hybrid key exchange alone, 256-bit ciphers alone.
    Own,
    /// The home's server for visitors from outside (browsers through the
    /// relay). TLS 1.3, 256-bit ciphers; the hybrid key exchange first,
    /// then P-384, never a 256-bit curve alone. `strict`: the
    /// administrator's switch "From outside: post-quantum connections only"
    /// is on, and the hybrid is the only key exchange.
    Visitors { strict: bool },
    /// A client to the internet (vendors' clouds, the update host, e-mail,
    /// the certificate authority, outside MQTT brokers) and a server that
    /// anything may reach (the MQTT broker, the answer to the certificate
    /// authority's check of the home's name). TLS 1.2 and 1.3, the
    /// provider's key exchanges with the hybrid first, its cipher suites.
    Outside,
    /// A client to a device on the home network (cameras, TVs, bridges,
    /// printers, Cast, SMLIGHT devices, described devices). TLS 1.2 and
    /// 1.3, the provider's cipher suites, and no hybrid key exchange: it
    /// makes the first message of a connection larger, and old device
    /// software can fail on it.
    DeviceClient,
}

/// TLS 1.3 alone.
static TLS13_ONLY: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];
/// TLS 1.3 and 1.2.
static TLS12_AND_13: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13, &rustls::version::TLS12];

/// The cipher suites of [`Link::Own`] and [`Link::Visitors`]: 256-bit keys.
static SUITES_256: &[SupportedCipherSuite] = &[
    cipher_suite::TLS13_AES_256_GCM_SHA384,
    cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
];

static HYBRID_ONLY: &[&dyn SupportedKxGroup] = &[kx_group::X25519MLKEM768];
static HYBRID_THEN_P384: &[&dyn SupportedKxGroup] = &[kx_group::X25519MLKEM768, kx_group::SECP384R1];
static CLASSICAL: &[&dyn SupportedKxGroup] = &[kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1];

/// The provider of each link, made once.
static PROVIDERS: [OnceLock<Arc<CryptoProvider>>; 5] = [
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
    OnceLock::new(),
];

impl Link {
    fn slot(self) -> usize {
        match self {
            Link::Own => 0,
            Link::Visitors { strict: false } => 1,
            Link::Visitors { strict: true } => 2,
            Link::Outside => 3,
            Link::DeviceClient => 4,
        }
    }

    fn make(self) -> CryptoProvider {
        let base = aws_lc_rs::default_provider();
        let (suites, groups): (Vec<SupportedCipherSuite>, Vec<&'static dyn SupportedKxGroup>) = match self {
            Link::Own | Link::Visitors { strict: true } => (SUITES_256.to_vec(), HYBRID_ONLY.to_vec()),
            Link::Visitors { strict: false } => (SUITES_256.to_vec(), HYBRID_THEN_P384.to_vec()),
            Link::Outside => {
                // The provider's own order, with the hybrid first.
                let mut groups = base.kx_groups.clone();
                groups.sort_by_key(|g| !is_post_quantum(g.name()));
                (base.cipher_suites.clone(), groups)
            }
            Link::DeviceClient => (base.cipher_suites.clone(), CLASSICAL.to_vec()),
        };
        CryptoProvider {
            cipher_suites: suites,
            kx_groups: groups,
            ..base
        }
    }

    /// The provider of this link: its key exchanges and its cipher suites,
    /// with the signature algorithms every link shares.
    pub fn provider(self) -> Arc<CryptoProvider> {
        PROVIDERS[self.slot()]
            .get_or_init(|| Arc::new(self.make()))
            .clone()
    }

    /// The protocol versions of this link.
    pub fn versions(self) -> &'static [&'static SupportedProtocolVersion] {
        match self {
            Link::Own | Link::Visitors { .. } => TLS13_ONLY,
            Link::Outside | Link::DeviceClient => TLS12_AND_13,
        }
    }

    /// A client configuration of this link, to be given its check of the
    /// server's certificate.
    ///
    /// # Errors
    /// The provider and the versions do not fit together; they always do.
    pub fn client(self) -> Result<ConfigBuilder<ClientConfig, WantsVerifier>, rustls::Error> {
        ClientConfig::builder_with_provider(self.provider()).with_protocol_versions(self.versions())
    }

    /// A client configuration of this link that checks the server's
    /// certificate against `roots`.
    ///
    /// # Errors
    /// As [`Link::client`].
    pub fn client_with_roots(
        self,
        roots: impl Into<Arc<rustls::RootCertStore>>,
    ) -> Result<ConfigBuilder<ClientConfig, WantsClientCert>, rustls::Error> {
        Ok(self.client()?.with_root_certificates(roots))
    }

    /// A server configuration of this link, to be given its certificate.
    ///
    /// # Errors
    /// As [`Link::client`].
    pub fn server(self) -> Result<ConfigBuilder<ServerConfig, WantsVerifier>, rustls::Error> {
        ServerConfig::builder_with_provider(self.provider()).with_protocol_versions(self.versions())
    }
}

/// Whether a key exchange group is post-quantum: X25519MLKEM768 today. A
/// later hybrid is added here and nowhere else.
pub fn is_post_quantum(group: NamedGroup) -> bool {
    matches!(group, NamedGroup::X25519MLKEM768)
}

/// Whether a connection whose handshake is done agreed a post-quantum key
/// exchange. False while the handshake is not done.
pub fn negotiated_post_quantum(connection: &CommonState) -> bool {
    connection
        .negotiated_key_exchange_group()
        .is_some_and(|g| is_post_quantum(g.name()))
}

/// The signature algorithms a certificate's key is checked with, for the
/// crates that check a device's certificate themselves: the provider's,
/// the same for every link.
pub fn signature_algorithms() -> WebPkiSupportedAlgorithms {
    Link::DeviceClient.provider().signature_verification_algorithms
}

/// A private key as rustls signs with it: ECDSA, Ed25519 or RSA, by the
/// provider every link shares.
///
/// # Errors
/// A key of another kind, or bytes that are no key.
pub fn signing_key(key: PrivateKeyDer<'static>) -> Result<Arc<dyn SigningKey>, rustls::Error> {
    Link::DeviceClient.provider().key_provider.load_private_key(key)
}
