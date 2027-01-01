//! A Z-Wave controller emulator: the Serial API over TCP, as a bridge controller (like the
//! ZWA-2 behind an SLZB adapter), with virtual nodes that answer the commands of their command
//! classes. Tests drive it through `Emulator`'s methods; the `zwsm-emulator` program also takes
//! text commands on a control port.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tracing::{debug, info, warn};
use zwsm_proto::frame::{self, DataFrame, Decoder, FrameType, Received};
use zwsm_proto::func;
use zwsm_proto::serialapi::{self, NodeIdType, encode_node_mask};
use zwsm_proto::value::Scaled;

/// A virtual endpoint.
#[derive(Debug, Clone)]
pub struct VEndpoint {
    pub generic: u8,
    pub specific: u8,
    pub ccs: Vec<u8>,
    pub switch: bool,
    pub level: u8,
    pub meter_w: f64,
    pub meter_kwh: f64,
}

/// A configuration parameter of a virtual node.
#[derive(Debug, Clone)]
pub struct VParam {
    pub number: u16,
    pub size: u8,
    pub value: i64,
    pub min: i64,
    pub max: i64,
    pub default: i64,
    pub name: &'static str,
    pub info: &'static str,
}

/// A command (class, command) and what a node sends for it in place of its own answer.
pub type ScriptedAnswer = ((u8, u8), Vec<Vec<u8>>);

/// A virtual node and its state.
#[derive(Debug, Clone)]
pub struct VNode {
    pub id: u16,
    pub listening: bool,
    pub basic: u8,
    pub generic: u8,
    pub specific: u8,
    pub ccs: Vec<u8>,
    pub versions: Vec<(u8, u8)>,
    pub manufacturer: (u16, u16, u16),
    pub endpoints: Vec<VEndpoint>,
    pub switch: bool,
    pub level: u8,
    pub temperature: f64,
    pub humidity: f64,
    pub battery: u8,
    pub wake_up_interval: u32,
    pub wake_up_target: u8,
    pub motion: bool,
    pub params: Vec<VParam>,
    pub lifeline: Vec<u8>,
    pub mode: u8,
    pub setpoint_heat: f64,
    pub meter_kwh: f64,
    pub meter_w: f64,
    /// Answers transmissions (false: no acknowledgement, a dead node).
    pub alive: bool,
    /// A sleeping node acknowledges only while awake.
    pub awake: bool,
    pub central_scene_seq: u8,
    /// How a test plays a faulty or hostile device, or a step the emulator does not know.
    pub answers: Vec<ScriptedAnswer>,
}

impl VNode {
    pub fn new(id: u16, listening: bool, generic: u8, specific: u8, ccs: &[u8]) -> VNode {
        VNode {
            id,
            listening,
            basic: 0x04,
            generic,
            specific,
            ccs: ccs.to_vec(),
            versions: Vec::new(),
            manufacturer: (0x0199, 0x0001, 0x0001),
            endpoints: Vec::new(),
            switch: false,
            level: 0,
            temperature: 21.5,
            humidity: 45.0,
            battery: 90,
            wake_up_interval: 3600,
            wake_up_target: 0,
            motion: false,
            params: Vec::new(),
            lifeline: Vec::new(),
            mode: 1,
            setpoint_heat: 21.0,
            meter_kwh: 12.345,
            meter_w: 0.0,
            alive: true,
            awake: listening,
            central_scene_seq: 0,
            answers: Vec::new(),
        }
    }

    fn version(&self, cc: u8) -> u8 {
        self.versions
            .iter()
            .find(|(c, _)| *c == cc)
            .map(|(_, v)| *v)
            .unwrap_or(if self.ccs.contains(&cc) { 1 } else { 0 })
    }

    fn protocol_info(&self) -> Vec<u8> {
        // listening, routing, 40k+9.6k, protocol version 3; beaming, specific present; 100k.
        let cap = if self.listening { 0xD3 } else { 0x53 };
        vec![cap, 0x1C, 0x01, self.basic, self.generic, self.specific]
    }

    /// The node's answers to a command for endpoint `ep` (0: the node itself).
    fn handle(&mut self, ep: u8, p: &[u8]) -> Vec<Vec<u8>> {
        if p.is_empty() {
            return Vec::new();
        }
        if p == [0x00] {
            return Vec::new();
        }
        let (cc, cmd) = (p[0], *p.get(1).unwrap_or(&0));
        if let Some((_, answer)) = self.answers.iter().find(|(c, _)| *c == (cc, cmd)) {
            return answer.clone();
        }
        let args = p.get(2..).unwrap_or(&[]);
        let pss = |v: f64, scale: u8| Scaled::encode(v, scale, 1);
        match (cc, cmd) {
            // Basic
            (0x20, 0x01) => {
                let v = *args.first().unwrap_or(&0);
                self.set_level(ep, v);
                Vec::new()
            }
            (0x20, 0x02) => vec![vec![0x20, 0x03, self.level_of(ep)]],
            // Binary Switch
            (0x25, 0x01) => {
                let on = args.first().is_some_and(|v| *v != 0);
                if ep == 0 {
                    self.switch = on;
                } else if let Some(e) = self.endpoints.get_mut(ep as usize - 1) {
                    e.switch = on;
                    e.meter_w = if on { 60.0 } else { 0.0 };
                }
                Vec::new()
            }
            (0x25, 0x02) => {
                let on = if ep == 0 {
                    self.switch
                } else {
                    self.endpoints.get(ep as usize - 1).is_some_and(|e| e.switch)
                };
                vec![vec![
                    0x25,
                    0x03,
                    if on { 0xFF } else { 0x00 },
                    if on { 0xFF } else { 0x00 },
                    0x00,
                ]]
            }
            // Multilevel Switch
            (0x26, 0x01) => {
                let v = *args.first().unwrap_or(&0);
                self.set_level(ep, v);
                Vec::new()
            }
            (0x26, 0x02) => {
                let l = self.level_of(ep);
                vec![vec![0x26, 0x03, l, l, 0x00]]
            }
            (0x26, 0x04) => Vec::new(),
            (0x26, 0x05) => Vec::new(),
            (0x26, 0x06) => vec![vec![0x26, 0x07, 0x02, 0x00]],
            // Version
            (0x86, 0x11) => vec![vec![0x86, 0x12, 0x03, 7, 18, 1, 2, 0x01, 0x00]],
            (0x86, 0x13) => {
                let target = *args.first().unwrap_or(&0);
                vec![vec![0x86, 0x14, target, self.version(target)]]
            }
            (0x86, 0x15) => vec![vec![0x86, 0x16, 0x07]],
            (0x86, 0x17) => vec![vec![
                0x86, 0x18, 7, 18, 1, 10, 18, 0, 0x01, 0x23, 7, 18, 1, 0, 0x45, 7, 18, 1, 0, 0x67, 1, 2, 0,
                0, 0x89,
            ]],
            // Manufacturer Specific
            (0x72, 0x04) => {
                let (m, t, i) = self.manufacturer;
                let mut r = vec![0x72, 0x05];
                r.extend(m.to_be_bytes());
                r.extend(t.to_be_bytes());
                r.extend(i.to_be_bytes());
                vec![r]
            }
            (0x72, 0x06) => {
                let kind = args.first().copied().unwrap_or(0) & 0x07;
                let serial = format!("EMU{:05}", self.id);
                let mut r = vec![0x72, 0x07, kind, serial.len() as u8];
                r.extend(serial.bytes());
                vec![r]
            }
            // Z-Wave Plus Info
            (0x5E, 0x01) => {
                let role = if self.listening { 0x05 } else { 0x06 };
                vec![vec![0x5E, 0x02, 0x02, role, 0x00, 0x07, 0x00, 0x07, 0x00]]
            }
            // Battery
            (0x80, 0x02) => vec![vec![0x80, 0x03, self.battery]],
            (0x80, 0x04) => vec![vec![0x80, 0x05, 0xFF, 0x00]],
            // Wake Up
            (0x84, 0x04) => {
                if args.len() >= 4 {
                    self.wake_up_interval =
                        (u32::from(args[0]) << 16) | (u32::from(args[1]) << 8) | u32::from(args[2]);
                    self.wake_up_target = args[3];
                }
                Vec::new()
            }
            (0x84, 0x05) => {
                let i = self.wake_up_interval;
                vec![vec![
                    0x84,
                    0x06,
                    (i >> 16) as u8,
                    (i >> 8) as u8,
                    i as u8,
                    self.wake_up_target,
                ]]
            }
            (0x84, 0x09) => vec![vec![0x84, 0x0A, 0, 0, 60, 0, 0x0E, 0x10, 0, 0x0E, 0x10, 0, 0, 60]],
            (0x84, 0x08) => {
                self.awake = false;
                Vec::new()
            }
            // Multilevel Sensor (v11): air temperature and humidity.
            (0x31, 0x01) => vec![vec![0x31, 0x02, 0b0010_0001]],
            (0x31, 0x03) => vec![vec![0x31, 0x06, *args.first().unwrap_or(&1), 0x01]],
            (0x31, 0x04) => {
                let t = args.first().copied().unwrap_or(1);
                let (v, s) = if t == 0x05 {
                    (self.humidity, 0)
                } else {
                    (self.temperature, 0)
                };
                let mut r = vec![0x31, 0x05, if t == 0x05 { 0x05 } else { 0x01 }];
                r.extend(pss(v, s));
                vec![r]
            }
            // Notification (v8): Home Security, motion.
            (0x71, 0x07) => vec![vec![0x71, 0x08, 0x01, 0b1000_0000]],
            (0x71, 0x01) => {
                let t = args.first().copied().unwrap_or(0);
                if t == 0x07 {
                    vec![vec![0x71, 0x02, 0x07, 0x02, 0x00, 0x01]]
                } else {
                    vec![vec![0x71, 0x02, t, 0x00]]
                }
            }
            (0x71, 0x04) => {
                let ev = if self.motion { 0x08 } else { 0x00 };
                vec![vec![0x71, 0x05, 0x00, 0x00, 0x00, 0xFF, 0x07, ev, 0x00]]
            }
            (0x71, 0x06) => Vec::new(),
            // Meter (v4): electric kWh and W.
            (0x32, 0x03) => vec![vec![0x32, 0x04, 0x80 | 0x20 | 0x01, 0b0000_0101]],
            (0x32, 0x01) => {
                let scale = (args.first().copied().unwrap_or(0) >> 3) & 0x07;
                let (kwh, w) = if ep == 0 {
                    (self.meter_kwh, self.meter_w)
                } else {
                    self.endpoints
                        .get(ep as usize - 1)
                        .map(|e| (e.meter_kwh, e.meter_w))
                        .unwrap_or((0.0, 0.0))
                };
                let (v, s) = if scale == 2 { (w, 2u8) } else { (kwh, 0u8) };
                let enc = Scaled::encode(v, s & 0x03, 3);
                let mut r = vec![0x32, 0x02, 0x20 | 0x01 | if s & 0x04 != 0 { 0x80 } else { 0 }];
                r.extend(enc);
                vec![r]
            }
            (0x32, 0x05) => {
                self.meter_kwh = 0.0;
                Vec::new()
            }
            // Multi Channel
            (0x60, 0x07) => vec![vec![0x60, 0x08, 0x40, self.endpoints.len() as u8, 0x00]],
            (0x60, 0x09) => {
                let e = args.first().copied().unwrap_or(0) & 0x7F;
                match self.endpoints.get(e as usize - 1) {
                    Some(ep) if e > 0 => {
                        let mut r = vec![0x60, 0x0A, e, ep.generic, ep.specific];
                        r.extend(&ep.ccs);
                        vec![r]
                    }
                    _ => Vec::new(),
                }
            }
            // Association and Multi Channel Association: one Lifeline group.
            (0x85, 0x05) | (0x8E, 0x05) => vec![vec![cc, 0x06, 1]],
            (0x85, 0x02) | (0x8E, 0x02) => {
                let mut r = vec![cc, 0x03, 1, 5, 0];
                r.extend(&self.lifeline);
                vec![r]
            }
            (0x85, 0x01) | (0x8E, 0x01) => {
                if args.first() == Some(&1) {
                    for n in &args[1..] {
                        if *n == 0 {
                            break;
                        }
                        if !self.lifeline.contains(n) {
                            self.lifeline.push(*n);
                        }
                    }
                }
                Vec::new()
            }
            // Association Group Information.
            (0x59, 0x01) => vec![{
                let mut r = vec![0x59, 0x02, 1, 8];
                r.extend(b"Lifeline");
                r
            }],
            (0x59, 0x03) => vec![vec![0x59, 0x04, 0x01, 1, 0, 0x00, 0x01, 0, 0, 0]],
            (0x59, 0x05) => vec![vec![0x59, 0x06, 1, 4, 0x5A, 0x01, 0x80, 0x03]],
            // Configuration v4.
            (0x70, 0x0E) => {
                let want = u16::from_be_bytes([*args.first().unwrap_or(&0), *args.get(1).unwrap_or(&0)]);
                let next_of = |n: u16| {
                    self.params
                        .iter()
                        .map(|p| p.number)
                        .filter(|x| *x > n)
                        .min()
                        .unwrap_or(0)
                };
                match self.params.iter().find(|p| p.number == want) {
                    Some(p) => {
                        let mut r = vec![0x70, 0x0F];
                        r.extend(p.number.to_be_bytes());
                        r.push((1 << 3) | p.size);
                        for v in [p.min, p.max, p.default] {
                            r.extend(&(v as u32).to_be_bytes()[4 - p.size as usize..]);
                        }
                        r.extend(next_of(p.number).to_be_bytes());
                        r.push(0x00);
                        vec![r]
                    }
                    None => {
                        let mut r = vec![0x70, 0x0F];
                        r.extend(want.to_be_bytes());
                        r.push(0x00);
                        r.extend(next_of(want).to_be_bytes());
                        vec![r]
                    }
                }
            }
            (0x70, 0x0A) | (0x70, 0x0C) => {
                let want = u16::from_be_bytes([*args.first().unwrap_or(&0), *args.get(1).unwrap_or(&0)]);
                let text = self
                    .params
                    .iter()
                    .find(|p| p.number == want)
                    .map(|p| if cmd == 0x0A { p.name } else { p.info })
                    .unwrap_or("");
                let mut r = vec![0x70, cmd + 1];
                r.extend(want.to_be_bytes());
                r.push(0);
                r.extend(text.bytes());
                vec![r]
            }
            (0x70, 0x05) => {
                let want = u16::from(*args.first().unwrap_or(&0));
                match self.params.iter().find(|p| p.number == want) {
                    Some(p) => {
                        let mut r = vec![0x70, 0x06, want as u8, p.size];
                        r.extend(&(p.value as u32).to_be_bytes()[4 - p.size as usize..]);
                        vec![r]
                    }
                    None => Vec::new(),
                }
            }
            (0x70, 0x04) => {
                if args.len() >= 3 {
                    let n = u16::from(args[0]);
                    let size = (args[1] & 0x07) as usize;
                    let default = args[1] & 0x80 != 0;
                    if let Some(p) = self.params.iter_mut().find(|p| p.number == n) {
                        if default {
                            p.value = p.default;
                        } else if let Some(b) = args.get(2..2 + size) {
                            p.value = b.iter().fold(0i64, |a, x| (a << 8) | i64::from(*x));
                        }
                    }
                }
                Vec::new()
            }
            // Central Scene v3.
            (0x5B, 0x01) => vec![vec![0x5B, 0x02, 2, 0x83, 0x07, 0x07]],
            (0x5B, 0x05) => vec![vec![0x5B, 0x06, 0x00]],
            (0x5B, 0x04) => Vec::new(),
            // Thermostat Mode and Setpoint.
            (0x40, 0x04) => vec![vec![0x40, 0x05, 0b0000_0111]],
            (0x40, 0x02) => vec![vec![0x40, 0x03, self.mode]],
            (0x40, 0x01) => {
                self.mode = args.first().copied().unwrap_or(0) & 0x1F;
                Vec::new()
            }
            (0x43, 0x04) => vec![vec![0x43, 0x05, 0b0000_0010]],
            (0x43, 0x09) => {
                let mut r = vec![0x43, 0x0A, 0x01];
                r.extend(pss(5.0, 0));
                r.extend(pss(30.0, 0));
                vec![r]
            }
            (0x43, 0x02) => {
                let mut r = vec![0x43, 0x03, 0x01];
                r.extend(pss(self.setpoint_heat, 0));
                vec![r]
            }
            (0x43, 0x01) => {
                if let Some((v, _)) = args.get(1..).and_then(Scaled::parse) {
                    self.setpoint_heat = v.value;
                }
                Vec::new()
            }
            (0x42, 0x02) => vec![vec![0x42, 0x03, if self.mode == 1 { 0x01 } else { 0x00 }]],
            // Indicator v3 identify.
            (0x87, 0x01) => Vec::new(),
            (0x87, 0x04) => vec![vec![0x87, 0x05, 0x50, 0x00, 0x01, 0b0011_1000]],
            (0x87, 0x02) => vec![vec![0x87, 0x03, 0x00, 0x01, 0x50, 0x03, 0x00]],
            _ => Vec::new(),
        }
    }

    fn level_of(&self, ep: u8) -> u8 {
        if ep == 0 {
            self.level
        } else {
            self.endpoints.get(ep as usize - 1).map(|e| e.level).unwrap_or(0)
        }
    }

    fn set_level(&mut self, ep: u8, v: u8) {
        let v = if v == 0xFF { 99 } else { v.min(99) };
        if ep == 0 {
            self.level = v;
            self.switch = v > 0;
        } else if let Some(e) = self.endpoints.get_mut(ep as usize - 1) {
            e.level = v;
        }
    }
}

/// The emulated controller.
pub struct EmuState {
    pub home_id: u32,
    pub own_id: u16,
    pub node_id_16: bool,
    pub nodes: BTreeMap<u16, VNode>,
    /// A node that joins when inclusion starts.
    pub joining: Option<VNode>,
    /// The node that leaves when exclusion starts.
    pub leaving: Option<u16>,
    pub suc: u16,
    pub region: u8,
    pub tx_report: bool,
    outbox: VecDeque<(Duration, DataFrame)>,
    /// Every frame the host sent, for tests.
    pub received: Vec<DataFrame>,
}

impl EmuState {
    fn t(&self) -> NodeIdType {
        if self.node_id_16 {
            NodeIdType::Bit16
        } else {
            NodeIdType::Bit8
        }
    }
}

#[derive(Clone)]
pub struct Emulator {
    state: Arc<Mutex<EmuState>>,
    wake: Arc<Notify>,
}

const SUPPORTED_FUNCTIONS: &[u8] = &[
    func::GET_INIT_DATA,
    func::SET_APPLICATION_NODE_INFORMATION,
    func::GET_CONTROLLER_CAPABILITIES,
    func::GET_CAPABILITIES,
    func::SOFT_RESET,
    func::GET_PROTOCOL_VERSION,
    func::SERIAL_API_STARTED,
    func::SERIAL_API_SETUP,
    func::SEND_DATA,
    func::SEND_DATA_MULTICAST,
    func::GET_VERSION,
    func::SEND_DATA_ABORT,
    func::MEMORY_GET_ID,
    func::GET_BACKGROUND_RSSI,
    func::GET_NODE_PROTOCOL_INFO,
    func::SET_DEFAULT,
    func::ASSIGN_RETURN_ROUTE,
    func::DELETE_RETURN_ROUTE,
    func::REQUEST_NODE_NEIGHBOR_UPDATE,
    func::ADD_NODE_TO_NETWORK,
    func::REMOVE_NODE_FROM_NETWORK,
    func::SET_SUC_NODE_ID,
    func::GET_SUC_NODE_ID,
    func::REQUEST_NODE_INFO,
    func::REMOVE_FAILED_NODE,
    func::IS_FAILED_NODE,
    func::GET_ROUTING_INFO,
    func::BRIDGE_APPLICATION_COMMAND_HANDLER,
    func::SEND_DATA_BRIDGE,
    func::GET_LR_NODES,
    func::GET_LR_CHANNEL,
    func::START_WATCHDOG,
    func::STOP_WATCHDOG,
];

impl Emulator {
    pub fn new(home_id: u32) -> Emulator {
        let mut nodes = BTreeMap::new();
        nodes.insert(1, VNode::new(1, true, 0x02, 0x07, &[]));
        Emulator {
            state: Arc::new(Mutex::new(EmuState {
                home_id,
                own_id: 1,
                node_id_16: false,
                nodes,
                joining: None,
                leaving: None,
                suc: 0,
                region: 0x0B,
                tx_report: false,
                outbox: VecDeque::new(),
                received: Vec::new(),
            })),
            wake: Arc::new(Notify::new()),
        }
    }

    /// A network to try zwsm with: a plug, a dimmer, a sleeping multi-sensor, a two-socket
    /// power strip with meters and settings, a wall controller with scenes, and a thermostat
    /// waiting to be included.
    pub fn demo() -> Emulator {
        let e = Emulator::new(0xE5D2_45BF);
        {
            let mut s = e.lock();
            let mut plug = VNode::new(
                2,
                true,
                0x10,
                0x01,
                &[0x5E, 0x25, 0x85, 0x59, 0x86, 0x72, 0x5A, 0x73, 0x6C, 0x87],
            );
            plug.versions = vec![
                (0x25, 2),
                (0x86, 3),
                (0x72, 2),
                (0x5E, 2),
                (0x6C, 1),
                (0x85, 2),
                (0x59, 3),
                (0x87, 3),
            ];
            plug.manufacturer = (0x0199, 0x0001, 0x0002);
            s.nodes.insert(2, plug);
            let mut dimmer = VNode::new(
                3,
                true,
                0x11,
                0x01,
                &[0x5E, 0x26, 0x20, 0x85, 0x59, 0x86, 0x72, 0x6C, 0x70],
            );
            dimmer.versions = vec![
                (0x26, 4),
                (0x20, 2),
                (0x86, 3),
                (0x72, 2),
                (0x5E, 2),
                (0x6C, 1),
                (0x85, 2),
                (0x59, 3),
                (0x70, 4),
            ];
            dimmer.manufacturer = (0x0199, 0x0002, 0x0001);
            dimmer.params = vec![
                VParam {
                    number: 1,
                    size: 1,
                    value: 1,
                    min: 0,
                    max: 1,
                    default: 1,
                    name: "LED indicator",
                    info: "Shows the state on the LED",
                },
                VParam {
                    number: 2,
                    size: 2,
                    value: 300,
                    min: 0,
                    max: 3600,
                    default: 300,
                    name: "Auto off",
                    info: "Seconds until it switches off (0: never)",
                },
            ];
            s.nodes.insert(3, dimmer);
            let mut sensor = VNode::new(
                4,
                false,
                0x07,
                0x01,
                &[0x5E, 0x31, 0x71, 0x80, 0x84, 0x85, 0x59, 0x86, 0x72, 0x5A],
            );
            sensor.versions = vec![
                (0x31, 11),
                (0x71, 8),
                (0x80, 2),
                (0x84, 2),
                (0x86, 3),
                (0x72, 2),
                (0x5E, 2),
                (0x85, 2),
                (0x59, 3),
            ];
            sensor.manufacturer = (0x0199, 0x0003, 0x0001);
            s.nodes.insert(4, sensor);
            let mut strip = VNode::new(
                5,
                true,
                0x10,
                0x01,
                &[0x5E, 0x60, 0x25, 0x32, 0x8E, 0x85, 0x59, 0x86, 0x72, 0x70],
            );
            strip.versions = vec![
                (0x60, 4),
                (0x25, 2),
                (0x32, 4),
                (0x8E, 3),
                (0x85, 2),
                (0x59, 3),
                (0x86, 3),
                (0x72, 2),
                (0x5E, 2),
                (0x70, 4),
            ];
            strip.manufacturer = (0x0199, 0x0004, 0x0001);
            strip.meter_w = 120.0;
            for _ in 0..2 {
                strip.endpoints.push(VEndpoint {
                    generic: 0x10,
                    specific: 0x01,
                    ccs: vec![0x25, 0x32, 0x5E],
                    switch: false,
                    level: 0,
                    meter_w: 0.0,
                    meter_kwh: 1.5,
                });
            }
            strip.params = vec![VParam {
                number: 1,
                size: 1,
                value: 0,
                min: 0,
                max: 2,
                default: 0,
                name: "State after power failure",
                info: "0 off, 1 on, 2 previous",
            }];
            s.nodes.insert(5, strip);
            let mut wall = VNode::new(
                6,
                true,
                0x18,
                0x01,
                &[0x5E, 0x5B, 0x85, 0x59, 0x86, 0x72, 0xEF, 0x20, 0x26],
            );
            wall.versions = vec![(0x5B, 3), (0x86, 3), (0x72, 2), (0x5E, 2), (0x85, 2), (0x59, 3)];
            wall.manufacturer = (0x0199, 0x0005, 0x0001);
            s.nodes.insert(6, wall);
            let mut thermostat = VNode::new(
                7,
                true,
                0x08,
                0x06,
                &[0x5E, 0x40, 0x43, 0x42, 0x31, 0x85, 0x59, 0x86, 0x72],
            );
            thermostat.versions = vec![
                (0x40, 3),
                (0x43, 3),
                (0x42, 2),
                (0x31, 11),
                (0x86, 3),
                (0x72, 2),
                (0x5E, 2),
                (0x85, 2),
                (0x59, 3),
            ];
            thermostat.manufacturer = (0x0199, 0x0006, 0x0001);
            s.joining = Some(thermostat);
            s.suc = 1;
        }
        e
    }

    pub fn lock(&self) -> MutexGuard<'_, EmuState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn push(&self, delay: Duration, f: DataFrame) {
        self.lock().outbox.push_back((delay, f));
        self.wake.notify_one();
    }

    /// A command from a node to the controller, as the bridge's command handler sends it.
    pub fn node_sends(&self, node: u16, ep: u8, payload: &[u8]) {
        let (t, own) = {
            let s = self.lock();
            (s.t(), s.own_id)
        };
        let inner = if ep > 0 {
            let mut v = vec![0x60, 0x0D, ep, 0x00];
            v.extend_from_slice(payload);
            v
        } else {
            payload.to_vec()
        };
        let mut p = vec![0x00];
        t.push(own, &mut p);
        t.push(node, &mut p);
        p.push(inner.len() as u8);
        p.extend_from_slice(&inner);
        p.push(0x00);
        p.push(0xC4); // −60 dBm
        self.push(
            Duration::from_millis(5),
            DataFrame::request(func::BRIDGE_APPLICATION_COMMAND_HANDLER, p),
        );
    }

    /// A sleeping node wakes up and says so.
    pub fn wake_up(&self, node: u16) {
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.awake = true;
        }
        self.node_sends(node, 0, &[0x84, 0x07]);
    }

    /// The motion sensor sees motion (or it ends).
    pub fn motion(&self, node: u16, on: bool) {
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.motion = on;
        }
        let ev = if on { 0x08 } else { 0x00 };
        let mut p = vec![0x71, 0x05, 0x00, 0x00, 0x00, 0xFF, 0x07, ev, 0x00];
        if !on {
            p[8] = 0x01;
            p.push(0x08);
        }
        self.node_sends(node, 0, &p);
    }

    pub fn temperature(&self, node: u16, celsius: f64) {
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.temperature = celsius;
        }
        let mut p = vec![0x31, 0x05, 0x01];
        p.extend(Scaled::encode(celsius, 0, 1));
        self.node_sends(node, 0, &p);
    }

    /// A key of the wall controller.
    pub fn scene(&self, node: u16, scene: u8, attribute: u8) {
        let seq = {
            let mut s = self.lock();
            let Some(n) = s.nodes.get_mut(&node) else { return };
            n.central_scene_seq = n.central_scene_seq.wrapping_add(1);
            n.central_scene_seq
        };
        self.node_sends(node, 0, &[0x5B, 0x03, seq, attribute & 0x07, scene]);
    }

    /// A node's switch changed locally (someone pressed its button).
    pub fn local_switch(&self, node: u16, on: bool) {
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.switch = on;
        }
        let v = if on { 0xFF } else { 0x00 };
        self.node_sends(node, 0, &[0x25, 0x03, v, v, 0x00]);
    }

    pub fn set_alive(&self, node: u16, alive: bool) {
        if let Some(n) = self.lock().nodes.get_mut(&node) {
            n.alive = alive;
        }
    }

    pub fn node(&self, node: u16) -> Option<VNode> {
        self.lock().nodes.get(&node).cloned()
    }

    pub fn set_leaving(&self, node: u16) {
        self.lock().leaving = Some(node);
    }

    pub fn set_joining(&self, n: VNode) {
        self.lock().joining = Some(n);
    }

    /// Serves one host at a time on the listener, until the task is dropped.
    pub async fn serve(self, listener: TcpListener) {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                continue;
            };
            info!(%peer, "host connected");
            let _ = stream.set_nodelay(true);
            self.connection(stream).await;
            info!("host disconnected");
        }
    }

    async fn connection(&self, mut stream: tokio::net::TcpStream) {
        let mut dec = Decoder::new();
        let mut buf = [0u8; 512];
        let mut awaiting_ack: Option<(Vec<u8>, tokio::time::Instant, u8)> = None;
        loop {
            // Send the next frame when the previous one was acknowledged and its delay passed.
            if awaiting_ack.is_none() {
                let next = self.lock().outbox.pop_front();
                if let Some((delay, f)) = next {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let Ok(bytes) = f.encode() else { continue };
                    if stream.write_all(&bytes).await.is_err() {
                        return;
                    }
                    awaiting_ack = Some((
                        bytes,
                        tokio::time::Instant::now() + Duration::from_millis(1600),
                        0,
                    ));
                    continue;
                }
            }
            let deadline = awaiting_ack.as_ref().map(|a| a.1);
            let far = tokio::time::Instant::now() + Duration::from_secs(3600);
            tokio::select! {
                r = stream.read(&mut buf) => {
                    let n = match r { Ok(0) | Err(_) => return, Ok(n) => n };
                    dec.push(&buf[..n]);
                    while let Some(item) = dec.next_received() {
                        match item {
                            Received::Data(f) => {
                                if stream.write_all(&[frame::ACK]).await.is_err() {
                                    return;
                                }
                                self.on_host_frame(f);
                            }
                            Received::Ack => awaiting_ack = None,
                            Received::Nak | Received::Can => {
                                if let Some((bytes, _, tries)) = awaiting_ack.take()
                                    && tries < 3 {
                                        tokio::time::sleep(Duration::from_millis(100)).await;
                                        if stream.write_all(&bytes).await.is_err() {
                                            return;
                                        }
                                        awaiting_ack = Some((bytes, tokio::time::Instant::now() + Duration::from_millis(1600), tries + 1));
                                    }
                            }
                            Received::BadChecksum => {
                                let _ = stream.write_all(&[frame::NAK]).await;
                            }
                            Received::Garbage(_) => {}
                        }
                    }
                }
                _ = tokio::time::sleep_until(deadline.unwrap_or(far)), if deadline.is_some() => {
                    if let Some((bytes, _, tries)) = awaiting_ack.take() {
                        if tries < 3 {
                            if stream.write_all(&bytes).await.is_err() {
                                return;
                            }
                            awaiting_ack = Some((bytes, tokio::time::Instant::now() + Duration::from_millis(1600), tries + 1));
                        } else {
                            warn!("host did not acknowledge a frame");
                        }
                    }
                }
                _ = self.wake.notified(), if awaiting_ack.is_none() => {}
            }
        }
    }

    fn respond(&self, function: u8, payload: Vec<u8>) {
        self.push(
            Duration::ZERO,
            DataFrame {
                frame_type: FrameType::Response,
                function,
                payload,
            },
        );
    }

    fn callback(&self, delay: Duration, function: u8, payload: Vec<u8>) {
        self.push(delay, DataFrame::request(function, payload));
    }

    fn on_host_frame(&self, f: DataFrame) {
        debug!(function = func::name(f.function), payload = ?f.payload, "host");
        self.lock().received.push(f.clone());
        if self.lock().received.len() > 4096 {
            self.lock().received.drain(..2048);
        }
        let p = f.payload.clone();
        let t = self.lock().t();
        match f.function {
            func::GET_CAPABILITIES => {
                let mut r = vec![1, 0, 0x04, 0x66, 0x00, 0x01, 0x00, 0x01];
                let mut mask = vec![0u8; 32];
                for fid in SUPPORTED_FUNCTIONS {
                    let i = (*fid - 1) as usize;
                    mask[i / 8] |= 1 << (i % 8);
                }
                r.extend(mask);
                self.respond(f.function, r);
            }
            func::GET_INIT_DATA => {
                let ids: Vec<u16> = self.lock().nodes.keys().copied().filter(|i| *i <= 232).collect();
                let mut r = vec![0x0A, 0x08, 29];
                r.extend(encode_node_mask(&ids, 1, 29));
                r.extend([0x08, 0x00]);
                self.respond(f.function, r);
            }
            func::GET_VERSION => {
                let mut r = b"Z-Wave 7.23\0".to_vec();
                r.push(0x07);
                self.respond(f.function, r);
            }
            func::GET_PROTOCOL_VERSION => self.respond(f.function, vec![0, 7, 23, 1, 0xAB, 0xCD]),
            func::GET_CONTROLLER_CAPABILITIES => self.respond(f.function, vec![0x1C]),
            func::SERIAL_API_SETUP => self.setup(&p),
            func::SET_APPLICATION_NODE_INFORMATION | func::START_WATCHDOG | func::STOP_WATCHDOG => {}
            func::SOFT_RESET => {
                self.lock().node_id_16 = false;
                self.callback(
                    Duration::from_millis(150),
                    func::SERIAL_API_STARTED,
                    vec![0x07, 0x00, 0x01, 0x02, 0x07, 0x00, 0x01],
                );
            }
            func::MEMORY_GET_ID => {
                let (home, own) = {
                    let s = self.lock();
                    (s.home_id, s.own_id)
                };
                let mut r = home.to_be_bytes().to_vec();
                t.push(own, &mut r);
                self.respond(f.function, r);
            }
            func::GET_LR_NODES => self.respond(f.function, vec![0x00, p.first().copied().unwrap_or(0), 0x00]),
            func::GET_LR_CHANNEL => self.respond(f.function, vec![0x01, 0x10]),
            func::GET_SUC_NODE_ID => {
                let suc = self.lock().suc;
                let mut r = Vec::new();
                t.push(suc, &mut r);
                self.respond(f.function, r);
            }
            func::SET_SUC_NODE_ID => {
                self.lock().suc = 1;
                self.respond(f.function, vec![0x01]);
                let session = *p.last().unwrap_or(&0);
                self.callback(Duration::from_millis(20), f.function, vec![session, 0x05]);
            }
            func::GET_BACKGROUND_RSSI => self.respond(f.function, vec![0x9D, 0x9F, 0x9F]),
            func::GET_NODE_PROTOCOL_INFO => {
                let id = t.read(&mut serialapi::Reader::new(&p, "id")).unwrap_or(0);
                let info = self
                    .lock()
                    .nodes
                    .get(&id)
                    .map(VNode::protocol_info)
                    .unwrap_or_else(|| vec![0; 6]);
                self.respond(f.function, info);
            }
            func::REQUEST_NODE_INFO => {
                let id = t.read(&mut serialapi::Reader::new(&p, "id")).unwrap_or(0);
                let node = self.lock().nodes.get(&id).cloned();
                match node {
                    Some(n) if n.alive && n.awake => {
                        self.respond(f.function, vec![0x01]);
                        let mut u = vec![0x84];
                        t.push(id, &mut u);
                        let list = n.ccs.clone();
                        u.push((3 + list.len()) as u8);
                        u.extend([n.basic, n.generic, n.specific]);
                        u.extend(list);
                        self.callback(Duration::from_millis(30), func::APPLICATION_UPDATE, u);
                    }
                    Some(_) => {
                        self.respond(f.function, vec![0x01]);
                        self.callback(
                            Duration::from_millis(30),
                            func::APPLICATION_UPDATE,
                            vec![0x81, 0x00, 0x00],
                        );
                    }
                    None => self.respond(f.function, vec![0x00]),
                }
            }
            func::SEND_DATA => self.send_data(&p, t),
            func::SEND_DATA_ABORT => {}
            func::ADD_NODE_TO_NETWORK => self.add_node(&p, t),
            func::REMOVE_NODE_FROM_NETWORK => self.remove_node(&p, t),
            func::REMOVE_FAILED_NODE => {
                let id = t.read(&mut serialapi::Reader::new(&p, "id")).unwrap_or(0);
                let session = *p.last().unwrap_or(&0);
                let failed = self.lock().nodes.get(&id).is_some_and(|n| !n.alive);
                if failed {
                    self.lock().nodes.remove(&id);
                    self.respond(f.function, vec![0x00]);
                    self.callback(Duration::from_millis(50), f.function, vec![session, 0x01]);
                } else {
                    self.respond(f.function, vec![0x08]);
                }
            }
            func::IS_FAILED_NODE => {
                let id = t.read(&mut serialapi::Reader::new(&p, "id")).unwrap_or(0);
                let failed = self.lock().nodes.get(&id).is_some_and(|n| !n.alive);
                self.respond(f.function, vec![u8::from(failed)]);
            }
            func::REQUEST_NODE_NEIGHBOR_UPDATE => {
                let session = *p.last().unwrap_or(&0);
                self.callback(Duration::from_millis(20), f.function, vec![session, 0x21]);
                self.callback(Duration::from_millis(200), f.function, vec![session, 0x22]);
            }
            func::ASSIGN_RETURN_ROUTE | func::DELETE_RETURN_ROUTE => {
                let session = *p.last().unwrap_or(&0);
                self.respond(f.function, vec![0x01]);
                self.callback(Duration::from_millis(50), f.function, vec![session, 0x00]);
            }
            func::GET_ROUTING_INFO => {
                let ids: Vec<u16> = self.lock().nodes.keys().copied().filter(|i| *i <= 232).collect();
                self.respond(f.function, encode_node_mask(&ids, 1, 29));
            }
            func::SET_DEFAULT => {
                {
                    let mut s = self.lock();
                    s.nodes.retain(|k, _| *k == 1);
                    s.home_id = s.home_id.wrapping_add(0x1111);
                }
                let session = *p.last().unwrap_or(&0);
                self.callback(Duration::from_millis(50), f.function, vec![session]);
            }
            other => debug!(function = func::name(other), "not emulated"),
        }
    }

    fn setup(&self, p: &[u8]) {
        let sub = p.first().copied().unwrap_or(0);
        let r: Vec<u8> = match sub {
            func::setup::GET_SUPPORTED_COMMANDS => {
                let mut v = vec![sub, 0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x20 | 0x40 | 0x80];
                v.extend(encode_node_mask(
                    &[
                        0x01, 0x02, 0x03, 0x05, 0x08, 0x10, 0x11, 0x12, 0x13, 0x15, 0x16, 0x20, 0x40, 0x80,
                    ]
                    .map(|x| x as u16),
                    1,
                    32,
                ));
                v
            }
            func::setup::SET_TX_STATUS_REPORT => {
                self.lock().tx_report = p.get(1).is_some_and(|b| *b != 0);
                vec![sub, 0x01]
            }
            func::setup::GET_MAX_PAYLOAD_SIZE => vec![sub, 46],
            func::setup::GET_LR_MAX_PAYLOAD_SIZE => vec![sub, 148],
            func::setup::GET_SUPPORTED_REGIONS => vec![sub, 3, 0x00, 0x01, 0x0B],
            func::setup::GET_RF_REGION => vec![sub, self.lock().region],
            func::setup::SET_RF_REGION => {
                self.lock().region = p.get(1).copied().unwrap_or(0);
                vec![sub, 0x01]
            }
            func::setup::GET_POWERLEVEL_16BIT => vec![sub, 0x00, 0x82, 0x00, 0x00],
            func::setup::GET_LR_MAX_TX_POWER => vec![sub, 0x00, 0x8C],
            func::setup::SET_NODE_ID_TYPE => {
                self.lock().node_id_16 = p.get(1) == Some(&2);
                vec![sub, 0x01]
            }
            _ => vec![0x00, sub],
        };
        self.respond(func::SERIAL_API_SETUP, r);
    }

    fn send_data(&self, p: &[u8], t: NodeIdType) {
        let mut r = serialapi::Reader::new(p, "SendData");
        let Ok(node) = t.read(&mut r) else { return };
        let Ok(len) = r.u8() else { return };
        let Ok(data) = r.take(len as usize).map(<[u8]>::to_vec) else {
            return;
        };
        let _opts = r.u8();
        let session = r.u8().unwrap_or(0);
        self.respond(func::SEND_DATA, vec![0x01]);
        let (acked, tx_report) = {
            let s = self.lock();
            let ok = s
                .nodes
                .get(&node)
                .is_some_and(|n| n.alive && (n.listening || n.awake));
            (ok, s.tx_report)
        };
        let mut cb = vec![session, if acked { 0x00 } else { 0x01 }];
        if tx_report {
            cb.extend([
                0x00, 0x03, 0x00, 0xC4, 0x7F, 0x7F, 0x7F, 0x7F, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0x03, 0x01, 0,
                0,
            ]);
        }
        self.callback(Duration::from_millis(15), func::SEND_DATA, cb);
        if !acked {
            return;
        }
        // The node processes the command; Multi Channel and Supervision are unwrapped here.
        let (ep, inner) = if data.first() == Some(&0x60) && data.get(1) == Some(&0x0D) && data.len() >= 4 {
            (data[3], data[4..].to_vec())
        } else {
            (0, data)
        };
        let (supervision, inner) =
            if inner.first() == Some(&0x6C) && inner.get(1) == Some(&0x01) && inner.len() >= 4 {
                (Some(inner[2] & 0x3F), inner[4..].to_vec())
            } else {
                (None, inner)
            };
        let replies = {
            let mut s = self.lock();
            match s.nodes.get_mut(&node) {
                Some(n) => n.handle(ep, &inner),
                None => Vec::new(),
            }
        };
        if let Some(sid) = supervision {
            self.node_sends(node, ep, &[0x6C, 0x02, sid, 0xFF, 0x00]);
        }
        for reply in replies {
            self.node_sends(node, ep, &reply);
        }
    }

    fn add_node(&self, p: &[u8], t: NodeIdType) {
        let mode = p.first().copied().unwrap_or(0) & 0x0F;
        let session = p.get(1).copied().unwrap_or(0);
        match mode {
            serialapi::add_node::ANY | serialapi::add_node::END_NODE => {
                self.callback(
                    Duration::from_millis(20),
                    func::ADD_NODE_TO_NETWORK,
                    vec![session, serialapi::add_node::STATUS_READY, 0, 0],
                );
                let joining = self.lock().joining.take();
                if let Some(mut n) = joining {
                    let id = {
                        let s = self.lock();
                        (2..=232u16).find(|i| !s.nodes.contains_key(i)).unwrap_or(232)
                    };
                    n.id = id;
                    let mut found = vec![session, serialapi::add_node::STATUS_NODE_FOUND];
                    t.push(0, &mut found);
                    found.push(0);
                    self.callback(Duration::from_millis(300), func::ADD_NODE_TO_NETWORK, found);
                    let mut adding = vec![session, serialapi::add_node::STATUS_ADDING_END_NODE];
                    t.push(id, &mut adding);
                    adding.push((3 + n.ccs.len()) as u8);
                    adding.extend([n.basic, n.generic, n.specific]);
                    adding.extend(&n.ccs);
                    self.callback(Duration::from_millis(100), func::ADD_NODE_TO_NETWORK, adding);
                    let mut done = vec![session, serialapi::add_node::STATUS_PROTOCOL_DONE];
                    t.push(id, &mut done);
                    done.push(0);
                    self.callback(Duration::from_millis(100), func::ADD_NODE_TO_NETWORK, done);
                    self.lock().nodes.insert(id, n);
                    self.lock().leaving = None;
                }
            }
            serialapi::add_node::STOP => {
                // After Protocol Done, Stop completes the inclusion.
                let last = self.lock().nodes.keys().copied().max().unwrap_or(0);
                let mut done = vec![session, serialapi::add_node::STATUS_DONE];
                t.push(last, &mut done);
                done.push(0);
                self.callback(Duration::from_millis(30), func::ADD_NODE_TO_NETWORK, done);
            }
            _ => {}
        }
    }

    fn remove_node(&self, p: &[u8], t: NodeIdType) {
        let mode = p.first().copied().unwrap_or(0) & 0x0F;
        let session = p.get(1).copied().unwrap_or(0);
        match mode {
            serialapi::remove_node::ANY | serialapi::remove_node::END_NODE => {
                self.callback(
                    Duration::from_millis(20),
                    func::REMOVE_NODE_FROM_NETWORK,
                    vec![session, serialapi::remove_node::STATUS_READY, 0, 0],
                );
                let leaving = self.lock().leaving.take();
                if let Some(id) = leaving {
                    let mut removing = vec![session, serialapi::remove_node::STATUS_REMOVING_END_NODE];
                    t.push(id, &mut removing);
                    removing.push(0);
                    self.callback(
                        Duration::from_millis(200),
                        func::REMOVE_NODE_FROM_NETWORK,
                        removing,
                    );
                    let mut done = vec![session, serialapi::remove_node::STATUS_DONE];
                    t.push(id, &mut done);
                    done.push(0);
                    self.callback(Duration::from_millis(100), func::REMOVE_NODE_FROM_NETWORK, done);
                    self.lock().nodes.remove(&id);
                }
            }
            _ => {}
        }
    }

    /// Runs a text command of the control port; returns the answer line.
    pub fn control(&self, line: &str) -> String {
        let w: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| w.get(i).and_then(|s| s.parse::<u16>().ok());
        match w.first().copied() {
            Some("wake") => match num(1) {
                Some(n) => {
                    self.wake_up(n);
                    "ok".into()
                }
                None => "usage: wake NODE".into(),
            },
            Some("motion") => match (num(1), w.get(2)) {
                (Some(n), Some(s)) => {
                    self.motion(n, *s == "on");
                    "ok".into()
                }
                _ => "usage: motion NODE on|off".into(),
            },
            Some("temp") => match (num(1), w.get(2).and_then(|s| s.parse::<f64>().ok())) {
                (Some(n), Some(t)) => {
                    self.temperature(n, t);
                    "ok".into()
                }
                _ => "usage: temp NODE CELSIUS".into(),
            },
            Some("scene") => match (num(1), num(2), num(3)) {
                (Some(n), Some(s), Some(a)) => {
                    self.scene(n, s as u8, a as u8);
                    "ok".into()
                }
                _ => "usage: scene NODE SCENE ATTRIBUTE".into(),
            },
            Some("switch") => match (num(1), w.get(2)) {
                (Some(n), Some(s)) => {
                    self.local_switch(n, *s == "on");
                    "ok".into()
                }
                _ => "usage: switch NODE on|off".into(),
            },
            Some("dead") | Some("alive") => match num(1) {
                Some(n) => {
                    self.set_alive(n, w[0] == "alive");
                    "ok".into()
                }
                None => "usage: dead|alive NODE".into(),
            },
            Some("leave") => match num(1) {
                Some(n) => {
                    self.set_leaving(n);
                    "ok: the node leaves at the next exclusion".into()
                }
                None => "usage: leave NODE".into(),
            },
            Some("nodes") => {
                let s = self.lock();
                s.nodes.values().map(|n| format!("{} listening={} alive={} awake={}", n.id, n.listening, n.alive, n.awake)).collect::<Vec<_>>().join("; ")
            }
            _ => "commands: wake N | motion N on|off | temp N C | scene N S A | switch N on|off | dead N | alive N | leave N | nodes".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_virtual_switch_answers_set_and_get() {
        let mut n = VNode::new(2, true, 0x10, 0x01, &[0x25]);
        assert!(n.handle(0, &[0x25, 0x01, 0xFF]).is_empty());
        assert_eq!(
            n.handle(0, &[0x25, 0x02]),
            vec![vec![0x25, 0x03, 0xFF, 0xFF, 0x00]]
        );
    }

    #[test]
    fn configuration_properties_walk_the_parameters() {
        let e = Emulator::demo();
        let mut s = e.lock();
        let dimmer = s.nodes.get_mut(&3).unwrap();
        let first = dimmer.handle(0, &[0x70, 0x0E, 0x00, 0x00]);
        // Parameter 0 is not there; its "next" is 1.
        assert_eq!(&first[0][first[0].len() - 2..], &[0x00, 0x01]);
        let p1 = dimmer.handle(0, &[0x70, 0x0E, 0x00, 0x01]);
        assert_eq!(p1[0][4], (1 << 3) | 1);
    }
}
