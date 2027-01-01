//! A one-shot multicast DNS question for a few service types, answered within a short window.
//!
//! The question leaves from the interface of the default route and from the system's default
//! multicast interface (on Windows with WSL or Hyper-V that is often a virtual switch); naming
//! every interface would need the system's interface list, which only unsafe calls give. The
//! answers are untrusted: their names, records and counts are bounded.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

const GROUP: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 251)), 5353);
/// How long answers are awaited after the question (one repeat at 250 ms covers a lost packet).
const WINDOW: Duration = Duration::from_millis(1500);
/// A second, shorter window for questions about the records still missing.
const FOLLOW_UP: Duration = Duration::from_millis(600);
/// Bounds on what is read: packets, records, instances.
const PACKETS: usize = 64;
const RECORDS: usize = 512;
const INSTANCES: usize = 32;

/// A service instance that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announced {
    /// The service type, such as `_slzb-06._tcp.local`.
    pub service: String,
    /// The instance's own label, such as `SLZB-Ultima3`.
    pub label: String,
    /// The address its A record names.
    pub ip: Ipv4Addr,
    /// The address the answer came from: a device that announces a service of another part of
    /// it (an SMHUB's real-time core) answers from the address its own pages are at.
    pub from: Ipv4Addr,
    pub port: u16,
    /// TXT entries, keys in small letters.
    pub txt: BTreeMap<String, String>,
}

/// Asks for `services` and gathers the instances that answer, with this machine's address on
/// the default route. `None` when no question could be sent (no network).
pub async fn browse(services: &[&str]) -> Option<(Vec<Announced>, Option<Ipv4Addr>)> {
    let mut sockets = Vec::new();
    let mut own = None;
    // The default route's interface: a UDP "connection" sends nothing, it only picks the route.
    if let Ok(probe) = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        && probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).is_ok()
        && let Ok(SocketAddr::V4(local)) = probe.local_addr()
        && !local.ip().is_unspecified()
        && let Ok(s) = UdpSocket::bind((*local.ip(), 0)).await
    {
        own = Some(*local.ip());
        sockets.push(s);
    }
    if let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        sockets.push(s);
    }
    let id = u16::from_be_bytes([rand_byte(), rand_byte()]) | 1;
    let questions: Vec<(String, u16)> = services.iter().map(|s| (s.to_string(), 12)).collect();
    let packet = query(id, &questions);
    let mut sent = false;
    for s in &sockets {
        sent |= s.send_to(&packet, GROUP).await.is_ok();
    }
    tracing::debug!(sockets = sockets.len(), sent, "multicast DNS question");
    if !sent {
        return None;
    }
    // A reader per socket; the packets meet in one bounded queue.
    let sockets: Vec<Arc<UdpSocket>> = sockets.into_iter().map(Arc::new).collect();
    let (tx, mut rx) = mpsc::channel::<(Vec<u8>, SocketAddr)>(PACKETS);
    let readers: Vec<_> = sockets
        .iter()
        .map(|s| {
            let (s, tx) = (s.clone(), tx.clone());
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 9000];
                while let Ok((n, from)) = s.recv_from(&mut buffer).await {
                    if tx.send((buffer[..n].to_vec(), from)).await.is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    drop(tx);
    let mut records = Records::default();
    let mut deadline = Instant::now() + WINDOW;
    let mut resent = false;
    let mut followed = false;
    let mut packets = 0;
    loop {
        let wake = if resent {
            deadline
        } else {
            deadline.min(Instant::now() + Duration::from_millis(250))
        };
        match timeout_at(wake, rx.recv()).await {
            Ok(Some((packet, from))) => {
                packets += 1;
                let from = match from {
                    SocketAddr::V4(a) => *a.ip(),
                    SocketAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
                };
                let _ = records.add_from(&packet, from);
                if packets >= PACKETS {
                    break;
                }
            }
            Ok(None) => break,
            Err(_) if !resent => {
                resent = true;
                for s in &sockets {
                    let _ = s.send_to(&packet, GROUP).await;
                }
            }
            Err(_) => {
                let missing = records.missing(services);
                if followed || missing.is_empty() {
                    break;
                }
                followed = true;
                let follow = query(id, &missing);
                for s in &sockets {
                    let _ = s.send_to(&follow, GROUP).await;
                }
                deadline = Instant::now() + FOLLOW_UP;
            }
        }
    }
    for r in readers {
        r.abort();
    }
    let announced = records.announced(services);
    tracing::debug!(
        packets,
        records = records.count,
        instances = announced.len(),
        "multicast DNS answers"
    );
    Some((announced, own))
}

fn rand_byte() -> u8 {
    let mut b = [0u8; 1];
    let _ = getrandom::fill(&mut b);
    b[0]
}

fn put_name(out: &mut Vec<u8>, name: &str) {
    for label in name.trim_end_matches('.').split('.') {
        let label = &label.as_bytes()[..label.len().min(63)];
        out.push(label.len() as u8);
        out.extend_from_slice(label);
    }
    out.push(0);
}

/// A question packet: PTR (12), SRV (33) or A (1) questions with the unicast-response bit.
pub fn query(id: u16, questions: &[(String, u16)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&(questions.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    for (name, kind) in questions {
        put_name(&mut out, name);
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&0x8001u16.to_be_bytes());
    }
    out
}

fn read_name(packet: &[u8], mut at: usize) -> Option<(String, usize)> {
    let (mut name, mut end, mut jumps) = (String::new(), None, 0);
    loop {
        let length = *packet.get(at)? as usize;
        if length & 0xc0 == 0xc0 {
            jumps += 1;
            if jumps > 16 {
                return None;
            }
            end.get_or_insert(at + 2);
            at = ((length & 0x3f) << 8) | *packet.get(at + 1)? as usize;
            continue;
        }
        if length == 0 {
            return Some((name, end.unwrap_or(at + 1)));
        }
        let label = packet.get(at + 1..at + 1 + length)?;
        if name.len() + length > 255 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(label));
        at += 1 + length;
    }
}

/// What the answers said, by name in small letters.
#[derive(Default)]
pub struct Records {
    pointers: BTreeSet<(String, String)>,
    services: BTreeMap<String, (String, u16)>,
    texts: BTreeMap<String, BTreeMap<String, String>>,
    addresses: BTreeMap<String, Ipv4Addr>,
    /// Where each instance's pointer came from.
    origins: BTreeMap<String, Ipv4Addr>,
    count: usize,
}

impl Records {
    #[cfg(test)]
    pub fn add(&mut self, packet: &[u8]) -> Option<()> {
        self.add_from(packet, Ipv4Addr::UNSPECIFIED)
    }

    pub fn add_from(&mut self, packet: &[u8], from: Ipv4Addr) -> Option<()> {
        let header = packet.get(..12)?;
        let count = |i: usize| u16::from_be_bytes([header[i], header[i + 1]]) as usize;
        let mut at = 12;
        for _ in 0..count(4) {
            at = read_name(packet, at)?.1 + 4;
        }
        for _ in 0..count(6) + count(8) + count(10) {
            if self.count >= RECORDS {
                return None;
            }
            self.count += 1;
            let (name, next) = read_name(packet, at)?;
            let fixed = packet.get(next..next + 10)?;
            let kind = u16::from_be_bytes([fixed[0], fixed[1]]);
            let length = u16::from_be_bytes([fixed[8], fixed[9]]) as usize;
            let data_at = next + 10;
            let data = packet.get(data_at..data_at + length)?;
            let name = name.to_ascii_lowercase();
            match kind {
                12 => {
                    let (target, _) = read_name(packet, data_at)?;
                    if !from.is_unspecified() {
                        self.origins.entry(target.to_ascii_lowercase()).or_insert(from);
                    }
                    self.pointers.insert((name, target));
                }
                33 if length > 6 => {
                    let port = u16::from_be_bytes([data[4], data[5]]);
                    let (target, _) = read_name(packet, data_at + 6)?;
                    self.services.insert(name, (target.to_ascii_lowercase(), port));
                }
                16 => {
                    let mut entries = BTreeMap::new();
                    let mut i = 0;
                    while i < data.len() && entries.len() < 16 {
                        let entry = data.get(i + 1..i + 1 + data[i] as usize)?;
                        let entry = String::from_utf8_lossy(entry);
                        if let Some((key, value)) = entry.split_once('=') {
                            entries.insert(key.to_ascii_lowercase(), value.chars().take(64).collect());
                        }
                        i += 1 + data[i] as usize;
                    }
                    self.texts.insert(name, entries);
                }
                1 if length == 4 => {
                    self.addresses
                        .insert(name, Ipv4Addr::new(data[0], data[1], data[2], data[3]));
                }
                _ => {}
            }
            at = data_at + length;
        }
        Some(())
    }

    fn instances<'a>(&'a self, services: &[&str]) -> Vec<(&'a str, &'a str)> {
        self.pointers
            .iter()
            .filter(|(service, _)| services.iter().any(|s| s.eq_ignore_ascii_case(service)))
            .map(|(service, instance)| (service.as_str(), instance.as_str()))
            .take(INSTANCES)
            .collect()
    }

    /// SRV and A questions for instances whose records did not come with the first answers.
    fn missing(&self, services: &[&str]) -> Vec<(String, u16)> {
        let mut questions = Vec::new();
        for (_, instance) in self.instances(services) {
            let instance = instance.to_ascii_lowercase();
            match self.services.get(&instance) {
                None => questions.push((instance, 33)),
                Some((target, _)) if !self.addresses.contains_key(target) => {
                    questions.push((target.clone(), 1))
                }
                _ => {}
            }
        }
        questions.truncate(16);
        questions
    }

    pub fn announced(&self, services: &[&str]) -> Vec<Announced> {
        let mut out = Vec::new();
        for (service, instance) in self.instances(services) {
            let key = instance.to_ascii_lowercase();
            let Some((target, port)) = self.services.get(&key) else {
                continue;
            };
            let Some(ip) = self.addresses.get(target) else {
                continue;
            };
            let label = instance
                .get(..instance.len().saturating_sub(service.len() + 1))
                .unwrap_or(instance);
            out.push(Announced {
                service: service.to_string(),
                label: super::text(label).unwrap_or_default(),
                ip: *ip,
                from: self.origins.get(&key).copied().unwrap_or(*ip),
                port: *port,
                txt: self.texts.get(&key).cloned().unwrap_or_default(),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer as the SLZB-Ultima3 sends it: PTR, SRV, TXT and A records.
    fn answer() -> Vec<u8> {
        let mut p = vec![0, 0, 0x84, 0, 0, 0, 0, 4, 0, 0, 0, 0];
        let record = |p: &mut Vec<u8>, name: &str, kind: u16, data: &[u8]| {
            put_name(p, name);
            p.extend_from_slice(&kind.to_be_bytes());
            p.extend_from_slice(&[0x80, 1, 0, 0, 0x11, 0x94]);
            p.extend_from_slice(&(data.len() as u16).to_be_bytes());
            p.extend_from_slice(data);
        };
        let mut target = Vec::new();
        put_name(&mut target, "SLZB-Ultima3._slzb-06._tcp.local");
        record(&mut p, "_slzb-06._tcp.local", 12, &target);
        let mut srv = vec![0, 0, 0, 0, 0x1d, 0xd6];
        put_name(&mut srv, "SLZB-Ultima3.local");
        record(&mut p, "SLZB-Ultima3._slzb-06._tcp.local", 33, &srv);
        let txt = b"\x0eradio_type=znp\x0bversion=1.0";
        record(&mut p, "SLZB-Ultima3._slzb-06._tcp.local", 16, txt);
        record(&mut p, "SLZB-Ultima3.local", 1, &[192, 168, 1, 62]);
        p
    }

    #[test]
    fn an_answer_gives_the_instance_with_its_address_port_and_text() {
        let mut r = Records::default();
        assert!(r.add(&answer()).is_some());
        let found = r.announced(&["_slzb-06._tcp.local"]);
        assert_eq!(found.len(), 1);
        let a = &found[0];
        assert_eq!(a.label, "SLZB-Ultima3");
        assert_eq!(a.ip, Ipv4Addr::new(192, 168, 1, 62));
        assert_eq!(a.port, 7638);
        assert_eq!(a.txt.get("radio_type").map(String::as_str), Some("znp"));
        assert!(r.missing(&["_slzb-06._tcp.local"]).is_empty());
    }

    #[test]
    fn other_services_and_broken_packets_are_ignored() {
        let mut r = Records::default();
        let mut p = answer();
        assert!(r.add(&p).is_some());
        assert!(r.announced(&["_esphomelib._tcp.local"]).is_empty());
        p.truncate(40);
        let mut r2 = Records::default();
        assert!(r2.add(&p).is_none());
        // A name that points at itself ends instead of looping.
        let mut looped = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0xc0, 12];
        looped.extend_from_slice(&[0, 12, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert!(r2.add(&looped).is_none());
    }

    #[test]
    fn a_question_names_each_service() {
        let q = query(7, &[("_slzb-06._tcp.local".into(), 12)]);
        assert_eq!(&q[..6], &[0, 7, 0, 0, 0, 1]);
        assert_eq!(
            read_name(&q, 12).map(|(n, _)| n).as_deref(),
            Some("_slzb-06._tcp.local")
        );
    }
}
