//! Version, Manufacturer Specific, Z-Wave Plus Info, Node Naming and Location.

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Metadata, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome};
use crate::driver::DriverError;
use crate::node::ZwavePlusInfo;

fn v3(b: &[u8]) -> String {
    format!("{}.{}.{}", b[0], b[1], b[2])
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    let node = rx.meta.node;
    match (rx.cc, cmd) {
        // Version Report.
        (id::VERSION, 0x12) => {
            if p.len() < 5 {
                return;
            }
            let mut fw = vec![format!("{}.{}", p[3], p[4])];
            let hw = p.get(5).copied();
            if let Some(n) = p.get(6) {
                for i in 0..*n as usize {
                    if let (Some(a), Some(b)) = (p.get(7 + i * 2), p.get(8 + i * 2)) {
                        fw.push(format!("{a}.{b}"));
                    }
                }
            }
            let protocol = format!("{}.{}", p[1], p[2]);
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                n.cache.library_type = Some(p[0]);
                n.cache.protocol_version = Some(protocol.clone());
                n.cache.firmware_versions = fw.clone();
                n.cache.hardware_version = hw;
            }
            let ro = |l: &'static str| Some(Metadata::read_only_string().label(l));
            rx.update(
                ValueId::new(id::VERSION, 0, "libraryType"),
                json!(p[0]),
                Some(Metadata::read_only_number().label("Library type")),
            );
            rx.update(
                ValueId::new(id::VERSION, 0, "protocolVersion"),
                json!(protocol),
                ro("Z-Wave protocol version"),
            );
            rx.update(
                ValueId::new(id::VERSION, 0, "firmwareVersions"),
                json!(fw),
                Some(Metadata::read_only_any().label("Z-Wave chip firmware versions")),
            );
            if let Some(h) = hw {
                rx.update(
                    ValueId::new(id::VERSION, 0, "hardwareVersion"),
                    json!(h),
                    Some(Metadata::read_only_number().label("Z-Wave chip hardware version")),
                );
            }
        }
        // Version Command Class Report: requested CC, its version.
        (id::VERSION, 0x14) => {
            if p.len() < 2 {
                return;
            }
            let (cc, ver) = (u16::from(p[0]), p[1]);
            let ep = rx.meta.endpoint;
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                let e = n.endpoint_mut(ep);
                if ver == 0 {
                    // Not supported after all (a NIF that lists more than the node has).
                    if let Some(c) = e.ccs.get_mut(&cc) {
                        c.supported = false;
                    }
                } else {
                    e.ccs.entry(cc).or_default().version = ver;
                }
            }
        }
        // Version Capabilities Report.
        (id::VERSION, 0x16) => {
            let sw = p.first().is_some_and(|b| b & 0x04 != 0);
            rx.store_internal("supportsZWaveSoftwareGet", json!(sw));
        }
        // Version Z-Wave Software Report.
        (id::VERSION, 0x18) => {
            if p.len() < 23 {
                return;
            }
            let put = |prop: &'static str, label: &'static str, v: String| {
                rx.update(
                    ValueId::new(id::VERSION, 0, prop),
                    json!(v),
                    Some(Metadata::read_only_string().label(label)),
                );
            };
            let sdk = v3(&p[0..3]);
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                n.cache.sdk_version = Some(sdk.clone());
            }
            put("sdkVersion", "SDK version", sdk);
            put(
                "applicationFrameworkAPIVersion",
                "Z-Wave application framework API version",
                v3(&p[3..6]),
            );
            put(
                "applicationFrameworkBuildNumber",
                "Z-Wave application framework API build number",
                u16::from_be_bytes([p[6], p[7]]).to_string(),
            );
            put("hostInterfaceVersion", "Serial API version", v3(&p[8..11]));
            put(
                "hostInterfaceBuildNumber",
                "Serial API build number",
                u16::from_be_bytes([p[11], p[12]]).to_string(),
            );
            put("zWaveProtocolVersion", "Z-Wave protocol version", v3(&p[13..16]));
            put(
                "zWaveProtocolBuildNumber",
                "Z-Wave protocol build number",
                u16::from_be_bytes([p[16], p[17]]).to_string(),
            );
            put("applicationVersion", "Application version", v3(&p[18..21]));
            put(
                "applicationBuildNumber",
                "Application build number",
                u16::from_be_bytes([p[21], p[22]]).to_string(),
            );
        }
        // Manufacturer Specific Report.
        (id::MANUFACTURER_SPECIFIC, 0x05) => {
            if p.len() < 6 {
                return;
            }
            let m = u16::from_be_bytes([p[0], p[1]]);
            let t = u16::from_be_bytes([p[2], p[3]]);
            let i = u16::from_be_bytes([p[4], p[5]]);
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                n.cache.manufacturer_id = Some(m);
                n.cache.product_type = Some(t);
                n.cache.product_id = Some(i);
            }
            let meta = |l: &'static str| Some(Metadata::read_only_uint16().label(l));
            rx.update(
                ValueId::new(id::MANUFACTURER_SPECIFIC, 0, "manufacturerId"),
                json!(m),
                meta("Manufacturer ID"),
            );
            rx.update(
                ValueId::new(id::MANUFACTURER_SPECIFIC, 0, "productType"),
                json!(t),
                meta("Product type"),
            );
            rx.update(
                ValueId::new(id::MANUFACTURER_SPECIFIC, 0, "productId"),
                json!(i),
                meta("Product ID"),
            );
        }
        // Device Specific Report: type, format and length, data.
        (id::MANUFACTURER_SPECIFIC, 0x07) => {
            if p.len() < 2 {
                return;
            }
            let kind = p[0] & 0x07;
            let format = p[1] >> 5;
            let len = (p[1] & 0x1F) as usize;
            let data = p.get(2..2 + len).unwrap_or(&[]);
            let text = if format == 0 {
                String::from_utf8_lossy(data).trim_end_matches('\0').to_string()
            } else {
                format!("0x{}", crate::link::hex(data))
            };
            let name = match kind {
                0 => "FactoryDefault",
                1 => "SerialNumber",
                2 => "PseudoRandom",
                _ => "Unknown",
            };
            rx.update(
                ValueId::with_key(
                    id::MANUFACTURER_SPECIFIC,
                    0,
                    "deviceId",
                    zwsm_proto::value::Prop::name(name),
                ),
                json!(text),
                Some(Metadata::read_only_string().label(format!("Device ID ({name})"))),
            );
        }
        // Z-Wave Plus Info Report.
        (id::ZWAVE_PLUS_INFO, 0x02) => {
            if p.len() < 7 {
                return;
            }
            let info = ZwavePlusInfo {
                version: p[0],
                role_type: p[1],
                node_type: p[2],
                installer_icon: u16::from_be_bytes([p[3], p[4]]),
                user_icon: u16::from_be_bytes([p[5], p[6]]),
            };
            if rx.meta.endpoint == 0 {
                if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                    n.cache.zwave_plus = Some(info);
                }
                rx.store_internal("zwavePlusVersion", json!(info.version));
                rx.store_internal("roleType", json!(info.role_type));
                rx.store_internal("nodeType", json!(info.node_type));
            }
            rx.store_internal("installerIcon", json!(info.installer_icon));
            rx.store_internal("userIcon", json!(info.user_icon));
        }
        // Node Name Report / Location Report.
        (id::NODE_NAMING, 0x03) | (id::NODE_NAMING, 0x06) => {
            let text = decode_text(p);
            let (prop, label) = if cmd == 0x03 {
                ("name", "Node name")
            } else {
                ("location", "Node location")
            };
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                if cmd == 0x03 {
                    n.cache.name = Some(text.clone());
                } else {
                    n.cache.location = Some(text.clone());
                }
            }
            rx.update(
                ValueId::new(id::NODE_NAMING, 0, prop),
                json!(text),
                Some(Metadata::string().label(label)),
            );
        }
        _ => {}
    }
}

/// Node Naming text: char presentation (0 ASCII, 1 OEM, 2 UTF-16), up to 16 bytes.
fn decode_text(p: &[u8]) -> String {
    let Some((pres, data)) = p.split_first() else {
        return String::new();
    };
    match pres & 0x07 {
        2 => {
            let units: Vec<u16> = data
                .chunks(2)
                .filter(|c| c.len() == 2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
                .trim_end_matches('\0')
                .to_string()
        }
        _ => String::from_utf8_lossy(data).trim_end_matches('\0').to_string(),
    }
}

fn encode_text(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        let mut v = vec![0x00];
        v.extend(s.bytes().take(16));
        v
    } else {
        let mut v = vec![0x02];
        for u in s.encode_utf16().take(8) {
            v.extend_from_slice(&u.to_be_bytes());
        }
        v
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::VERSION => {
            // The Version command class's own version first, then the node's versions.
            let _ = c
                .get_where(vec![0x86, 0x13, 0x86], 0x14, |p| p.first() == Some(&0x86))
                .await;
            if c.ep == 0 {
                c.get(vec![0x86, 0x11], 0x12).await?;
            }
            let ccs: Vec<u16> =
                c.d.with_node(c.node, |n| {
                    let mut v: Vec<u16> = n
                        .cache
                        .endpoints
                        .values()
                        .flat_map(|e| e.ccs.iter().filter(|(_, i)| i.supported).map(|(cc, _)| *cc))
                        .collect();
                    v.sort_unstable();
                    v.dedup();
                    v
                })
                .unwrap_or_default();
            for cc in ccs {
                if cc > 0xFF || cc == id::VERSION {
                    continue;
                }
                let known = c.d.with_node(c.node, |n| n.root().version(cc)).unwrap_or(0);
                if known != 0 {
                    continue;
                }
                let target = cc as u8;
                match c
                    .get_where(vec![0x86, 0x13, target], 0x14, move |p| {
                        p.first() == Some(&target)
                    })
                    .await
                {
                    Ok(_) => {}
                    Err(DriverError::Timeout(_)) => {
                        // Assume version 1 for a class the node does not answer about.
                        if let Some(n) = c.d.lock().nodes.get_mut(&c.node) {
                            n.endpoint_mut(0).ccs.entry(cc).or_default().version = 1;
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            // Endpoints share the root's versions.
            if let Some(n) = c.d.lock().nodes.get_mut(&c.node) {
                let root: Vec<(u16, u8)> = n.root().ccs.iter().map(|(cc, i)| (*cc, i.version)).collect();
                for e in n.cache.endpoints.values_mut().filter(|e| e.index != 0) {
                    for (cc, v) in &root {
                        if let Some(ci) = e.ccs.get_mut(cc)
                            && ci.version == 0
                        {
                            ci.version = *v;
                        }
                    }
                }
            }
            if c.version() >= 3
                && c.ep == 0
                && let Ok(p) = c.get(vec![0x86, 0x15], 0x16).await
                && p.first().is_some_and(|b| b & 0x04 != 0)
            {
                let _ = c.get(vec![0x86, 0x17], 0x18).await;
            }
            Ok(())
        }
        id::MANUFACTURER_SPECIFIC => {
            if c.ep != 0 {
                return Ok(());
            }
            c.get(vec![0x72, 0x04], 0x05).await?;
            if c.version() >= 2 {
                for kind in [0u8, 1] {
                    let _ = c
                        .get_where(vec![0x72, 0x06, kind], 0x07, move |p| {
                            p.first().map(|b| b & 0x07) == Some(kind)
                        })
                        .await;
                }
            }
            Ok(())
        }
        id::ZWAVE_PLUS_INFO => c.get(vec![0x5E, 0x01], 0x02).await.map(|_| ()),
        id::NODE_NAMING => {
            if c.ep != 0 {
                return Ok(());
            }
            c.define(
                ValueId::new(id::NODE_NAMING, 0, "name"),
                Metadata::string().label("Node name"),
            );
            c.define(
                ValueId::new(id::NODE_NAMING, 0, "location"),
                Metadata::string().label("Node location"),
            );
            let _ = c.get(vec![0x77, 0x02], 0x03).await;
            let _ = c.get(vec![0x77, 0x05], 0x06).await;
            Ok(())
        }
        _ => Ok(()),
    }
}

pub async fn set(
    c: &Ctx<'_>,
    vid: &ValueId,
    value: &Value,
    _opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    match (c.cc, vid.property.as_str()) {
        (id::NODE_NAMING, Some(p @ ("name" | "location"))) => {
            let text = value
                .as_str()
                .ok_or_else(|| DriverError::InvalidArgument("a text".into()))?;
            let mut cmd = vec![0x77, if p == "name" { 0x01 } else { 0x04 }];
            cmd.extend(encode_text(text));
            let sent = c.set(cmd).await?;
            c.update(vid.clone(), json!(text), None);
            Ok(SetOutcome::from_sent(&sent))
        }
        _ => Err(DriverError::InvalidArgument(format!(
            "{} cannot be set",
            vid.short()
        ))),
    }
}

impl crate::driver::Driver {
    /// Names a node: kept in its record, and written to the node when it has Node Naming.
    pub async fn set_node_name(&self, node: u16, name: &str) -> Result<(), DriverError> {
        self.set_naming(node, name, true).await
    }

    pub async fn set_node_location(&self, node: u16, location: &str) -> Result<(), DriverError> {
        self.set_naming(node, location, false).await
    }

    async fn set_naming(&self, node: u16, text: &str, name: bool) -> Result<(), DriverError> {
        if text.chars().count() > 64 {
            return Err(DriverError::InvalidArgument("at most 64 characters".into()));
        }
        let supports = {
            let mut s = self.lock();
            let n = s.nodes.get_mut(&node).ok_or(DriverError::UnknownNode(node))?;
            let v = (!text.is_empty()).then(|| text.to_string());
            if name {
                n.cache.name = v;
            } else {
                n.cache.location = v;
            }
            n.supports(0, id::NODE_NAMING)
        };
        self.cache_changed(node);
        if supports {
            let mut cmd = vec![0x77, if name { 0x01 } else { 0x04 }];
            cmd.extend(encode_text(text));
            // The node keeps at most 16 bytes; a failure leaves zwsm's record as it is.
            let _ = self.send(node, 0, cmd, crate::tx::SendOptions::default()).await;
        }
        Ok(())
    }
}
