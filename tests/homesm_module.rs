//! `zwsm module` against two emulated controllers (two buildings), with this test acting as the
//! HomeSM core over HomeSM's module protocol: hello, health with both networks, the devices of
//! both, values, commands and their outcomes, button events, a pairing window on the network the
//! core names, the set-up conversations, a network stopped, started and restarted, a controller
//! that goes away, a backup and shutdown.
#![cfg(feature = "homesm-module")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homesm_protocol::transport::{ClientStream, connect, endpoint_for, ws_client};
use homesm_protocol::{Incoming, RpcError, rpc};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// An emulated controller: its address and its control port.
fn emulator(home: &str) -> (Process, String, u16) {
    let (port, control) = (free_port(), free_port());
    let child = Command::new(env!("CARGO_BIN_EXE_zwsm-emulator"))
        .args([
            "--port",
            &port.to_string(),
            "--control",
            &control.to_string(),
            "--home",
            home,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the emulator starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", control)).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "the emulator did not listen"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    (Process(child), format!("tcp://127.0.0.1:{port}"), control)
}

/// A text command on an emulator's control port.
fn control(port: u16, line: &str) -> String {
    use std::io::{BufRead, BufReader};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    writeln!(s, "{line}").unwrap();
    let mut answer = String::new();
    BufReader::new(s).read_line(&mut answer).unwrap();
    answer
}

/// The module as the core starts it: its standard input a pipe the core holds.
fn module(data: &Path, endpoint: &str) -> Process {
    Process(
        Command::new(env!("CARGO_BIN_EXE_zwsm"))
            .args(["module", "--endpoint", endpoint, "--data"])
            .arg(data)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("zwsm module starts"),
    )
}

/// The test's side of the protocol: what the HomeSM core does.
struct Core {
    ws: WebSocketStream<ClientStream>,
    next: u64,
    inbox: VecDeque<(String, Value)>,
}

impl Core {
    async fn connect(endpoint: &str) -> Self {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok(stream) = connect(endpoint).await
                && let Ok(ws) = ws_client(stream).await
            {
                return Self {
                    ws,
                    next: 1,
                    inbox: VecDeque::new(),
                };
            }
            assert!(
                Instant::now() < deadline,
                "the module did not listen on {endpoint}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn read(&mut self, until: Instant) -> Option<Incoming> {
        loop {
            let message = tokio::time::timeout_at(until, self.ws.next()).await.ok()??.ok()?;
            if let Message::Text(text) = message {
                return Some(Incoming::parse(text.as_str()).expect("the module sent valid JSON-RPC"));
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next;
        self.next += 1;
        self.ws
            .send(Message::text(rpc::request(id, method, &params)))
            .await
            .expect("send");
        let until = Instant::now() + Duration::from_secs(70);
        loop {
            match self.read(until).await {
                Some(Incoming::Response { id: got, result }) if got == id => return Ok(result),
                Some(Incoming::Error { id: Some(got), error }) if got == id => return Err(error),
                Some(Incoming::Notification { method, params }) => self.inbox.push_back((method, params)),
                Some(other) => panic!("unexpected message while waiting for {method}: {other:?}"),
                None => panic!("no answer to {method}"),
            }
        }
    }

    /// The first notification `method` whose params match, within `seconds`.
    async fn wait(&mut self, method: &str, seconds: u64, matches: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self.inbox.iter().position(|(m, p)| m == method && matches(p)) {
            return self.inbox.remove(i).map(|(_, p)| p).unwrap_or_default();
        }
        let until = Instant::now() + Duration::from_secs(seconds);
        loop {
            match self.read(until).await {
                Some(Incoming::Notification { method: m, params }) => {
                    if m == method && matches(&params) {
                        return params;
                    }
                    self.inbox.push_back((m, params));
                    while self.inbox.len() > 4096 {
                        self.inbox.pop_front();
                    }
                }
                Some(other) => panic!("unexpected message while waiting for {method}: {other:?}"),
                None => panic!("no {method} notification arrived within {seconds} s"),
            }
        }
    }

    async fn hello(&mut self) -> Value {
        self.request(
            "hello",
            json!({"core_version": "0.1.0", "protocols": [1], "catalogue": "2026.11.0"}),
        )
        .await
        .expect("hello")
    }

    /// The inventory once `ready` holds for it, within `seconds`.
    async fn inventory_when(&mut self, seconds: u64, ready: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            let snapshot = self.request("inventory.snapshot", json!({})).await.unwrap();
            let devices = snapshot["devices"].as_array().cloned().unwrap_or_default();
            if ready(&devices) {
                return devices;
            }
            assert!(
                Instant::now() < deadline,
                "the inventory did not get there: {snapshot}"
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

fn device<'a>(devices: &'a [Value], id: &str) -> &'a Value {
    devices
        .iter()
        .find(|d| d["device"] == id)
        .unwrap_or_else(|| panic!("no device {id} in {devices:?}"))
}

fn capabilities(device: &Value, part: &str) -> Vec<String> {
    device["parts"]
        .as_array()
        .and_then(|p| p.iter().find(|p| p["part"] == part))
        .and_then(|p| p["capabilities"].as_array())
        .map(|c| {
            c.iter()
                .filter_map(|c| c["capability"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_module_runs_two_networks_for_the_core() {
    let dir = tempfile::tempdir().unwrap();
    let (_home_emu, home_port, _) = emulator("E5D245BF");
    let (_barn_emu, barn_port, barn_control) = emulator("0BADF00D");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("zwsm.toml"),
        format!(
            "[[networks]]\nid = \"home\"\nname = \"Home\"\nport = \"{home_port}\"\n\n[[networks]]\nid = \"barn\"\nname = \"Barn\"\nport = \"{barn_port}\"\n"
        ),
    )
    .unwrap();
    let endpoint = endpoint_for(&dir.path().join("run"), "zwave");
    let mut process = module(&data, &endpoint);
    let mut core = Core::connect(&endpoint).await;

    // hello: the module, its offers and its set-up conversations.
    let hello = core.hello().await;
    assert_eq!(hello["module"]["id"], "zwave");
    assert_eq!(hello["module"]["connects"], json!(["zwave"]));
    let flows: Vec<&str> = hello["module"]["setup"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["id"].as_str())
        .collect();
    assert_eq!(flows, ["network", "network_settings", "smartstart"]);
    assert_eq!(hello["module"]["setup"][0]["purpose"], "network");

    // Both networks run, each with its controller and devices.
    core.request("subscribe", json!({})).await.unwrap();
    let health = core
        .wait("health.changed", 60, |h| {
            h["networks"]
                .as_array()
                .is_some_and(|n| n.len() == 2 && n.iter().all(|n| n["state"] == "running"))
        })
        .await;
    assert_eq!(health["state"], "ok");
    let barn = health["networks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "barn")
        .unwrap();
    assert_eq!(barn["type"], "zwave");
    assert_eq!(barn["title"], "Barn");
    assert_eq!(barn["pairing"], true);
    assert_eq!(barn["setup"], json!(["network_settings", "smartstart"]));
    assert!(barn["radios"][0]["title"].as_str().unwrap().contains(&barn_port));

    // Every node of both networks is a device (the controllers are not), each on its network.
    let devices = core
        .inventory_when(60, |d| {
            d.len() == 10
                && d.iter().all(|d| d["availability"] == "online")
                && d.iter()
                    .all(|d| d["parts"].as_array().is_some_and(|p| !p.is_empty()))
                && d.iter().any(|d| {
                    d["device"] == "0badf00d-3" && capabilities(d, "main").contains(&"level".to_string())
                })
                && d.iter().any(|d| {
                    d["device"] == "e5d245bf-5" && capabilities(d, "ep2").contains(&"onoff".to_string())
                })
                && d.iter().any(|d| {
                    d["device"] == "0badf00d-6"
                        && d["parts"]
                            .as_array()
                            .is_some_and(|p| p.iter().any(|p| p["part"] == "button_1"))
                })
        })
        .await;
    let plug = device(&devices, "0badf00d-2");
    assert_eq!(plug["network"], "barn");
    assert_eq!(
        plug["identifiers"][0],
        json!({"scheme": "zwave_node", "value": "0x0badf00d:2"})
    );
    assert!(
        capabilities(plug, "main").contains(&"onoff".to_string()),
        "{plug}"
    );
    assert!(
        !plug["maker"]
            .as_str()
            .unwrap_or("")
            .starts_with("Z-Wave manufacturer"),
        "{plug}"
    );
    assert_eq!(device(&devices, "e5d245bf-2")["network"], "home");
    let strip = device(&devices, "e5d245bf-5");
    assert!(
        capabilities(strip, "ep1").contains(&"onoff".to_string()),
        "{strip}"
    );
    assert!(
        capabilities(strip, "ep2").contains(&"onoff".to_string()),
        "{strip}"
    );
    let wall = device(&devices, "e5d245bf-6");
    assert!(
        wall["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["part"] == "button_1"),
        "{wall}"
    );

    // A command on the barn's plug, confirmed by the device.
    let accepted = core
        .request(
            "command",
            json!({"op": "op_on", "device": "0badf00d-2", "part": "main", "capability": "onoff", "command": "turn_on",
                "deadline_ms": 10000, "cause": {"by": "person", "id": "p_test"}}),
        )
        .await
        .unwrap();
    assert_eq!(accepted["accepted"], true);
    let outcome = core
        .wait("operation.updated", 20, |o| {
            o["op"] == "op_on" && o["state"] != "running"
        })
        .await;
    assert!(
        ["confirmed", "sent"].contains(&outcome["state"].as_str().unwrap()),
        "{outcome}"
    );
    core.wait("values.changed", 20, |v| {
        v["readings"].as_array().is_some_and(|r| {
            r.iter().any(|r| {
                r["device"] == "0badf00d-2" && r["capability"] == "onoff" && r["data"] == json!(true)
            })
        })
    })
    .await;
    // The home dimmer to half: a level in percent.
    core.request(
        "command",
        json!({"op": "op_level", "device": "e5d245bf-3", "part": "main", "capability": "level", "command": "set_level",
            "args": {"level": 50}, "deadline_ms": 10000, "cause": {"by": "person", "id": "p_test"}}),
    )
    .await
    .unwrap();
    let outcome = core
        .wait("operation.updated", 20, |o| {
            o["op"] == "op_level" && o["state"] != "running"
        })
        .await;
    assert!(
        ["confirmed", "sent"].contains(&outcome["state"].as_str().unwrap()),
        "{outcome}"
    );
    // Commands the device cannot take are refused at once.
    let refused = core
        .request(
            "command",
            json!({"op": "op_bad", "device": "0badf00d-2", "part": "main", "capability": "level", "command": "set_level",
                "args": {"level": 50}, "deadline_ms": 10000, "cause": {"by": "person", "id": "p_test"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, 1002);
    let unknown = core
        .request(
            "command",
            json!({"op": "op_x", "device": "0badf00d-99", "part": "main", "capability": "onoff", "command": "turn_on",
                "deadline_ms": 10000, "cause": {"by": "person", "id": "p_test"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(unknown.code, 1001);

    // A scene key pressed on the barn's wall controller is a button event.
    assert!(control(barn_control, "scene 6 1 0").starts_with("ok"));
    let events = core
        .wait("events", 20, |e| {
            e["events"].as_array().is_some_and(|ev| {
                ev.iter()
                    .any(|e| e["device"] == "0badf00d-6" && e["capability"] == "button")
            })
        })
        .await;
    let press = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["device"] == "0badf00d-6")
        .unwrap()
        .clone();
    assert_eq!(press["part"], "button_1");
    assert_eq!(press["event"], "pressed");

    // With two networks a pairing window names its network; on the barn the waiting
    // thermostat joins.
    let unnamed = core
        .request(
            "operation.start",
            json!({"op": "op_pair0", "kind": "pairing_window", "duration_s": 60}),
        )
        .await
        .unwrap_err();
    assert_eq!(unnamed.code, 1003);
    core.request(
        "operation.start",
        json!({"op": "op_pair", "kind": "pairing_window", "duration_s": 60, "options": {"network": "barn"}}),
    )
    .await
    .unwrap();
    let joined = core
        .wait("inventory.changed", 30, |c| {
            ["added", "updated"].iter().any(|k| {
                c[*k]
                    .as_array()
                    .is_some_and(|d| d.iter().any(|d| d["device"] == "0badf00d-7"))
            })
        })
        .await;
    let thermostat = ["added", "updated"]
        .iter()
        .filter_map(|k| joined[*k].as_array())
        .flatten()
        .find(|d| d["device"] == "0badf00d-7")
        .unwrap();
    assert!(thermostat["joined_at"].is_number(), "{thermostat}");
    core.request("operation.cancel", json!({"op": "op_pair"}))
        .await
        .unwrap();
    core.wait("operation.updated", 10, |o| {
        o["op"] == "op_pair" && o["state"] == "cancelled"
    })
    .await;

    // A network's own conversation names it.
    let step = core
        .request(
            "setup.start",
            json!({"flow": "network_settings", "network": "barn"}),
        )
        .await
        .unwrap();
    assert_eq!(step["step"]["kind"], "choice");
    assert!(step["step"]["title"].as_str().unwrap().contains("Barn"));
    let done = core
        .request(
            "setup.step",
            json!({"flow_id": step["flow_id"], "input": {"choice": "keep"}}),
        )
        .await
        .unwrap();
    assert_eq!(done["step"]["kind"], "done");

    // Diagnostics of one device.
    core.request(
        "operation.start",
        json!({"op": "op_diag", "kind": "diagnostics", "device": "e5d245bf-2"}),
    )
    .await
    .unwrap();
    let diag = core
        .wait("operation.updated", 30, |o| {
            o["op"] == "op_diag" && o["state"] == "done"
        })
        .await;
    assert!(diag["evidence"].as_str().unwrap().contains("answered"), "{diag}");

    // A backup holds the database and the settings.
    let folder = dir.path().join("backup");
    std::fs::create_dir_all(&folder).unwrap();
    let backup = core.request("backup", json!({"folder": folder})).await.unwrap();
    let files: Vec<&str> = backup["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(
        files.contains(&"zwsm.sqlite") && files.contains(&"zwsm.toml"),
        "{backup}"
    );

    // Shutdown: the process ends by itself.
    core.request("shutdown", json!({"reason": "stop"})).await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if process.0.try_wait().unwrap().is_some() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the module did not stop");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_module_stops_when_the_core_goes() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let endpoint = endpoint_for(&dir.path().join("run"), "zwave");
    let mut process = module(&data, &endpoint);
    let mut core = Core::connect(&endpoint).await;
    core.hello().await;
    drop(process.0.stdin.take());
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while process.0.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "the module did not stop");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_set_up_adds_a_network() {
    let dir = tempfile::tempdir().unwrap();
    let (_emu, port, _) = emulator("12345678");
    let data = dir.path().join("data");
    let endpoint = endpoint_for(&dir.path().join("run"), "zwave");
    let _process = module(&data, &endpoint);
    let mut core = Core::connect(&endpoint).await;
    core.hello().await;
    core.request("subscribe", json!({})).await.unwrap();
    let health = core.request("health", json!({})).await.unwrap();
    assert!(
        health["networks"].as_array().is_none_or(|n| n.is_empty()),
        "{health}"
    );

    // The conversation looks for controllers first. Nothing is found here (the emulator is
    // neither on USB nor announced), so it asks for the controller; where a test machine finds
    // one, "Another controller" leads to the same form.
    let first = core
        .request("setup.start", json!({"flow": "network"}))
        .await
        .unwrap();
    assert_eq!(first["step"]["kind"], "progress", "{first}");
    let flow = first["flow_id"].clone();
    let next = core.wait("setup.updated", 30, |s| s["flow_id"] == flow).await;
    if next["step"]["kind"] == "choice" {
        let form = core
            .request(
                "setup.step",
                json!({"flow_id": flow, "input": {"choice": "other"}}),
            )
            .await
            .unwrap();
        assert_eq!(form["step"]["kind"], "form", "{form}");
    } else {
        assert_eq!(next["step"]["kind"], "form", "{next}");
    }
    // A wrong address comes back with the reason.
    let wrong = core
        .request(
            "setup.step",
            json!({"flow_id": flow, "input": {"name": "Cellar", "controller": "127.0.0.1"}}),
        )
        .await
        .unwrap();
    assert_eq!(wrong["step"]["kind"], "error");
    let again = core
        .request("setup.step", json!({"flow_id": flow, "input": {}}))
        .await
        .unwrap();
    assert_eq!(again["step"]["kind"], "form");
    let address = port.trim_start_matches("tcp://");
    let progress = core
        .request(
            "setup.step",
            json!({"flow_id": flow, "input": {"name": "Cellar", "controller": address}}),
        )
        .await
        .unwrap();
    assert_eq!(progress["step"]["kind"], "progress");
    let done = core.wait("setup.updated", 60, |s| s["flow_id"] == flow).await;
    assert_eq!(done["step"]["kind"], "done", "{done}");
    assert!(done["step"]["title"].as_str().unwrap().contains("Cellar"));

    // The network runs and its devices arrive; the settings are kept.
    core.wait("health.changed", 30, |h| {
        h["networks"]
            .as_array()
            .is_some_and(|n| n.len() == 1 && n[0]["state"] == "running" && n[0]["title"] == "Cellar")
    })
    .await;
    let devices = core.inventory_when(60, |d| d.len() == 5).await;
    assert!(devices.iter().all(|d| d["network"] == "cellar"), "{devices:?}");
    let settings = std::fs::read_to_string(data.join("zwsm.toml")).unwrap();
    assert!(
        settings.contains("id = \"cellar\"") && settings.contains(&port),
        "{settings}"
    );
}

/// The module's process ends by itself after the core's shutdown request.
async fn shut_down(core: &mut Core, process: &mut Process) {
    core.request("shutdown", json!({"reason": "stop"})).await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while process.0.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "the module did not stop");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The state of the network `id` in a health record.
fn network_state(health: &Value, id: &str) -> String {
    health["networks"]
        .as_array()
        .and_then(|n| n.iter().find(|n| n["id"] == id))
        .and_then(|n| n["state"].as_str())
        .unwrap_or_default()
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_core_stops_starts_and_restarts_a_network() {
    let dir = tempfile::tempdir().unwrap();
    let (emu, port, _) = emulator("5EED0001");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("zwsm.toml"),
        format!("[[networks]]\nid = \"attic\"\nname = \"Attic\"\nport = \"{port}\"\n"),
    )
    .unwrap();
    let endpoint = endpoint_for(&dir.path().join("run"), "zwave");
    let mut process = module(&data, &endpoint);
    let mut core = Core::connect(&endpoint).await;
    core.hello().await;
    core.request("subscribe", json!({})).await.unwrap();
    let health = core
        .wait("health.changed", 60, |h| network_state(h, "attic") == "running")
        .await;
    assert_eq!(health["networks"][0]["control"], true, "{health}");
    core.inventory_when(60, |d| {
        d.len() == 5 && d.iter().all(|d| d["availability"] == "online")
    })
    .await;
    core.wait("values.changed", 60, |v| {
        v["readings"].as_array().is_some_and(|r| {
            r.iter()
                .any(|r| r["device"] == "5eed0001-2" && r["capability"] == "onoff")
        })
    })
    .await;
    let start = |op: &str, kind: &str, network: &str| json!({"op": op, "kind": kind, "options": {"network": network}});

    // Stopped: done once the port is closed; its devices go offline and refuse commands.
    core.request("operation.start", start("op_stop", "network_stop", "attic"))
        .await
        .unwrap();
    let end = core
        .wait("operation.updated", 30, |o| {
            o["op"] == "op_stop" && o["state"] != "running"
        })
        .await;
    assert_eq!(end["state"], "done", "{end}");
    let health = core
        .wait("health.changed", 10, |h| network_state(h, "attic") == "stopped")
        .await;
    assert_eq!(
        health["state"], "ok",
        "a network stopped on request does not degrade the module: {health}"
    );
    core.inventory_when(10, |d| {
        d.len() == 5 && d.iter().all(|d| d["availability"] == "offline")
    })
    .await;
    let command = json!({"op": "op_on", "device": "5eed0001-2", "part": "main", "capability": "onoff", "command": "turn_on",
        "deadline_ms": 10000, "cause": {"by": "person", "id": "p_test"}});
    assert_eq!(
        core.request("command", command.clone()).await.unwrap_err().code,
        1006
    );
    let pairing =
        json!({"op": "op_pair", "kind": "pairing_window", "duration_s": 60, "options": {"network": "attic"}});
    assert_eq!(
        core.request("operation.start", pairing).await.unwrap_err().code,
        1006
    );
    let settings = std::fs::read_to_string(data.join("zwsm.toml")).unwrap();
    assert!(settings.contains("enabled = false"), "{settings}");
    // A network stopped already, and one the module does not have.
    core.request("operation.start", start("op_stop2", "network_stop", "attic"))
        .await
        .unwrap();
    let end = core
        .wait("operation.updated", 10, |o| {
            o["op"] == "op_stop2" && o["state"] != "running"
        })
        .await;
    assert!(
        end["state"] == "done" && end["evidence"].as_str().unwrap().contains("already"),
        "{end}"
    );
    let unknown = core
        .request("operation.start", start("op_x", "network_start", "cellar"))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, 1001);

    // It stays stopped when the module starts again, its devices offline and their values
    // unavailable.
    shut_down(&mut core, &mut process).await;
    let mut process = module(&data, &endpoint);
    let mut core = Core::connect(&endpoint).await;
    core.hello().await;
    let devices = core.inventory_when(10, |d| d.len() == 5).await;
    assert!(
        devices
            .iter()
            .all(|d| d["availability"] == "offline" && d["network"] == "attic"),
        "{devices:?}"
    );
    let values = core.request("values.snapshot", json!({})).await.unwrap();
    let readings = values["readings"].as_array().cloned().unwrap_or_default();
    assert!(
        !readings.is_empty() && readings.iter().all(|r| r["quality"] == "unavailable"),
        "{values}"
    );
    let health = core.request("health", json!({})).await.unwrap();
    assert_eq!(network_state(&health, "attic"), "stopped", "{health}");
    core.request("subscribe", json!({})).await.unwrap();

    // Started: done once the controller is ready; the devices are back.
    core.request("operation.start", start("op_start", "network_start", "attic"))
        .await
        .unwrap();
    let end = core
        .wait("operation.updated", 70, |o| {
            o["op"] == "op_start" && o["state"] != "running"
        })
        .await;
    assert_eq!(end["state"], "done", "{end}");
    core.inventory_when(30, |d| {
        d.len() == 5 && d.iter().all(|d| d["availability"] == "online")
    })
    .await;
    assert!(
        std::fs::read_to_string(data.join("zwsm.toml"))
            .unwrap()
            .contains("enabled = true")
    );
    core.request("operation.start", start("op_start2", "network_start", "attic"))
        .await
        .unwrap();
    let end = core
        .wait("operation.updated", 10, |o| {
            o["op"] == "op_start2" && o["state"] != "running"
        })
        .await;
    assert!(
        end["state"] == "done" && end["evidence"].as_str().unwrap().contains("already"),
        "{end}"
    );

    // Restarted; another stop or start meanwhile is refused, and so is cancelling it.
    core.request("operation.start", start("op_restart", "network_restart", "attic"))
        .await
        .unwrap();
    let busy = core
        .request("operation.start", start("op_stop3", "network_stop", "attic"))
        .await
        .unwrap_err();
    assert_eq!(busy.code, 1004);
    assert_eq!(
        core.request("operation.cancel", json!({"op": "op_restart"}))
            .await
            .unwrap_err()
            .code,
        1004
    );
    let end = core
        .wait("operation.updated", 70, |o| {
            o["op"] == "op_restart" && o["state"] != "running"
        })
        .await;
    assert_eq!(end["state"], "done", "{end}");
    let mut again = command;
    again["op"] = json!("op_on2");
    let outcome = core.request("command", again).await;
    assert!(outcome.is_ok(), "{outcome:?}");

    // A controller that goes away takes its devices with it, and the network fails.
    drop(emu);
    core.inventory_when(20, |d| {
        d.len() == 5 && d.iter().all(|d| d["availability"] == "offline")
    })
    .await;
    core.wait("health.changed", 20, |h| network_state(h, "attic") == "failed")
        .await;
    shut_down(&mut core, &mut process).await;
}
