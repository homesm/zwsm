//! Finding Z-Wave controllers that are not configured yet, on request only: USB serial ports,
//! network devices that announce themselves over multicast DNS (SMLIGHT SLZB coordinators,
//! SMHUB hubs), the radios of the SMHUB this program runs on, and an address the person names.
//!
//! What is asked, and what only reported:
//! - A USB port is opened exclusively and asked who it is (read-only, see `zwsm_driver::probe`):
//!   a port another program holds that way is reported busy, not disturbed.
//! - A network controller is not asked unless the person says so: SLZB coordinators and
//!   ser2net hand the connection to the newest client, so asking would disconnect a program
//!   that uses it. Its device reports it instead (an SLZB's radios and their modes, an SMHUB's
//!   radios and the ports its serial bridge shares).
//!
//! One search runs at a time (the caller's lock); it takes at most `DEADLINE`.

pub mod devices;
pub mod mdns;
pub mod usb;

use std::net::Ipv4Addr;
use std::time::Duration;

use serde::Serialize;
use zwsm_driver::PortSpec;
use zwsm_driver::probe::{self, Identity, ProbeError};

/// Service types network Z-Wave controllers announce: SLZB coordinators, and ESPHome, which an
/// SMHUB's real-time core announces (`board=smhub`).
const SERVICES: [&str; 2] = ["_slzb-06._tcp.local", "_esphomelib._tcp.local"];
/// Time for one controller to answer.
const ASK: Duration = Duration::from_millis(2500);
/// Ports asked at once.
const AT_ONCE: usize = 8;
/// A whole search.
pub const DEADLINE: Duration = Duration::from_secs(8);
/// Network devices whose pages are read.
const DEVICES: usize = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// It answered as a Z-Wave controller (`identity`).
    Answered,
    /// Its device reports a Z-Wave radio here; it was not asked.
    Reported,
    /// It may be a Z-Wave controller; it was not asked.
    #[default]
    Unknown,
    /// Another program holds it.
    Busy,
    /// It did not answer as a Z-Wave controller.
    NotZwave,
    /// One of this program's networks uses it.
    Configured,
}

/// A controller, or a port that may lead to one.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// What to configure: `tcp://host:port`, `/dev/serial/by-id/…`, `COM3`.
    pub port: String,
    /// `serial` or `network`.
    pub connection: &'static str,
    /// `usb`, `slzb`, `smhub` or `address`.
    pub source: &'static str,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usb_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// The radio chip its device reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    /// The configured network this controller is: by its port, or by its home ID at another
    /// port (`moved`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scan {
    Searched,
    /// It could not run here (no network, no serial port list).
    Unavailable,
    /// Not part of this search.
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// Z-Wave controllers and ports that may be one, the most certain first.
    pub controllers: Vec<Found>,
    /// Ports that are not Z-Wave controllers (Zigbee adapters, ports that did not answer).
    pub others: Vec<Found>,
    pub usb: Scan,
    pub network: Scan,
}

/// What to search.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Ask only this port or address (`tcp://host:port`, `host:port`, a serial port).
    pub address: Option<String>,
}

/// A configured network, as a search compares what it finds with it.
#[derive(Debug, Clone)]
pub struct Configured {
    pub id: String,
    pub port: String,
    /// Its controller's home ID, when known.
    pub home_id: Option<u32>,
}

/// Bounded, printable text from an untrusted source.
pub fn text(value: &str) -> Option<String> {
    let value: String = value.chars().filter(|c| !c.is_control()).take(80).collect();
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// A port as written in the configuration, for comparing: `tcp://` added to `host:port`,
/// serial links resolved, Windows COM ports in capitals.
pub fn same_port(a: &str, b: &str) -> bool {
    fn norm(p: &str) -> String {
        let p = p.trim();
        if let Some(rest) = p.strip_prefix("tcp://") {
            return format!("tcp://{}", rest.to_ascii_lowercase());
        }
        if p.contains(':')
            && !p.starts_with('/')
            && !p.to_ascii_uppercase().starts_with("COM")
            && !p.starts_with("\\\\")
        {
            return format!("tcp://{}", p.to_ascii_lowercase());
        }
        let p = p.trim_start_matches("\\\\.\\");
        if p.to_ascii_uppercase().starts_with("COM") {
            return p.to_ascii_uppercase();
        }
        std::fs::canonicalize(p)
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_else(|_| p.to_string())
    }
    norm(a) == norm(b)
}

/// A port spec from what a person typed or a search found.
pub fn port_spec(port: &str) -> PortSpec {
    let p = port.trim();
    if p.starts_with("tcp://")
        || p.starts_with('/')
        || p.to_ascii_uppercase().starts_with("COM")
        || !p.contains(':')
    {
        PortSpec::parse(p)
    } else {
        PortSpec::parse(&format!("tcp://{p}"))
    }
}

/// Searches. Found controllers that a `configured` network uses are marked with it and not
/// asked; a controller that answers with a configured network's home ID at another port is
/// that network's controller, moved.
pub async fn search(options: Options, configured: &[Configured]) -> Report {
    let work = async {
        let (mut found, usb, network) = match &options.address {
            Some(address) => (address_found(address).await, Scan::Skipped, Scan::Skipped),
            None => {
                let usb_list = tokio::task::spawn_blocking(usb::ports);
                let (network, network_scan) = network_found().await;
                let (usb, usb_scan) = match usb_list.await {
                    Ok(Some(list)) => (list, Scan::Searched),
                    _ => (Vec::new(), Scan::Unavailable),
                };
                (usb.into_iter().chain(network).collect(), usb_scan, network_scan)
            }
        };
        // The same port found twice (a local radio and its own bridge) counts once.
        let mut seen: Vec<String> = Vec::new();
        found.retain(|f| {
            if seen.iter().any(|s| same_port(s, &f.port)) {
                false
            } else {
                seen.push(f.port.clone());
                true
            }
        });
        for f in &mut found {
            if let Some(c) = configured.iter().find(|c| same_port(&c.port, &f.port)) {
                f.network = Some(c.id.clone());
                f.status = Status::Configured;
            }
        }
        ask_all(&mut found, options.address.is_some()).await;
        for f in &mut found {
            let Some(home) = f.identity.as_ref().map(|i| i.home_id) else {
                continue;
            };
            if f.network.is_none()
                && let Some(c) = configured.iter().find(|c| c.home_id == Some(home))
            {
                f.network = Some(c.id.clone());
                f.moved = true;
            }
        }
        (found, usb, network)
    };
    let (found, usb, network) = match tokio::time::timeout(DEADLINE, work).await {
        Ok(r) => r,
        Err(_) => (Vec::new(), Scan::Unavailable, Scan::Unavailable),
    };
    let rank = |f: &Found| match f.status {
        Status::Answered => 0,
        Status::Reported => 1,
        Status::Configured => 2,
        Status::Busy => 3,
        Status::Unknown => 4,
        Status::NotZwave => 5,
    };
    let (mut controllers, others): (Vec<Found>, Vec<Found>) =
        found.into_iter().partition(|f| f.status != Status::NotZwave);
    controllers.sort_by_key(rank);
    Report {
        controllers,
        others,
        usb,
        network,
    }
}

/// What a person named, asked whatever it is since they asked for it: a port (`host:port`, a
/// serial port), or a device by its address alone, whose pages say where its radios are.
async fn address_found(address: &str) -> Vec<Found> {
    let a = address.trim();
    let bare_host = !a.contains(':')
        && !a.starts_with('/')
        && !a.to_ascii_uppercase().starts_with("COM")
        && a.contains('.');
    if bare_host {
        let (slzb, smhub) = tokio::join!(devices::slzb(a), devices::smhub(a, false));
        let mut found: Vec<Found> = slzb.into_iter().chain(smhub).collect();
        for f in &mut found {
            f.source = "address";
        }
        if found.is_empty() {
            found.push(Found {
                port: a.to_string(),
                connection: "network",
                source: "address",
                name: a.to_string(),
                status: Status::NotZwave,
                detail: Some(
                    "no SLZB or SMHUB answers at this address; name the port too (host:port)".into(),
                ),
                ..Found::default()
            });
        }
        return found;
    }
    let spec = port_spec(a);
    let (port, connection) = match &spec {
        PortSpec::Tcp { address } => (format!("tcp://{address}"), "network"),
        PortSpec::Serial { path, .. } => (path.clone(), "serial"),
    };
    vec![Found {
        name: port.clone(),
        port,
        connection,
        source: "address",
        status: Status::Unknown,
        ..Found::default()
    }]
}

/// Network devices and what they report.
async fn network_found() -> (Vec<Found>, Scan) {
    let local = async {
        // On an SMHUB this program's own hub reports its radios; elsewhere nothing answers.
        if cfg!(target_os = "linux") {
            devices::smhub("127.0.0.1", true).await
        } else {
            Vec::new()
        }
    };
    let (announced, local) = tokio::join!(mdns::browse(&SERVICES), local);
    let Some((announced, own)) = announced else {
        return (local, Scan::Unavailable);
    };
    tracing::debug!(?announced, "announced devices");
    let mut hosts: Vec<(Ipv4Addr, bool)> = Vec::new();
    for a in announced {
        let smhub = a.service.starts_with("_esphomelib.")
            && a.txt
                .get("board")
                .is_some_and(|b| b.eq_ignore_ascii_case("smhub"));
        let slzb = a.service.starts_with("_slzb");
        // An SMHUB's real-time core announces its own address; the hub's pages are where the
        // answer came from.
        let ip = if smhub { a.from } else { a.ip };
        // This program's own hub: its radios and USB ports are seen directly.
        let itself = smhub && Some(ip) == own && !local.is_empty();
        if (smhub || slzb) && !itself && !hosts.iter().any(|(h, _)| *h == ip) && hosts.len() < DEVICES {
            hosts.push((ip, smhub));
        }
    }
    let mut pages = tokio::task::JoinSet::new();
    for (i, (ip, smhub)) in hosts.into_iter().enumerate() {
        pages.spawn(async move {
            let ip = ip.to_string();
            (
                i,
                if smhub {
                    devices::smhub(&ip, false).await
                } else {
                    devices::slzb(&ip).await
                },
            )
        });
    }
    let mut read: Vec<(usize, Vec<Found>)> = pages.join_all().await;
    read.sort_by_key(|(i, _)| *i);
    let found: Vec<Found> = local
        .into_iter()
        .chain(read.into_iter().flat_map(|(_, f)| f))
        .collect();
    (found, Scan::Searched)
}

/// Asks every serial port that may be a controller and, when a person named the address, what
/// was found there; at most `AT_ONCE` at a time.
async fn ask_all(found: &mut [Found], named: bool) {
    let asked: Vec<usize> = found
        .iter()
        .enumerate()
        .filter(|(_, f)| match f.status {
            Status::Unknown => f.connection == "serial" || named,
            Status::Reported => named,
            _ => false,
        })
        .map(|(i, _)| i)
        .collect();
    // A serial port another program holds is not asked, also when that program takes no lock.
    let asked: Vec<usize> = asked
        .into_iter()
        .filter(|i| {
            let f = &mut found[*i];
            if f.connection != "serial" {
                return true;
            }
            match usb::holder(&f.port) {
                Some(who) => {
                    f.status = Status::Busy;
                    f.detail = Some(who);
                    false
                }
                None => true,
            }
        })
        .collect();
    for chunk in asked.chunks(AT_ONCE) {
        let mut set = tokio::task::JoinSet::new();
        for i in chunk {
            let (i, spec) = (*i, port_spec(&found[*i].port));
            set.spawn(async move { (i, probe::identify(&spec, ASK).await) });
        }
        for (i, answer) in set.join_all().await {
            let f = &mut found[i];
            match answer {
                Ok(identity) => {
                    f.status = Status::Answered;
                    f.identity = Some(identity);
                }
                Err(ProbeError::Unavailable(e)) => {
                    f.status = Status::Busy;
                    f.detail = Some(e);
                }
                Err(e) => {
                    f.status = Status::NotZwave;
                    f.detail = Some(e.to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_compare_as_configured() {
        assert!(same_port("tcp://192.168.1.62:8638", "192.168.1.62:8638"));
        assert!(same_port("COM3", "\\\\.\\com3"));
        assert!(!same_port("tcp://192.168.1.62:8638", "tcp://192.168.1.62:7638"));
        assert!(matches!(port_spec("192.168.1.20:6638"), PortSpec::Tcp { .. }));
        assert!(matches!(port_spec("COM3"), PortSpec::Serial { .. }));
        assert!(matches!(port_spec("/dev/ttyUSB0"), PortSpec::Serial { .. }));
    }
}
