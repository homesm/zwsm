//! The driver against the controller emulator: start-up, interviews, values, commands,
//! reports, a sleeping node, inclusion and exclusion.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use serde_json::json;
use tokio::sync::broadcast;
use zwsm_driver::cc::{SetOptions, SetOutcome, set_value};
use zwsm_driver::inclusion::Strategy;
use zwsm_driver::{Driver, DriverOptions, Event, NetworkKeys, NodeCache, PortSpec};
use zwsm_emulator::{Emulator, VNode};
use zwsm_proto::value::{Prop, ValueId};

async fn wait_for(
    rx: &mut broadcast::Receiver<Event>,
    what: &str,
    timeout: Duration,
    mut f: impl FnMut(&Event) -> bool,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(e)) => {
                if f(&e) {
                    return;
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(e)) => panic!("events ended waiting for {what}: {e}"),
            Err(_) => panic!("timed out waiting for {what}"),
        }
    }
}

async fn start() -> (Emulator, Driver, broadcast::Receiver<Event>) {
    let emu = Emulator::demo();
    let (driver, events) = start_with(&emu, Vec::new()).await;
    (emu, driver, events)
}

async fn start_with(emu: &Emulator, cached: Vec<NodeCache>) -> (Driver, broadcast::Receiver<Event>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(emu.clone().serve(listener));
    let mut opts = DriverOptions::new(PortSpec::Tcp {
        address: addr.to_string(),
    });
    opts.keys = NetworkKeys {
        s0: Some([7; 16]),
        s2_unauthenticated: Some([8; 16]),
        ..Default::default()
    };
    let driver = Driver::start(opts, cached).unwrap();
    let events = driver.subscribe();
    (driver, events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_runs_on_the_emulator() {
    let (emu, d, mut ev) = start().await;
    assert!(
        d.wait_ready(Duration::from_secs(10)).await,
        "the controller did not become ready"
    );
    let c = d.controller();
    assert_eq!(c.home_id, 0xE5D2_45BF);
    assert_eq!(c.own_node_id, 1);
    assert_eq!(c.library_version.as_deref(), Some("Z-Wave 7.23"));
    assert!(c.is_suc);

    // The listening nodes are interviewed.
    let mut ready = std::collections::BTreeSet::new();
    wait_for(&mut ev, "listening nodes ready", Duration::from_secs(60), |e| {
        if let Event::InterviewCompleted { node_id } = e {
            ready.insert(*node_id);
        }
        [2u16, 3, 5, 6].iter().all(|n| ready.contains(n))
    })
    .await;

    let plug = d.node(2).unwrap();
    assert_eq!(plug.cache.manufacturer_id, Some(0x0199));
    assert_eq!(
        plug.value(&ValueId::new(0x25, 0, "currentValue")),
        Some(&json!(false))
    );
    assert_eq!(plug.root().version(0x25), 2);
    // The Lifeline points to this controller.
    assert!(emu.node(2).unwrap().lifeline.contains(&1));

    // The dimmer's configuration was described by the node itself.
    let dimmer = d.node(3).unwrap();
    let p2 = ValueId::new(0x70, 0, 2u32);
    assert_eq!(
        dimmer.metadata(&p2).and_then(|m| m.label.as_deref()),
        Some("Auto off")
    );
    assert_eq!(dimmer.metadata(&p2).and_then(|m| m.max), Some(3600.0));
    assert_eq!(dimmer.value(&p2), Some(&json!(300)));
    assert!(dimmer.metadata(&ValueId::new(0x26, 0, "Up")).is_some());

    // The power strip has two endpoints with switches and meters.
    let strip = d.node(5).unwrap();
    assert!(strip.supports(1, 0x25) && strip.supports(2, 0x25));
    let kwh = ValueId::with_key(0x32, 1, "value", 0x01_00_01u32);
    assert_eq!(strip.value(&kwh), Some(&json!(1.5)));
    assert_eq!(
        strip.metadata(&kwh).and_then(|m| m.label.as_deref()),
        Some("Electric Consumption [kWh]")
    );

    // A command confirmed through Supervision.
    let target = ValueId::new(0x25, 0, "targetValue");
    let r = set_value(&d, 2, &target, &json!(true), &SetOptions::default())
        .await
        .unwrap();
    assert_eq!(r, SetOutcome::Success);
    assert!(emu.node(2).unwrap().switch);
    assert_eq!(
        d.value(2, &ValueId::new(0x25, 0, "currentValue")),
        Some(json!(true))
    );

    // An endpoint's switch.
    let ep2 = ValueId::new(0x25, 2, "targetValue");
    set_value(&d, 5, &ep2, &json!(true), &SetOptions::default())
        .await
        .unwrap();
    assert!(emu.node(5).unwrap().endpoints[1].switch);

    // A configuration write.
    let r = set_value(&d, 3, &p2, &json!(60), &SetOptions::default())
        .await
        .unwrap();
    assert!(r.is_ok());
    assert_eq!(emu.node(3).unwrap().params[1].value, 60);
    assert_eq!(d.value(3, &p2), Some(json!(60)));

    // A local change reported by the node.
    emu.local_switch(2, false);
    wait_for(&mut ev, "the plug's report", Duration::from_secs(5), |e| {
        matches!(e, Event::ValueUpdated { node_id: 2, value_id, new_value, .. } if value_id.property == Prop::name("currentValue") && *new_value == json!(false))
    })
    .await;

    // A scene key of the wall controller is an event.
    emu.scene(6, 1, 0);
    wait_for(&mut ev, "the scene", Duration::from_secs(5), |e| {
        matches!(e, Event::ValueNotification { node_id: 6, value_id, value } if value_id.property_key == Some(Prop::name("001")) && *value == json!(0))
    })
    .await;

    // The sleeping sensor is interviewed when it wakes up.
    emu.wake_up(4);
    wait_for(&mut ev, "the sensor's interview", Duration::from_secs(60), |e| {
        matches!(e, Event::InterviewCompleted { node_id: 4 })
    })
    .await;
    let sensor = d.node(4).unwrap();
    assert_eq!(
        sensor.value(&ValueId::new(0x31, 0, Prop::owned("Air temperature".into()))),
        Some(&json!(21.5))
    );
    assert_eq!(sensor.value(&ValueId::new(0x80, 0, "level")), Some(&json!(90)));
    assert_eq!(emu.node(4).unwrap().wake_up_target, 1);
    let motion = ValueId::with_key(
        0x71,
        0,
        Prop::owned("Home Security".into()),
        Prop::owned("Motion sensor status".into()),
    );
    emu.motion(4, true);
    wait_for(&mut ev, "motion", Duration::from_secs(5), |e| {
        matches!(e, Event::ValueUpdated { node_id: 4, value_id, new_value, .. } if *value_id == motion && *new_value == json!(8))
    })
    .await;
    emu.motion(4, false);
    wait_for(&mut ev, "motion idle", Duration::from_secs(5), |e| {
        matches!(e, Event::ValueUpdated { node_id: 4, value_id, new_value, .. } if *value_id == motion && *new_value == json!(0))
    })
    .await;

    // Inclusion: the thermostat joins and is interviewed.
    d.begin_inclusion(Strategy::Insecure, Duration::from_secs(30))
        .await
        .unwrap();
    wait_for(
        &mut ev,
        "the thermostat's interview",
        Duration::from_secs(60),
        |e| matches!(e, Event::InterviewCompleted { node_id: 7 }),
    )
    .await;
    let t = d.node(7).unwrap();
    assert_eq!(
        t.value(&ValueId::with_key(0x43, 0, "setpoint", 1u32)),
        Some(&json!(21.0))
    );
    assert_eq!(
        t.metadata(&ValueId::with_key(0x43, 0, "setpoint", 1u32))
            .and_then(|m| m.max),
        Some(30.0)
    );
    let r = set_value(
        &d,
        7,
        &ValueId::with_key(0x43, 0, "setpoint", 1u32),
        &json!(22.5),
        &SetOptions::default(),
    )
    .await
    .unwrap();
    assert!(r.is_ok());
    assert!((emu.node(7).unwrap().setpoint_heat - 22.5).abs() < 1e-9);

    // Exclusion.
    emu.set_leaving(7);
    d.begin_exclusion(Duration::from_secs(30)).await.unwrap();
    wait_for(&mut ev, "the exclusion", Duration::from_secs(10), |e| {
        matches!(e, Event::NodeRemoved { node_id: 7, .. })
    })
    .await;
    assert!(d.node(7).is_none());

    // A dead node is found dead.
    emu.set_alive(3, false);
    assert!(!d.ping(3).await);
    assert_eq!(d.node(3).unwrap().status, zwsm_driver::NodeStatus::Dead);
    d.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_probe_identifies_a_controller_and_tells_silence_from_a_missing_port() {
    use zwsm_driver::probe::{ProbeError, identify};
    let emu = Emulator::demo();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(emu.clone().serve(listener));
    let who = identify(
        &PortSpec::Tcp {
            address: addr.to_string(),
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(who.home_id, 0xE5D2_45BF);
    assert_eq!(who.own_node_id, 1);
    assert_eq!(who.nodes, 5, "the demo network's nodes 2 to 6");
    assert!(who.is_primary);
    assert_eq!(who.library_version, "Z-Wave 7.23");

    // Something that accepts the connection and says nothing is not a controller.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent_addr = silent.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = silent.accept().await {
            held.push(s);
        }
    });
    let started = std::time::Instant::now();
    let none = identify(
        &PortSpec::Tcp {
            address: silent_addr.to_string(),
        },
        Duration::from_millis(1500),
    )
    .await;
    assert_eq!(none, Err(ProbeError::NoAnswer));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the probe keeps to its time"
    );

    // A port nobody listens on cannot be opened.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let missing = identify(
        &PortSpec::Tcp {
            address: closed.to_string(),
        },
        Duration::from_secs(3),
    )
    .await;
    assert!(matches!(missing, Err(ProbeError::Unavailable(_))), "{missing:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_new_to_zwsm_has_its_device_class_when_it_is_reported() {
    // Nothing stored: every node is new. An application names a new device after its class
    // when it is reported, so the class must be known then, also for the sleeping sensor
    // (node 4), which is interviewed only when it wakes up.
    let (_emu, d, mut ev) = start().await;
    let mut seen = std::collections::BTreeMap::new();
    wait_for(&mut ev, "nodes 2 to 6 added", Duration::from_secs(10), |e| {
        if let Event::NodeAdded { node_id } = e {
            let class = d
                .node(*node_id)
                .map(|n| (n.root().generic, n.cache.protocol.is_some()));
            seen.insert(*node_id, class);
        }
        (2u16..=6).all(|n| seen.contains_key(&n))
    })
    .await;
    for (node, class) in &seen {
        let (generic, protocol) = class.unwrap_or_default();
        assert!(
            generic != 0 && protocol,
            "node {node} was reported without its device class"
        );
    }
    assert_eq!(
        seen[&4].map(|c| c.0),
        Some(0x07),
        "the sleeping sensor is a notification sensor"
    );
    d.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_node_that_is_another_device_now_is_interviewed_again() {
    // Stored: node 2 as a sleeping notification sensor, fully interviewed. The controller's
    // node 2 is a plug.
    let mut stale = zwsm_driver::Node::new(2).to_cache();
    stale.protocol = Some(zwsm_proto::serialapi::NodeProtocolInfo {
        basic: 0x04,
        generic: 0x07,
        specific: 0x01,
        ..Default::default()
    });
    stale.interview_stage = zwsm_driver::node::InterviewStage::Complete;
    let emu = Emulator::demo();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(emu.clone().serve(listener));
    let mut opts = DriverOptions::new(PortSpec::Tcp {
        address: addr.to_string(),
    });
    opts.keys = NetworkKeys {
        s0: Some([7; 16]),
        s2_unauthenticated: Some([8; 16]),
        ..Default::default()
    };
    opts.cache_home_id = Some(0xE5D2_45BF);
    let d = Driver::start(opts, vec![stale]).unwrap();
    let mut ev = d.subscribe();
    assert!(d.wait_ready(Duration::from_secs(10)).await);
    wait_for(
        &mut ev,
        "node 2 interviewed as the plug",
        Duration::from_secs(30),
        |e| matches!(e, Event::InterviewCompleted { node_id: 2 }),
    )
    .await;
    let n = d.node(2).unwrap();
    assert_eq!(n.root().generic, 0x10, "the plug's device class");
    assert!(n.cache.protocol.as_ref().is_some_and(|p| p.listening));
    d.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broken_wake_up_answers_do_not_stop_the_interview() {
    let emu = Emulator::new(0x0BAD_F00D);
    let node = |id: u16, answer: ((u8, u8), Vec<Vec<u8>>)| {
        let mut n = VNode::new(id, true, 0x10, 0x01, &[0x84, 0x86, 0x25]);
        n.versions = vec![(0x84, 2), (0x86, 1), (0x25, 1)];
        n.answers = vec![answer];
        n
    };
    // An interval report without its interval.
    let short = node(2, ((0x84, 0x05), vec![vec![0x84, 0x06]]));
    // A smallest interval (1 hour) above the largest (1 minute).
    let turned = node(
        3,
        (
            (0x84, 0x09),
            vec![vec![0x84, 0x0A, 0, 0x0E, 0x10, 0, 0, 60, 0, 0, 60, 0, 0, 60]],
        ),
    );
    emu.lock().nodes.insert(2, short);
    emu.lock().nodes.insert(3, turned);
    let (d, mut ev) = start_with(&emu, Vec::new()).await;
    let mut done = std::collections::BTreeSet::new();
    wait_for(&mut ev, "both interviews", Duration::from_secs(20), |e| {
        if let Event::InterviewCompleted { node_id } = e {
            done.insert(*node_id);
        }
        done.len() == 2
    })
    .await;
    // Node 3 names this controller and keeps its interval.
    let n = emu.node(3).unwrap();
    assert_eq!((n.wake_up_target, n.wake_up_interval), (1, 3600));
    d.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hails_in_a_row_read_a_node_once() {
    let emu = Emulator::new(0x0BAD_F00D);
    emu.lock()
        .nodes
        .insert(2, VNode::new(2, true, 0x10, 0x01, &[0x25, 0x82]));
    let (d, mut ev) = start_with(&emu, Vec::new()).await;
    wait_for(&mut ev, "the interview", Duration::from_secs(20), |e| {
        matches!(e, Event::InterviewCompleted { node_id: 2 })
    })
    .await;
    let sent = || {
        d.with_node(2, |n| n.stats.commands_tx)
            .expect("node 2 is in the network")
    };
    let before = sent();
    emu.node_sends(2, 0, &[0x82, 0x01]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let one = sent() - before;
    assert!(one >= 1, "a hail reads the node");
    for _ in 0..20 {
        emu.node_sends(2, 0, &[0x82, 0x01]);
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(sent() - before, one, "20 more hails are one read, later");
    // The last state is not missed.
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(sent() - before, 2 * one);
    d.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_security_class_the_node_has_outlives_a_missed_answer() {
    let emu = Emulator::new(0x0BAD_F00D);
    // The emulator's node does not answer the question for a nonce: the answer is lost.
    for id in [2u16, 3] {
        emu.lock()
            .nodes
            .insert(id, VNode::new(id, true, 0x10, 0x01, &[0x25, 0x9F, 0x98]));
    }
    let known = |id: u16, class: &str| {
        let mut n = zwsm_driver::Node::new(id).to_cache();
        n.security_classes = [
            "S2_AccessControl",
            "S2_Authenticated",
            "S2_Unauthenticated",
            "S0_Legacy",
        ]
        .into_iter()
        .map(|c| (c.to_string(), c == class))
        .collect();
        n
    };
    let cached = vec![known(2, "S2_Unauthenticated"), known(3, "S0_Legacy")];
    let (d, mut ev) = start_with(&emu, cached).await;
    let mut failed = std::collections::BTreeSet::new();
    wait_for(&mut ev, "both interviews fail", Duration::from_secs(30), |e| {
        match e {
            Event::InterviewCompleted { node_id } => panic!("node {node_id} went on in the clear"),
            Event::InterviewFailed { node_id, .. } => {
                failed.insert(*node_id);
            }
            _ => {}
        }
        failed.len() == 2
    })
    .await;
    for (id, class) in [(2, "S2_Unauthenticated"), (3, "S0_Legacy")] {
        let n = d.node(id).unwrap();
        assert_eq!(n.cache.security_classes.get(class), Some(&true), "node {id}");
    }
    d.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_controller_that_does_not_start_is_tried_again() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zwsm_proto::frame::{ACK, DataFrame, FrameType};
    let emu = Emulator::demo();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = emu.clone();
    // It answers only once the test listens: the failure cannot come before that.
    let (listening, listened) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        listened.await.unwrap();
        // The first time it answers the first question with nothing in it, and stays connected.
        let (mut s, _) = listener.accept().await.unwrap();
        let mut b = [0u8; 64];
        while s.read(&mut b).await.unwrap() < 5 {}
        s.write_all(&[ACK]).await.unwrap();
        let empty = DataFrame {
            frame_type: FrameType::Response,
            function: 0x07,
            payload: Vec::new(),
        };
        s.write_all(&empty.encode().unwrap()).await.unwrap();
        let hold = tokio::spawn(async move { while s.read(&mut b).await.is_ok_and(|n| n > 0) {} });
        served.serve(listener).await;
        hold.abort();
    });
    let opts = DriverOptions::new(PortSpec::Tcp {
        address: addr.to_string(),
    });
    let d = Driver::start(opts, Vec::new()).unwrap();
    let mut ev = d.subscribe();
    listening.send(()).unwrap();
    wait_for(&mut ev, "the failure", Duration::from_secs(10), |e| {
        matches!(
            e,
            Event::ControllerState {
                state: zwsm_driver::ControllerState::Failed,
                detail: Some(_)
            }
        )
    })
    .await;
    assert!(
        d.wait_ready(Duration::from_secs(10)).await,
        "it was not tried again"
    );
    d.stop();
}
