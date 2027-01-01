//! Set-up conversations: add a Z-Wave network (its controller by address or serial port), change
//! one (its controller's address, its name or region; or remove it), and add a device with its
//! QR code or DSK (SmartStart, and S2 authentication for a device that joins by its button).
//!
//! Each conversation is a task of its own; its first step answers `setup.start`, a step that
//! follows work (connecting to a controller) is sent as `setup.updated`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use homesm_modkit::{Notifier, Reply};
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, Step, code};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc};
use zwsm_driver::Event;
use zwsm_driver::inclusion::{InclusionEvent, Provisioning, Strategy};

use super::Internal;
use crate::app::{App, MqttChoice, Net};
use crate::config::NetworkConfig;
use crate::search::{Found, Status as SearchStatus};

pub const NETWORK_FLOW: &str = "network";
pub const SETTINGS_FLOW: &str = "network_settings";
pub const CODE_FLOW: &str = "smartstart";
/// A conversation left unanswered this long ends.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// How long a new or changed network has to become ready.
const CONNECT_WAIT: Duration = Duration::from_secs(40);
/// How long a device added by its code has to join by its button.
const CODE_WINDOW: Duration = Duration::from_secs(120);

/// The RF regions as people choose them: (setting, name).
const REGIONS: [(&str, &str); 13] = [
    ("", "Keep the controller's region"),
    ("eu", "Europe"),
    ("us", "USA"),
    ("anz", "Australia and New Zealand"),
    ("hk", "Hong Kong"),
    ("in", "India"),
    ("il", "Israel"),
    ("ru", "Russia"),
    ("cn", "China"),
    ("jp", "Japan"),
    ("kr", "Korea"),
    ("eu_lr", "Europe with Long Range"),
    ("us_lr", "USA with Long Range"),
];

type Input = (Map<String, Value>, Reply<SetupStep>);

/// What a conversation works with.
pub struct Context {
    pub app: Arc<App>,
    pub notifier: Notifier,
    pub ended: mpsc::Sender<Internal>,
    /// The networks being changed, which HomeSM may not stop or start meanwhile.
    pub changing: super::Changing,
}

/// An open conversation.
pub struct Handle {
    flow_id: String,
    inputs: mpsc::Sender<Input>,
    finished: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Handle {
    pub fn flow_id(&self) -> &str {
        &self.flow_id
    }

    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub async fn step(&self, input: Map<String, Value>, reply: Reply<SetupStep>) {
        if let Err(mpsc::error::SendError((_, reply))) = self.inputs.send((input, reply)).await {
            let _ = reply.send(Err(RpcError::new(
                code::INVALID_PARAMS,
                "the set-up conversation has ended",
            )));
        }
    }

    pub fn abort(self) {
        self.task.abort();
    }
}

/// Starts a conversation; its first step answers `reply`. None when there is no such one.
pub fn start(params: &SetupStartParams, ctx: Context, reply: Reply<SetupStep>) -> Option<Handle> {
    let flow = params.flow.as_str();
    if ![NETWORK_FLOW, SETTINGS_FLOW, CODE_FLOW].contains(&flow) {
        let _ = reply.send(Err(RpcError::new(
            code::INVALID_PARAMS,
            format!("no set-up conversation {flow}"),
        )));
        return None;
    }
    let mut r = [0u8; 6];
    let _ = getrandom::fill(&mut r);
    let flow_id = format!("f_{}", r.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let (inputs, rx) = mpsc::channel(2);
    let finished = Arc::new(AtomicBool::new(false));
    let c = Conversation {
        ctx,
        flow_id: flow_id.clone(),
        inputs: rx,
        finished: finished.clone(),
    };
    let network = params.network_id().map(str::to_string);
    let task = match flow {
        NETWORK_FLOW => tokio::spawn(c.add_network(reply)),
        SETTINGS_FLOW => tokio::spawn(c.settings(network, reply)),
        _ => tokio::spawn(c.code(network, reply)),
    };
    Some(Handle {
        flow_id,
        inputs,
        finished,
        task,
    })
}

struct Conversation {
    ctx: Context,
    flow_id: String,
    inputs: mpsc::Receiver<Input>,
    finished: Arc<AtomicBool>,
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Relaxed);
        let _ = self
            .ctx
            .ended
            .try_send(Internal::SetupEnded(self.flow_id.clone()));
    }
}

/// Found controllers offered at most.
const FOUND_CHOICES: usize = 8;

/// A found controller's line under its name.
fn found_text(f: &Found) -> String {
    let what = match (&f.identity, f.status) {
        (Some(i), _) => format!(
            "Home ID 0x{:08x}; {}",
            i.home_id,
            if i.nodes == 0 {
                "no devices yet".to_string()
            } else {
                super::translate::devices(i.nodes)
            }
        ),
        (None, SearchStatus::Reported) => match &f.chip {
            Some(chip) => format!("its device reports a Z-Wave radio ({chip})"),
            None => "its device reports a Z-Wave radio".to_string(),
        },
        _ => "checked when it is chosen".to_string(),
    };
    format!("{} · {what}", f.port)
}

fn chosen(input: &Map<String, Value>) -> Option<String> {
    input
        .get("choice")
        .or_else(|| input.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn text(input: &Map<String, Value>, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// A controller as people type it: `tcp://host:port`, `host:port`, or a serial port.
fn controller_address(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("Enter the controller's address or serial port.".into());
    }
    if let Some(rest) = s.strip_prefix("tcp://") {
        return match rest.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && p.parse::<u16>().is_ok_and(|p| p > 0) => Ok(s.to_string()),
            _ => Err("A network controller's address needs its port: tcp://192.168.1.20:6638.".into()),
        };
    }
    let looks_serial = s.starts_with('/') || s.to_ascii_uppercase().starts_with("COM");
    if looks_serial {
        return Ok(s.to_string());
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.parse::<u16>().is_ok_and(|p| p > 0) => Ok(format!("tcp://{s}")),
        _ => Err("Add the port to the controller's address: 192.168.1.20:6638.".into()),
    }
}

fn region_name(code: &str) -> &'static str {
    REGIONS
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, n)| *n)
        .unwrap_or(REGIONS[0].1)
}

fn region_code(name: &str) -> String {
    REGIONS
        .iter()
        .find(|(_, n)| *n == name)
        .map(|(c, _)| (*c).to_string())
        .unwrap_or_default()
}

fn network_form(name: &str, controller: &str, region: &str) -> Value {
    json!({
        "type": "object",
        // The region is required only so that the form offers no empty choice next to "Keep the
        // controller's region", which means the same; a missing one is read as that.
        "required": ["controller", "region"],
        "properties": {
            "name": {"type": "string", "title": "Name", "maxLength": 60, "default": name},
            "controller": {
                "type": "string",
                "title": "Controller",
                "description": "A network controller by its address and port (192.168.1.20:6638), or a USB stick by its serial port (/dev/ttyUSB0, COM3).",
                "maxLength": 200,
                "default": controller
            },
            "region": {
                "type": "string",
                "title": "Radio region",
                "enum": REGIONS.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
                "default": region_name(region)
            }
        }
    })
}

/// A DSK from a SmartStart QR code's text (`90…`), or typed as eight groups of five digits.
pub fn dsk_from(text: &str) -> Option<String> {
    let s: String = text.trim().chars().filter(|c| !c.is_whitespace()).collect();
    let groups = |digits: &str| -> Option<String> {
        let parts: Vec<&str> = (0..8).filter_map(|i| digits.get(i * 5..i * 5 + 5)).collect();
        if parts.len() != 8 || parts.iter().any(|p| p.parse::<u32>().map_or(true, |v| v > 65535)) {
            return None;
        }
        Some(parts.join("-"))
    };
    if s.starts_with("90") && s.len() >= 52 && s.chars().all(|c| c.is_ascii_digit()) {
        // Lead-in, version, checksum (5) and requested keys (3), then the DSK as 40 digits.
        return groups(s.get(12..52)?);
    }
    let digits: String = s.chars().filter(|c| *c != '-').collect();
    if digits.len() == 40 && digits.chars().all(|c| c.is_ascii_digit()) {
        return groups(&digits);
    }
    None
}

impl Conversation {
    fn step(&self, step: Step) -> SetupStep {
        SetupStep::new(self.flow_id.clone(), step)
    }

    /// The next answer, or None when nobody answered for half an hour or the module stops.
    async fn next(&mut self) -> Option<Input> {
        tokio::time::timeout(IDLE, self.inputs.recv())
            .await
            .ok()
            .flatten()
    }

    fn later(&self, step: Step) {
        self.ctx.notifier.setup_updated(self.step(step));
    }

    /// Waits for a network to become ready: its controller's home ID and devices, or why not.
    async fn connected(&self, id: &str) -> Result<Arc<Net>, String> {
        let Some(net) = self.ctx.app.net(id) else {
            return Err(self
                .ctx
                .app
                .refused(id)
                .unwrap_or_else(|| "The network did not start.".into()));
        };
        if net.driver.wait_ready(CONNECT_WAIT).await {
            return Ok(net);
        }
        let why = net.fault().or_else(|| {
            self.ctx
                .app
                .network_views()
                .into_iter()
                .find(|v| v["id"] == id)
                .and_then(|v| v["detail"].as_str().map(str::to_string))
        });
        Err(why.unwrap_or_else(|| "The controller did not answer as a Z-Wave controller.".into()))
    }

    // ------------------------------------------------------------------ add a network

    async fn add_network(mut self, first: Reply<SetupStep>) {
        let count = self.ctx.app.config().networks.len();
        let (mut name, mut controller, mut region) = (
            if count == 0 {
                "Z-Wave".to_string()
            } else {
                format!("Z-Wave {}", count + 1)
            },
            String::new(),
            String::new(),
        );
        // Controllers that are not set up yet, so that nobody has to type an address.
        let _ = first.send(Ok(self.step(Step::progress(
            "Looking for Z-Wave controllers",
            Some("On this machine's USB ports and on the network; a few seconds.".into()),
            0.0,
        ))));
        let found: Vec<Found> = match self.ctx.app.search(crate::search::Options::default()).await {
            Ok(report) => report
                .controllers
                .into_iter()
                .filter(|f| f.network.is_none() && f.status != SearchStatus::Busy)
                .take(FOUND_CHOICES)
                .collect(),
            Err(_) => Vec::new(),
        };
        // The progress step answered the request: the next step goes out as an update, until
        // an answer brings a request to answer again.
        let mut reply: Option<Reply<SetupStep>> = None;
        let mut pick: Option<String> = None;
        if !found.is_empty() {
            let mut choices: Vec<Choice> = found
                .iter()
                .enumerate()
                .map(|(i, f)| Choice::new(format!("found:{i}"), f.name.clone()).text(found_text(f)))
                .collect();
            choices
                .push(Choice::new("other", "Another controller").text("Enter its address or serial port."));
            self.later(Step::choice(
                "Which Z-Wave controller?",
                Some(match found.len() {
                    1 => "One controller was found. Choose it, and its network is set up.".to_string(),
                    n => format!("{n} controllers were found. Choose one, and its network is set up."),
                }),
                choices,
            ));
            let Some((input, next)) = self.next().await else {
                return;
            };
            pick = chosen(&input)
                .and_then(|c| c.strip_prefix("found:").and_then(|i| i.parse::<usize>().ok()))
                .and_then(|i| found.get(i))
                .map(|f| f.port.clone());
            reply = Some(next);
        }
        loop {
            let next = match pick.take() {
                Some(port) => {
                    controller = port;
                    reply.take()
                }
                None => {
                    let form = Step::form(
                        "The Z-Wave controller",
                        Some("Each Z-Wave network runs on its own controller: an SLZB device, a USB stick or a hub's radio.".into()),
                        network_form(&name, &controller, &region),
                    );
                    match reply.take() {
                        Some(r) => {
                            let _ = r.send(Ok(self.step(form)));
                        }
                        None => self.later(form),
                    }
                    let Some((input, next)) = self.next().await else {
                        return;
                    };
                    name = text(&input, "name");
                    controller = text(&input, "controller");
                    region = region_code(&text(&input, "region"));
                    Some(next)
                }
            };
            let Some(next) = next else { return };
            let address = match controller_address(&controller) {
                Ok(a) => a,
                Err(message) => {
                    let _ = next.send(Ok(
                        self.step(Step::error("These settings do not work", Some(message)))
                    ));
                    let Some((_, back)) = self.next().await else {
                        return;
                    };
                    reply = Some(back);
                    continue;
                }
            };
            let mut n = NetworkConfig::new("", if name.is_empty() { "Z-Wave" } else { &name }, &address);
            n.rf_region = region.clone();
            let added = match self.ctx.app.add_network(n, MqttChoice::default()).await {
                Ok(n) => n,
                Err(e) => {
                    let _ = next.send(Ok(self.step(Step::error("These settings do not work", Some(e.0)))));
                    let Some((_, back)) = self.next().await else {
                        return;
                    };
                    reply = Some(back);
                    continue;
                }
            };
            let _ = next.send(Ok(self.step(Step::progress(
                "Connecting to the controller",
                Some("This takes a few seconds.".into()),
                0.0,
            ))));
            // The new network is the conversation's until it runs, or goes again.
            let hold = self.ctx.changing.hold(&added.id);
            let connected = self.connected(&added.id).await;
            if connected.is_err() {
                // Nothing was stored for it: it goes again.
                let _ = self.ctx.app.remove_network(&added.id, true).await;
            }
            drop(hold);
            match connected {
                Ok(net) => {
                    let devices = net.driver.node_ids().len().saturating_sub(1);
                    let text = if devices == 0 {
                        format!(
                            "Home ID 0x{:08x}. Add devices with a pairing window on this network.",
                            net.home_id()
                        )
                    } else {
                        format!(
                            "Home ID 0x{:08x}. The controller holds {}; they appear now.",
                            net.home_id(),
                            super::translate::devices(devices)
                        )
                    };
                    self.later(Step::done(
                        format!("The network {} runs", added.title()),
                        Some(text),
                    ));
                    return;
                }
                Err(why) => {
                    self.later(Step::error("The controller does not answer", Some(why)));
                    let Some((_, back)) = self.next().await else {
                        return;
                    };
                    reply = Some(back);
                }
            }
        }
    }

    // ------------------------------------------------------------------ change a network

    async fn settings(mut self, network: Option<String>, reply: Reply<SetupStep>) {
        let config = self.ctx.app.config();
        let Some(n) = network.as_deref().and_then(|id| config.network(id)).cloned() else {
            let _ = reply.send(Ok(self.step(Step::error(
                "Which network?",
                Some("This conversation changes one network: start it from the network.".into()),
            ))));
            return;
        };
        let _ = reply.send(Ok(self.step(Step::choice(
            format!("The Z-Wave network {}", n.title()),
            Some(format!("Its controller: {}.", n.port)),
            vec![
                Choice::new("change", "Change its controller's address, its name or region")
                    .text("The controller moved, or has a new address; its devices stay paired."),
                Choice::new("remove", "Remove this network")
                    .text("Its devices leave HomeSM; they stay paired to the controller."),
                Choice::new("keep", "Leave it as it is"),
            ],
        ))));
        let Some((input, mut next)) = self.next().await else {
            return;
        };
        match chosen(&input).as_deref() {
            Some("change") => loop {
                let _ = next.send(Ok(self.step(Step::form(
                    "The Z-Wave controller",
                    Some("The network starts again with these settings.".into()),
                    network_form(n.title(), &n.port, &n.rf_region),
                ))));
                let Some((input, answer)) = self.next().await else {
                    return;
                };
                let address = match controller_address(&text(&input, "controller")) {
                    Ok(a) => a,
                    Err(message) => {
                        let _ = answer.send(Ok(
                            self.step(Step::error("These settings do not work", Some(message)))
                        ));
                        let Some((_, back)) = self.next().await else {
                            return;
                        };
                        next = back;
                        continue;
                    }
                };
                let mut changed = n.clone();
                changed.port = address;
                let name = text(&input, "name");
                if !name.is_empty() {
                    changed.name = name;
                }
                changed.rf_region = region_code(&text(&input, "region"));
                changed.enabled = true;
                let hold = self.ctx.changing.hold(&n.id);
                if let Err(e) = self
                    .ctx
                    .app
                    .update_network(&n.id, changed, MqttChoice::default())
                    .await
                {
                    drop(hold);
                    let _ = answer.send(Ok(self.step(Step::error("These settings do not work", Some(e.0)))));
                    let Some((_, back)) = self.next().await else {
                        return;
                    };
                    next = back;
                    continue;
                }
                let _ = answer.send(Ok(self.step(Step::progress(
                    "Connecting to the controller",
                    None,
                    0.0,
                ))));
                let connected = self.connected(&n.id).await;
                drop(hold);
                match connected {
                    Ok(net) => {
                        self.later(Step::done(
                            format!("The network {} runs", net.title()),
                            Some(format!("Home ID 0x{:08x}.", net.home_id())),
                        ));
                        return;
                    }
                    Err(why) => {
                        self.later(Step::error("The controller does not answer", Some(why)));
                        let Some((_, back)) = self.next().await else {
                            return;
                        };
                        next = back;
                    }
                }
            },
            Some("remove") => {
                let _ = next.send(Ok(self.step(Step::choice(
                    format!("Remove the network {}?", n.title()),
                    Some("Its devices leave HomeSM. They stay paired to the controller, and its keys stay stored: adding the controller again brings them back.".into()),
                    vec![Choice::new("remove", "Remove it"), Choice::new("keep", "Keep it")],
                ))));
                let Some((input, answer)) = self.next().await else {
                    return;
                };
                if chosen(&input).as_deref() != Some("remove") {
                    let _ = answer.send(Ok(self.step(Step::done("Nothing was changed", None))));
                    return;
                }
                let hold = self.ctx.changing.hold(&n.id);
                let removed = self.ctx.app.remove_network(&n.id, false).await;
                drop(hold);
                let step = match removed {
                    Ok(()) => Step::done(format!("The network {} was removed", n.title()), None),
                    Err(e) => Step::error("The network was not removed", Some(e.0)),
                };
                let _ = answer.send(Ok(self.step(step)));
            }
            _ => {
                let _ = next.send(Ok(self.step(Step::done("Nothing was changed", None))));
            }
        }
    }

    // ------------------------------------------------------------------ a device by its code

    async fn code(mut self, network: Option<String>, mut reply: Reply<SetupStep>) {
        let nets = self.ctx.app.nets();
        let net = match network.as_deref() {
            Some(id) => nets.into_iter().find(|n| n.id == id),
            None if nets.len() == 1 => nets.into_iter().next(),
            None if nets.is_empty() => None,
            None => {
                let choices: Vec<Choice> = nets
                    .iter()
                    .map(|n| Choice::new(n.id.clone(), n.title().to_string()))
                    .collect();
                let _ = reply.send(Ok(self.step(Step::choice(
                    "Which Z-Wave network should it join?",
                    None,
                    choices,
                ))));
                let Some((input, next)) = self.next().await else {
                    return;
                };
                reply = next;
                let id = chosen(&input);
                nets.into_iter().find(|n| Some(&n.id) == id.as_ref())
            }
        };
        let Some(net) = net.filter(|n| n.driver.is_ready()) else {
            let _ = reply.send(Ok(self.step(Step::error(
                "No Z-Wave network is ready",
                Some("Set up a network first, or wait until its controller answers.".into()),
            ))));
            return;
        };
        loop {
            let _ = reply.send(Ok(self.step(Step::form(
                "The device's code",
                Some("The text of its SmartStart QR code, or its DSK: eight groups of five digits, printed on the device or its box.".into()),
                json!({"type": "object", "required": ["code"], "properties": {
                    "code": {"type": "string", "title": "QR code text or DSK", "maxLength": 200}}}),
            ))));
            let Some((input, next)) = self.next().await else {
                return;
            };
            let Some(dsk) = dsk_from(&text(&input, "code")) else {
                let _ = next.send(Ok(self.step(Step::error(
                    "That is not a Z-Wave code",
                    Some("A DSK is eight groups of five digits (12345-12345-…); a SmartStart QR code's text starts with 90.".into()),
                ))));
                let Some((_, back)) = self.next().await else {
                    return;
                };
                reply = back;
                continue;
            };
            // Every class the device asks for: its PIN comes from this DSK.
            let entry = serde_json::from_value::<Provisioning>(json!({
                "dsk": dsk,
                "securityClasses": ["s2_access_control", "s2_authenticated", "s2_unauthenticated", "s0_legacy"],
            }));
            let added = match entry {
                Ok(e) => net.driver.provision(e).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            if let Err(e) = added {
                let _ = next.send(Ok(
                    self.step(Step::error("The code was not taken", Some(e.to_string())))
                ));
                return;
            }
            self.ctx.app.save_provisioning(&net);
            let _ = net.driver.enable_smart_start().await;
            let _ = next.send(Ok(self.step(Step::progress(
                "Waiting for the device",
                Some("Power the device up: a SmartStart device joins by itself. Otherwise put it in its inclusion mode now (often three presses of its button).".into()),
                0.0,
            ))));
            let joined = self.wait_for_join(&net).await;
            let step = match joined {
                Some((node, security)) => Step::done(
                    "The device joined",
                    Some(match security {
                        Some(s) => format!("It is node {node}, secured with {s}."),
                        None => format!("It is node {node}."),
                    }),
                ),
                None => Step::done(
                    "The device is on the network's list",
                    Some("It joins by itself when it is powered (a SmartStart device may take a few minutes), and appears among the new devices.".into()),
                ),
            };
            self.later(step);
            return;
        }
    }

    /// Opens the network for a device that joins by its button, and waits for one to join.
    async fn wait_for_join(&self, net: &Net) -> Option<(u16, Option<String>)> {
        let mut events = net.driver.subscribe();
        let opened = net
            .driver
            .begin_inclusion(Strategy::Default, CODE_WINDOW)
            .await
            .is_ok();
        let deadline =
            tokio::time::Instant::now() + CODE_WINDOW + Duration::from_secs(if opened { 60 } else { 0 });
        loop {
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Ok(Ok(Event::Inclusion {
                    state:
                        InclusionEvent::NodeAdded {
                            node_id, security, ..
                        },
                })) => {
                    return Some((node_id, security));
                }
                Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => {
                    if opened {
                        let _ = net.driver.stop_inclusion().await;
                    }
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_addresses() {
        assert_eq!(
            dsk_from("12345-23456-34567-45678-56789-01234-12345-23456").as_deref(),
            Some("12345-23456-34567-45678-56789-01234-12345-23456")
        );
        assert_eq!(dsk_from("1234-23456"), None);
        assert_eq!(dsk_from("99999-23456-34567-45678-56789-01234-12345-23456"), None);
        let qr = format!(
            "9001{}{}{}",
            "12345", "123", "1234523456345674567856789012341234523456"
        );
        assert_eq!(
            dsk_from(&qr).as_deref(),
            Some("12345-23456-34567-45678-56789-01234-12345-23456")
        );
        assert_eq!(
            controller_address("192.168.1.62:8638").as_deref(),
            Ok("tcp://192.168.1.62:8638")
        );
        assert_eq!(
            controller_address("tcp://slzb.local:6638").as_deref(),
            Ok("tcp://slzb.local:6638")
        );
        assert_eq!(controller_address("/dev/ttyUSB0").as_deref(), Ok("/dev/ttyUSB0"));
        assert_eq!(controller_address("COM3").as_deref(), Ok("COM3"));
        assert!(controller_address("192.168.1.62").is_err());
        assert!(controller_address("tcp://host").is_err());
        assert_eq!(region_code(region_name("eu")), "eu");
        assert_eq!(region_code("Keep the controller's region"), "");
    }
}
