//! Finding devices on the home network with one mDNS question (DNS-SD over
//! multicast DNS, RFC 6762 and 6763), for modules that look for devices of
//! their brand.
//!
//! One packet with a PTR question per service is sent to 224.0.0.251:5353
//! from an ordinary port, with the "unicast response" bit set, so that
//! devices answer straight to the asking module (RFC 6762, 5.4 and 6.7).
//! The answers are read for the services asked: each instance with its name,
//! its port (SRV) and its TXT entries, and the IPv4 addresses (A) the answer
//! carries. The module picks what it wants from each answer.
//!
//! What it does not do, on purpose: it asks once and listens for a set time
//! (no repeated questions, no cache, no listening to announcements); it
//! sends on the interface the system chooses for 224.0.0.0/4 and on the default route's
//! ([`crate::lan`]); it reads IPv4
//! addresses only (no AAAA); devices that answer only by multicast are not
//! heard. The limits below hold for every answer.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

/// Where mDNS questions go.
pub const GROUP: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 251)), 5353);
/// Devices kept from one search, at most.
pub const MAX_FOUND: usize = 64;
/// Services asked in one question, at most; more are left out. Sixteen
/// questions make a packet of well under 1,500 bytes.
pub const MAX_SERVICES: usize = 16;
/// The largest answer read, in bytes; a longer one is cut there.
pub const MAX_PACKET: usize = 9000;
/// Questions skipped at the start of an answer, at most.
pub const MAX_QUESTIONS: usize = 32;
/// Records read from one answer, at most.
pub const MAX_RECORDS: usize = 64;
/// Labels and compression pointers followed in one name, at most.
pub const MAX_HOPS: usize = 64;
/// TXT entries kept per instance, at most.
pub const MAX_TXT: usize = 32;
/// Characters kept of a TXT value, at most.
pub const MAX_TXT_VALUE: usize = 120;

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;

fn push_name(q: &mut Vec<u8>, name: &str) {
    for label in name.split('.').filter(|l| !l.is_empty()) {
        q.push(label.len().min(63) as u8);
        q.extend(label.bytes().take(63));
    }
    q.push(0);
}

/// PTR questions for `services` (such as `_wled._tcp.local`), asking for
/// unicast answers. At most [`MAX_SERVICES`] are asked.
pub fn query(services: &[&str]) -> Vec<u8> {
    let services = &services[..services.len().min(MAX_SERVICES)];
    let mut q = vec![0, 0, 0, 0];
    q.extend((services.len() as u16).to_be_bytes());
    q.extend([0, 0, 0, 0, 0, 0]);
    for name in services {
        push_name(&mut q, name);
        q.extend(TYPE_PTR.to_be_bytes());
        // Class IN with the "unicast response" bit.
        q.extend(0x8001u16.to_be_bytes());
    }
    q
}

/// Reads a possibly compressed name at `pos`; returns it and the position
/// after it in the record.
fn name(p: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut end = None;
    for _ in 0..MAX_HOPS {
        let len = *p.get(pos)? as usize;
        if len == 0 {
            return Some((labels.join("."), end.unwrap_or(pos + 1)));
        }
        if len & 0xc0 == 0xc0 {
            let to = ((len & 0x3f) << 8) | *p.get(pos + 1)? as usize;
            if end.is_none() {
                end = Some(pos + 2);
            }
            pos = to;
            continue;
        }
        let label = p.get(pos + 1..pos + 1 + len)?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        pos += 1 + len;
    }
    None
}

fn u16_at(p: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(pos)?, *p.get(pos + 1)?]))
}

/// One instance of a service that an answer names.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Instance {
    /// The service, as it was asked.
    pub service: String,
    /// The instance's own name, without the service: `wled-c3a1b2`.
    pub name: String,
    /// From its SRV record.
    pub port: Option<u16>,
    /// Its TXT entries: keys in lower case; an entry without `=` has an
    /// empty value.
    pub txt: BTreeMap<String, String>,
}

/// What one answer says about the services asked.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    /// The instances named, in the order they first appear.
    pub instances: Vec<Instance>,
    /// Every IPv4 address in the answer.
    pub addresses: Vec<Ipv4Addr>,
}

impl Answer {
    /// The instances of one service.
    pub fn of<'a>(&'a self, service: &'a str) -> impl Iterator<Item = &'a Instance> + 'a {
        self.instances
            .iter()
            .filter(move |i| i.service.eq_ignore_ascii_case(service))
    }

    /// The first instance of one service.
    pub fn first(&self, service: &str) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|i| i.service.eq_ignore_ascii_case(service))
    }

    /// The device's IPv4 address: where the answer came from, or, for an
    /// answer that came over IPv6, the first address it carries.
    pub fn ipv4(&self, from: IpAddr) -> Option<Ipv4Addr> {
        match from {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => self.addresses.first().copied(),
        }
    }

    /// The instance `owner` names (`<instance>.<service>`), added when new.
    fn instance(&mut self, owner: &str, services: &[&str]) -> Option<&mut Instance> {
        let lower = owner.to_ascii_lowercase();
        let (service, name) = services.iter().find_map(|s| {
            let s = s.to_ascii_lowercase();
            let cut = lower.strip_suffix(&s)?.strip_suffix('.')?;
            (!cut.is_empty()).then(|| (s, owner[..cut.len()].to_owned()))
        })?;
        let at = match self
            .instances
            .iter()
            .position(|i| i.service == service && i.name.eq_ignore_ascii_case(&name))
        {
            Some(at) => at,
            None => {
                self.instances.push(Instance {
                    service,
                    name,
                    ..Default::default()
                });
                self.instances.len() - 1
            }
        };
        self.instances.get_mut(at)
    }
}

fn read_txt(rdata: &[u8], txt: &mut BTreeMap<String, String>) {
    let mut i = 0;
    while i < rdata.len() && txt.len() < MAX_TXT {
        let l = rdata[i] as usize;
        let Some(entry) = rdata.get(i + 1..i + 1 + l) else {
            break;
        };
        let entry = String::from_utf8_lossy(entry);
        let (k, v) = entry.split_once('=').unwrap_or((&entry, ""));
        if !k.is_empty() {
            txt.insert(k.to_ascii_lowercase(), v.chars().take(MAX_TXT_VALUE).collect());
        }
        i += 1 + l;
    }
}

/// Reads the records of an mDNS response for the services asked. `None`
/// for a packet that is not a well-formed response.
pub fn parse(p: &[u8], services: &[&str]) -> Option<Answer> {
    if p.len() < 12 || p[2] & 0x80 == 0 {
        return None;
    }
    let qd = u16_at(p, 4)? as usize;
    let records = u16_at(p, 6)? as usize + u16_at(p, 8)? as usize + u16_at(p, 10)? as usize;
    let mut pos = 12;
    for _ in 0..qd.min(MAX_QUESTIONS) {
        let (_, next) = name(p, pos)?;
        pos = next + 4;
    }
    let mut a = Answer::default();
    for _ in 0..records.min(MAX_RECORDS) {
        let (owner, next) = name(p, pos)?;
        let ty = u16_at(p, next)?;
        let len = u16_at(p, next + 8)? as usize;
        let data = next + 10;
        let rdata = p.get(data..data + len)?;
        match ty {
            TYPE_PTR if services.iter().any(|s| s.eq_ignore_ascii_case(&owner)) => {
                if let Some((target, _)) = name(p, data) {
                    a.instance(&target, services);
                }
            }
            TYPE_SRV => {
                if let Some(i) = a.instance(&owner, services) {
                    i.port = u16_at(p, data + 4);
                }
            }
            TYPE_TXT => {
                if let Some(i) = a.instance(&owner, services) {
                    read_txt(rdata, &mut i.txt);
                }
            }
            TYPE_A if len == 4 => {
                a.addresses
                    .push(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]));
            }
            _ => {}
        }
        pos = data + len;
    }
    Some(a)
}

/// Asks once for `services` and listens for `wait`. Each answer that names
/// an instance of them goes to `pick`, with the address it came from;
/// `pick` returns what to keep under a key (a later answer with the same
/// key replaces an earlier one), or nothing. It listens for the whole of
/// `wait`, and returns what was kept, in the order of the keys, at most
/// [`MAX_FOUND`]: what `pick` leaves out is not counted. A host without
/// multicast finds nothing.
pub async fn discover<T>(
    services: &[&str],
    wait: Duration,
    pick: impl FnMut(IpAddr, &Answer) -> Option<(String, T)>,
) -> io::Result<Vec<T>> {
    discover_at(GROUP, services, wait, pick).await
}

/// The same question sent to `to` instead of the group: one device's
/// address and port 5353, which a device answers straight back to the
/// asking port (RFC 6762, 5.5 and 6.7), for a device a person names by
/// its address; or a stand-in in tests.
pub async fn discover_at<T>(
    to: SocketAddr,
    services: &[&str],
    wait: Duration,
    mut pick: impl FnMut(IpAddr, &Answer) -> Option<(String, T)>,
) -> io::Result<Vec<T>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    let _ = socket.set_multicast_ttl_v4(255);
    crate::lan::send(&socket, &query(services), to).await?;
    let deadline = tokio::time::Instant::now() + wait;
    let mut found: BTreeMap<String, T> = BTreeMap::new();
    let mut buf = vec![0u8; MAX_PACKET];
    // It listens for the whole wait: answers that `pick` leaves out never
    // end the search, and past MAX_FOUND only what is kept already is
    // replaced.
    loop {
        let got = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await;
        let Ok(Ok((n, from))) = got else {
            break;
        };
        let Some(a) = parse(&buf[..n], services) else {
            continue;
        };
        if a.instances.is_empty() {
            continue;
        }
        if let Some((key, value)) = pick(from.ip(), &a)
            && (found.len() < MAX_FOUND || found.contains_key(&key))
        {
            found.insert(key, value);
        }
    }
    Ok(found.into_values().collect())
}

/// Builds answers as devices send them, for tests here and in modules.
pub mod build {
    /// Appends a name as plain labels.
    pub fn labels(p: &mut Vec<u8>, name: &str) {
        for l in name.split('.').filter(|l| !l.is_empty()) {
            p.push(l.len() as u8);
            p.extend(l.bytes());
        }
        p.push(0);
    }

    /// An answer as small devices send it: a PTR from `service` to
    /// `<instance>.<service>`, then the instance's SRV (target
    /// `<instance>.local`), its TXT entries when there are any, and the
    /// host's A record, with compressed names.
    pub fn answer(service: &str, instance: &str, port: u16, txt: &[&str], ip: [u8; 4]) -> Vec<u8> {
        let extra = if txt.is_empty() { 2u8 } else { 3 };
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, extra];
        let service_at = p.len();
        labels(&mut p, service);
        p.extend([0, 12, 0, 1, 0, 0, 0x11, 0x94]);
        p.extend(((instance.len() + 3) as u16).to_be_bytes());
        let instance_at = p.len();
        p.push(instance.len() as u8);
        p.extend(instance.as_bytes());
        p.extend([0xc0, service_at as u8]);
        // SRV: priority, weight, port, target <instance>.local
        p.extend([0xc0, instance_at as u8, 0, 33, 0x80, 1, 0, 0, 0, 120]);
        p.extend(((6 + 1 + instance.len() + 1 + 5 + 1) as u16).to_be_bytes());
        p.extend([0, 0, 0, 0]);
        p.extend(port.to_be_bytes());
        let target_at = p.len();
        labels(&mut p, &format!("{instance}.local"));
        if !txt.is_empty() {
            let mut rdata = Vec::new();
            for t in txt {
                rdata.push(t.len() as u8);
                rdata.extend(t.bytes());
            }
            p.extend([0xc0, instance_at as u8, 0, 16, 0x80, 1, 0, 0, 0, 120]);
            p.extend((rdata.len() as u16).to_be_bytes());
            p.extend(rdata);
        }
        // A: the host's address.
        p.extend([0xc0, target_at as u8, 0, 1, 0x80, 1, 0, 0, 0, 120, 0, 4]);
        p.extend(ip);
        p
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    const WLED: &str = "_wled._tcp.local";
    const HTTP: &str = "_http._tcp.local";

    #[test]
    fn a_question_asks_for_each_service() {
        let q = query(&[WLED]);
        assert_eq!(&q[..12], &[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&q[12..18], b"\x05_wled");
        assert_eq!(&q[q.len() - 4..], &[0, 12, 0x80, 1]);
        let q = query(&[WLED, HTTP]);
        assert_eq!(&q[..12], &[0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0]);
        assert!(q.windows(6).any(|w| w == b"\x05_http"));
        let many = ["_a._tcp.local"; 20];
        assert_eq!(query(&many)[5] as usize, MAX_SERVICES);
    }

    #[test]
    fn an_answer_is_read() {
        let p = build::answer(WLED, "wled-c3a1b2", 80, &[], [192, 168, 1, 60]);
        let a = parse(&p, &[WLED]).unwrap();
        assert_eq!(a.instances.len(), 1, "PTR and SRV name one instance");
        let i = a.first(WLED).unwrap();
        assert_eq!(i.name, "wled-c3a1b2");
        assert_eq!(i.port, Some(80));
        assert_eq!(a.addresses, vec![Ipv4Addr::new(192, 168, 1, 60)]);
        assert_eq!(
            a.ipv4("fe80::1".parse().unwrap()),
            Some(Ipv4Addr::new(192, 168, 1, 60))
        );
        // Another service's answer names nothing asked for.
        assert!(parse(&p, &[HTTP]).unwrap().instances.is_empty());
    }

    #[test]
    fn txt_entries_are_kept_within_their_limits() {
        let long = format!("note={}", "x".repeat(200));
        let p = build::answer(
            "_hue._tcp.local",
            "Hue Bridge - 1A2B3C",
            443,
            &["bridgeid=001788fffe1a2b3c", "ModelID=BSB002", "flag", &long],
            [192, 168, 1, 20],
        );
        let a = parse(&p, &["_HUE._tcp.local"]).unwrap();
        let i = a.first("_hue._tcp.local").unwrap();
        assert_eq!(i.name, "Hue Bridge - 1A2B3C", "the instance keeps its case");
        assert_eq!(i.txt["bridgeid"], "001788fffe1a2b3c");
        assert_eq!(i.txt["modelid"], "BSB002");
        assert_eq!(i.txt["flag"], "");
        assert_eq!(i.txt["note"].chars().count(), MAX_TXT_VALUE);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn one_address_is_asked() {
        let device = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let to = device.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (n, from) = device.recv_from(&mut buf).await.unwrap();
            assert_eq!(
                &buf[n - 4..n],
                &[0, 12, 0x80, 1],
                "a PTR question, unicast answer"
            );
            let a = build::answer(WLED, "wled-c3a1b2", 80, &[], [127, 0, 0, 1]);
            device.send_to(&a, from).await.unwrap();
        });
        let found = discover_at(to, &[WLED], Duration::from_millis(500), |from, a| {
            let i = a.first(WLED)?;
            Some((i.name.clone(), (from, i.port)))
        })
        .await
        .unwrap();
        responder.await.unwrap();
        assert_eq!(found, vec![(IpAddr::V4(Ipv4Addr::LOCALHOST), Some(80))]);
    }

    #[test]
    fn bad_packets_are_refused() {
        assert!(parse(&[], &[WLED]).is_none());
        assert!(
            parse(&query(&[WLED]), &[WLED]).is_none(),
            "a question is not an answer"
        );
        let mut a = build::answer(WLED, "wled-c3a1b2", 80, &[], [192, 168, 1, 60]);
        a.truncate(40);
        assert!(parse(&a, &[WLED]).is_none());
        // A pointer loop ends.
        let mut l = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0xc0, 12];
        l.extend([0; 10]);
        assert!(parse(&l, &[WLED]).is_none());
    }
}
