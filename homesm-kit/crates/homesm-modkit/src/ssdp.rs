//! SSDP, the discovery part of UPnP (UPnP Device Architecture 2.0,
//! section 1): searching the home network for devices of a type
//! (`M-SEARCH`), and hearing what devices announce (`NOTIFY`).
//!
//! IPv4 only, on the interface the system chooses for multicast and on the default route's
//! ([`crate::lan`]). A search
//! is sent from an ordinary port, so devices answer that socket directly;
//! announcements are heard on port 1900, shared with other programs.
//!
//! Limits: a message is read up to [`MAX_MESSAGE`] bytes and
//! [`MAX_HEADERS`] header lines, a header value up to [`MAX_VALUE`]
//! characters; a search asks for at most [`MAX_TARGETS`] device types and
//! keeps at most [`MAX_FOUND`] answers. Anything longer or more is dropped.

use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use tokio::net::UdpSocket;

/// The multicast group and port of SSDP.
pub const GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), PORT);
pub const PORT: u16 = 1900;
/// The largest message read; a longer one is cut short and dropped.
pub const MAX_MESSAGE: usize = 4096;
/// Header lines read from one message.
pub const MAX_HEADERS: usize = 32;
/// The longest header value kept (a `LOCATION`, a `USN`).
pub const MAX_VALUE: usize = 512;
/// Device types asked for in one search.
pub const MAX_TARGETS: usize = 8;
/// Answers kept from one search.
pub const MAX_FOUND: usize = 128;
/// Hops a search may travel: the home network (UDA 2.0 asks for 2).
const TTL: u32 = 2;

/// What a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An answer to a search (`HTTP/1.1 200 OK`).
    Answer,
    /// `NOTIFY` with `ssdp:alive`: the device is there.
    Alive,
    /// `NOTIFY` with `ssdp:byebye`: the device leaves.
    ByeBye,
    /// `NOTIFY` with `ssdp:update`: the device's boot id changes.
    Update,
    /// Someone else's `M-SEARCH`.
    Search,
}

/// One SSDP message, with the headers a module needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub kind: Kind,
    /// `ST` of an answer or a search, `NT` of an announcement.
    pub target: String,
    /// `USN`: the device's `uuid:…`, and for a type or service `::` and it.
    pub usn: String,
    /// Where the device's description is.
    pub location: Option<String>,
    /// For how many seconds the announcement holds (`CACHE-CONTROL: max-age`).
    pub max_age: Option<u32>,
    /// `BOOTID.UPNP.ORG`: grows each time the device starts.
    pub boot_id: Option<u32>,
    pub server: Option<String>,
}

impl Message {
    /// The device's unique device name, `uuid:…`, from the `USN`.
    pub fn udn(&self) -> &str {
        match self.usn.find("::") {
            Some(i) => &self.usn[..i],
            None => &self.usn,
        }
    }
}

/// An `M-SEARCH` for `target` (a device or service type, `upnp:rootdevice`
/// or `ssdp:all`); devices answer within `mx` seconds (1 to 5).
pub fn search_request(target: &str, mx: u8) -> String {
    format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: {}\r\nST: {target}\r\n\
         USER-AGENT: Linux UPnP/2.0 homesm/{}\r\n\r\n",
        mx.clamp(1, 5),
        env!("CARGO_PKG_VERSION")
    )
}

/// Reads a message; `None` for anything that is not SSDP, or is too long.
pub fn parse(packet: &[u8]) -> Option<Message> {
    if packet.len() > MAX_MESSAGE {
        return None;
    }
    let text = std::str::from_utf8(packet).ok()?;
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    let first = lines.next()?.trim();
    let mut kind = if first.starts_with("HTTP/1.") {
        let status = first.split_whitespace().nth(1)?;
        if status != "200" {
            return None;
        }
        Kind::Answer
    } else if first.eq_ignore_ascii_case("NOTIFY * HTTP/1.1") {
        Kind::Alive
    } else if first.eq_ignore_ascii_case("M-SEARCH * HTTP/1.1") {
        Kind::Search
    } else {
        return None;
    };
    let (mut target, mut usn, mut location, mut max_age, mut boot_id, mut server) =
        (None, None, None, None, None, None);
    let mut nts = None;
    for line in lines.take(MAX_HEADERS) {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        if value.len() > MAX_VALUE {
            return None;
        }
        let name = name.trim().to_ascii_uppercase();
        match name.as_str() {
            "ST" if kind != Kind::Alive => target = Some(value.to_owned()),
            "NT" if kind == Kind::Alive => target = Some(value.to_owned()),
            "NTS" => nts = Some(value.to_ascii_lowercase()),
            "USN" => usn = Some(value.to_owned()),
            "LOCATION" | "AL" if location.is_none() => location = Some(value.to_owned()),
            "CACHE-CONTROL" => max_age = max_age_of(value),
            "BOOTID.UPNP.ORG" => boot_id = value.parse().ok(),
            "SERVER" => server = Some(value.to_owned()),
            _ => {}
        }
    }
    if kind == Kind::Alive {
        kind = match nts.as_deref() {
            Some("ssdp:alive") => Kind::Alive,
            Some("ssdp:byebye") => Kind::ByeBye,
            Some("ssdp:update") => Kind::Update,
            _ => return None,
        };
    }
    let usn = match kind {
        Kind::Search => usn.unwrap_or_default(),
        _ => usn.filter(|u| !u.is_empty())?,
    };
    Some(Message {
        kind,
        target: target.filter(|t| !t.is_empty())?,
        usn,
        location,
        max_age,
        boot_id,
        server,
    })
}

/// `max-age=1800` among the directives of a `CACHE-CONTROL` value.
fn max_age_of(value: &str) -> Option<u32> {
    value.split(',').find_map(|d| {
        let (k, v) = d.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("max-age") {
            v.trim().trim_matches('"').parse().ok()
        } else {
            None
        }
    })
}

/// Asks `to` (the multicast [`GROUP`], or one device's address and port
/// 1900) for each of `targets`, twice, and collects the answers that arrive
/// within `wait`, one per `USN`. A host without multicast finds nothing.
pub async fn search(targets: &[&str], to: SocketAddr, wait: Duration) -> io::Result<Vec<Message>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    let _ = socket.set_multicast_ttl_v4(TTL);
    let mx = (wait.as_secs().clamp(1, 5)) as u8;
    let requests: Vec<String> = targets
        .iter()
        .take(MAX_TARGETS)
        .map(|t| search_request(t, mx))
        .collect();
    for r in &requests {
        crate::lan::send(&socket, r.as_bytes(), to).await?;
    }
    // UDP may lose a datagram: the same questions go out once more.
    let again = tokio::time::Instant::now() + (wait / 4).min(Duration::from_millis(500));
    let mut sent_again = false;
    let deadline = tokio::time::Instant::now() + wait;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut buf = vec![0u8; MAX_MESSAGE + 1];
    while found.len() < MAX_FOUND {
        let until = if sent_again { deadline } else { again.min(deadline) };
        match tokio::time::timeout_at(until, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, _))) => {
                let Some(m) = parse(&buf[..n]) else { continue };
                if m.kind == Kind::Answer && seen.insert(m.usn.clone()) {
                    found.push(m);
                }
            }
            Ok(Err(_)) => continue,
            Err(_) if !sent_again && until < deadline => {
                sent_again = true;
                for r in &requests {
                    let _ = crate::lan::send(&socket, r.as_bytes(), to).await;
                }
            }
            Err(_) => break,
        }
    }
    Ok(found)
}

/// Hears devices announce themselves: a socket on port 1900 (shared with
/// other programs that also allow it) in the SSDP group. Others' searches
/// are left out.
#[derive(Debug)]
pub struct Listener {
    socket: UdpSocket,
    buf: Vec<u8>,
}

impl Listener {
    /// Listens on `port` (1900 except in tests) of every address.
    pub fn bind(port: u16) -> io::Result<Listener> {
        use socket2::{Domain, Protocol, Socket, Type};
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_reuse_address(true)?;
        s.set_nonblocking(true)?;
        s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
        s.join_multicast_v4(GROUP.ip(), &Ipv4Addr::UNSPECIFIED)?;
        // Also on the home network's interface where the system's choice is another (a VPN or
        // a virtual adapter); where it is the same one the system refuses the second, harmlessly.
        if let Some(ip) = crate::lan::default_route_ipv4() {
            let _ = s.join_multicast_v4(GROUP.ip(), &ip);
        }
        let socket = UdpSocket::from_std(s.into())?;
        Ok(Listener {
            socket,
            buf: vec![0u8; MAX_MESSAGE + 1],
        })
    }

    /// The port it listens on.
    pub fn port(&self) -> Option<u16> {
        self.socket.local_addr().ok().map(|a| a.port())
    }

    /// The next announcement, and who sent it.
    pub async fn next(&mut self) -> io::Result<(Message, SocketAddr)> {
        loop {
            let (n, from) = self.socket.recv_from(&mut self.buf).await?;
            if let Some(m) = parse(&self.buf[..n])
                && matches!(m.kind, Kind::Alive | Kind::ByeBye | Kind::Update)
            {
                return Ok((m, from));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age = 1800\r\nEXT:\r\n\
        LOCATION: http://192.168.1.20:1400/xml/device_description.xml\r\n\
        SERVER: Linux UPnP/1.0 Sonos/79.1-56030 (ZPS18)\r\n\
        ST: urn:schemas-upnp-org:device:ZonePlayer:1\r\n\
        USN: uuid:RINCON_48A6B8C3D2E101400::urn:schemas-upnp-org:device:ZonePlayer:1\r\n\
        BOOTID.UPNP.ORG: 97\r\nX-RINCON-HOUSEHOLD: Sonos_abc\r\n\r\n";

    #[test]
    fn an_answer_is_read() {
        let m = parse(ANSWER.as_bytes()).unwrap();
        assert_eq!(m.kind, Kind::Answer);
        assert_eq!(m.target, "urn:schemas-upnp-org:device:ZonePlayer:1");
        assert_eq!(m.udn(), "uuid:RINCON_48A6B8C3D2E101400");
        assert_eq!(
            m.location.as_deref(),
            Some("http://192.168.1.20:1400/xml/device_description.xml")
        );
        assert_eq!(m.max_age, Some(1800));
        assert_eq!(m.boot_id, Some(97));
    }

    #[test]
    fn announcements_are_read() {
        let alive = "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=120\r\n\
            LOCATION: http://192.168.178.1:49000/igddesc.xml\r\nNT: upnp:rootdevice\r\nNTS: ssdp:alive\r\n\
            USN: uuid:75802409-bccb-40e7-a19c-7f9a2e1c0b33::upnp:rootdevice\r\n\r\n";
        let m = parse(alive.as_bytes()).unwrap();
        assert_eq!(m.kind, Kind::Alive);
        assert_eq!(m.target, "upnp:rootdevice");
        assert_eq!(m.udn(), "uuid:75802409-bccb-40e7-a19c-7f9a2e1c0b33");
        let bye = alive.replace("ssdp:alive", "ssdp:byebye");
        assert_eq!(parse(bye.as_bytes()).unwrap().kind, Kind::ByeBye);
        // Bare line ends and lower-case names are read too.
        let loose = alive
            .replace("\r\n", "\n")
            .to_lowercase()
            .replace("notify * http/1.1", "NOTIFY * HTTP/1.1");
        assert_eq!(parse(loose.as_bytes()).unwrap().kind, Kind::Alive);
    }

    #[test]
    fn other_messages_are_refused() {
        assert!(parse(b"").is_none());
        assert!(parse(b"GET / HTTP/1.1\r\n\r\n").is_none());
        assert!(parse(b"HTTP/1.1 404 Not Found\r\nST: x\r\nUSN: y\r\n\r\n").is_none());
        // An announcement without a USN, or with an unknown NTS.
        assert!(parse(b"NOTIFY * HTTP/1.1\r\nNT: x\r\nNTS: ssdp:alive\r\n\r\n").is_none());
        assert!(parse(b"NOTIFY * HTTP/1.1\r\nNT: x\r\nNTS: x:y\r\nUSN: u\r\n\r\n").is_none());
        let long = format!(
            "{}LOCATION: http://x/{}\r\n\r\n",
            &ANSWER[..ANSWER.len() - 2],
            "a".repeat(600)
        );
        assert!(parse(long.as_bytes()).is_none(), "a value that is too long");
        assert!(parse(&vec![b'a'; MAX_MESSAGE + 1]).is_none());
        let search = parse(search_request("ssdp:all", 9).as_bytes()).unwrap();
        assert_eq!(search.kind, Kind::Search);
        assert!(search_request("ssdp:all", 9).contains("MX: 5\r\n"));
    }

    /// A device on this machine that answers each search for its type.
    #[tokio::test(flavor = "current_thread")]
    async fn a_search_collects_answers_once_each() {
        let device = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let to = device.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                let Ok((n, from)) = device.recv_from(&mut buf).await else {
                    return;
                };
                let Some(q) = parse(&buf[..n]) else { continue };
                if q.kind == Kind::Search && q.target.ends_with("ZonePlayer:1") {
                    let _ = device.send_to(ANSWER.as_bytes(), from).await;
                    let _ = device.send_to(b"rubbish", from).await;
                }
            }
        });
        let found = search(
            &["urn:schemas-upnp-org:device:ZonePlayer:1", "urn:x:device:Other:1"],
            to,
            Duration::from_millis(400),
        )
        .await
        .unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].udn(), "uuid:RINCON_48A6B8C3D2E101400");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_listener_hears_announcements_only() {
        let Ok(mut l) = Listener::bind(0) else {
            return; // no multicast on this machine
        };
        let port = l.port().unwrap();
        let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        s.send_to(search_request("ssdp:all", 1).as_bytes(), to)
            .await
            .unwrap();
        let alive = "NOTIFY * HTTP/1.1\r\nNT: upnp:rootdevice\r\nNTS: ssdp:alive\r\nUSN: uuid:abc::upnp:rootdevice\r\n\
            LOCATION: http://127.0.0.1:1/d.xml\r\n\r\n";
        s.send_to(alive.as_bytes(), to).await.unwrap();
        let (m, _) = tokio::time::timeout(Duration::from_secs(5), l.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(m.kind, Kind::Alive);
        assert_eq!(m.udn(), "uuid:abc");
    }
}
