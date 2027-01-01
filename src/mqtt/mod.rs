//! The MQTT gateway, as zeesm runs it: one broker session per network, each under the
//! network's own base topic `B` (`[mqtt].base_topics`, default `zwsm/<network>`) with client ID
//! `<name>-<network>`; networks in `[mqtt].excluded_networks` have no session and no topics.
//! A network that stops says so (offline) and disconnects cleanly; one that is removed,
//! excluded or moved to another base topic first clears its retained topics.
//!
//! Under `B` the topics are zwave-js-ui's, so that installations moving from it keep theirs
//! (with `B` set to its prefix, `zwave`): values are published retained as
//! `B/[location/]<name or nodeID_n>/<cc>/<endpoint>/<property>[/<key>]` and written through the
//! same topic with `/set`; node status on `<node topic>/status`; the gateway's status (also the
//! last will) on `B/_CLIENTS/ZWAVE_GATEWAY-<name>/status`; the API on
//! `B/_CLIENTS/ZWAVE_GATEWAY-<name>/api/<method>/set`, answered on `.../api/<method>`. The
//! network itself: `B/driver/status` and `B/driver/inclusion` (retained `true`/`false`), and
//! the commands `B/driver/inclusion/set`, `B/driver/restart/set`, `B/driver/rebuild_routes/set`
//! that its Home Assistant bridge device sends.

mod client;
mod discovery;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rumqttc::QoS;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};
use zwsm_driver::cc::set_value;
use zwsm_driver::inclusion::{InclusionEvent, Strategy};
use zwsm_driver::{Driver, Event, Node, NodeStatus};
use zwsm_proto::value::ValueId;

use crate::app::{App, Change, Net};
use crate::config::MqttConfig;
use client::{Client, MqttError, Prepared};
use discovery::Where;

/// The outbound byte budget of all sessions together (the connector holds every payload
/// against it).
const OUTBOUND_BYTES: usize = 4 * 1024 * 1024;
/// Inbound publications waiting for a session at most; more are dropped with a warning.
const INBOUND_QUEUE: usize = 64;
/// How long a session that ends may take to say so and disconnect.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// A network's inclusion window opened from MQTT.
const INCLUSION_WINDOW: Duration = Duration::from_secs(60);

/// zwave-js-ui's topic part cleaning: spaces to `_`, then only letters, digits, `-`, `_`,
/// Latin-1 letters and `/` are kept.
pub fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .filter(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '/')
                || ('\u{C0}'..='\u{FF}').contains(c) && *c != '\u{D7}' && *c != '\u{F7}'
        })
        .collect()
}

fn remove_slash(s: &str) -> String {
    s.replace('/', "_")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// How a session is asked to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Run,
    /// The network stopped (or has a new driver): offline, retained topics stay.
    Stop,
    /// The network is gone from MQTT here: its retained topics are cleared.
    Clear,
}

/// Aborts a task when dropped, so that no helper task outlives its session.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Session {
    net: Arc<Net>,
    base: String,
    end: watch::Sender<End>,
    task: JoinHandle<()>,
}

/// Runs one session per running network that publishes over MQTT, and follows networks as
/// they start, stop, change and go.
pub async fn run(app: Arc<App>) {
    let outbound = Arc::new(Semaphore::new(OUTBOUND_BYTES));
    let mut changes = app.subscribe();
    let mut sessions: HashMap<String, Session> = HashMap::new();
    loop {
        let config = app.config();
        let wanted: HashMap<String, (Arc<Net>, String)> = app
            .nets()
            .into_iter()
            .filter(|n| config.mqtt_publishes(&n.id))
            .map(|n| (n.id.clone(), (n.clone(), config.mqtt_base(&n.id))))
            .collect();
        // Sessions that no longer fit end first, so that a network's next session (with the
        // same client ID) never races its last one.
        let mut ending = Vec::new();
        sessions.retain(|id, s| {
            let end = match wanted.get(id) {
                Some((net, base)) if Arc::ptr_eq(net, &s.net) && *base == s.base && !s.task.is_finished() => {
                    return true;
                }
                Some((_, base)) if *base != s.base => End::Clear,
                Some(_) => End::Stop,
                None if config.network(id).is_none() || !config.mqtt_publishes(id) => End::Clear,
                None => End::Stop,
            };
            s.end.send_replace(end);
            ending.push(std::mem::replace(&mut s.task, tokio::spawn(async {})));
            false
        });
        for t in ending {
            let _ = tokio::time::timeout(CLOSE_WAIT * 2, t).await;
        }
        for (id, (net, base)) in wanted {
            if sessions.contains_key(&id) {
                continue;
            }
            let (end, end_rx) = watch::channel(End::Run);
            let task = tokio::spawn(network_loop(
                app.clone(),
                net.clone(),
                base.clone(),
                end_rx,
                outbound.clone(),
            ));
            sessions.insert(id, Session { net, base, end, task });
        }
        // A controller's state alone changes no session: wait for something that may.
        loop {
            match changes.recv().await {
                Ok(Change::State(_)) => continue,
                Ok(Change::Started(_) | Change::Stopped(_) | Change::Listed(_))
                | Err(broadcast::error::RecvError::Lagged(_)) => break,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}

/// One network's session, connected again after errors until it is asked to end.
async fn network_loop(
    app: Arc<App>,
    net: Arc<Net>,
    base: String,
    mut end: watch::Receiver<End>,
    outbound: Arc<Semaphore>,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        match session(&app, &net, &base, &mut end, outbound.clone()).await {
            Ok(()) => return,
            Err(e) => warn!(network = %net.id, error = %e, "MQTT session ended; retrying in {:?}", backoff),
        }
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            _ = end.wait_for(|e| *e != End::Run) => return,
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

enum Inbound {
    Connected,
    Publish(client::Publish),
    Lost(String),
}

struct Gateway {
    app: Arc<App>,
    net: Arc<Net>,
    cfg: MqttConfig,
    base: String,
    /// The gateway's name in `B/_CLIENTS/<client_id>`.
    client_id: String,
    /// `B/_CLIENTS/<client_id>/status`, also the last will.
    status_topic: String,
    retain: bool,
    payload_kind: String,
    /// `<value topic>/set` → the value it writes.
    set_topics: HashMap<String, (u16, ValueId)>,
    /// Discovery topics published, per node: what to delete when entities go away.
    discovery: HashMap<u16, HashSet<String>>,
    /// When to publish everything again after Home Assistant came online.
    republish_at: Option<Instant>,
    /// The `B/driver/status` last published: a state change that leaves it as it was (the
    /// steps of a restart) publishes nothing.
    driver_status: Option<bool>,
}

async fn session(
    app: &Arc<App>,
    net: &Arc<Net>,
    base: &str,
    end: &mut watch::Receiver<End>,
    outbound: Arc<Semaphore>,
) -> Result<(), MqttError> {
    let cfg = app.mqtt.clone();
    let prepared = Prepared::new(&cfg)?;
    let name = sanitize(&cfg.name);
    let client_id = format!("ZWAVE_GATEWAY-{name}");
    let status_topic = format!("{base}/_CLIENTS/{client_id}/status");
    let will = json!({ "value": false, "time": now_ms() }).to_string();
    let (client, mut events_loop) = client::connect(
        &prepared,
        &format!("{name}-{}", net.id),
        &status_topic,
        &will,
        outbound,
    );
    let (tx, mut rx) = mpsc::channel::<Inbound>(INBOUND_QUEUE);
    // The event loop must be polled for anything to move; it reconnects after an error.
    let network = net.id.clone();
    let _poller = AbortOnDrop(tokio::spawn(async move {
        let mut delay = Duration::from_secs(1);
        loop {
            match events_loop.poll().await {
                Ok(client::Event::Connected) => {
                    delay = Duration::from_secs(1);
                    if tx.send(Inbound::Connected).await.is_err() {
                        return;
                    }
                }
                Ok(client::Event::Publish(p)) => {
                    if tx.try_send(Inbound::Publish(p)).is_err() {
                        warn!(%network, "MQTT inbound queue full; a message was dropped");
                    }
                }
                Ok(client::Event::Other) => {}
                Err(e) => {
                    let _ = tx.send(Inbound::Lost(e.to_string())).await;
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(60));
                }
            }
        }
    }));
    let mut gw = Gateway {
        app: app.clone(),
        net: net.clone(),
        retain: cfg.retain,
        payload_kind: cfg.payload.clone(),
        cfg,
        base: base.to_string(),
        client_id,
        status_topic,
        set_topics: HashMap::new(),
        discovery: HashMap::new(),
        republish_at: None,
        driver_status: None,
    };
    let mut events = net.driver.subscribe();
    let mut connected = false;
    let result = loop {
        let republish = gw.republish_at;
        tokio::select! {
            m = rx.recv() => match m {
                Some(Inbound::Connected) => {
                    info!(network = %net.id, base = %gw.base, "MQTT connected");
                    connected = true;
                    gw.on_connect(&client).await;
                }
                Some(Inbound::Publish(p)) => gw.on_publish(&client, p).await,
                Some(Inbound::Lost(e)) => {
                    if connected {
                        warn!(network = %net.id, error = %e, "MQTT connection lost");
                    } else {
                        debug!(network = %net.id, error = %e, "MQTT connection failed");
                    }
                    connected = false;
                }
                None => break Ok(()),
            },
            e = events.recv() => match e {
                Ok(ev) => if connected { gw.on_event(&client, ev).await },
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    warn!(network = %net.id, missed = n, "MQTT gateway fell behind; publishing everything again");
                    if connected {
                        gw.publish_all(&client).await;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break Ok(()),
            },
            _ = async {
                match republish {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                gw.republish_at = None;
                if connected {
                    gw.discovery.clear();
                    gw.publish_all(&client).await;
                }
            }
            how = async { end.wait_for(|e| *e != End::Run).await.map(|e| *e).unwrap_or(End::Stop) } => {
                if connected {
                    match how {
                        End::Clear => gw.clear(&client).await,
                        _ => gw.offline(&client).await,
                    }
                    if client.disconnect().await.is_ok() {
                        let mut c = client.connection();
                        let _ = tokio::time::timeout(CLOSE_WAIT, c.wait_for(|s| !s.ready)).await;
                    }
                } else if how == End::Clear {
                    warn!(network = %net.id, base = %gw.base, "MQTT is not connected; this network's retained topics stay on the broker");
                }
                return Ok(());
            }
        }
    };
    let _ = client.disconnect().await;
    result
}

impl Gateway {
    fn place(&self) -> Where<'_> {
        Where {
            network: &self.net.id,
            home: self.net.home_id(),
            base: &self.base,
            client_id: &self.client_id,
            dprefix: &self.cfg.discovery_prefix,
        }
    }

    fn api_topic(&self, method: &str) -> String {
        format!("{}/_CLIENTS/{}/api/{method}", self.base, self.client_id)
    }

    fn node_topic(&self, n: &Node) -> String {
        let cfg = &self.cfg;
        let mut parts = Vec::new();
        if let Some(loc) = n
            .cache
            .location
            .as_deref()
            .filter(|l| !l.is_empty() && !cfg.ignore_location)
        {
            parts.push(sanitize(loc));
        }
        let name = match n
            .cache
            .name
            .as_deref()
            .filter(|s| !s.is_empty() && cfg.node_names)
        {
            Some(name) => sanitize(name),
            None if cfg.node_names => format!("nodeID_{}", n.id()),
            None => n.id().to_string(),
        };
        parts.push(name);
        format!("{}/{}", self.base, parts.join("/"))
    }

    fn value_topic(&self, n: &Node, vid: &ValueId) -> String {
        let mut t = format!(
            "{}/{}/{}/{}",
            self.node_topic(n),
            vid.command_class,
            vid.endpoint,
            sanitize(&remove_slash(&vid.property.to_string()))
        );
        if let Some(k) = &vid.property_key {
            t.push('/');
            t.push_str(&sanitize(&remove_slash(&k.to_string())));
        }
        t
    }

    fn value_payload(&self, n: &Node, vid: &ValueId, value: &Value, updated: u64) -> String {
        match self.payload_kind.as_str() {
            "raw" => match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
            "value" => {
                let meta = n.metadata(vid);
                json!({
                    "id": format!("{}-{}", n.id(), vid.short()),
                    "nodeId": n.id(),
                    "commandClass": vid.command_class,
                    "commandClassName": zwsm_proto::cc::spec::cc_name(vid.command_class),
                    "endpoint": vid.endpoint,
                    "property": vid.property,
                    "propertyKey": vid.property_key,
                    "type": meta.map(|m| m.value_type),
                    "readable": meta.map(|m| m.readable),
                    "writeable": meta.map(|m| m.writeable),
                    "label": meta.and_then(|m| m.label.clone()),
                    "unit": meta.and_then(|m| m.unit.clone()),
                    "value": value,
                    "lastUpdate": updated,
                })
                .to_string()
            }
            _ => json!({ "time": updated, "value": value }).to_string(),
        }
    }

    async fn publish(&self, client: &Client, topic: String, payload: String, retain: bool) {
        if let Err(e) = client
            .publish(topic.clone(), QoS::AtLeastOnce, retain, payload)
            .await
        {
            debug!(%topic, error = %e, "MQTT publication failed");
        }
    }

    async fn on_connect(&mut self, client: &Client) {
        // A new connection (the broker may have lost its retained messages): publish anew.
        self.driver_status = None;
        let b = self.base.clone();
        let id = self.client_id.clone();
        for topic in [
            format!("{b}/+/+/+/+/set"),
            format!("{b}/+/+/+/+/+/set"),
            format!("{b}/+/+/+/+/+/+/set"),
            format!("{b}/_CLIENTS/{id}/api/+/set"),
            format!("{b}/driver/+/set"),
        ] {
            if let Err(e) = client.subscribe(topic, QoS::AtLeastOnce).await {
                warn!(error = %e, "MQTT subscription failed");
            }
        }
        if self.cfg.ha_discovery {
            let _ = client
                .subscribe(format!("{}/status", self.cfg.discovery_prefix), QoS::AtLeastOnce)
                .await;
        }
        self.publish(
            client,
            self.status_topic.clone(),
            json!({ "value": true, "time": now_ms() }).to_string(),
            true,
        )
        .await;
        self.publish(
            client,
            format!("{b}/_CLIENTS/{id}/version"),
            json!({ "value": env!("CARGO_PKG_VERSION"), "time": now_ms() }).to_string(),
            true,
        )
        .await;
        self.publish_all(client).await;
    }

    /// `B/driver/status`, when it differs from what this connection published last.
    async fn publish_driver_status(&mut self, client: &Client) {
        let ready = self.net.driver.is_ready();
        self.put_driver_status(client, ready).await;
    }

    async fn put_driver_status(&mut self, client: &Client, ready: bool) {
        if self.driver_status == Some(ready) {
            return;
        }
        self.driver_status = Some(ready);
        self.publish(
            client,
            format!("{}/driver/status", self.base),
            ready.to_string(),
            true,
        )
        .await;
    }

    async fn publish_inclusion(&self, client: &Client, on: bool) {
        self.publish(
            client,
            format!("{}/driver/inclusion", self.base),
            on.to_string(),
            true,
        )
        .await;
    }

    /// Everything: the network's status and bridge device, each node's status, values and
    /// discovery.
    async fn publish_all(&mut self, client: &Client) {
        self.publish_driver_status(client).await;
        self.publish_inclusion(client, self.net.driver.inclusion_active())
            .await;
        if self.cfg.ha_discovery {
            for (topic, config) in discovery::bridge(&self.place(), self.net.title()) {
                self.publish(client, topic, config.to_string(), true).await;
            }
        }
        for id in self.net.driver.node_ids() {
            self.publish_node(client, id).await;
        }
    }

    async fn publish_node(&mut self, client: &Client, id: u16) {
        let Some(n) = self.net.driver.node(id) else { return };
        if n.is_controller() && id == self.net.driver.controller().own_node_id {
            return;
        }
        self.publish_status(client, &n).await;
        let values: Vec<(ValueId, Value, u64, bool)> = n
            .values
            .iter()
            .filter_map(|(vid, s)| {
                let meta = s.metadata.as_ref()?;
                Some((vid.clone(), s.value.clone()?, s.updated_ms, meta.writeable))
            })
            .collect();
        for (vid, value, updated, writeable) in values {
            let topic = self.value_topic(&n, &vid);
            if writeable {
                self.set_topics.insert(format!("{topic}/set"), (id, vid.clone()));
            }
            let payload = self.value_payload(&n, &vid, &value, updated);
            self.publish(client, topic, payload, self.retain).await;
        }
        // Writeable values without a value yet can be set too.
        for (vid, s) in &n.values {
            if s.metadata.as_ref().is_some_and(|m| m.writeable) {
                self.set_topics
                    .insert(format!("{}/set", self.value_topic(&n, vid)), (id, vid.clone()));
            }
        }
        if self.cfg.ha_discovery {
            self.publish_discovery(client, &n).await;
        }
    }

    async fn publish_status(&self, client: &Client, n: &Node) {
        let available = !matches!(n.status, NodeStatus::Dead);
        let payload = if self.payload_kind == "raw" {
            available.to_string()
        } else {
            json!({ "time": now_ms(), "value": available, "status": n.status.label(), "nodeId": n.id() })
                .to_string()
        };
        self.publish(client, format!("{}/status", self.node_topic(n)), payload, true)
            .await;
    }

    async fn publish_discovery(&mut self, client: &Client, n: &Node) {
        let node_topic = self.node_topic(n);
        let entities = discovery::entities(n, &self.place(), &|vid| self.value_topic(n, vid), &node_topic);
        let mut topics = HashSet::new();
        for (topic, payload) in entities {
            self.publish(client, topic.clone(), payload.to_string(), true)
                .await;
            topics.insert(topic);
        }
        // Entities that went away are deleted (an empty retained message).
        let old = self.discovery.insert(n.id(), topics.clone()).unwrap_or_default();
        for gone in old.difference(&topics) {
            self.publish(client, gone.clone(), String::new(), true).await;
        }
    }

    async fn remove_node(&mut self, client: &Client, id: u16) {
        if let Some(topics) = self.discovery.remove(&id) {
            for t in topics {
                self.publish(client, t, String::new(), true).await;
            }
        }
        self.set_topics.retain(|_, (n, _)| *n != id);
    }

    /// The network stopped: offline, as the last will would say.
    async fn offline(&mut self, client: &Client) {
        self.put_driver_status(client, false).await;
        self.publish(
            client,
            self.status_topic.clone(),
            json!({ "value": false, "time": now_ms() }).to_string(),
            true,
        )
        .await;
    }

    /// The network leaves MQTT here: every retained topic it has is cleared, its availability
    /// last.
    async fn clear(&mut self, client: &Client) {
        info!(network = %self.net.id, base = %self.base, "clearing the network's retained MQTT topics");
        let place = self.place();
        let mut topics: Vec<String> = Vec::new();
        for (topic, _) in discovery::bridge(&place, self.net.title()) {
            topics.push(topic);
        }
        for id in self.net.driver.node_ids() {
            let Some(n) = self.net.driver.node(id) else {
                continue;
            };
            let node_topic = self.node_topic(&n);
            for (topic, _) in discovery::entities(&n, &place, &|vid| self.value_topic(&n, vid), &node_topic) {
                topics.push(topic);
            }
            for (vid, s) in &n.values {
                if s.metadata.is_some() {
                    topics.push(self.value_topic(&n, vid));
                }
            }
            topics.push(format!("{node_topic}/status"));
        }
        topics.extend(self.discovery.drain().flat_map(|(_, t)| t));
        topics.push(format!("{}/driver/inclusion", self.base));
        topics.push(format!("{}/_CLIENTS/{}/version", self.base, self.client_id));
        topics.push(format!("{}/driver/status", self.base));
        topics.push(self.status_topic.clone());
        let mut seen = HashSet::new();
        for t in topics {
            if seen.insert(t.clone()) {
                self.publish(client, t, String::new(), true).await;
            }
        }
    }

    async fn on_event(&mut self, client: &Client, ev: Event) {
        match ev {
            Event::ValueUpdated {
                node_id,
                value_id,
                new_value,
                ..
            } => {
                let Some(n) = self.net.driver.node(node_id) else {
                    return;
                };
                if n.metadata(&value_id).is_none() {
                    return;
                }
                let topic = self.value_topic(&n, &value_id);
                if n.metadata(&value_id).is_some_and(|m| m.writeable) {
                    self.set_topics
                        .insert(format!("{topic}/set"), (node_id, value_id.clone()));
                }
                let updated = n
                    .values
                    .get(&value_id)
                    .map(|s| s.updated_ms)
                    .unwrap_or_else(now_ms);
                let payload = self.value_payload(&n, &value_id, &new_value, updated);
                self.publish(client, topic, payload, self.retain).await;
            }
            Event::ValueNotification {
                node_id,
                value_id,
                value,
            } => {
                let Some(n) = self.net.driver.node(node_id) else {
                    return;
                };
                let topic = self.value_topic(&n, &value_id);
                let payload = self.value_payload(&n, &value_id, &value, now_ms());
                // An event is not a state: not retained.
                self.publish(client, topic, payload, false).await;
            }
            Event::NodeStatus { node_id, .. } => {
                if let Some(n) = self.net.driver.node(node_id) {
                    self.publish_status(client, &n).await;
                }
            }
            Event::NodeReady { node_id }
            | Event::InterviewCompleted { node_id }
            | Event::NodeAdded { node_id } => {
                self.publish_node(client, node_id).await;
            }
            Event::MetadataUpdated {
                node_id,
                value_id,
                metadata,
            } => {
                if metadata.writeable
                    && let Some(n) = self.net.driver.node(node_id)
                {
                    self.set_topics.insert(
                        format!("{}/set", self.value_topic(&n, &value_id)),
                        (node_id, value_id),
                    );
                }
            }
            Event::NodeRemoved { node_id, .. } => self.remove_node(client, node_id).await,
            Event::DriverReady => {
                // A controller ready again may be another one (another home ID): all again.
                self.discovery.clear();
                self.publish_all(client).await;
            }
            Event::ControllerState { .. } => self.publish_driver_status(client).await,
            Event::Inclusion { state } => {
                let on = match state {
                    InclusionEvent::Started { .. } => Some(true),
                    InclusionEvent::Stopped
                    | InclusionEvent::Failed { .. }
                    | InclusionEvent::NodeAdded { .. } => Some(false),
                    _ => None,
                };
                if let Some(on) = on {
                    self.publish_inclusion(client, on).await;
                }
            }
            Event::Notification {
                node_id,
                endpoint,
                command_class,
                args,
            } => {
                if let Some(n) = self.net.driver.node(node_id) {
                    let topic = format!(
                        "{}/{}/{}/notification",
                        self.node_topic(&n),
                        command_class,
                        endpoint
                    );
                    self.publish(
                        client,
                        topic,
                        json!({ "time": now_ms(), "value": args }).to_string(),
                        false,
                    )
                    .await;
                }
            }
            _ => {}
        }
    }

    async fn on_publish(&mut self, client: &Client, p: client::Publish) {
        if self.cfg.ha_discovery && p.topic == format!("{}/status", self.cfg.discovery_prefix) {
            // A retained birth message is old news: everything was published on connecting.
            if p.payload == b"online" && !p.retain {
                // A little later and spread out, so that Home Assistant has subscribed and many
                // gateways do not all publish at once.
                let mut r = [0u8; 2];
                let _ = getrandom::fill(&mut r);
                let delay = Duration::from_millis(2000 + u64::from(u16::from_le_bytes(r)) % 5000);
                info!(network = %self.net.id, "Home Assistant came online; publishing discovery again in {:?}", delay);
                self.republish_at = Some(Instant::now() + delay);
            }
            return;
        }
        if p.retain {
            // A command the broker kept is old, and comes again at every connection: never act
            // on it.
            return;
        }
        let api_prefix = format!("{}/_CLIENTS/{}/api/", self.base, self.client_id);
        if let Some(rest) = p.topic.strip_prefix(&api_prefix) {
            if let Some(method) = rest.strip_suffix("/set") {
                let req: Value = serde_json::from_slice(&p.payload).unwrap_or(Value::Null);
                let args = req.get("args").cloned().unwrap_or(Value::Array(Vec::new()));
                let (success, message, result) = match self.api(method, &args).await {
                    Ok(r) => (true, "Success".to_string(), r),
                    Err(e) => (false, e, Value::Null),
                };
                let reply = json!({ "success": success, "message": message, "result": result, "args": args, "origin": req });
                self.publish(client, self.api_topic(method), reply.to_string(), false)
                    .await;
            }
            return;
        }
        if let Some(cmd) = p
            .topic
            .strip_prefix(&format!("{}/driver/", self.base))
            .and_then(|r| r.strip_suffix("/set"))
        {
            self.driver_command(cmd, &p.payload);
            return;
        }
        let Some((node, vid)) = self.set_topics.get(&p.topic).cloned() else {
            debug!(topic = %p.topic, "MQTT write to an unknown value");
            return;
        };
        let parsed: Value = serde_json::from_slice(&p.payload)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&p.payload).into_owned()));
        let (value, options) = match &parsed {
            Value::Object(o) if o.contains_key("value") => (o["value"].clone(), o.get("options").cloned()),
            other => (other.clone(), None),
        };
        let value = coerce(&self.net.driver, node, &vid, value);
        let d = self.net.driver.clone();
        let opts = crate::api::set_options(options.as_ref());
        // Writes run on their own so that a slow node does not hold up other messages.
        tokio::spawn(async move {
            if let Err(e) = set_value(&d, node, &vid, &value, &opts).await {
                warn!(node, value = %vid.short(), error = %e, "MQTT write failed");
            }
        });
    }

    /// The bridge device's commands. Each runs on its own: a restart ends this session.
    fn driver_command(&self, cmd: &str, payload: &[u8]) {
        let text = String::from_utf8_lossy(payload).trim().to_ascii_lowercase();
        let net = self.net.clone();
        match cmd {
            "inclusion" => {
                let on = matches!(text.as_str(), "true" | "on" | "1");
                tokio::spawn(async move {
                    let r = if on {
                        net.driver
                            .begin_inclusion(Strategy::Default, INCLUSION_WINDOW)
                            .await
                    } else {
                        net.driver.stop_inclusion().await
                    };
                    if let Err(e) = r {
                        warn!(network = %net.id, error = %e, "MQTT inclusion request failed");
                    }
                });
            }
            "restart" => {
                let app = self.app.clone();
                tokio::spawn(async move {
                    info!(network = %net.id, "restarting the network (MQTT request)");
                    if let Err(e) = app.restart_network(&net.id).await {
                        warn!(network = %net.id, error = %e, "the network did not restart");
                    }
                });
            }
            "rebuild_routes" => {
                tokio::spawn(async move { net.driver.rebuild_routes().await });
            }
            other => debug!(network = %self.net.id, command = other, "unknown MQTT network command"),
        }
    }

    /// zwave-js-ui's API methods (the ones zwsm implements).
    async fn api(&self, method: &str, args: &Value) -> Result<Value, String> {
        let d = &self.net.driver;
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        let node_arg = |i: usize| {
            arg(i)
                .as_u64()
                .map(|n| n as u16)
                .ok_or_else(|| "a node ID is needed".to_string())
        };
        match method {
            "getNodes" => Ok(Value::Array(
                d.node_ids()
                    .into_iter()
                    .filter_map(|id| d.with_node(id, crate::api::node_summary))
                    .collect(),
            )),
            "getInfo" => Ok(
                json!({ "controller": d.controller(), "state": d.controller_state(), "network": self.net.id }),
            ),
            "writeValue" | "setValue" => {
                let v = arg(0);
                let node = v["nodeId"].as_u64().ok_or("valueId.nodeId is needed")? as u16;
                let vid: ValueId =
                    serde_json::from_value(v.clone()).map_err(|e| format!("invalid valueId: {e}"))?;
                let opts = crate::api::set_options(args.get(2));
                let r = set_value(d, node, &vid, &arg(1), &opts)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(r))
            }
            "pingNode" => Ok(json!(d.ping(node_arg(0)?).await)),
            "refreshValues" | "refreshInfo" => {
                let n = node_arg(0)?;
                if method == "refreshInfo" {
                    d.reinterview(n).await.map_err(|e| e.to_string())?;
                } else {
                    let d2 = d.clone();
                    tokio::spawn(async move { d2.refresh_node(n).await });
                }
                Ok(json!(true))
            }
            "startInclusion" => {
                let strategy = match arg(0).as_u64() {
                    Some(2) => Strategy::Insecure,
                    Some(3) => Strategy::SecurityS0,
                    Some(4) => Strategy::SecurityS2,
                    _ => Strategy::Default,
                };
                d.begin_inclusion(strategy, INCLUSION_WINDOW)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            "stopInclusion" => d
                .stop_inclusion()
                .await
                .map(|_| json!(true))
                .map_err(|e| e.to_string()),
            "startExclusion" => d
                .begin_exclusion(INCLUSION_WINDOW)
                .await
                .map(|_| json!(true))
                .map_err(|e| e.to_string()),
            "stopExclusion" => d
                .stop_exclusion()
                .await
                .map(|_| json!(true))
                .map_err(|e| e.to_string()),
            "removeFailedNode" => d
                .remove_failed_node(node_arg(0)?)
                .await
                .map(|_| json!(true))
                .map_err(|e| e.to_string()),
            "rebuildNodeRoutes" | "healNode" => d
                .rebuild_node_routes(node_arg(0)?)
                .await
                .map(|r| json!(r))
                .map_err(|e| e.to_string()),
            "beginRebuildingRoutes" | "beginHealingNetwork" => {
                let d2 = d.clone();
                tokio::spawn(async move { d2.rebuild_routes().await });
                Ok(json!(true))
            }
            "getAssociations" => {
                let a = arg(0);
                let n = a["nodeId"].as_u64().ok_or("nodeId is needed")? as u16;
                let ep = a["endpoint"].as_u64().unwrap_or(0) as u8;
                Ok(json!(d.association_groups(n, ep)))
            }
            "addAssociations" | "removeAssociations" => {
                let a = arg(0);
                let n = a["nodeId"].as_u64().ok_or("nodeId is needed")? as u16;
                let ep = a["endpoint"].as_u64().unwrap_or(0) as u8;
                let group = arg(1).as_u64().ok_or("a group is needed")? as u8;
                let targets: Vec<zwsm_driver::cc::association::Target> =
                    serde_json::from_value(arg(2)).map_err(|e| format!("invalid targets: {e}"))?;
                d.change_associations(n, ep, group, &targets, method == "removeAssociations")
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            "setNodeName" | "setNodeLocation" => {
                let n = node_arg(0)?;
                let text = arg(1).as_str().unwrap_or("").to_string();
                if method == "setNodeName" {
                    d.set_node_name(n, &text).await.map_err(|e| e.to_string())?;
                } else {
                    d.set_node_location(n, &text).await.map_err(|e| e.to_string())?;
                }
                Ok(json!(true))
            }
            other => Err(format!("unknown API method {other}")),
        }
    }
}

/// A text payload ("true", "42") becomes the value's type.
fn coerce(driver: &Driver, node: u16, vid: &ValueId, v: Value) -> Value {
    let Value::String(s) = &v else { return v };
    let kind = driver
        .with_node(node, |n| n.metadata(vid).map(|m| m.value_type))
        .flatten();
    use zwsm_proto::value::ValueType as T;
    match kind {
        Some(T::Boolean) => match s.to_ascii_lowercase().as_str() {
            "true" | "on" | "1" => Value::Bool(true),
            "false" | "off" | "0" => Value::Bool(false),
            _ => v,
        },
        Some(T::Number) => s.trim().parse::<f64>().map(|x| json!(x)).unwrap_or(v),
        _ => serde_json::from_str(s).unwrap_or(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_the_broker_kept_is_not_carried_out() {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = format!("tcp://{}", listener.local_addr().unwrap());
        tokio::spawn(zwsm_emulator::Emulator::new(0x0BAD_F00D).serve(listener));
        let mut config = crate::config::Config::default();
        config
            .networks
            .push(crate::config::NetworkConfig::new("home", "Home", &port));
        let app = App::start(config, dir.path().join("zwsm.toml"), dir.path().to_path_buf())
            .await
            .unwrap();
        let net = app.net("home").unwrap();
        assert!(net.driver.wait_ready(Duration::from_secs(15)).await);
        // A client that never reaches a broker: what the gateway does with a message is asked.
        let cfg = MqttConfig {
            url: "mqtt://127.0.0.1:1".into(),
            ..MqttConfig::default()
        };
        let (client, _events) = client::connect(
            &Prepared::new(&cfg).unwrap(),
            "test",
            "zwsm/home/status",
            "",
            Arc::new(Semaphore::new(OUTBOUND_BYTES)),
        );
        let mut gw = Gateway {
            app: app.clone(),
            net: net.clone(),
            retain: true,
            payload_kind: cfg.payload.clone(),
            cfg,
            base: "zwsm/home".into(),
            client_id: "ZWAVE_GATEWAY-zwsm".into(),
            status_topic: "zwsm/home/status".into(),
            set_topics: HashMap::new(),
            discovery: HashMap::new(),
            republish_at: None,
            driver_status: None,
        };
        let command = |retain: bool| client::Publish {
            topic: "zwsm/home/_CLIENTS/ZWAVE_GATEWAY-zwsm/api/startInclusion/set".into(),
            payload: b"{\"args\":[]}".to_vec(),
            retain,
        };
        gw.on_publish(&client, command(true)).await;
        assert!(
            !net.driver.inclusion_active(),
            "an old command opened the network"
        );
        gw.on_publish(&client, command(false)).await;
        assert!(net.driver.inclusion_active(), "a new one does");
        app.shutdown().await;
    }

    #[test]
    fn topics_are_cleaned_as_zwave_js_ui_does() {
        assert_eq!(sanitize("Living room"), "Living_room");
        assert_eq!(sanitize("Air temperature"), "Air_temperature");
        assert_eq!(sanitize("Motion sensor status"), "Motion_sensor_status");
        assert_eq!(sanitize("a+b#c"), "abc");
        assert_eq!(remove_slash("Door/Window"), "Door_Window");
    }
}
