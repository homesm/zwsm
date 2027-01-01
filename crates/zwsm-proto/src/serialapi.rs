//! Serial API messages: the requests a host sends and the responses, callbacks and unsolicited
//! frames it parses. Layouts follow the Z-Wave Host API Specification; where real modules differ
//! from its text (the Rx Status bits), the module's behaviour wins and the difference is noted.

use crate::frame::DataFrame;
use crate::func;

/// How node IDs are encoded in Serial API frames: 8 bits until the host switches the module to
/// 16 bits (Serial API Setup, Set NodeID Base Type), which Long Range needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeIdType {
    #[default]
    Bit8,
    Bit16,
}

impl NodeIdType {
    pub fn push(self, id: u16, out: &mut Vec<u8>) {
        match self {
            NodeIdType::Bit8 => out.push(id as u8),
            NodeIdType::Bit16 => out.extend_from_slice(&id.to_be_bytes()),
        }
    }

    pub fn read(self, r: &mut Reader<'_>) -> Result<u16, ParseError> {
        match self {
            NodeIdType::Bit8 => r.u8().map(u16::from),
            NodeIdType::Bit16 => r.u16(),
        }
    }
}

/// The first Long Range node ID; classic node IDs are 1 to 232.
pub const FIRST_LR_NODE_ID: u16 = 256;
pub const MAX_CLASSIC_NODE_ID: u16 = 232;
pub const MAX_LR_NODE_ID: u16 = 4000;
pub const BROADCAST_NODE_ID: u16 = 0xFF;
pub const BROADCAST_NODE_ID_LR: u16 = 0xFFF;
/// Bytes in a classic node bitmask (232 nodes).
pub const NODE_MASK_BYTES: usize = 29;

pub fn is_long_range(node_id: u16) -> bool {
    node_id >= FIRST_LR_NODE_ID
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub what: &'static str,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "truncated or invalid {}", self.what)
    }
}

impl std::error::Error for ParseError {}

/// A bounds-checked reader over a payload.
pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    what: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], what: &'static str) -> Self {
        Reader { bytes, pos: 0, what }
    }

    fn err(&self) -> ParseError {
        ParseError { what: self.what }
    }

    pub fn u8(&mut self) -> Result<u8, ParseError> {
        let b = *self.bytes.get(self.pos).ok_or_else(|| self.err())?;
        self.pos += 1;
        Ok(b)
    }

    pub fn u16(&mut self) -> Result<u16, ParseError> {
        let s = self.take(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    pub fn u32(&mut self) -> Result<u32, ParseError> {
        let s = self.take(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], ParseError> {
        let end = self.pos.checked_add(n).ok_or_else(|| self.err())?;
        let s = self.bytes.get(self.pos..end).ok_or_else(|| self.err())?;
        self.pos = end;
        Ok(s)
    }

    /// Up to `n` bytes: what is left when fewer remain.
    pub fn take_up_to(&mut self, n: usize) -> &'a [u8] {
        let end = self.pos.saturating_add(n).min(self.bytes.len());
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        s
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let s = &self.bytes[self.pos..];
        self.pos = self.bytes.len();
        s
    }

    pub fn opt_u8(&mut self) -> Option<u8> {
        self.u8().ok()
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }
}

/// Node IDs from a bitmask whose first bit is `first`.
pub fn parse_node_mask(mask: &[u8], first: u16) -> Vec<u16> {
    let mut out = Vec::new();
    for (i, byte) in mask.iter().enumerate() {
        for bit in 0..8 {
            if byte & (1 << bit) != 0 {
                out.push(first + (i as u16) * 8 + bit);
            }
        }
    }
    out
}

pub fn encode_node_mask(ids: &[u16], first: u16, bytes: usize) -> Vec<u8> {
    let mut mask = vec![0u8; bytes];
    for id in ids {
        if *id < first {
            continue;
        }
        let i = (id - first) as usize;
        if let Some(b) = mask.get_mut(i / 8) {
            *b |= 1 << (i % 8);
        }
    }
    mask
}

/// A command class ID: one byte, or two for the extended range (first byte 0xF1..=0xFF).
pub type CcId = u16;
pub const CC_MARK: u8 = 0xEF;

pub fn is_extended_cc(first: u8) -> bool {
    first >= 0xF1
}

/// Supported and controlled command classes from a NIF's list (support/control mark 0xEF).
pub fn parse_cc_list(bytes: &[u8]) -> (Vec<CcId>, Vec<CcId>) {
    let mut supported = Vec::new();
    let mut controlled = Vec::new();
    let mut after_mark = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let cc = if is_extended_cc(b) {
            match bytes.get(i + 1) {
                Some(b2) => {
                    i += 2;
                    (u16::from(b) << 8) | u16::from(*b2)
                }
                None => break,
            }
        } else {
            i += 1;
            u16::from(b)
        };
        if cc == u16::from(CC_MARK) {
            after_mark = true;
            continue;
        }
        if after_mark {
            controlled.push(cc);
        } else {
            supported.push(cc);
        }
    }
    (supported, controlled)
}

pub fn encode_cc_list(supported: &[CcId], controlled: &[CcId]) -> Vec<u8> {
    let mut out = Vec::new();
    let push = |cc: CcId, out: &mut Vec<u8>| {
        if cc > 0xFF {
            out.extend_from_slice(&cc.to_be_bytes());
        } else {
            out.push(cc as u8);
        }
    };
    for cc in supported {
        push(*cc, &mut out);
    }
    if !controlled.is_empty() {
        out.push(CC_MARK);
        for cc in controlled {
            push(*cc, &mut out);
        }
    }
    out
}

/// A signed RSSI as the Host API encodes it, with its three special values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rssi {
    Dbm(i8),
    BelowSensitivity,
    Saturated,
    NotAvailable,
}

impl Rssi {
    pub fn from_byte(b: u8) -> Rssi {
        match b {
            0x7D => Rssi::BelowSensitivity,
            0x7E => Rssi::Saturated,
            0x7F => Rssi::NotAvailable,
            other => Rssi::Dbm(other as i8),
        }
    }

    pub fn dbm(self) -> Option<i8> {
        match self {
            Rssi::Dbm(v) => Some(v),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Capabilities and identification

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialApiCapabilities {
    pub app_version: u8,
    pub app_revision: u8,
    pub manufacturer_id: u16,
    pub product_type: u16,
    pub product_id: u16,
    /// Bit n-1 set: function n is supported.
    pub functions: Vec<u8>,
}

impl SerialApiCapabilities {
    pub fn parse(p: &[u8]) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "GetSerialApiCapabilities response");
        Ok(SerialApiCapabilities {
            app_version: r.u8()?,
            app_revision: r.u8()?,
            manufacturer_id: r.u16()?,
            product_type: r.u16()?,
            product_id: r.u16()?,
            functions: r.rest().to_vec(),
        })
    }

    pub fn supports(&self, function: u8) -> bool {
        let i = function.wrapping_sub(1) as usize;
        function != 0 && self.functions.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0)
    }

    pub fn supported_functions(&self) -> Vec<u8> {
        (1..=255u8).filter(|f| self.supports(*f)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitData {
    pub api_version: u8,
    pub capabilities: u8,
    pub node_ids: Vec<u16>,
    pub chip_type: Option<u8>,
    pub chip_version: Option<u8>,
}

impl InitData {
    pub fn parse(p: &[u8]) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "GetSerialApiInitData response");
        let api_version = r.u8()?;
        let capabilities = r.u8()?;
        let len = r.u8()? as usize;
        let mask = r.take(len)?;
        Ok(InitData {
            api_version,
            capabilities,
            node_ids: parse_node_mask(mask, 1),
            chip_type: r.opt_u8(),
            chip_version: r.opt_u8(),
        })
    }

    pub fn is_end_node(&self) -> bool {
        self.capabilities & 0x01 != 0
    }
    pub fn supports_timers(&self) -> bool {
        self.capabilities & 0x02 != 0
    }
    pub fn is_secondary(&self) -> bool {
        self.capabilities & 0x04 != 0
    }
    pub fn is_sis(&self) -> bool {
        self.capabilities & 0x08 != 0
    }
}

/// The chip, by the type and version Get Init Data reports.
pub fn chip_name(chip_type: u8, chip_version: u8) -> String {
    match (chip_type, chip_version) {
        (0x01, 0x00) => "ZW0102".into(),
        (0x02, 0x00) => "ZW0201".into(),
        (0x03, 0x00) => "ZW0301".into(),
        (0x04, 0x00) => "ZM0401 / ZM4102 / SD3402".into(),
        (0x05, 0x00) => "ZW050x".into(),
        (0x07, 0x00) => "EFR32ZG14 / ZGM130S".into(),
        (0x08, 0x00) => "EFR32ZG23 / ZGM230S".into(),
        (0x09, 0x00) => "EFR32ZG28".into(),
        (t, v) => format!("unknown chip type 0x{t:02x} version 0x{v:02x}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerVersion {
    pub library_version: String,
    pub library_type: u8,
}

impl ControllerVersion {
    pub fn parse(p: &[u8]) -> Result<Self, ParseError> {
        let nul = p.iter().position(|b| *b == 0).ok_or(ParseError {
            what: "GetControllerVersion",
        })?;
        let library_type = *p.get(nul + 1).ok_or(ParseError {
            what: "GetControllerVersion",
        })?;
        Ok(ControllerVersion {
            library_version: String::from_utf8_lossy(&p[..nul]).into_owned(),
            library_type,
        })
    }
}

pub fn library_type_name(t: u8) -> &'static str {
    match t {
        1 => "Static Controller",
        2 => "Controller",
        3 => "Enhanced End Node",
        4 => "End Node",
        5 => "Installer",
        6 => "Routing End Node",
        7 => "Bridge Controller",
        8 => "Device under Test",
        10 => "AV Remote",
        11 => "AV Device",
        _ => "Unknown",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolVersion {
    pub protocol_type: u8,
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
    pub build: Option<u16>,
    pub git_hash: Option<Vec<u8>>,
}

impl ProtocolVersion {
    pub fn parse(p: &[u8]) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "GetProtocolVersion response");
        let protocol_type = r.u8()?;
        let major = r.u8()?;
        let minor = r.u8()?;
        let patch = r.u8()?;
        let build = r.u16().ok();
        let hash = r.take_up_to(16);
        Ok(ProtocolVersion {
            protocol_type,
            major,
            minor,
            patch,
            build,
            git_hash: (hash.len() == 16 && hash.iter().any(|b| *b != 0)).then(|| hash.to_vec()),
        })
    }

    pub fn version(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Get Controller Capabilities' flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerCapabilities(pub u8);

impl ControllerCapabilities {
    pub fn is_secondary(self) -> bool {
        self.0 & 0x01 != 0
    }
    pub fn is_on_other_network(self) -> bool {
        self.0 & 0x02 != 0
    }
    pub fn sis_present(self) -> bool {
        self.0 & 0x04 != 0
    }
    pub fn was_real_primary(self) -> bool {
        self.0 & 0x08 != 0
    }
    pub fn is_suc(self) -> bool {
        self.0 & 0x10 != 0
    }
    pub fn no_nodes_included(self) -> bool {
        self.0 & 0x20 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerId {
    pub home_id: u32,
    pub node_id: u16,
}

impl ControllerId {
    pub fn parse(p: &[u8], t: NodeIdType) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "GetControllerId response");
        Ok(ControllerId {
            home_id: r.u32()?,
            node_id: t.read(&mut r)?,
        })
    }
}

/// Serial API Started (0x0A), sent by the module after a reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialApiStarted {
    pub wake_up_reason: u8,
    pub watchdog_enabled: bool,
    pub listening: bool,
    pub generic: u8,
    pub specific: u8,
    pub supported: Vec<CcId>,
    pub supports_long_range: bool,
}

impl SerialApiStarted {
    pub fn parse(p: &[u8]) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "SerialApiStarted");
        let wake_up_reason = r.u8()?;
        let watchdog_enabled = r.u8()? == 1;
        let options = r.u8()?;
        let generic = r.u8()?;
        let specific = r.u8()?;
        let n = r.u8()? as usize;
        let (supported, _) = parse_cc_list(r.take_up_to(n));
        let supports_long_range = r.opt_u8().is_some_and(|b| b & 1 != 0);
        Ok(SerialApiStarted {
            wake_up_reason,
            watchdog_enabled,
            listening: options & 1 != 0,
            generic,
            specific,
            supported,
            supports_long_range,
        })
    }

    pub fn reason(&self) -> &'static str {
        match self.wake_up_reason {
            0x00 => "reset",
            0x01 => "wake-up timer",
            0x02 => "wake-up beam",
            0x03 => "watchdog reset",
            0x04 => "external interrupt",
            0x05 => "power-up",
            0x06 => "USB suspend",
            0x07 => "software reset",
            0x08 => "emergency watchdog reset",
            0x09 => "brownout",
            _ => "unknown",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Node information

/// Node Information as Get Node Protocol Info reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct NodeProtocolInfo {
    pub listening: bool,
    pub routing: bool,
    /// 0 = not FLiRS, 250 or 1000 = FLiRS wake-up beam interval in ms.
    pub flirs: u16,
    pub beaming: bool,
    pub supports_security: bool,
    pub optional_functionality: bool,
    pub protocol_version: u8,
    /// Supported data rates in bit/s.
    pub data_rates: Vec<u32>,
    /// True for a controller, false for an end node.
    pub is_controller: bool,
    pub basic: u8,
    pub generic: u8,
    pub specific: u8,
}

impl NodeProtocolInfo {
    pub fn parse(p: &[u8], long_range: bool) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "GetNodeProtocolInfo response");
        let cap = r.u8()?;
        let sec = r.u8()?;
        let reserved = r.u8()?;
        let basic = r.u8()?;
        let generic = r.u8()?;
        // Bit 2 of the second byte says whether a specific device class follows.
        let specific = if sec & 0x04 != 0 { r.u8()? } else { 0 };
        let mut data_rates = Vec::new();
        let speed = cap & 0b0001_1000;
        let speed_ext = reserved & 0b111;
        if long_range {
            if speed_ext & 0b010 != 0 {
                data_rates.push(100_000);
            }
        } else {
            if speed & 0b0001_0000 != 0 {
                data_rates.push(40_000);
            }
            if speed & 0b0000_1000 != 0 {
                data_rates.push(9_600);
            }
            if speed_ext & 0b001 != 0 {
                data_rates.push(100_000);
            }
            if data_rates.is_empty() {
                data_rates.push(9_600);
            }
        }
        let flirs = match sec & 0b0110_0000 {
            0b0100_0000 => 1000,
            0b0010_0000 => 250,
            _ => 0,
        };
        // Node type: bit 1 controller, bit 3 end node.
        let is_controller = sec & 0b1010 != 0b1000;
        Ok(NodeProtocolInfo {
            listening: cap & 0x80 != 0,
            routing: cap & 0x40 != 0,
            flirs,
            beaming: sec & 0x10 != 0,
            supports_security: sec & 0x01 != 0,
            optional_functionality: sec & 0x80 != 0,
            protocol_version: (cap & 0b111) + 1,
            data_rates,
            is_controller,
            basic,
            generic,
            specific,
        })
    }

    pub fn max_data_rate(&self) -> u32 {
        self.data_rates.iter().copied().max().unwrap_or(9_600)
    }
}

/// A Node Information Frame as Application Update and Add Node report it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NodeInfo {
    pub node_id: u16,
    pub basic: u8,
    pub generic: u8,
    pub specific: u8,
    pub supported: Vec<CcId>,
    pub controlled: Vec<CcId>,
}

impl NodeInfo {
    /// `node_id len basic generic specific ccs...`, where `len` counts basic onwards.
    fn parse_after_id(node_id: u16, r: &mut Reader<'_>) -> Result<Self, ParseError> {
        let len = r.u8()? as usize;
        if len == 0 {
            return Ok(NodeInfo {
                node_id,
                ..Default::default()
            });
        }
        let body = r.take_up_to(len);
        let basic = body.first().copied().unwrap_or(0);
        let generic = body.get(1).copied().unwrap_or(0);
        let specific = body.get(2).copied().unwrap_or(0);
        let (supported, controlled) = parse_cc_list(body.get(3..).unwrap_or(&[]));
        Ok(NodeInfo {
            node_id,
            basic,
            generic,
            specific,
            supported,
            controlled,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Unsolicited frames

/// The Rx Status flags as Silicon Labs modules send them (`RECEIVE_STATUS_*` of the SDK). The
/// Host API Specification's table (2021/09/02, Table 4.1) places broadcast, multicast and explore
/// one bit higher; modules use these values.
pub mod rx_status {
    pub const ROUTED_BUSY: u8 = 0x01;
    pub const LOW_POWER: u8 = 0x02;
    pub const TYPE_MASK: u8 = 0x0C;
    pub const TYPE_BROADCAST: u8 = 0x04;
    pub const TYPE_MULTICAST: u8 = 0x08;
    pub const EXPLORE: u8 = 0x10;
    pub const FOREIGN_FRAME: u8 = 0x40;
    pub const FOREIGN_HOME_ID: u8 = 0x80;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameKind {
    Singlecast,
    Broadcast,
    Multicast,
}

/// A command received from a node (Application Command Handler, plain or bridge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationCommand {
    pub rx_status: u8,
    pub source: u16,
    /// The node it was sent to (bridge controllers: may be a virtual node).
    pub destination: Option<u16>,
    pub payload: Vec<u8>,
    pub multicast_targets: Vec<u16>,
    pub rssi: Option<Rssi>,
}

impl ApplicationCommand {
    pub fn parse(p: &[u8], t: NodeIdType) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "ApplicationCommandHandler");
        let rx_status = r.u8()?;
        let source = t.read(&mut r)?;
        let len = r.u8()? as usize;
        let payload = r.take(len)?.to_vec();
        let rssi = r.opt_u8().map(Rssi::from_byte);
        Ok(ApplicationCommand {
            rx_status,
            source,
            destination: None,
            payload,
            multicast_targets: Vec::new(),
            rssi,
        })
    }

    pub fn parse_bridge(p: &[u8], t: NodeIdType) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "BridgeApplicationCommandHandler");
        let rx_status = r.u8()?;
        let destination = t.read(&mut r)?;
        let source = t.read(&mut r)?;
        let len = r.u8()? as usize;
        let payload = r.take(len)?.to_vec();
        let mut multicast_targets = Vec::new();
        let mut rssi = None;
        if let Some(mlen) = r.opt_u8() {
            let mask = r.take_up_to(mlen as usize);
            if rx_status & rx_status::TYPE_MASK == rx_status::TYPE_MULTICAST {
                multicast_targets = parse_node_mask(mask, 1);
            }
            rssi = r.opt_u8().map(Rssi::from_byte);
        }
        Ok(ApplicationCommand {
            rx_status,
            source,
            destination: Some(destination),
            payload,
            multicast_targets,
            rssi,
        })
    }

    pub fn kind(&self) -> FrameKind {
        match self.rx_status & rx_status::TYPE_MASK {
            rx_status::TYPE_BROADCAST => FrameKind::Broadcast,
            rx_status::TYPE_MULTICAST => FrameKind::Multicast,
            _ => FrameKind::Singlecast,
        }
    }
}

pub mod update {
    pub const SUC_ID: u8 = 0x10;
    pub const DELETE_DONE: u8 = 0x20;
    pub const NEW_ID_ASSIGNED: u8 = 0x40;
    pub const ROUTING_PENDING: u8 = 0x80;
    pub const NODE_INFO_REQ_FAILED: u8 = 0x81;
    pub const NODE_INFO_REQ_DONE: u8 = 0x82;
    pub const NOP_POWER_RECEIVED: u8 = 0x83;
    pub const NODE_INFO_RECEIVED: u8 = 0x84;
    pub const SMART_START_HOME_ID_RECEIVED: u8 = 0x85;
    pub const SMART_START_INCLUDED_NODE_INFO: u8 = 0x86;
    pub const SMART_START_HOME_ID_RECEIVED_LR: u8 = 0x87;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplicationUpdate {
    NodeInfoReceived(NodeInfo),
    NodeInfoRequestFailed,
    NodeInfoRequestDone,
    /// A node added by another controller (we are SIS).
    NodeAdded(NodeInfo),
    NodeRemoved(u16),
    SucIdChanged(u16),
    RoutingPending,
    NopPowerReceived,
    /// A SmartStart node asks to be included: its NWI home ID and NIF.
    SmartStartPrime {
        long_range: bool,
        rx_status: u8,
        nwi_home_id: [u8; 4],
        info: NodeInfo,
    },
    /// A node that is already included announced itself with its SmartStart INIF.
    SmartStartIncludedNodeInfo {
        nwi_home_id: [u8; 4],
        node_id: u16,
    },
    Other(u8),
}

impl ApplicationUpdate {
    pub fn parse(p: &[u8], t: NodeIdType) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "ApplicationUpdate");
        let event = r.u8()?;
        Ok(match event {
            update::NODE_INFO_RECEIVED => {
                let id = t.read(&mut r)?;
                ApplicationUpdate::NodeInfoReceived(NodeInfo::parse_after_id(id, &mut r)?)
            }
            update::NEW_ID_ASSIGNED => {
                let id = t.read(&mut r)?;
                ApplicationUpdate::NodeAdded(NodeInfo::parse_after_id(id, &mut r)?)
            }
            update::DELETE_DONE => ApplicationUpdate::NodeRemoved(t.read(&mut r)?),
            update::SUC_ID => ApplicationUpdate::SucIdChanged(t.read(&mut r)?),
            update::NODE_INFO_REQ_FAILED => ApplicationUpdate::NodeInfoRequestFailed,
            update::NODE_INFO_REQ_DONE => ApplicationUpdate::NodeInfoRequestDone,
            update::ROUTING_PENDING => ApplicationUpdate::RoutingPending,
            update::NOP_POWER_RECEIVED => ApplicationUpdate::NopPowerReceived,
            update::SMART_START_HOME_ID_RECEIVED | update::SMART_START_HOME_ID_RECEIVED_LR => {
                let id = t.read(&mut r)?;
                let rx_status = r.u8()?;
                let h = r.take(4)?;
                let nwi_home_id = [h[0], h[1], h[2], h[3]];
                let info = NodeInfo::parse_after_id(id, &mut r)?;
                ApplicationUpdate::SmartStartPrime {
                    long_range: event == update::SMART_START_HOME_ID_RECEIVED_LR,
                    rx_status,
                    nwi_home_id,
                    info,
                }
            }
            update::SMART_START_INCLUDED_NODE_INFO => {
                let id = t.read(&mut r)?;
                let _rx_status = r.u8()?;
                let h = r.take(4)?;
                ApplicationUpdate::SmartStartIncludedNodeInfo {
                    nwi_home_id: [h[0], h[1], h[2], h[3]],
                    node_id: id,
                }
            }
            other => ApplicationUpdate::Other(other),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Transmission

pub mod tx_options {
    pub const ACK: u8 = 0x01;
    pub const LOW_POWER: u8 = 0x02;
    pub const AUTO_ROUTE: u8 = 0x04;
    pub const NO_ROUTE: u8 = 0x10;
    pub const EXPLORE: u8 = 0x20;
    pub const DEFAULT: u8 = ACK | AUTO_ROUTE | EXPLORE;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TxStatus {
    Ok,
    NoAck,
    Fail,
    RoutingNotIdle,
    NoRoute,
    Verified,
    Other(u8),
}

impl TxStatus {
    pub fn from_byte(b: u8) -> TxStatus {
        match b {
            0 => TxStatus::Ok,
            1 => TxStatus::NoAck,
            2 => TxStatus::Fail,
            3 => TxStatus::RoutingNotIdle,
            4 => TxStatus::NoRoute,
            5 => TxStatus::Verified,
            o => TxStatus::Other(o),
        }
    }

    pub fn is_ok(self) -> bool {
        matches!(self, TxStatus::Ok | TxStatus::Verified)
    }
}

/// The Tx Status Report a module appends to a transmission's callback once enabled.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct TxReport {
    /// Transmission time in 10 ms ticks.
    pub ticks: u16,
    pub repeaters: Vec<u16>,
    pub ack_rssi: Option<i8>,
    pub repeater_rssi: Vec<Option<i8>>,
    pub ack_channel: Option<u8>,
    pub tx_channel: u8,
    pub route_scheme: u8,
    pub beam_1000ms: bool,
    pub beam_250ms: bool,
    /// 1 = 9.6 kbit/s, 2 = 40 kbit/s, 3 = 100 kbit/s, 4 = Long Range.
    pub route_speed: u8,
    pub routing_attempts: u8,
    pub failed_route_last_functional: Option<u8>,
    pub failed_route_first_non_functional: Option<u8>,
    pub tx_power: Option<i8>,
    pub noise_floor: Option<i8>,
    pub destination_ack_tx_power: Option<i8>,
    pub destination_ack_rssi: Option<i8>,
    pub destination_noise_floor: Option<i8>,
}

impl TxReport {
    /// The report is variable: older modules send fewer bytes, newer ones more.
    pub fn parse(p: &[u8], with_ack: bool) -> Option<TxReport> {
        if p.len() < 17 {
            return None;
        }
        let n = (p[2] as usize).min(4);
        let rssi = |b: u8| Rssi::from_byte(b).dbm();
        let mut rep = TxReport {
            ticks: u16::from_be_bytes([p[0], p[1]]),
            repeaters: p[11..11 + n].iter().map(|b| u16::from(*b)).collect(),
            ack_rssi: if with_ack { rssi(p[3]) } else { None },
            repeater_rssi: if with_ack {
                p[4..4 + n].iter().map(|b| rssi(*b)).collect()
            } else {
                Vec::new()
            },
            ack_channel: (with_ack && rssi(p[3]).is_some()).then_some(p[8]),
            tx_channel: p[9],
            route_scheme: p[10],
            beam_1000ms: p[15] & 0x40 != 0,
            beam_250ms: p[15] & 0x20 != 0,
            route_speed: p[15] & 0x07,
            routing_attempts: p[16],
            failed_route_last_functional: p.get(17).copied().filter(|b| *b != 0),
            failed_route_first_non_functional: p.get(18).copied().filter(|b| *b != 0),
            ..Default::default()
        };
        if rep.tx_channel >= 3 {
            rep.tx_power = p.get(19).map(|b| *b as i8);
            rep.noise_floor = p.get(20).and_then(|b| rssi(*b));
            if with_ack {
                rep.destination_ack_tx_power = p.get(21).map(|b| *b as i8);
                rep.destination_ack_rssi = p.get(22).and_then(|b| rssi(*b));
                rep.destination_noise_floor = p.get(23).and_then(|b| rssi(*b));
            }
        }
        Some(rep)
    }
}

/// A transmission's callback: Send Data, Send Data Bridge, multicast, Send NIF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxCallback {
    pub callback_id: u8,
    pub status: TxStatus,
    pub report: Option<TxReport>,
}

impl TxCallback {
    pub fn parse(p: &[u8]) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "transmit callback");
        let callback_id = r.u8()?;
        let status = TxStatus::from_byte(r.u8()?);
        let report = TxReport::parse(r.rest(), status.is_ok());
        Ok(TxCallback {
            callback_id,
            status,
            report,
        })
    }
}

pub fn send_data(t: NodeIdType, node: u16, data: &[u8], options: u8) -> DataFrame {
    let mut p = Vec::with_capacity(data.len() + 6);
    t.push(node, &mut p);
    p.push(data.len() as u8);
    p.extend_from_slice(data);
    p.push(options);
    DataFrame::request(func::SEND_DATA, p)
}

/// Send Data Bridge: from `source` (the controller or one of its virtual nodes) to `node`.
pub fn send_data_bridge(t: NodeIdType, source: u16, node: u16, data: &[u8], options: u8) -> DataFrame {
    let mut p = Vec::with_capacity(data.len() + 12);
    t.push(source, &mut p);
    t.push(node, &mut p);
    p.push(data.len() as u8);
    p.extend_from_slice(data);
    p.push(options);
    // Route: four repeaters, all zero (the module chooses).
    p.extend_from_slice(&[0, 0, 0, 0]);
    DataFrame::request(func::SEND_DATA_BRIDGE, p)
}

pub fn send_data_multicast(t: NodeIdType, nodes: &[u16], data: &[u8], options: u8) -> DataFrame {
    let mut p = Vec::with_capacity(data.len() + nodes.len() * 2 + 4);
    p.push(nodes.len() as u8);
    for n in nodes {
        t.push(*n, &mut p);
    }
    p.push(data.len() as u8);
    p.extend_from_slice(data);
    p.push(options);
    DataFrame::request(func::SEND_DATA_MULTICAST, p)
}

pub fn send_data_multicast_bridge(
    t: NodeIdType,
    source: u16,
    nodes: &[u16],
    data: &[u8],
    options: u8,
) -> DataFrame {
    let mut p = Vec::with_capacity(data.len() + nodes.len() * 2 + 6);
    t.push(source, &mut p);
    p.push(nodes.len() as u8);
    for n in nodes {
        t.push(*n, &mut p);
    }
    p.push(data.len() as u8);
    p.extend_from_slice(data);
    p.push(options);
    DataFrame::request(func::SEND_DATA_MULTICAST_BRIDGE, p)
}

pub fn send_data_abort() -> DataFrame {
    DataFrame::request(func::SEND_DATA_ABORT, Vec::new())
}

pub fn send_test_frame(t: NodeIdType, node: u16, powerlevel: u8) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    p.push(powerlevel);
    DataFrame::request(func::SEND_TEST_FRAME, p)
}

// ---------------------------------------------------------------------------------------------
// Simple requests

pub fn empty(function: u8) -> DataFrame {
    DataFrame::request(function, Vec::new())
}

pub fn node_request(function: u8, t: NodeIdType, node: u16) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    DataFrame::request(function, p)
}

pub fn set_application_node_information(
    listening: bool,
    generic: u8,
    specific: u8,
    ccs: &[CcId],
) -> DataFrame {
    let list = encode_cc_list(ccs, &[]);
    let mut p = vec![u8::from(listening), generic, specific, list.len() as u8];
    p.extend_from_slice(&list);
    DataFrame::request(func::SET_APPLICATION_NODE_INFORMATION, p)
}

pub fn serial_api_setup(sub: u8, payload: &[u8]) -> DataFrame {
    let mut p = Vec::with_capacity(payload.len() + 1);
    p.push(sub);
    p.extend_from_slice(payload);
    DataFrame::request(func::SERIAL_API_SETUP, p)
}

pub fn get_lr_nodes(segment: u8) -> DataFrame {
    DataFrame::request(func::GET_LR_NODES, vec![segment])
}

/// Get Long Range Nodes response: (more segments follow, the node IDs of this segment).
pub fn parse_lr_nodes(p: &[u8]) -> Result<(bool, Vec<u16>), ParseError> {
    let mut r = Reader::new(p, "GetLongRangeNodes response");
    let more = r.u8()? != 0;
    let segment = r.u8()?;
    let len = r.u8()? as usize;
    let mask = r.take_up_to(len);
    let first = FIRST_LR_NODE_ID + u16::from(segment) * 128 * 8;
    let ids = parse_node_mask(mask, first)
        .into_iter()
        .filter(|id| *id <= MAX_LR_NODE_ID)
        .collect();
    Ok((more, ids))
}

pub fn get_routing_info(t: NodeIdType, node: u16, remove_bad: bool, remove_non_repeaters: bool) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    p.push(u8::from(remove_bad));
    p.push(u8::from(remove_non_repeaters));
    p.push(0);
    DataFrame::request(func::GET_ROUTING_INFO, p)
}

pub fn assign_return_route(t: NodeIdType, node: u16, destination: u16) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    t.push(destination, &mut p);
    DataFrame::request(func::ASSIGN_RETURN_ROUTE, p)
}

pub fn assign_priority_return_route(
    t: NodeIdType,
    node: u16,
    destination: u16,
    repeaters: [u8; 4],
    speed: u8,
) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    t.push(destination, &mut p);
    p.extend_from_slice(&repeaters);
    p.push(speed);
    DataFrame::request(func::ASSIGN_PRIORITY_RETURN_ROUTE, p)
}

pub fn assign_priority_suc_return_route(
    t: NodeIdType,
    node: u16,
    repeaters: [u8; 4],
    speed: u8,
) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    p.extend_from_slice(&repeaters);
    p.push(speed);
    DataFrame::request(func::ASSIGN_PRIORITY_SUC_RETURN_ROUTE, p)
}

pub fn set_priority_route(t: NodeIdType, node: u16, route: Option<([u8; 4], u8)>) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    if let Some((repeaters, speed)) = route {
        p.extend_from_slice(&repeaters);
        p.push(speed);
    }
    DataFrame::request(func::SET_PRIORITY_ROUTE, p)
}

/// Get Priority Route response: (node, route type, repeaters, speed).
pub fn parse_priority_route(p: &[u8], t: NodeIdType) -> Result<(u16, u8, [u8; 4], u8), ParseError> {
    let mut r = Reader::new(p, "GetPriorityRoute response");
    let node = t.read(&mut r)?;
    let kind = r.u8()?;
    let rep = r.take(4)?;
    let speed = r.u8()?;
    Ok((node, kind, [rep[0], rep[1], rep[2], rep[3]], speed))
}

pub fn request_node_neighbor_update(t: NodeIdType, node: u16) -> DataFrame {
    node_request(func::REQUEST_NODE_NEIGHBOR_UPDATE, t, node)
}

pub mod neighbor_update {
    pub const STARTED: u8 = 0x21;
    pub const DONE: u8 = 0x22;
    pub const FAILED: u8 = 0x23;
}

pub fn set_suc_node_id(t: NodeIdType, node: u16, enable: bool, sis: bool) -> DataFrame {
    let mut p = Vec::new();
    t.push(node, &mut p);
    p.push(u8::from(enable));
    // Transmit options: 0 (no low power); capabilities: SIS bit.
    p.push(0);
    p.push(if sis { 0x01 } else { 0x00 });
    DataFrame::request(func::SET_SUC_NODE_ID, p)
}

// ---------------------------------------------------------------------------------------------
// Inclusion and exclusion

pub mod add_node {
    pub const ANY: u8 = 0x01;
    pub const CONTROLLER: u8 = 0x02;
    pub const END_NODE: u8 = 0x03;
    pub const EXISTING: u8 = 0x04;
    pub const STOP: u8 = 0x05;
    pub const STOP_FAILED: u8 = 0x06;
    pub const SMART_START_DSK: u8 = 0x08;
    pub const SMART_START_LISTEN: u8 = 0x09;
    pub const FLAG_HIGH_POWER: u8 = 0x80;
    pub const FLAG_NETWORK_WIDE: u8 = 0x40;
    pub const FLAG_LONG_RANGE: u8 = 0x20;

    pub const STATUS_READY: u8 = 1;
    pub const STATUS_NODE_FOUND: u8 = 2;
    pub const STATUS_ADDING_END_NODE: u8 = 3;
    pub const STATUS_ADDING_CONTROLLER: u8 = 4;
    pub const STATUS_PROTOCOL_DONE: u8 = 5;
    pub const STATUS_DONE: u8 = 6;
    pub const STATUS_FAILED: u8 = 7;
    pub const STATUS_NOT_PRIMARY: u8 = 0x23;
}

pub fn add_node_to_network(mode: u8) -> DataFrame {
    DataFrame::request(func::ADD_NODE_TO_NETWORK, vec![mode])
}

/// Add Node with a SmartStart DSK: include the node whose NWI home ID and auth home ID match.
/// The session ID goes at index 1 (`Session::At(1)`), not last.
pub fn add_node_dsk(mode: u8, nwi_home_id: [u8; 4], auth_home_id: [u8; 4]) -> DataFrame {
    let mut p = vec![mode];
    p.extend_from_slice(&nwi_home_id);
    p.extend_from_slice(&auth_home_id);
    DataFrame::request(func::ADD_NODE_TO_NETWORK, p)
}

/// The progress callback of Add Node or Remove Node: status, node, and the node's information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeProgress {
    pub callback_id: u8,
    pub status: u8,
    pub info: NodeInfo,
}

impl NodeProgress {
    pub fn parse(p: &[u8], t: NodeIdType) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "add/remove node callback");
        let callback_id = r.u8()?;
        let status = r.u8()?;
        let node_id = t.read(&mut r).unwrap_or(0);
        let info = if r.remaining() > 0 {
            NodeInfo::parse_after_id(node_id, &mut r)?
        } else {
            NodeInfo {
                node_id,
                ..Default::default()
            }
        };
        Ok(NodeProgress {
            callback_id,
            status,
            info,
        })
    }
}

pub mod remove_node {
    pub const ANY: u8 = 0x01;
    pub const CONTROLLER: u8 = 0x02;
    pub const END_NODE: u8 = 0x03;
    pub const STOP: u8 = 0x05;
    pub const FLAG_HIGH_POWER: u8 = 0x80;
    pub const FLAG_NETWORK_WIDE: u8 = 0x40;

    pub const STATUS_READY: u8 = 1;
    pub const STATUS_NODE_FOUND: u8 = 2;
    pub const STATUS_REMOVING_END_NODE: u8 = 3;
    pub const STATUS_REMOVING_CONTROLLER: u8 = 4;
    /// Some modules report 5 when a failed exclusion is stopped.
    pub const STATUS_RESERVED_5: u8 = 5;
    pub const STATUS_DONE: u8 = 6;
    pub const STATUS_FAILED: u8 = 7;
    pub const STATUS_NOT_PRIMARY: u8 = 0x23;
}

pub fn remove_node_from_network(mode: u8) -> DataFrame {
    DataFrame::request(func::REMOVE_NODE_FROM_NETWORK, vec![mode])
}

pub fn remove_specific_node(mode: u8, t: NodeIdType, node: u16) -> DataFrame {
    let mut p = vec![mode];
    t.push(node, &mut p);
    DataFrame::request(func::REMOVE_NODE_ID_FROM_NETWORK, p)
}

pub mod failed_node {
    /// Remove/Replace Failed Node response: bit flags as modules send them (the Host API's text
    /// lists an enumeration); any of them means the request was not started.
    pub const NOT_PRIMARY: u8 = 0x02;
    pub const NO_CALLBACK: u8 = 0x04;
    pub const NOT_FOUND: u8 = 0x08;
    pub const REMOVE_PROCESS_BUSY: u8 = 0x10;
    pub const REMOVE_FAIL: u8 = 0x20;
    /// Callback statuses.
    pub const NODE_OK: u8 = 0x00;
    pub const NODE_REMOVED: u8 = 0x01;
    pub const NODE_NOT_REMOVED: u8 = 0x02;
    pub const REPLACE_WAITING: u8 = 0x03;
    pub const REPLACE_DONE: u8 = 0x04;
    pub const REPLACE_FAILED: u8 = 0x05;
}

pub mod learn_mode {
    pub const DISABLE: u8 = 0x00;
    pub const DIRECT: u8 = 0x01;
    pub const NETWORK_WIDE_INCLUSION: u8 = 0x02;
    pub const NETWORK_WIDE_EXCLUSION: u8 = 0x03;

    pub const STATUS_STARTED: u8 = 0x01;
    pub const STATUS_DONE: u8 = 0x06;
    pub const STATUS_FAILED: u8 = 0x07;
}

// ---------------------------------------------------------------------------------------------
// NVM backup and restore

pub mod nvm {
    pub const OPEN: u8 = 0x00;
    pub const READ: u8 = 0x01;
    pub const WRITE: u8 = 0x02;
    pub const CLOSE: u8 = 0x03;
    pub const STATUS_OK: u8 = 0x00;
    pub const STATUS_ERROR: u8 = 0x01;
    pub const STATUS_MISMATCH: u8 = 0x02;
    pub const STATUS_INTERFERENCE: u8 = 0x03;
    pub const STATUS_EOF: u8 = 0xFF;
}

/// NVM Operations (0x2E, 16-bit offsets) or the extended form (0x3D, 32-bit offsets).
pub fn nvm_operation(extended: bool, op: u8, offset: u32, length: u8, data: &[u8]) -> DataFrame {
    let mut p = vec![op];
    if op == nvm::READ || op == nvm::WRITE {
        p.push(length);
        if extended {
            p.extend_from_slice(&offset.to_be_bytes());
        } else {
            p.extend_from_slice(&(offset as u16).to_be_bytes());
        }
        p.extend_from_slice(data);
    }
    DataFrame::request(
        if extended {
            func::NVM_BACKUP_RESTORE_EXT
        } else {
            func::NVM_BACKUP_RESTORE
        },
        p,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvmResponse {
    pub status: u8,
    /// The NVM size after Open, else the offset read.
    pub offset_or_size: u32,
    pub data: Vec<u8>,
    /// Extended form only: the operations it supports after Open.
    pub supported_operations: Option<u8>,
}

impl NvmResponse {
    pub fn parse(p: &[u8], extended: bool) -> Result<Self, ParseError> {
        let mut r = Reader::new(p, "NVM operation response");
        let status = r.u8()?;
        let len = r.u8()? as usize;
        let offset_or_size = if extended { r.u32()? } else { u32::from(r.u16()?) };
        let data = r.take_up_to(len).to_vec();
        let supported_operations = if extended { r.opt_u8() } else { None };
        Ok(NvmResponse {
            status,
            offset_or_size,
            data,
            supported_operations,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// RF regions

pub fn rf_region_name(r: u8) -> &'static str {
    match r {
        0x00 => "Europe",
        0x01 => "USA",
        0x02 => "Australia/New Zealand",
        0x03 => "Hong Kong",
        0x05 => "India",
        0x06 => "Israel",
        0x07 => "Russia",
        0x08 => "China",
        0x09 => "USA (Long Range)",
        0x0B => "Europe (Long Range)",
        0x20 => "Japan",
        0x21 => "Korea",
        0xFE => "Unknown",
        0xFF => "Default (Europe)",
        _ => "Reserved",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_of_the_zwa2() {
        // Captured from the ZWA-2 (GetSerialApiCapabilities response payload).
        let hex = "0100046600010001f6873e88cf2bc05fe3d7fde0970f008000808680ba0d00700000ee7fc0800000a";
        let p: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let c = SerialApiCapabilities::parse(&p).unwrap();
        assert_eq!((c.app_version, c.app_revision), (1, 0));
        assert_eq!(c.manufacturer_id, 0x0466);
        assert_eq!((c.product_type, c.product_id), (1, 1));
        assert!(c.supports(func::SEND_DATA));
        assert!(c.supports(func::SEND_DATA_BRIDGE));
        assert!(c.supports(func::GET_LR_NODES));
        assert!(c.supports(func::SERIAL_API_SETUP));
        assert!(!c.supports(0x11));
    }

    #[test]
    fn init_data_of_the_zwa2_lists_nodes_1_and_2() {
        // 0a 08 1d 03 00.. 08 00 (api version 10, SIS, 29-byte mask with nodes 1 and 2, ZG23).
        let mut p = vec![0x0a, 0x08, 0x1d, 0x03];
        p.extend_from_slice(&[0; 28]);
        p.extend_from_slice(&[0x08, 0x00]);
        let d = InitData::parse(&p).unwrap();
        assert_eq!(d.node_ids, vec![1, 2]);
        assert!(d.is_sis());
        assert!(!d.is_secondary());
        assert_eq!(
            chip_name(d.chip_type.unwrap(), d.chip_version.unwrap()),
            "EFR32ZG23 / ZGM230S"
        );
    }

    #[test]
    fn controller_version_reads_the_library_type() {
        let mut p = b"Z-Wave 7.23\0".to_vec();
        p.push(0x07);
        let v = ControllerVersion::parse(&p).unwrap();
        assert_eq!(v.library_version, "Z-Wave 7.23");
        assert_eq!(library_type_name(v.library_type), "Bridge Controller");
    }

    #[test]
    fn cc_lists_split_at_the_mark_and_read_extended_ids() {
        let (s, c) = parse_cc_list(&[0x5e, 0x25, 0xf1, 0x00, 0xef, 0x20, 0x26]);
        assert_eq!(s, vec![0x5e, 0x25, 0xf100]);
        assert_eq!(c, vec![0x20, 0x26]);
        assert_eq!(
            encode_cc_list(&s, &c),
            vec![0x5e, 0x25, 0xf1, 0x00, 0xef, 0x20, 0x26]
        );
    }

    #[test]
    fn bridge_command_with_rssi() {
        // status 0, dst 1, src 2, len 3, 25 03 ff, mask len 0, rssi -60 (0xc4).
        let p = [0x00, 0x01, 0x02, 0x03, 0x25, 0x03, 0xff, 0x00, 0xc4];
        let c = ApplicationCommand::parse_bridge(&p, NodeIdType::Bit8).unwrap();
        assert_eq!(c.source, 2);
        assert_eq!(c.destination, Some(1));
        assert_eq!(c.payload, vec![0x25, 0x03, 0xff]);
        assert_eq!(c.rssi, Some(Rssi::Dbm(-60)));
        assert_eq!(c.kind(), FrameKind::Singlecast);
    }

    #[test]
    fn bridge_command_16_bit_multicast() {
        let p = [
            0x08,
            0x00,
            0x01,
            0x01,
            0x05,
            0x02,
            0x20,
            0x01,
            0x01,
            0b0000_0110,
            0x7f,
        ];
        let c = ApplicationCommand::parse_bridge(&p, NodeIdType::Bit16).unwrap();
        assert_eq!(c.source, 0x0105);
        assert_eq!(c.kind(), FrameKind::Multicast);
        assert_eq!(c.multicast_targets, vec![2, 3]);
        assert_eq!(c.rssi, Some(Rssi::NotAvailable));
    }

    #[test]
    fn node_info_received_update() {
        // 84, node 2, len 6: basic 04, generic 07, specific 01, CCs 5e 71.
        let p = [0x84, 0x02, 0x05, 0x04, 0x07, 0x01, 0x5e, 0x71];
        match ApplicationUpdate::parse(&p, NodeIdType::Bit8).unwrap() {
            ApplicationUpdate::NodeInfoReceived(n) => {
                assert_eq!(n.node_id, 2);
                assert_eq!((n.basic, n.generic, n.specific), (4, 7, 1));
                assert_eq!(n.supported, vec![0x5e, 0x71]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn send_data_frame_layout() {
        let f = send_data(NodeIdType::Bit16, 0x0102, &[0x25, 0x02], tx_options::DEFAULT);
        assert_eq!(f.payload, vec![0x01, 0x02, 0x02, 0x25, 0x02, 0x25]);
    }

    #[test]
    fn tx_report_with_ack() {
        let mut p = vec![
            0x00, 0x05, 0x01, 0xc4, 0xd0, 0x7f, 0x7f, 0x7f, 0x00, 0x00, 0x01, 0x05, 0, 0, 0, 0x03, 0x01,
        ];
        p.extend_from_slice(&[0, 0]);
        let r = TxReport::parse(&p, true).unwrap();
        assert_eq!(r.ticks, 5);
        assert_eq!(r.repeaters, vec![5]);
        assert_eq!(r.ack_rssi, Some(-60));
        assert_eq!(r.repeater_rssi, vec![Some(-48)]);
        assert_eq!(r.route_speed, 3);
    }

    #[test]
    fn protocol_info_of_a_battery_sensor() {
        // Node 2 of the test network: routing end node, not listening, beaming, 100 kbit/s.
        let p = [0x53, 0x1c, 0x01, 0x04, 0x07, 0x01];
        let i = NodeProtocolInfo::parse(&p, false).unwrap();
        assert!(!i.listening);
        assert!(i.routing);
        assert!(i.beaming);
        assert_eq!(i.flirs, 0);
        assert_eq!(i.max_data_rate(), 100_000);
        assert_eq!((i.basic, i.generic, i.specific), (4, 7, 1));
    }

    #[test]
    fn lr_node_segments_start_at_256() {
        let p = [0x00, 0x00, 0x02, 0b0000_0011, 0b1000_0000];
        let (more, ids) = parse_lr_nodes(&p).unwrap();
        assert!(!more);
        assert_eq!(ids, vec![256, 257, 271]);
    }
}
