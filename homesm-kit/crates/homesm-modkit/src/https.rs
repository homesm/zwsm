//! HTTPS for modules that reach services on the internet (feature `https`):
//! rustls with homesm-tls's rules for the internet (`Link::Outside`: the
//! hybrid key exchange X25519MLKEM768 offered first) and the machine's own
//! root certificates
//! (`rustls-native-certs`), HTTP/1.1, one connection per request, gzip
//! bodies, redirects of a `GET` only to hosts the module names or to a
//! sibling of the first host under the same domain over HTTPS (unless the
//! request is [`Request::no_siblings`]), never from HTTPS to HTTP, and a
//! time limit and a size limit on each request.
//! Plain HTTP is used for addresses a person gives that ask for it and for
//! the fakes tests start on this machine.
//!
//! A request is described (its `Debug`, its errors) by its host, its path
//! and its header names, never by a header's value; a request whose address
//! carries a secret (a bot's token, a webhook's key) is described by its
//! host alone.
//!
//! [`Client::connect`] and [`Client::secure`] give the connection itself,
//! for protocols that are not HTTP requests: a WebSocket, SMTP.
//! [`Client::stream`] gives an answer whose body is read as it arrives: a
//! request held open for a stream of events.

use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full, Limited};
pub use hyper::Method;
use hyper::Request as HttpRequest;
use hyper::header::{ACCEPT, ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HOST, USER_AGENT};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// The time a service has to accept a connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The time one request may take in all, redirects included, unless the
/// request says otherwise.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// The longest time a request may ask for (a long poll).
pub const MAX_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REDIRECTS: usize = 3;

/// A size limit in words: bytes below 1 KiB, else KiB to a tenth.
fn said_size(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let tenths = bytes * 10 / 1024;
    if tenths.is_multiple_of(10) {
        format!("{} KiB", tenths / 10)
    } else {
        format!("{}.{} KiB", tenths / 10, tenths % 10)
    }
}

/// Whether a redirect from `url` to `next` is followed: never from HTTPS to
/// HTTP; to the same host, a host of `hosts`, or (but for a request that is
/// [`Request::no_siblings`]) a sibling over HTTPS.
fn may_follow(req: &Request, hosts: &[String], url: &Url, next: &Url) -> bool {
    let elsewhere = next.host != url.host
        && !hosts.contains(&next.host)
        && !(next.tls && !req.no_siblings && sibling(&url.host, &next.host));
    !((url.tls && !next.tls) || elsewhere)
}

/// Whether `next` is a sibling of `host`: another name under the same
/// domain, as a service's servers often are (`p52-caldav.icloud.com` and
/// `p45-caldav.icloud.com`). Names only, never addresses; the domain has at
/// least two labels and its own name at least four letters, so that `co.uk`
/// or `com.au` is never taken for one.
fn sibling(host: &str, next: &str) -> bool {
    let named = |h: &str| h.bytes().any(|c| c.is_ascii_alphabetic()) && !h.contains(':');
    let Some((_, domain)) = host.split_once('.') else {
        return false;
    };
    let own = domain.split('.').next().unwrap_or_default();
    named(host)
        && named(next)
        && domain.contains('.')
        && own.len() >= 4
        && next.len() > domain.len() + 1
        && next.ends_with(domain)
        && next.as_bytes()[next.len() - domain.len() - 1] == b'.'
}
/// The most addresses of a host tried for one request.
const MAX_ADDRESSES: usize = 8;
/// The response headers kept; the others are dropped.
const KEPT: &[&str] = &[
    "date",
    "expires",
    "last-modified",
    // A calendar's object and an iCalendar link, read again only when changed.
    "etag",
    // What a CalDAV server speaks (`OPTIONS`).
    "dav",
    "retry-after",
    "location",
    "content-encoding",
    "content-type",
    "x-ratelimit-remaining",
    "x-ratelimit-retry-at",
    "x-ratelimit-period",
    // An MCP server's session (Streamable HTTP).
    "mcp-session-id",
];
/// The longest response header value kept, but for an address.
const MAX_HEADER: usize = 256;
/// The longest address of a redirect kept. GitHub's for a release's file is
/// signed and has more than 900 characters.
const MAX_LOCATION: usize = 4096;
/// Cookies kept of one answer, at most, and the longest.
const MAX_COOKIES: usize = 32;
const MAX_COOKIE: usize = 4096;

/// What HomeSM calls itself, as MET Norway's terms ask: the product and a
/// web address, never a person's address.
pub fn user_agent() -> String {
    format!("homesm/{} +https://home-sm.com", env!("CARGO_PKG_VERSION"))
}

/// A `GET` with headers whose names are fixed.
#[derive(Clone)]
pub struct Get {
    pub url: String,
    /// Further request headers. Their values (an API key) are never logged.
    pub headers: Vec<(&'static str, String)>,
    /// The largest body taken, before and after decompression.
    pub limit: usize,
    /// The host's name stands for several servers: its addresses are looked
    /// up and tried in a random order, the next one when a server cannot be
    /// reached, does not answer or answers with a server error (5xx). The
    /// name is still the one the certificate is checked against.
    pub spread: bool,
    /// The time the request may take in all, at most [`MAX_TIMEOUT`].
    pub timeout: Duration,
}

impl Get {
    /// A request of one server, within [`TIMEOUT`].
    pub fn new(url: String, limit: usize) -> Get {
        Get {
            url,
            headers: Vec::new(),
            limit,
            spread: false,
            timeout: TIMEOUT,
        }
    }
}

impl std::fmt::Debug for Get {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| *n).collect();
        f.debug_struct("Get")
            .field("url", &self.url)
            .field("headers", &names)
            .field("limit", &self.limit)
            .field("spread", &self.spread)
            .finish()
    }
}

/// Any request: a method, an address, headers, a body.
#[derive(Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    /// Further request headers. Their values are never logged.
    pub headers: Vec<(String, String)>,
    /// The body and its content type.
    pub body: Option<(String, Vec<u8>)>,
    /// The largest answer taken, before and after decompression.
    pub limit: usize,
    /// The time the request may take in all, at most [`MAX_TIMEOUT`].
    pub timeout: Duration,
    /// What the `Accept` header asks for.
    pub accept: &'static str,
    /// The address carries a secret: only its host is ever shown.
    pub private: bool,
    /// The host's name stands for several servers, tried in a random order
    /// (see [`Get::spread`]).
    pub spread: bool,
    /// A gzip answer is given as it came, `content-encoding` with it, for a
    /// caller that keeps or passes it on compressed; `limit` is then its
    /// compressed size.
    pub packed: bool,
    /// The answer's cookies are kept (`set-cookie`, every one): for a
    /// service that signs in with them. They are never shown.
    pub cookies: bool,
    /// A redirect is not followed to a sibling host: for a request whose
    /// headers carry a secret to a host under a domain of many customers.
    pub no_siblings: bool,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>, limit: usize) -> Request {
        Request {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            limit,
            timeout: TIMEOUT,
            accept: "application/json",
            private: false,
            spread: false,
            packed: false,
            cookies: false,
            no_siblings: false,
        }
    }
    pub fn get(url: impl Into<String>, limit: usize) -> Request {
        Request::new(Method::GET, url, limit)
    }
    pub fn post(url: impl Into<String>, limit: usize) -> Request {
        Request::new(Method::POST, url, limit)
    }
    pub fn put(url: impl Into<String>, limit: usize) -> Request {
        Request::new(Method::PUT, url, limit)
    }
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Request {
        self.headers.push((name.into(), value.into()));
        self
    }
    /// A JSON body.
    pub fn json(mut self, body: &serde_json::Value) -> Request {
        self.body = Some(("application/json".into(), body.to_string().into_bytes()));
        self
    }
    /// A body of another type.
    pub fn body(mut self, content_type: impl Into<String>, body: Vec<u8>) -> Request {
        self.body = Some((content_type.into(), body));
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Request {
        self.timeout = timeout.min(MAX_TIMEOUT);
        self
    }
    pub fn private(mut self) -> Request {
        self.private = true;
        self
    }
    pub fn spread(mut self) -> Request {
        self.spread = true;
        self
    }
    /// Keeps the answer's cookies ([`Response::cookie`]).
    pub fn cookies(mut self) -> Request {
        self.cookies = true;
        self
    }
    /// Follows a redirect only to the same host or to one the client names.
    pub fn no_siblings(mut self) -> Request {
        self.no_siblings = true;
        self
    }
    pub fn packed(mut self) -> Request {
        self.packed = true;
        self
    }
    pub fn accept(mut self, accept: &'static str) -> Request {
        self.accept = accept;
        self
    }

    /// How the request is shown in logs and errors.
    pub fn shown(&self) -> String {
        match parse_url(&self.url) {
            Ok(u) if self.private => format!("{} {}", self.method, u.host),
            Ok(u) => {
                let path = u.target.split('?').next().unwrap_or_default().to_owned();
                format!("{} {}{path}", self.method, u.host)
            }
            Err(_) => format!("{} (an address that cannot be read)", self.method),
        }
    }
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("Request")
            .field("request", &self.shown())
            .field("headers", &names)
            .field("body", &self.body.as_ref().map(|(t, b)| (t.as_str(), b.len())))
            .field("limit", &self.limit)
            .field("packed", &self.packed)
            .finish()
    }
}

impl From<&Get> for Request {
    fn from(g: &Get) -> Request {
        let mut r = Request::get(g.url.clone(), g.limit);
        r.headers = g
            .headers
            .iter()
            .map(|(n, v)| ((*n).to_owned(), v.clone()))
            .collect();
        r.timeout = g.timeout.min(MAX_TIMEOUT);
        r.spread = g.spread;
        r
    }
}

/// The longest a service is left alone because it asks for it: a year, so
/// that a module can add it to the time of day.
const MAX_WAIT_MS: i64 = 365 * homesm_base::time::DAY;

#[derive(Clone)]
pub struct Response {
    pub status: u16,
    /// The kept headers, with lower-case names; `set-cookie` once per
    /// cookie when the request asked for them.
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// Shown by its status, its headers' names and values but the cookies', and
/// its body's length.
impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(n, v)| (*n, if *n == "set-cookie" { "…" } else { v.as_str() }))
            .collect();
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("headers", &headers)
            .field("body", &self.body.len())
            .finish()
    }
}

impl Response {
    /// The value of the cookie `name` the answer set, when the request kept
    /// cookies.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// Every cookie the answer set, by name and value, without its
    /// attributes (`Path`, `Expires`, …).
    pub fn cookies(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers
            .iter()
            .filter(|(n, _)| *n == "set-cookie")
            .filter_map(|(_, v)| v.split(';').next()?.trim().split_once('='))
            .map(|(n, v)| (n.trim(), v.trim().trim_matches('"')))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    /// How long the response may be used: `Expires` less the server's own
    /// `Date`, so that a clock that is wrong here does not matter.
    pub fn fresh_for_ms(&self, now: i64) -> Option<i64> {
        let expires = parse_http_date(self.header("expires")?)?;
        let date = self.header("date").and_then(parse_http_date).unwrap_or(now);
        Some(expires - date)
    }

    /// How long the service asks to be left alone, from `Retry-After`
    /// (seconds or a date) or `X-Ratelimit-Retry-At` (RFC 3339); at most
    /// [`MAX_WAIT_MS`].
    pub fn retry_after_ms(&self, now: i64) -> Option<i64> {
        if let Some(v) = self.header("retry-after") {
            if let Ok(s) = v.trim().parse::<i64>() {
                return Some(s.saturating_mul(1000).clamp(0, MAX_WAIT_MS));
            }
            let date = self.header("date").and_then(parse_http_date).unwrap_or(now);
            return parse_http_date(v).map(|t| (t - date).clamp(0, MAX_WAIT_MS));
        }
        let at = homesm_base::time::parse_rfc3339(self.header("x-ratelimit-retry-at")?.trim())?;
        Some((at - now).clamp(0, MAX_WAIT_MS))
    }

    /// The body as JSON.
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// An address taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// The path and query.
    pub target: String,
}

/// Reads an `http` or `https` address. Host names are letters, digits,
/// dots and hyphens; an IPv6 address is not read.
pub fn parse_url(url: &str) -> Result<Url, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("the address does not begin with https:// or http://".into());
    };
    let (authority, target) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'?' => (&rest[..i], format!("/{}", &rest[i..])),
        Some(i) => (&rest[..i], rest[i..].to_owned()),
        None => (rest, "/".to_owned()),
    };
    if authority.contains('@') {
        return Err("the address has a user name in it, which is not sent this way".into());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>()
                .map_err(|_| "the address has no valid port".to_owned())?,
        ),
        None => (authority, if tls { 443 } else { 80 }),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("the address has no valid host name".into());
    }
    if target.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("the address has spaces or control characters in it".into());
    }
    Ok(Url {
        tls,
        host: host.to_ascii_lowercase(),
        port,
        target,
    })
}

/// Whether a host is this machine (where plain HTTP carries nothing over a
/// network).
pub fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<std::net::Ipv4Addr>().is_ok_and(|a| a.is_loopback())
}

/// A connection to a host: plain, or with TLS.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// The machine's root certificates (`SSL_CERT_FILE` and `SSL_CERT_DIR` name
/// others, as `rustls-native-certs` reads them), and these (DER) as well.
/// Without others, the machine's are read once and shared by every client
/// of the process while one holds them ([`machine_roots`]).
fn roots(extra: &[Vec<u8>]) -> Result<Arc<rustls::RootCertStore>, String> {
    if extra.is_empty() {
        machine_roots()
    } else {
        read_roots(extra)
    }
}

/// The machine's root certificates, shared: read at the first client's first
/// request over TLS and kept while any client holds them, so that the clients
/// of a process read and parse them once (on an SMHUB, about 0.1 s each
/// time), and a module that let its clients go holds none.
fn machine_roots() -> Result<Arc<rustls::RootCertStore>, String> {
    static SHARED: std::sync::Mutex<std::sync::Weak<rustls::RootCertStore>> =
        std::sync::Mutex::new(std::sync::Weak::new());
    let mut shared = SHARED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(roots) = shared.upgrade() {
        return Ok(roots);
    }
    let roots = read_roots(&[])?;
    *shared = Arc::downgrade(&roots);
    Ok(roots)
}

fn read_roots(extra: &[Vec<u8>]) -> Result<Arc<rustls::RootCertStore>, String> {
    let found = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    let mut certs = found.certs;
    certs.extend(
        extra
            .iter()
            .map(|der| rustls::pki_types::CertificateDer::from(der.clone())),
    );
    let (added, _) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(match found.errors.first() {
            Some(e) => format!("no root certificates could be read on this machine ({e})"),
            None => "this machine has no root certificates (a package such as ca-certificates gives them)"
                .to_owned(),
        });
    }
    Ok(Arc::new(roots))
}

/// A connector of `link`'s rules that checks a host's certificate against `roots`.
fn connector_of(
    link: homesm_tls::Link,
    roots: Arc<rustls::RootCertStore>,
) -> Result<tokio_rustls::TlsConnector, String> {
    link.client_with_roots(roots)
        .map(|b| tokio_rustls::TlsConnector::from(Arc::new(b.with_no_client_auth())))
        .map_err(|e| format!("TLS cannot be set up: {e}"))
}

/// A TLS connector that checks a host's certificate against the machine's
/// root certificates (`SSL_CERT_FILE` and `SSL_CERT_DIR` name others, as
/// `rustls-native-certs` reads them), and these (DER) as well, with the
/// rules of `link`. It connects nothing by itself: for a module that
/// resolves a name and connects to an address it checked, then hands the
/// name to the handshake.
pub fn root_connector(
    link: homesm_tls::Link,
    extra: Vec<Vec<u8>>,
) -> Result<tokio_rustls::TlsConnector, String> {
    connector_of(link, roots(&extra)?)
}

/// The TLS of a client: the connector of the rules for the internet, and
/// the one of a device at home, for a server on the home network and for
/// the hosts the module named as classical ([`Client::classical`]).
struct Connectors {
    outside: tokio_rustls::TlsConnector,
    classical: tokio_rustls::TlsConnector,
}

/// A client for one round of requests. It holds the root certificates
/// while it lives, from its first request over TLS: one made and never used
/// over TLS reads none. A module makes one when requests are due and lets it
/// go when they are done, or keeps one while it holds a connection open.
pub struct Client {
    /// Made at the first request over TLS ([`Client::connector`]).
    tls: OnceLock<Result<Connectors, String>>,
    /// Root certificates (DER) trusted beside the machine's.
    extra: Vec<Vec<u8>>,
    /// The hosts a redirect may lead to.
    hosts: Vec<String>,
    /// The hosts reached with the classical key exchanges alone
    /// ([`Client::classical`]).
    classical: Vec<String>,
}

impl Client {
    /// A client of the machine's root certificates, read at its first
    /// request over TLS. A machine without any can still reach plain HTTP
    /// addresses (the tests' fakes).
    pub fn new(hosts: Vec<String>) -> Client {
        Client::with_extra_roots(hosts, Vec::new())
    }

    /// A client that also trusts these root certificates (DER): for tests
    /// against fakes that have certificates of their own.
    pub fn with_extra_roots(hosts: Vec<String>, extra: Vec<Vec<u8>>) -> Client {
        Client {
            tls: OnceLock::new(),
            extra,
            hosts,
            classical: Vec::new(),
        }
    }

    /// Names hosts whose servers cannot take the larger first message of
    /// the hybrid key exchange: they are reached with the classical key
    /// exchanges of a device at home (`homesm_tls::Link::DeviceClient`:
    /// X25519, P-256, P-384), their certificates checked as any other's.
    /// No module names one unless a service of its fails on the hybrid.
    pub fn classical(mut self, hosts: Vec<String>) -> Client {
        self.classical = hosts;
        self
    }

    /// The rules for `host` reached at `address`, the address actually
    /// connected to: a device's for a server on the home network and for a
    /// host named classical, the internet's for any other.
    fn link_for(&self, host: &str, address: Option<IpAddr>) -> homesm_tls::Link {
        if address.is_some_and(at_home) || self.classical.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            homesm_tls::Link::DeviceClient
        } else {
            homesm_tls::Link::Outside
        }
    }

    /// The connector for `host` reached at `address`.
    fn connector(&self, host: &str, address: Option<IpAddr>) -> Result<&tokio_rustls::TlsConnector, String> {
        let c = self
            .tls
            .get_or_init(|| {
                let roots = roots(&self.extra)?;
                Ok(Connectors {
                    outside: connector_of(homesm_tls::Link::Outside, roots.clone())?,
                    classical: connector_of(homesm_tls::Link::DeviceClient, roots)?,
                })
            })
            .as_ref()
            .map_err(Clone::clone)?;
        Ok(match self.link_for(host, address) {
            homesm_tls::Link::DeviceClient => &c.classical,
            _ => &c.outside,
        })
    }

    /// Sends the request, follows up to three redirects, and gives the
    /// final answer, with a gzip body unpacked.
    pub async fn get(&self, req: &Get) -> Result<Response, String> {
        self.send(&Request::from(req)).await
    }

    /// Sends any request. Only a `GET` follows redirects; the answer to
    /// another method is given as it is.
    pub async fn send(&self, req: &Request) -> Result<Response, String> {
        let first = parse_url(&req.url)?;
        let host = first.host.clone();
        let timeout = req.timeout.min(MAX_TIMEOUT);
        tokio::time::timeout(timeout, self.follow(req, first))
            .await
            .map_err(|_| format!("{host} did not answer within {} s", timeout.as_secs()))?
    }

    async fn follow(&self, req: &Request, mut url: Url) -> Result<Response, String> {
        for _ in 0..=MAX_REDIRECTS {
            let res = self.once(req, &url).await?;
            if req.method != Method::GET || !matches!(res.status, 301 | 302 | 303 | 307 | 308) {
                return Ok(res);
            }
            let Some(loc) = res.header("location") else {
                return Ok(res);
            };
            let next = if loc.starts_with('/') {
                Url {
                    tls: url.tls,
                    host: url.host.clone(),
                    port: url.port,
                    target: loc.to_owned(),
                }
            } else {
                parse_url(loc)?
            };
            if !may_follow(req, &self.hosts, &url, &next) {
                return Err(format!(
                    "{} sent the request on to {}, which this module does not reach",
                    url.host, next.host
                ));
            }
            url = next;
        }
        Err(format!("{} sent the request on too many times", url.host))
    }

    async fn once(&self, req: &Request, url: &Url) -> Result<Response, String> {
        if !req.spread {
            let stream = self.open(url).await?;
            return self.over(stream, req, url).await;
        }
        let found = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio::net::lookup_host((url.host.as_str(), url.port)),
        )
        .await
        .map_err(|_| format!("the name {} was not looked up in time", url.host))?
        .map_err(|e| format!("the name {} cannot be looked up: {e}", url.host))?;
        let mut addrs: Vec<SocketAddr> = Vec::new();
        for a in found {
            if !addrs.contains(&a) && addrs.len() < MAX_ADDRESSES {
                addrs.push(a);
            }
        }
        shuffle(&mut addrs);
        let mut last = format!("{} has no address", url.host);
        for addr in addrs {
            let tried = async {
                let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
                    .await
                    .map_err(|_| format!("{} ({addr}) did not answer", url.host))?
                    .map_err(|e| format!("{} ({addr}) cannot be reached: {e}", url.host))?;
                let stream = self.wrap(url, tcp).await?;
                self.over(stream, req, url).await
            }
            .await;
            match tried {
                Ok(r) if r.status < 500 => return Ok(r),
                Ok(r) => last = format!("{} ({addr}) answered HTTP {}", url.host, r.status),
                Err(e) => last = e,
            }
            tracing::debug!("{last}; the next server is tried");
        }
        Err(last)
    }

    /// The request on an open connection.
    async fn over(&self, stream: Stream, req: &Request, url: &Url) -> Result<Response, String> {
        match &req.body {
            None => exchange(stream, req, url, Empty::<Bytes>::new()).await,
            Some((_, b)) => exchange(stream, req, url, Full::new(Bytes::from(b.clone()))).await,
        }
    }

    async fn open(&self, url: &Url) -> Result<Stream, String> {
        let addr = format!("{}:{}", url.host, url.port);
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
            .await
            .map_err(|_| format!("{} did not answer", url.host))?
            .map_err(|e| format!("{} cannot be reached: {e}", url.host))?;
        self.wrap(url, tcp).await
    }

    /// A connection made ready for the address: encrypted for `https`.
    async fn wrap(&self, url: &Url, tcp: TcpStream) -> Result<Stream, String> {
        let _ = tcp.set_nodelay(true);
        if url.tls {
            Ok(Stream::Tls(Box::new(self.secure(&url.host, tcp).await?)))
        } else {
            Ok(Stream::Plain(tcp))
        }
    }

    /// A connection to the host of an address, with TLS for `https` (and
    /// `wss`, read as `https`): for a WebSocket.
    pub async fn connect(&self, url: &str) -> Result<Stream, String> {
        let url = url
            .strip_prefix("wss://")
            .map(|r| format!("https://{r}"))
            .or_else(|| url.strip_prefix("ws://").map(|r| format!("http://{r}")))
            .unwrap_or_else(|| url.to_owned());
        let u = parse_url(&url)?;
        tokio::time::timeout(CONNECT_TIMEOUT + TIMEOUT, self.open(&u))
            .await
            .map_err(|_| format!("{} did not answer", u.host))?
    }

    /// Sends a request and gives its answer once the head has arrived,
    /// within the request's time limit; the body is then read as it comes
    /// ([`Streaming::next`]), for as long as the server keeps it open. No
    /// redirect is followed and the body is not compressed. The connection
    /// closes when the answer is dropped.
    pub async fn stream(&self, req: &Request) -> Result<Streaming, String> {
        let url = parse_url(&req.url)?;
        let host = url.host.clone();
        let timeout = req.timeout.min(MAX_TIMEOUT);
        tokio::time::timeout(timeout, async {
            let stream = self.open(&url).await?;
            match &req.body {
                None => open_stream(stream, req, &url, Empty::<Bytes>::new()).await,
                Some((_, b)) => open_stream(stream, req, &url, Full::new(Bytes::from(b.clone()))).await,
            }
        })
        .await
        .map_err(|_| format!("{host} did not answer within {} s", timeout.as_secs()))?
    }

    /// TLS on a connection that is open already, checked against `host`:
    /// SMTP's implicit TLS and its STARTTLS.
    pub async fn secure(
        &self,
        host: &str,
        tcp: TcpStream,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>, String> {
        let address = tcp.peer_addr().ok().map(|a| a.ip());
        let connector = self.connector(host, address)?;
        let name = ServerName::try_from(host.to_owned()).map_err(|_| format!("{host} is not a host name"))?;
        tokio::time::timeout(TIMEOUT, connector.connect(name, tcp))
            .await
            .map_err(|_| format!("{host} did not finish the secure connection"))?
            .map_err(|e| format!("a secure connection to {host} failed: {e}"))
    }
}

/// Whether an address is on the home network, as the core counts it:
/// loopback, the private IPv4 ranges, link-local addresses, IPv6 unique
/// local addresses (`fc00::/7`), but for Tailscale's range
/// (`fd7a:115c:a1e0::/48`), a way in from away. A server there is reached
/// as a device is, without the hybrid key exchange.
pub fn at_home(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local(),
        IpAddr::V6(a) => {
            let s = a.segments();
            let tailnet = s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0;
            a.is_loopback() || (!tailnet && (s[0] & 0xfe00 == 0xfc00 || s[0] & 0xffc0 == 0xfe80))
        }
    }
}

/// Puts addresses in a random order (Fisher and Yates), so that every home
/// does not ask the same server first.
fn shuffle<T>(items: &mut [T]) {
    let mut bytes = [0u8; MAX_ADDRESSES];
    if homesm_base::ids::fill(&mut bytes).is_err() {
        return;
    }
    for i in (1..items.len().min(MAX_ADDRESSES)).rev() {
        let j = bytes[i] as usize % (i + 1);
        items.swap(i, j);
    }
}

async fn exchange<S, B>(io: S, req: &Request, url: &Url, body: B) -> Result<Response, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("{}: {e}", url.host))?;
    // The connection is driven beside the request and ends with the
    // response, as the request asks the server to close it.
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let builder = head(req, url, true);
    let result = async {
        let request = builder
            .body(body)
            .map_err(|_| format!("{}: the request could not be built", url.host))?;
        let res = sender
            .send_request(request)
            .await
            .map_err(|e| format!("{}: {e}", url.host))?;
        let status = res.status().as_u16();
        let headers = kept(res.headers(), req.cookies);
        let body = Limited::new(res.into_body(), req.limit)
            .collect()
            .await
            .map_err(|_| {
                format!(
                    "{}: the answer is larger than {} or broke off",
                    url.host,
                    said_size(req.limit)
                )
            })?
            .to_bytes();
        let gz = headers
            .iter()
            .any(|(n, v)| *n == "content-encoding" && v.eq_ignore_ascii_case("gzip"));
        let body = if gz && !req.packed {
            gunzip(&body, req.limit).map_err(|e| format!("{}: {e}", url.host))?
        } else {
            body.to_vec()
        };
        Ok(Response {
            status,
            headers,
            body,
        })
    }
    .await;
    driver.abort();
    result
}

/// A request's head: the host, HomeSM's name, what is accepted, gzip when
/// the whole answer is read at once, the request's own headers.
fn head(req: &Request, url: &Url, gzip: bool) -> hyper::http::request::Builder {
    let host = if (url.tls && url.port == 443) || (!url.tls && url.port == 80) {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let mut builder = HttpRequest::builder()
        .method(req.method.clone())
        .uri(url.target.as_str())
        .header(HOST, host);
    // A request that names its own client (a DDNS provider asks for one
    // form of it) sends that one instead.
    if !req
        .headers
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case("user-agent"))
    {
        builder = builder.header(USER_AGENT, user_agent());
    }
    builder = builder.header(ACCEPT, req.accept).header(CONNECTION, "close");
    if gzip {
        builder = builder.header(ACCEPT_ENCODING, "gzip");
    }
    if let Some((ty, _)) = &req.body {
        builder = builder.header(CONTENT_TYPE, ty.as_str());
    }
    for (name, value) in &req.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
}

/// The response headers that are kept, with lower-case names.
fn kept(h: &hyper::HeaderMap, cookies: bool) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    for name in KEPT {
        let most = if *name == "location" {
            MAX_LOCATION
        } else {
            MAX_HEADER
        };
        if let Some(v) = h.get(*name).and_then(|v| v.to_str().ok())
            && v.len() <= most
        {
            headers.push((*name, v.to_owned()));
        }
    }
    if cookies {
        let all = h.get_all(hyper::header::SET_COOKIE).iter();
        for v in all
            .filter_map(|v| v.to_str().ok())
            .filter(|v| v.len() <= MAX_COOKIE)
            .take(MAX_COOKIES)
        {
            headers.push(("set-cookie", v.to_owned()));
        }
    }
    headers
}

async fn open_stream<S, B>(io: S, req: &Request, url: &Url, body: B) -> Result<Streaming, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| format!("{}: {e}", url.host))?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let sent = async {
        let request = head(req, url, false)
            .body(body)
            .map_err(|_| format!("{}: the request could not be built", url.host))?;
        sender
            .send_request(request)
            .await
            .map_err(|e| format!("{}: {e}", url.host))
    }
    .await;
    match sent {
        Ok(res) => Ok(Streaming {
            status: res.status().as_u16(),
            headers: kept(res.headers(), req.cookies),
            body: res.into_body(),
            driver,
        }),
        Err(e) => {
            driver.abort();
            Err(e)
        }
    }
}

/// An answer whose body is read as it arrives ([`Client::stream`]). Its
/// connection is closed when it is dropped.
pub struct Streaming {
    pub status: u16,
    /// The kept headers, with lower-case names.
    pub headers: Vec<(&'static str, String)>,
    body: hyper::body::Incoming,
    driver: tokio::task::JoinHandle<()>,
}

impl Streaming {
    /// The next bytes of the body as the server sent them; `None` once the
    /// body has ended.
    pub async fn next(&mut self) -> Option<Result<Vec<u8>, String>> {
        loop {
            match self.body.frame().await? {
                Ok(frame) => {
                    if let Ok(data) = frame.into_data() {
                        return Some(Ok(data.to_vec()));
                    }
                }
                Err(e) => return Some(Err(format!("the answer broke off: {e}"))),
            }
        }
    }

    /// The head as a [`Response`] without a body, for its headers' helpers.
    pub fn head(&self) -> Response {
        Response {
            status: self.status,
            headers: self.headers.clone(),
            body: Vec::new(),
        }
    }
}

impl Drop for Streaming {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

impl std::fmt::Debug for Streaming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Streaming").field("status", &self.status).finish()
    }
}

/// Unpacks a gzip body (RFC 1952), at most `limit` bytes, and checks its
/// length and CRC.
pub fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let bad = || "the compressed answer cannot be read".to_owned();
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err(bad());
    }
    let flags = data[3];
    let mut i = 10usize;
    if flags & 0x04 != 0 {
        let len = u16::from_le_bytes([*data.get(i).ok_or_else(bad)?, *data.get(i + 1).ok_or_else(bad)?]);
        i += 2 + len as usize;
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            let end = data
                .get(i..)
                .ok_or_else(bad)?
                .iter()
                .position(|b| *b == 0)
                .ok_or_else(bad)?;
            i += end + 1;
        }
    }
    if flags & 0x02 != 0 {
        i += 2;
    }
    let end = data.len() - 8;
    let deflated = data.get(i..end).ok_or_else(bad)?;
    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(deflated, limit).map_err(|_| {
        format!(
            "the answer is larger than {} unpacked, or broken",
            said_size(limit)
        )
    })?;
    let crc = u32::from_le_bytes([data[end], data[end + 1], data[end + 2], data[end + 3]]);
    let size = u32::from_le_bytes([data[end + 4], data[end + 5], data[end + 6], data[end + 7]]);
    if size != out.len() as u32 || crc != crc32(&out) {
        return Err(bad());
    }
    Ok(out)
}

/// CRC-32 as gzip uses it.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// An HTTP date (`Sat, 07 Nov 2026 20:08:10 GMT`) as milliseconds.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let mut it = s.split_whitespace();
    let _weekday = it.next()?;
    let day: u32 = it.next()?.parse().ok()?;
    let month = match it.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = it.next()?.parse().ok()?;
    let mut hms = it.next()?.split(':');
    let h: i64 = hms.next()?.parse().ok()?;
    let m: i64 = hms.next()?.parse().ok()?;
    let sec: i64 = hms.next()?.parse().ok()?;
    if it.next()? != "GMT"
        || !(0..=9999).contains(&year)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&m)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let days = homesm_base::time::days_from_civil(year, month, day);
    Some(((days * 86_400) + h * 3600 + m * 60 + sec) * 1000)
}

/// An instant as an HTTP date, and as an email's `Date` (RFC 5322) with
/// `+0000` instead of `GMT`.
pub fn format_http_date(ms: i64) -> String {
    let c = homesm_base::time::Civil::from_ms(ms, 0);
    let wd =
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][homesm_base::time::weekday(c.days()) as usize % 7];
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(c.month as usize).saturating_sub(1) % 12];
    format!(
        "{wd}, {:02} {mon} {} {:02}:{:02}:{:02} GMT",
        c.day, c.year, c.hour, c.minute, c.second
    )
}

/// Percent-encoding of a part of an address (RFC 3986's unreserved
/// characters stay as they are).
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// HomeSM's name goes with every request, once; a request that names
    /// its own client sends that one instead.
    #[test]
    fn a_request_may_name_its_own_client() {
        let url = parse_url("https://h.example/x").unwrap();
        let names = |r: &Request| -> Vec<String> {
            let built = head(r, &url, false).body(()).unwrap();
            built
                .headers()
                .get_all(USER_AGENT)
                .iter()
                .map(|v| v.to_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(names(&Request::get("https://h.example/x", 1)), vec![user_agent()]);
        let own =
            Request::get("https://h.example/x", 1).header("User-Agent", "HomeSM/1 (+https://home-sm.com)");
        assert_eq!(names(&own), vec!["HomeSM/1 (+https://home-sm.com)"]);
    }

    #[test]
    fn cookies_are_read_and_never_shown() {
        let r = Response {
            status: 200,
            headers: vec![
                ("content-type", "text/html".into()),
                ("set-cookie", "csrf=123456; Path=/; Secure".into()),
                (
                    "set-cookie",
                    "session-id=\"137-SECRET\"; Domain=.amazon.de; HttpOnly".into(),
                ),
            ],
            body: Vec::new(),
        };
        assert_eq!(r.cookie("csrf"), Some("123456"));
        assert_eq!(r.cookie("session-id"), Some("137-SECRET"));
        assert_eq!(r.cookie("ubid"), None);
        assert_eq!(r.cookies().count(), 2);
        let shown = format!("{r:?}");
        assert!(
            !shown.contains("SECRET") && !shown.contains("123456") && shown.contains("text/html"),
            "{shown}"
        );
        assert!(!Request::get("https://x/", 1).cookies && Request::get("https://x/", 1).cookies().cookies);
    }

    #[test]
    fn a_long_address_of_a_redirect_is_kept() {
        let long = format!("https://files.example.net/x?signed={}", "a".repeat(1000));
        let mut h = hyper::HeaderMap::new();
        h.insert("location", long.parse().unwrap());
        h.insert("etag", "b".repeat(1000).parse().unwrap());
        assert_eq!(kept(&h, false), [("location", long)]);
        h.insert("location", "c".repeat(MAX_LOCATION + 1).parse().unwrap());
        assert!(kept(&h, false).is_empty());
    }

    #[test]
    fn a_redirect_is_followed_only_where_it_may() {
        let u = |s: &str| parse_url(s).unwrap();
        let get = Request::get("https://update.example.net/", 100);
        let from = u("https://update.example.net/");
        assert!(may_follow(&get, &[], &from, &u("https://update.example.net/x")));
        assert!(may_follow(&get, &[], &from, &u("https://other.example.net/x")));
        assert!(!may_follow(&get, &[], &from, &u("http://update.example.net/x")));
        assert!(!may_follow(&get, &[], &from, &u("https://elsewhere.org/")));
        let strict = get.clone().no_siblings();
        assert!(!may_follow(
            &strict,
            &[],
            &from,
            &u("https://other.example.net/x")
        ));
        assert!(may_follow(
            &strict,
            &[],
            &from,
            &u("https://update.example.net/y")
        ));
        assert!(may_follow(
            &strict,
            &["other.example.net".into()],
            &from,
            &u("https://other.example.net/x")
        ));
    }

    #[test]
    fn sizes_are_said_in_bytes_below_a_kib() {
        assert_eq!(said_size(256), "256 bytes");
        assert_eq!(said_size(4096), "4 KiB");
        assert_eq!(said_size(1536), "1.5 KiB");
    }

    #[test]
    fn siblings() {
        assert!(sibling("p52-caldav.icloud.com", "p45-caldav.icloud.com"));
        assert!(sibling("a.example.com", "b.c.example.com"));
        assert!(!sibling("example.com", "other.com"), "no domain of its own above");
        assert!(!sibling("p52-caldav.icloud.com", "icloud.com.evil.net"));
        assert!(!sibling("p52-caldav.icloud.com", "xicloud.com"));
        assert!(
            !sibling("shop.co.uk", "evil.co.uk"),
            "a public suffix is no domain"
        );
        assert!(!sibling("a.b.com", "c.b.com"), "too short a name to be sure");
        assert!(!sibling("192.168.1.10", "192.168.1.11"));
        assert!(!sibling("a.example.com", "[::1]"));
    }

    #[test]
    fn urls() {
        let u = parse_url("https://api.met.no/weatherapi/x?lat=1").unwrap();
        assert!(u.tls);
        assert_eq!(
            (u.host.as_str(), u.port, u.target.as_str()),
            ("api.met.no", 443, "/weatherapi/x?lat=1")
        );
        let u = parse_url("http://127.0.0.1:8099").unwrap();
        assert_eq!((u.port, u.target.as_str()), (8099, "/"));
        let u = parse_url("https://example.org?x=1").unwrap();
        assert_eq!(u.target, "/?x=1");
        assert!(parse_url("ftp://x").is_err());
        assert!(parse_url("https://bad host/").is_err());
        assert!(parse_url("https://user:pw@example.org/").is_err());
        assert!(parse_url("https://example.org/a b").is_err());
        assert!(is_loopback("127.0.0.1") && is_loopback("localhost") && !is_loopback("192.168.1.2"));
    }

    #[test]
    fn http_dates() {
        let t = parse_http_date("Sat, 07 Nov 2026 20:08:10 GMT").unwrap();
        assert_eq!(homesm_base::time::format_rfc3339(t), "2026-11-07T20:08:10.000Z");
        assert_eq!(format_http_date(t), "Sat, 07 Nov 2026 20:08:10 GMT");
        assert!(parse_http_date("Sat, 07 Nov 2026 20:08:10 CET").is_none());
        let r = Response {
            status: 200,
            headers: vec![
                ("date", "Sat, 07 Nov 2026 19:52:15 GMT".into()),
                ("expires", "Sat, 07 Nov 2026 20:08:10 GMT".into()),
            ],
            body: Vec::new(),
        };
        assert_eq!(r.fresh_for_ms(0), Some(955_000));
        let r = Response {
            status: 429,
            headers: vec![("retry-after", "120".into())],
            body: Vec::new(),
        };
        assert_eq!(r.retry_after_ms(0), Some(120_000));
    }

    #[test]
    fn addresses_are_shuffled() {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..200 {
            let mut a = [1, 2, 3];
            shuffle(&mut a);
            let mut sorted = a;
            sorted.sort_unstable();
            assert_eq!(sorted, [1, 2, 3], "nothing lost");
            seen.insert(a);
        }
        assert!(seen.len() > 3, "the order changes: {seen:?}");
        let mut one = [7];
        shuffle(&mut one);
        assert_eq!(one, [7]);
    }

    #[test]
    fn gzip_bodies() {
        let text = b"{\"hello\": \"world\", \"n\": [1, 2, 3, 4, 5, 6, 7, 8, 9]}".repeat(20);
        let mut gz = vec![0x1f, 0x8b, 8, 0x08, 0, 0, 0, 0, 0, 3];
        gz.extend_from_slice(b"name.json\0");
        gz.extend(miniz_oxide::deflate::compress_to_vec(&text, 6));
        gz.extend(crc32(&text).to_le_bytes());
        gz.extend((text.len() as u32).to_le_bytes());
        assert_eq!(gunzip(&gz, 1 << 20).unwrap(), text);
        assert!(gunzip(&gz, 100).is_err(), "over the limit");
        let mut broken = gz.clone();
        let n = broken.len();
        broken[n - 6] ^= 1;
        assert!(gunzip(&broken, 1 << 20).is_err(), "a wrong CRC");
        assert!(gunzip(b"not gzip at all, really", 1 << 20).is_err());
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn requests_show_no_secrets() {
        let mut g = Get::new(
            "https://api.electricitymaps.com/v3/carbon-intensity/latest?zone=BE".into(),
            1024,
        );
        g.headers = vec![("auth-token", "secret-key-123".into())];
        let shown = format!("{g:?}");
        assert!(
            shown.contains("auth-token") && !shown.contains("secret-key-123"),
            "{shown}"
        );
        let r = Request::post(
            "https://api.telegram.org/bot123:SECRET/sendMessage?x=SECRET2",
            1024,
        )
        .header("authorization", "Bearer SECRET3")
        .json(&serde_json::json!({"text": "hi"}));
        let shown = format!("{r:?}");
        assert!(shown.contains("/bot") && !shown.contains("SECRET2") && !shown.contains("SECRET3"));
        let shown = format!("{:?}", r.clone().private());
        assert!(
            !shown.contains("SECRET") && shown.contains("api.telegram.org"),
            "{shown}"
        );
        assert!(user_agent().starts_with("homesm/") && user_agent().ends_with(" +https://home-sm.com"));
        assert_eq!(encode_component("a b/ä?"), "a%20b%2F%C3%A4%3F");
    }

    #[tokio::test]
    async fn a_post_with_a_body() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    && buf.len() >= i + 4 + 9
                {
                    break;
                }
            }
            s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
            String::from_utf8_lossy(&buf).to_string()
        });
        let client = Client::new(Vec::new());
        let r = client
            .send(
                &Request::post(format!("http://{addr}/hook"), 1024)
                    .header("x-token", "t")
                    .json(&serde_json::json!({"a": "b"})),
            )
            .await
            .unwrap();
        assert_eq!(r.status, 302, "a POST does not follow redirects");
        let seen = server.await.unwrap();
        assert!(seen.starts_with("POST /hook HTTP/1.1\r\n"), "{seen}");
        assert!(seen.contains("content-type: application/json") && seen.contains("x-token: t"));
        assert!(seen.ends_with("{\"a\":\"b\"}"), "{seen}");
    }

    #[tokio::test]
    async fn a_packed_answer_comes_as_it_was_sent() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // "hello" in gzip.
        let gz: Vec<u8> = vec![
            0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 7, 0, 0x86, 0xa6, 0x10,
            0x36, 5, 0, 0, 0,
        ];
        assert_eq!(gunzip(&gz, 64).unwrap(), b"hello");
        let sent = gz.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 2048];
                let _ = s.read(&mut buf).await.unwrap();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                    sent.len()
                );
                s.write_all(head.as_bytes()).await.unwrap();
                s.write_all(&sent).await.unwrap();
            }
        });
        let client = Client::new(Vec::new());
        let url = format!("http://{addr}/t");
        let r = client
            .send(&Request::get(url.clone(), 1024).packed())
            .await
            .unwrap();
        assert_eq!(r.body, gz);
        assert_eq!(r.header("content-encoding"), Some("gzip"));
        let r = client.send(&Request::get(url, 1024)).await.unwrap();
        assert_eq!(r.body, b"hello", "unpacked when not asked to keep it packed");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_body_read_as_it_arrives() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 2048];
            let n = s.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nfirst\n\r\n")
                .await
                .unwrap();
            // The second part only once the first has been read.
            go_rx.await.unwrap();
            s.write_all(b"7\r\nsecond\n\r\n0\r\n\r\n").await.unwrap();
            head
        });
        let client = Client::new(Vec::new());
        let mut st = client
            .stream(
                &Request::get(format!("http://{addr}/topic/json"), 1024).header("authorization", "Bearer x"),
            )
            .await
            .unwrap();
        assert_eq!(st.status, 200);
        assert_eq!(st.head().header("content-type"), Some("application/x-ndjson"));
        assert_eq!(st.next().await.unwrap().unwrap(), b"first\n");
        go_tx.send(()).unwrap();
        assert_eq!(st.next().await.unwrap().unwrap(), b"second\n");
        assert!(st.next().await.is_none(), "the body ended");
        let head = server.await.unwrap();
        assert!(head.starts_with("GET /topic/json HTTP/1.1\r\n"), "{head}");
        assert!(
            !head.contains("accept-encoding"),
            "a stream is not compressed: {head}"
        );
        assert!(head.contains("authorization: Bearer x"));
    }

    /// A server on the home network is reached as a device is, without the
    /// hybrid key exchange; one on the internet with it; a host the module
    /// names classical without it wherever it is. Decided by the address
    /// connected to, never by the name.
    #[test]
    fn the_rules_follow_the_address_connected_to() {
        use homesm_tls::Link;
        let client = Client::new(Vec::new());
        let at = |a: &str| client.link_for("anything.example", Some(a.parse().unwrap()));
        for home in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.20",
            "169.254.3.4",
            "::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:192.168.1.20",
        ] {
            assert_eq!(at(home), Link::DeviceClient, "{home}");
        }
        for away in [
            "203.0.113.9",
            "8.8.8.8",
            "100.64.0.1",
            "2001:db8::1",
            "fd7a:115c:a1e0::5",
        ] {
            assert_eq!(at(away), Link::Outside, "{away}");
        }
        // A name says nothing: one that looks local, reached at a public address.
        assert_eq!(
            client.link_for("printer.local", Some("203.0.113.9".parse().unwrap())),
            Link::Outside
        );
        // A host named classical, on the internet, in any case.
        let client = Client::new(Vec::new()).classical(vec!["Old.Example".into()]);
        assert_eq!(
            client.link_for("old.example", Some("203.0.113.9".parse().unwrap())),
            Link::DeviceClient
        );
        assert_eq!(
            client.link_for("new.example", Some("203.0.113.9".parse().unwrap())),
            Link::Outside
        );
    }

    /// A name that resolves to an address at home (`localhost`, this
    /// machine) is reached without the hybrid: the server sees X25519 where
    /// a client of the internet's rules offers the hybrid first.
    #[tokio::test]
    async fn a_name_that_resolves_home_gets_no_hybrid() {
        use std::sync::Mutex as StdMutex;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["localhost".to_owned()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let der = cert.der().to_vec();
        let config = homesm_tls::Link::Outside
            .server()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls::pki_types::CertificateDer::from(der.clone())],
                rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let agreed = Arc::new(StdMutex::new(Vec::new()));
        let seen = agreed.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    continue;
                };
                if let Some(g) = tls.get_ref().1.negotiated_key_exchange_group() {
                    seen.lock().unwrap().push(g.name());
                }
                let mut buf = [0u8; 1024];
                let _ = tls.read(&mut buf).await;
                let _ = tls
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .await;
                let _ = tls.shutdown().await;
            }
        });
        let client = Client::with_extra_roots(Vec::new(), vec![der]);
        let r = client
            .get(&Get::new(format!("https://localhost:{port}/"), 1024))
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(*agreed.lock().unwrap(), [rustls::NamedGroup::X25519]);
    }

    /// A client reads root certificates at its first request over TLS, not
    /// when it is made: one made at start and never used reads none. The
    /// machine's are read once for every client that holds them at a time.
    #[test]
    fn the_roots_are_read_at_the_first_request_over_tls_and_shared() {
        let client = Client::new(vec!["example.org".into()]);
        assert!(client.tls.get().is_none(), "made, it has read nothing");
        // A machine without root certificates reaches plain HTTP alone.
        let Ok(held) = machine_roots() else {
            return;
        };
        let connector = client.connector("example.org", None);
        assert!(connector.is_ok() && client.tls.get().is_some());
        let again = machine_roots().unwrap();
        assert!(Arc::ptr_eq(&held, &again), "one reading while one holds them");
        assert!(roots(&[]).is_ok_and(|r| Arc::ptr_eq(&r, &held)));
        // A client with roots of its own reads them with the machine's, apart.
        let (cert, _) = {
            let key = rcgen::KeyPair::generate().unwrap();
            let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
                .unwrap()
                .self_signed(&key)
                .unwrap();
            (cert, key)
        };
        let own = roots(&[cert.der().to_vec()]).unwrap();
        assert!(!Arc::ptr_eq(&own, &held) && own.len() == held.len() + 1);
    }
}
