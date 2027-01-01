//! Broken input never ends a module: the parsers every module shares, given
//! damaged packets, answers and addresses (`homesm-base/src/broken.rs`).

#![allow(clippy::unwrap_used)]

use std::net::IpAddr;

use crate::{mdns, ssdp};

#[path = "../../homesm-base/src/broken.rs"]
mod broken;

const SERVICES: [&str; 2] = ["_wled._tcp.local", "_http._tcp.local"];

#[test]
fn mdns_answers() {
    let ip = [192, 168, 1, 40];
    let seeds = [
        mdns::build::answer(SERVICES[0], "wled-c3a1b2", 80, &["mac=a4cf12c3a1b2", "é=€"], ip),
        mdns::build::answer(SERVICES[1], "Shelly Plug €", 8080, &[], ip),
    ];
    let from: IpAddr = "fe80::1".parse().unwrap();
    broken::bytes("mDNS", &seeds, 40_000, |b| {
        if let Some(a) = mdns::parse(b, &SERVICES) {
            assert!(a.instances.len() <= mdns::MAX_RECORDS);
            a.ipv4(from);
            a.first(SERVICES[0]);
        }
    });
}

#[test]
fn ssdp_messages() {
    let seeds = [
        "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age = 1800\r\nEXT:\r\nLOCATION: http://192.168.1.20:1400/d.xml\r\n\
         SERVER: Linux UPnP/1.0 Sonos/79.1-56030 (ZPS18)\r\nST: urn:schemas-upnp-org:device:ZonePlayer:1\r\n\
         USN: uuid:RINCON_48A6B8C3D2E101400::urn:schemas-upnp-org:device:ZonePlayer:1\r\nBOOTID.UPNP.ORG: 97\r\n\r\n",
        "NOTIFY * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nCACHE-CONTROL: max-age=120\r\n\
         LOCATION: http://192.168.178.1:49000/igddesc.xml\r\nNT: upnp:rootdevice\r\nNTS: ssdp:alive\r\n\
         USN: uuid:75802409-bccb-40e7-a19c-7f9a2e1c0b33::upnp:rootdevice\r\n\r\n",
    ];
    broken::text("SSDP", &seeds, 20_000, |t| {
        if let Some(m) = ssdp::parse(t.as_bytes()) {
            m.udn();
        }
    });
    broken::bytes("SSDP", &seeds, 10_000, |b| {
        ssdp::parse(b);
    });
}

#[cfg(feature = "https")]
mod https {
    use super::broken;
    use crate::{https, local};

    #[test]
    fn dates_and_what_answers_say_about_time() {
        let now = 1_796_500_000_000;
        let seeds = [
            "Sat, 07 Nov 2026 20:08:10 GMT",
            "Thu, 01 Jan 1970 00:00:00 GMT",
            "120",
            "2026-11-27T08:00:00Z",
        ];
        broken::text("HTTP date", &seeds, 40_000, |t| {
            https::parse_http_date(t);
            let mut r = https::Response {
                status: 429,
                headers: vec![("retry-after", t.to_owned()), ("expires", t.to_owned())],
                body: Vec::new(),
            };
            for _ in 0..2 {
                // What a module does with it: so far from now.
                let wait = r.retry_after_ms(now).unwrap_or(0);
                assert!((0..=now).contains(&wait), "{wait}");
                assert!((now + wait) > 0);
                r.fresh_for_ms(now).map(|ms| now + ms);
                r.headers = vec![("x-ratelimit-retry-at", t.to_owned())];
            }
        });
    }

    #[test]
    fn addresses() {
        let seeds = [
            "https://example.com:8443/a/b?c=d&e=%20#f",
            "http://192.168.1.20/x",
            "[fe80::1]:80",
            "hub.local:8080/",
        ];
        broken::text("address", &seeds, 40_000, |t| {
            if let Ok(u) = https::parse_url(t) {
                https::is_loopback(&u.host);
            }
            if let Some((host, port)) = local::parse_host(t, 80) {
                local::Target::plain(host, port).authority();
            }
        });
    }

    #[test]
    fn packed_answers() {
        // Behind the checksum: the deflated part, with a header and a
        // trailer that are right.
        let text = b"{\"price\": 12.5, \"list\": [1, 2, 3, 3, 3, 3, 3, 3, 3, 3]}";
        let deflated = miniz_oxide::deflate::compress_to_vec(text, 6);
        let mut whole = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        whole.extend(&deflated);
        whole.extend(https::crc32(text).to_le_bytes());
        whole.extend((text.len() as u32).to_le_bytes());
        // With every part a header may have.
        let mut all = vec![0x1f, 0x8b, 8, 0x1e, 0, 0, 0, 0, 0, 3, 2, 0, 1, 2];
        all.extend(b"name\0comment\0\x12\x34");
        all.extend(&whole[10..]);
        assert_eq!(https::gunzip(&whole, 4096).unwrap(), text);
        assert_eq!(https::gunzip(&all, 4096).unwrap(), text);
        broken::bytes("gzip", &[whole, all], 10_000, |b| {
            if let Ok(out) = https::gunzip(b, 4096) {
                assert!(out.len() <= 4096);
            }
        });
    }
}
