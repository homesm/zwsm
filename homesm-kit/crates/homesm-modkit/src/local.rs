//! HTTP to machines on the home network (feature `https`): a router, a NAS,
//! a Wi-Fi system's console, a DNS filter. Such a machine answers over plain
//! HTTP, or over TLS with a certificate it made itself, which no authority
//! vouches for. Over TLS the client checks that the machine holds the
//! certificate's key (the handshake, with the signature algorithms of homesm-tls) and
//! that it is the very certificate, by its SHA-256, the machine showed when
//! it was added; while it is added, any certificate is accepted and
//! recorded ([`Trust::Learn`]).
//!
//! HTTP/1.1, one connection per request (or one kept open for a machine
//! asked every second, [`Kept`]), every response header kept (a
//! session's cookie, a CSRF token, a digest challenge), and a time limit and
//! a size limit on each answer. Errors name the host and the path, never a
//! header's value or a body, which may carry a password.

use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
pub use hyper::HeaderMap;
pub use hyper::Method;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{CONNECTION, CONTENT_TYPE, HOST, USER_AGENT};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, OtherError, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

pub use crate::https::Stream;

/// The time a machine has to accept a connection, and to finish TLS.
pub const CONNECT: Duration = Duration::from_secs(3);
/// The time one request may take in all, unless it says otherwise.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The longest time a request may ask for.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(120);

/// What an error says when a machine shows another certificate than the one
/// pinned: [`is_other_certificate`] looks for it.
pub const OTHER_CERTIFICATE: &str = "the machine shows another certificate than when it was added";

/// What a TLS connection accepts.
#[derive(Debug, Clone)]
pub enum Trust {
    /// Any certificate, its SHA-256 recorded here: while a machine is added.
    Learn(Arc<Mutex<Option<String>>>),
    /// Only the certificate with this SHA-256 (64 lower-case hexadecimal
    /// digits).
    Pin(String),
}

impl Trust {
    /// A fresh [`Trust::Learn`] and the slot it records into.
    pub fn learn() -> (Trust, Arc<Mutex<Option<String>>>) {
        let slot = Arc::new(Mutex::new(None));
        (Trust::Learn(slot.clone()), slot)
    }
}

/// Where a machine answers.
#[derive(Debug, Clone)]
pub struct Target {
    /// A host name, an IPv4 address or an IPv6 address (without brackets).
    pub host: String,
    pub port: u16,
    /// TLS, and what certificate it accepts; `None` for plain HTTP.
    pub tls: Option<Trust>,
}

impl Target {
    pub fn plain(host: impl Into<String>, port: u16) -> Target {
        Target {
            host: host.into(),
            port,
            tls: None,
        }
    }

    pub fn secure(host: impl Into<String>, port: u16, trust: Trust) -> Target {
        Target {
            host: host.into(),
            port,
            tls: Some(trust),
        }
    }

    /// `host:port`, an IPv6 address in brackets.
    pub fn authority(&self) -> String {
        if self.host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The `Host` header: the port left out where it is the scheme's own.
    fn host_header(&self) -> String {
        let default = if self.tls.is_some() { 443 } else { 80 };
        if self.port == default {
            if self.host.parse::<std::net::Ipv6Addr>().is_ok() {
                format!("[{}]", self.host)
            } else {
                self.host.clone()
            }
        } else {
            self.authority()
        }
    }
}

/// Reads `host`, `host:port`, `[v6]:port` or a bare IPv6 address, with
/// `default` as the port when none is given. Names are letters, digits, dots
/// and hyphens.
pub fn parse_host(s: &str, default: u16) -> Option<(String, u16)> {
    let s = s.trim().trim_end_matches('/');
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    if s.is_empty() || s.len() > 253 + 6 {
        return None;
    }
    if let Some(rest) = s.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        let ip: std::net::Ipv6Addr = ip.parse().ok()?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => default,
            None => return None,
        };
        return Some((ip.to_string(), port));
    }
    if let Ok(ip) = s.parse::<std::net::Ipv6Addr>() {
        return Some((ip.to_string(), default));
    }
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (s, default),
    };
    let named = !host.is_empty()
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
        && !host.starts_with(['.', '-']);
    (named && port != 0).then(|| (host.to_ascii_lowercase(), port))
}

/// The SHA-256 of a certificate, in lower-case hexadecimal.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
struct NotPinned;

impl std::fmt::Display for NotPinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(OTHER_CERTIFICATE)
    }
}

impl std::error::Error for NotPinned {}

/// Whether a request failed because the machine shows another certificate
/// than the one pinned.
pub fn is_other_certificate(e: &io::Error) -> bool {
    e.to_string().contains(OTHER_CERTIFICATE)
}

/// A failed handshake in plain words: [`OTHER_CERTIFICATE`] where the
/// certificate is not the one pinned, which rustls tells only by its type.
/// For a module that makes the handshake with [`connector`] itself.
pub fn named(e: io::Error) -> io::Error {
    let pinned = e
        .get_ref()
        .and_then(|i| i.downcast_ref::<Error>())
        .is_some_and(|r| match r {
            Error::InvalidCertificate(CertificateError::Other(OtherError(o))) => o.is::<NotPinned>(),
            _ => false,
        });
    if pinned {
        io::Error::new(io::ErrorKind::InvalidData, OTHER_CERTIFICATE)
    } else {
        e
    }
}

#[derive(Debug)]
struct Verifier {
    trust: Trust,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let sha256 = fingerprint(end_entity);
        match &self.trust {
            Trust::Learn(slot) => {
                if let Ok(mut s) = slot.lock() {
                    *s = Some(sha256);
                }
                Ok(ServerCertVerified::assertion())
            }
            Trust::Pin(pin) if pin.eq_ignore_ascii_case(&sha256) => Ok(ServerCertVerified::assertion()),
            Trust::Pin(_) => Err(Error::InvalidCertificate(CertificateError::Other(OtherError(
                Arc::new(NotPinned),
            )))),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A TLS connector that accepts what `trust` says.
pub fn connector(trust: &Trust) -> io::Result<TlsConnector> {
    let provider = homesm_tls::Link::DeviceClient.provider();
    let verifier = Arc::new(Verifier {
        trust: trust.clone(),
        provider: provider.clone(),
    });
    let c = homesm_tls::Link::DeviceClient
        .client()
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(c)))
}

/// A connection to the machine, with TLS where the target asks for it.
pub async fn connect(t: &Target) -> io::Result<Stream> {
    let addr = t.authority();
    let tcp = tokio::time::timeout(CONNECT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not answer")))??;
    let _ = tcp.set_nodelay(true);
    let Some(trust) = &t.tls else {
        return Ok(Stream::Plain(tcp));
    };
    let name = match t.host.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(t.host.clone())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?,
    };
    let tls = tokio::time::timeout(CONNECT, connector(trust)?.connect(name, tcp))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{addr} did not finish TLS")))?
        .map_err(named)?;
    Ok(Stream::Tls(Box::new(tls)))
}

/// One request.
#[derive(Clone)]
pub struct Call {
    pub method: Method,
    /// The path and query: `/api/auth/login`.
    pub target: String,
    /// Request headers. Their values are never shown.
    pub headers: Vec<(String, String)>,
    /// The body and its content type.
    pub body: Option<(String, Vec<u8>)>,
    /// The largest answer read.
    pub limit: usize,
    /// The time it may take in all, the connection included.
    pub timeout: Duration,
}

impl Call {
    pub fn new(method: Method, target: impl Into<String>, limit: usize) -> Call {
        Call {
            method,
            target: target.into(),
            headers: Vec::new(),
            body: None,
            limit,
            timeout: TIMEOUT,
        }
    }
    pub fn get(target: impl Into<String>, limit: usize) -> Call {
        Call::new(Method::GET, target, limit)
    }
    pub fn post(target: impl Into<String>, limit: usize) -> Call {
        Call::new(Method::POST, target, limit)
    }
    pub fn put(target: impl Into<String>, limit: usize) -> Call {
        Call::new(Method::PUT, target, limit)
    }
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Call {
        self.headers.push((name.into(), value.into()));
        self
    }
    /// A JSON body.
    pub fn json(self, body: &serde_json::Value) -> Call {
        self.body("application/json", body.to_string().into_bytes())
    }
    /// A body of another type.
    pub fn body(mut self, content_type: impl Into<String>, body: Vec<u8>) -> Call {
        self.body = Some((content_type.into(), body));
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Call {
        self.timeout = timeout.min(MAX_TIMEOUT);
        self
    }
    /// How the request is shown in errors: its method and path, without its
    /// query, which may carry a password or a session.
    pub fn shown(&self) -> String {
        let path = self.target.split('?').next().unwrap_or_default();
        format!("{} {path}", self.method)
    }
}

impl std::fmt::Debug for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("Call")
            .field("request", &self.shown())
            .field("headers", &names)
            .field("body", &self.body.as_ref().map(|(t, b)| (t.as_str(), b.len())))
            .field("limit", &self.limit)
            .finish()
    }
}

/// A machine's answer, whatever its status.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answer {
    /// The first value of a header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
    /// Every value of a header (`set-cookie`).
    pub fn headers(&self, name: &str) -> Vec<&str> {
        self.headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect()
    }
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    /// The value of a cookie the answer sets, by its name.
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.headers("set-cookie").into_iter().find_map(|c| {
            let first = c.split(';').next()?;
            let (n, v) = first.split_once('=')?;
            (n.trim() == name).then(|| v.trim().to_owned())
        })
    }
}

/// Sends `call` to the machine and reads its answer.
pub async fn send(t: &Target, call: &Call) -> io::Result<Answer> {
    let shown = format!("{} {}", t.authority(), call.shown());
    tokio::time::timeout(call.timeout, async {
        let stream = connect(t).await?;
        exchange(stream, &t.host_header(), call).await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{shown} took too long")))?
    .map_err(|e| io::Error::new(e.kind(), format!("{shown}: {e}")))
}

/// Sends `call` on a connection that is open already.
pub async fn exchange<S>(stream: S, host: &str, call: &Call) -> io::Result<Answer>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let result = async {
        let res = sender
            .send_request(request(host, call, true)?)
            .await
            .map_err(io::Error::other)?;
        answer(res, call.limit).await
    }
    .await;
    driver.abort();
    result
}

/// `call` as a request to `host`; with `close`, the connection closes after
/// its answer.
fn request(host: &str, call: &Call, close: bool) -> io::Result<hyper::Request<Full<Bytes>>> {
    let mut builder = hyper::Request::builder()
        .method(call.method.clone())
        .uri(call.target.as_str())
        .header(HOST, host)
        .header(USER_AGENT, crate::https::user_agent());
    if close {
        builder = builder.header(CONNECTION, "close");
    }
    if let Some((ty, _)) = &call.body {
        builder = builder.header(CONTENT_TYPE, ty.as_str());
    }
    for (name, value) in &call.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = call
        .body
        .as_ref()
        .map_or_else(Bytes::new, |(_, b)| Bytes::from(b.clone()));
    builder
        .body(Full::new(body))
        .map_err(|_| io::Error::other("the request could not be built"))
}

/// The answer read, up to `limit` bytes of body.
async fn answer(res: hyper::Response<hyper::body::Incoming>, limit: usize) -> io::Result<Answer> {
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let body = Limited::new(res.into_body(), limit)
        .collect()
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the answer is larger than {} KiB or broke off", limit / 1024),
            )
        })?
        .to_bytes();
    Ok(Answer {
        status,
        headers,
        body,
    })
}

/// One connection to a machine kept open for request after request, for a
/// machine asked every second, which a new connection (and TLS handshake)
/// each time would burden: opened at the first request, and again after
/// one failed or once the machine closed it, with the target's trust each
/// time.
pub struct Kept {
    target: Target,
    open: Option<(SendRequest<Full<Bytes>>, tokio::task::JoinHandle<()>)>,
    opened: u32,
}

impl Kept {
    pub fn new(target: Target) -> Kept {
        Kept {
            target,
            open: None,
            opened: 0,
        }
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// The connections opened so far.
    pub fn opened(&self) -> u32 {
        self.opened
    }

    /// Sends `call` on the connection kept, or on a new one when there is
    /// none; a `GET` that fails on the kept one (the machine may have closed
    /// it meanwhile) is sent once more on a new one.
    pub async fn send(&mut self, call: &Call) -> io::Result<Answer> {
        let shown = format!("{} {}", self.target.authority(), call.shown());
        let again = call.method == Method::GET;
        let result = tokio::time::timeout(call.timeout, async {
            if again && self.open.is_some() {
                match self.once(call).await {
                    Ok(a) => return Ok(a),
                    Err(_) => self.close(),
                }
            }
            self.once(call).await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{shown} took too long")))
        .and_then(|r| r.map_err(|e| io::Error::new(e.kind(), format!("{shown}: {e}"))));
        if result.is_err() {
            self.close();
        }
        result
    }

    async fn once(&mut self, call: &Call) -> io::Result<Answer> {
        if self.open.as_ref().is_some_and(|(sender, _)| sender.is_closed()) {
            self.close();
        }
        if self.open.is_none() {
            let stream = connect(&self.target).await?;
            let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
                .await
                .map_err(io::Error::other)?;
            let driver = tokio::spawn(async move {
                let _ = conn.await;
            });
            self.opened += 1;
            self.open = Some((sender, driver));
        }
        let Some((sender, _)) = self.open.as_mut() else {
            return Err(io::Error::other("no connection"));
        };
        sender.ready().await.map_err(io::Error::other)?;
        let res = sender
            .send_request(request(&self.target.host_header(), call, false)?)
            .await
            .map_err(io::Error::other)?;
        answer(res, call.limit).await
    }

    /// Closes the connection kept, if any.
    pub fn close(&mut self) {
        if let Some((_, driver)) = self.open.take() {
            driver.abort();
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A connection kept serves request after request, and is opened again
    /// once the machine closed it.
    #[tokio::test]
    async fn a_kept_connection_serves_request_after_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                // Two answers on each connection, then it is closed.
                tokio::spawn(async move {
                    for _ in 0..2 {
                        let mut head = Vec::new();
                        let mut byte = [0u8; 1];
                        while !head.ends_with(b"\r\n\r\n") {
                            match s.read(&mut byte).await {
                                Ok(1) => head.push(byte[0]),
                                _ => return,
                            }
                        }
                        let _ = s
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                            .await;
                    }
                });
            }
        });
        let mut kept = Kept::new(Target::plain("127.0.0.1", port));
        for opened in [1, 1, 2, 2, 3] {
            let a = kept.send(&Call::get("/", 1024)).await.unwrap();
            assert_eq!(&a.body[..], b"ok");
            assert_eq!(kept.opened(), opened);
        }
    }

    #[test]
    fn hosts_are_read_with_their_ports() {
        assert_eq!(parse_host("192.168.1.1", 443), Some(("192.168.1.1".into(), 443)));
        assert_eq!(
            parse_host("https://NAS.local:5001/", 5000),
            Some(("nas.local".into(), 5001))
        );
        assert_eq!(parse_host("[fe80::1]:8443", 443), Some(("fe80::1".into(), 8443)));
        assert_eq!(parse_host("fd00::2", 80), Some(("fd00::2".into(), 80)));
        assert_eq!(parse_host("bad host", 80), None);
        assert_eq!(parse_host("host:0", 80), None);
        assert_eq!(parse_host("", 80), None);
        let t = Target::plain("fd00::2", 8080);
        assert_eq!(t.authority(), "[fd00::2]:8080");
        assert_eq!(Target::plain("fritz.box", 80).host_header(), "fritz.box");
    }

    #[test]
    fn a_pinned_certificate_is_told_apart() {
        let e = named(io::Error::other(Error::InvalidCertificate(
            CertificateError::Other(OtherError(Arc::new(NotPinned))),
        )));
        assert!(is_other_certificate(&e));
        let wrapped = io::Error::new(e.kind(), format!("nas.local:5001 GET /webapi: {e}"));
        assert!(is_other_certificate(&wrapped));
        let other = named(io::Error::other(Error::InvalidCertificate(
            CertificateError::Expired,
        )));
        assert!(!is_other_certificate(&other));
        assert!(!is_other_certificate(&io::Error::other("refused")));
        assert_eq!(fingerprint(b"").len(), 64);
    }

    #[test]
    fn cookies_are_read_from_their_headers() {
        let mut headers = HeaderMap::new();
        headers.append("set-cookie", "TOKEN=abc.def; path=/; HttpOnly".parse().unwrap());
        headers.append("set-cookie", "other=1".parse().unwrap());
        let a = Answer {
            status: 200,
            headers,
            body: Bytes::new(),
        };
        assert_eq!(a.cookie("TOKEN").as_deref(), Some("abc.def"));
        assert_eq!(a.cookie("missing"), None);
    }
}
