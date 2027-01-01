//! What network devices say about their radios, read from their own pages without touching a
//! radio: SMLIGHT SLZB coordinators (`/ha_info`) and SMHUB hubs (`/api/v2/radios` and the
//! serial bridge's settings). Pages are untrusted: sizes, counts and texts are bounded.

use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{Found, Status, text};

const HTTP_TIMEOUT: Duration = Duration::from_millis(2500);
const HTTP_BYTES: usize = 64 * 1024;
/// Radios read from one device.
const RADIOS: usize = 8;
/// An SLZB radio's TCP port: the first radio's, plus 1000 for each one after it.
const SLZB_PORT: u16 = 6638;

/// `GET path` over plain HTTP; the body of a 200 answer.
pub async fn http_get(host: &str, port: u16, path: &str) -> Option<Vec<u8>> {
    let work = async {
        let mut stream = TcpStream::connect((host, port)).await.ok()?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut response = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            if response.len() + n > HTTP_BYTES {
                return None;
            }
            response.extend_from_slice(&chunk[..n]);
            // Some devices keep the connection open after the answer: its length ends it.
            if complete(&response) {
                break;
            }
        }
        Some(response)
    };
    let response = tokio::time::timeout(HTTP_TIMEOUT, work).await.ok()??;
    http_body(&response)
}

/// Whether a response has arrived whole: its body as long as its Content-Length, or the last
/// chunk of a chunked one.
fn complete(response: &[u8]) -> bool {
    let Some(end) = response.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&response[..end]).to_ascii_lowercase();
    let body = response.len() - (end + 4);
    if let Some(length) = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        return body >= length;
    }
    head.contains("chunked") && response.ends_with(b"0\r\n\r\n")
}

fn http_body(response: &[u8]) -> Option<Vec<u8>> {
    let end = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&response[..end]).ok()?.to_ascii_lowercase();
    let mut lines = head.lines();
    let status = lines.next()?;
    if !status.starts_with("http/1.") || status.split_whitespace().nth(1) != Some("200") {
        return None;
    }
    let body = &response[end + 4..];
    if !lines.any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked")) {
        return Some(body.to_vec());
    }
    let (mut rest, mut out) = (body, Vec::new());
    loop {
        let line = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&rest[..line]).ok()?.split(';').next()?.trim();
        let size = usize::from_str_radix(size, 16).ok()?;
        rest = &rest[line + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

/// Whether an SLZB radio is a Z-Wave one: its chip (EFR32ZG, ZGM), its mode (`zb_type` 5 to 7),
/// or modes that are all Z-Wave ones (`radioModes`: 0 to 2 Zigbee and Thread, 5 to 7 Z-Wave).
fn slzb_zwave(radio: &Value) -> bool {
    let chip = radio
        .get("zb_hw")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    if chip.starts_with("EFR32ZG") || chip.starts_with("ZGM") {
        return true;
    }
    if matches!(radio.get("zb_type").and_then(Value::as_i64), Some(5..=7)) {
        return true;
    }
    match radio.get("radioModes").and_then(Value::as_array) {
        Some(modes) => {
            let on = |i: usize| modes.get(i).and_then(Value::as_bool).unwrap_or(false);
            (5..=7).any(on) && !(0..=2).any(on)
        }
        None => false,
    }
}

/// An SLZB's Z-Wave radios from its information page (`/ha_info`).
pub fn slzb_page(ip: &str, body: &[u8]) -> Vec<Found> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Some(info) = value.get("Info") else {
        return Vec::new();
    };
    let model = info
        .get("model")
        .and_then(Value::as_str)
        .and_then(text)
        .unwrap_or_else(|| "SLZB".into());
    let host_name = info.get("hostname").and_then(Value::as_str).and_then(text);
    let radios: Vec<(usize, &Value)> = match info.get("radios").and_then(Value::as_array) {
        Some(list) => list
            .iter()
            .take(RADIOS)
            .enumerate()
            .map(|(i, r)| {
                (
                    r.get("chip_index")
                        .and_then(Value::as_u64)
                        .map_or(i, |c| c as usize),
                    r,
                )
            })
            .collect(),
        // Older single-radio firmware describes its one radio in the page itself.
        None => vec![(0, info)],
    };
    radios
        .into_iter()
        .filter(|(index, radio)| *index < RADIOS && slzb_zwave(radio))
        .map(|(index, radio)| {
            let port = SLZB_PORT + 1000 * index as u16;
            let chip = radio.get("zb_hw").and_then(Value::as_str).and_then(text);
            Found {
                port: format!("tcp://{ip}:{port}"),
                connection: "network",
                source: "slzb",
                name: format!("{model} · Z-Wave radio"),
                vendor: Some("SMLIGHT".into()),
                host_name: host_name.clone(),
                chip,
                status: Status::Reported,
                ..Found::default()
            }
        })
        .collect()
}

pub async fn slzb(ip: &str) -> Vec<Found> {
    match http_get(ip, 80, "/ha_info").await {
        Some(body) => slzb_page(ip, &body),
        None => Vec::new(),
    }
}

/// An SMHUB's Z-Wave radios and the serial ports its bridge shares. `radios` is
/// `/api/v2/radios`, `bridge` `/api/v2/settings/serial-bridge`. A radio of the hub this program
/// runs on (`local`) is offered by its serial port; another hub's only through its bridge.
pub fn smhub_pages(ip: &str, radios: Option<&[u8]>, bridge: Option<&[u8]>, local: bool) -> Vec<Found> {
    let radios: Vec<Value> = radios
        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
        .and_then(|v| v.get("radios").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .into_iter()
        .take(RADIOS)
        .collect();
    let is_zwave = |r: &Value| {
        r.get("protocols")
            .and_then(Value::as_array)
            .is_some_and(|p| p.iter().any(|x| x.as_str() == Some("zwave")))
    };
    let radio_of = |device: &str| {
        radios
            .iter()
            .find(|r| r.get("port").and_then(Value::as_str) == Some(device))
    };
    let chip_of = |r: &Value| r.get("chip").and_then(Value::as_str).and_then(text);
    let mut out = Vec::new();
    if local {
        for r in radios.iter().filter(|r| is_zwave(r)) {
            let Some(port) = r.get("port").and_then(Value::as_str).and_then(text) else {
                continue;
            };
            let held = r.get("in_use_by").and_then(Value::as_str).and_then(text);
            out.push(Found {
                port,
                connection: "serial",
                source: "smhub",
                name: format!("SMHUB · {} radio", chip_of(r).unwrap_or_else(|| "Z-Wave".into())),
                vendor: Some("SMLIGHT".into()),
                chip: chip_of(r),
                status: if held.is_some() {
                    Status::Busy
                } else {
                    Status::Unknown
                },
                detail: held.map(|h| format!("in use by {h}")),
                ..Found::default()
            });
        }
        return out;
    }
    let shared: Vec<Value> = bridge
        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
        .and_then(|v| v.get("ports").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    for p in shared.iter().take(RADIOS) {
        let (Some(device), Some(tcp)) = (
            p.get("device").and_then(Value::as_str),
            p.get("tcp_port").and_then(Value::as_u64),
        ) else {
            continue;
        };
        let port = format!("tcp://{ip}:{tcp}");
        match radio_of(device) {
            // The hub's own radio: Z-Wave ones only.
            Some(r) if is_zwave(r) => out.push(Found {
                port,
                connection: "network",
                source: "smhub",
                name: format!("SMHUB · {} radio", chip_of(r).unwrap_or_else(|| "Z-Wave".into())),
                vendor: Some("SMLIGHT".into()),
                chip: chip_of(r),
                status: Status::Reported,
                ..Found::default()
            }),
            Some(_) => {}
            // A USB adapter plugged into the hub: it may be a Z-Wave controller.
            None if device.contains("/serial/by-id/usb-")
                || device.contains("ttyUSB")
                || device.contains("ttyACM") =>
            {
                let product = device.rsplit('/').next().and_then(super::usb::by_id_product);
                if product.as_deref().is_some_and(super::usb::zigbee_text) {
                    continue;
                }
                out.push(Found {
                    port,
                    connection: "network",
                    source: "smhub",
                    name: format!("SMHUB · {}", product.unwrap_or_else(|| "USB adapter".into())),
                    vendor: Some("SMLIGHT".into()),
                    status: Status::Unknown,
                    detail: Some(format!(
                        "a USB adapter shared by the hub's serial bridge ({})",
                        text(device).unwrap_or_default()
                    )),
                    ..Found::default()
                });
            }
            None => {}
        }
    }
    out
}

pub async fn smhub(ip: &str, local: bool) -> Vec<Found> {
    let (radios, bridge) = tokio::join!(http_get(ip, 80, "/api/v2/radios"), async {
        if local {
            None
        } else {
            http_get(ip, 80, "/api/v2/settings/serial-bridge").await
        }
    });
    smhub_pages(ip, radios.as_deref(), bridge.as_deref(), local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_slzb_page_gives_its_z_wave_radio_at_its_port() {
        // The SLZB-Ultima3's page (2026-11-09): radio 2 is the Z-Wave one.
        let page = br#"{"Info":{"model":"SLZB-Ultima3","hostname":"SLZB-Ultima3","zb_hw":"EFR32MG24","radios":[
            {"chip_index":0,"zb_hw":"EFR32MG24","zb_type":2,"radioModes":[true,true,true,false,true,false,false,false,true,true]},
            {"chip_index":1,"zb_hw":"CC2674P10","zb_type":0,"radioModes":[true,true,true,false,true,false,false,false,true,true]},
            {"chip_index":2,"zb_hw":"EFR32ZG23","zb_type":0,"radioModes":[false,false,false,false,false,true,true,true,true,false]}]}}"#;
        let found = slzb_page("192.168.1.62", page);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].port, "tcp://192.168.1.62:8638");
        assert_eq!(found[0].chip.as_deref(), Some("EFR32ZG23"));
        assert_eq!(found[0].status, Status::Reported);
        assert!(slzb_page("1.2.3.4", b"not json").is_empty());
        assert!(
            slzb_page(
                "1.2.3.4",
                br#"{"Info":{"model":"SLZB-06","zb_hw":"CC2652P","zb_type":0}}"#
            )
            .is_empty()
        );
    }

    #[test]
    fn an_smhub_offers_its_z_wave_radio_and_unknown_usb_adapters_through_its_bridge() {
        let radios = br#"{"radios":[
            {"index":1,"port":"/dev/ttyS1","chip":"CC2652P","protocols":["zigbee","thread"],"in_use_by":"homesm"},
            {"index":3,"port":"/dev/ttyS3","chip":"ZG23","protocols":["zwave"],"in_use_by":null}]}"#;
        let bridge = br#"{"ports":[
            {"device":"/dev/ttyS1","tcp_port":6637,"baud":115200},
            {"device":"/dev/ttyS3","tcp_port":6639,"baud":115200},
            {"device":"/dev/serial/by-id/usb-Silicon_Labs_CP2102N_USB_to_UART_Bridge_Controller_a8ea-if00-port0","tcp_port":6638,"baud":115200},
            {"device":"/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_88-if00-port0","tcp_port":6640,"baud":115200}]}"#;
        let found = smhub_pages("192.168.1.72", Some(radios), Some(bridge), false);
        let ports: Vec<&str> = found.iter().map(|f| f.port.as_str()).collect();
        assert_eq!(ports, ["tcp://192.168.1.72:6639", "tcp://192.168.1.72:6638"]);
        assert_eq!(found[0].status, Status::Reported);
        assert_eq!(found[1].status, Status::Unknown);
        assert!(found[1].name.contains("CP2102N"), "{}", found[1].name);
        // On the hub itself its Z-Wave radio is offered by its serial port.
        let local = smhub_pages("127.0.0.1", Some(radios), None, true);
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].port, "/dev/ttyS3");
    }

    #[test]
    fn http_answers_are_read_plain_and_chunked() {
        assert_eq!(
            http_body(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").as_deref(),
            Some(&b"{}"[..])
        );
        assert_eq!(
            http_body(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n")
                .as_deref(),
            Some(&b"{}"[..])
        );
        assert_eq!(http_body(b"HTTP/1.1 401 Unauthorized\r\n\r\n"), None);
        // A device that keeps the connection open: the length says when the answer is whole.
        assert!(complete(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"));
        assert!(!complete(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{}"));
        assert!(!complete(b"HTTP/1.1 200 OK\r\nContent-Le"));
    }
}
