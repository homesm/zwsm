//! The MQTT connector, from zeesm (`src/mqtt_client.rs`, the same authors and licence): one
//! bounded client over MQTT 3.1.1 or 5. Every publication holds a share of a byte budget until
//! the broker library has let go of it, so a slow broker cannot grow memory; a broker that
//! claims a stored session for a clean session is disconnected.

use std::sync::Arc;
use std::time::Duration;

use rumqttc::{QoS, TlsConfiguration, Transport};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::MqttConfig;

/// A publication's topic and payload at most.
pub const PACKET_BYTES: usize = 256 * 1024;

#[derive(Debug)]
pub struct MqttError(pub String);

impl std::fmt::Display for MqttError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MqttError {}

type Result<T> = std::result::Result<T, MqttError>;

fn err(s: impl Into<String>) -> MqttError {
    MqttError(s.into())
}

/// The broker answered a clean-session connection as if it kept a session: the connection is
/// closed and retried with the usual backoff.
fn stale_session() -> MqttError {
    tracing::warn!("MQTT broker reported a stored session for a clean-session connection; connection closed");
    err("MQTT broker reported a stored session for a clean session")
}

struct Payload {
    bytes: Vec<u8>,
    _reservation: OwnedSemaphorePermit,
}

impl AsRef<[u8]> for Payload {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

fn reserve(bytes: Vec<u8>, topic: &str, pool: &Arc<Semaphore>) -> Result<axum::body::Bytes> {
    // Preserve ownership through the MQTT library's queue, retransmission state and
    // acknowledgement. Allow a second payload-sized encoding allocation.
    let charge = (bytes.capacity() + topic.len() + 128)
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| err("MQTT payload budget overflow"))?;
    let permit = pool
        .clone()
        .try_acquire_many_owned(charge)
        .map_err(|_| err("MQTT outbound byte budget reached"))?;
    Ok(axum::body::Bytes::from_owner(Payload {
        bytes,
        _reservation: permit,
    }))
}

enum Sender {
    V4(rumqttc::AsyncClient),
    V5(rumqttc::v5::AsyncClient),
}

enum EventLoop {
    V4(Box<rumqttc::EventLoop>),
    V5(Box<rumqttc::v5::EventLoop>),
}

#[derive(Clone, Copy, Default)]
pub struct Connection {
    pub generation: u64,
    pub ready: bool,
}

pub struct Client {
    inner: Sender,
    connection: tokio::sync::watch::Receiver<Connection>,
    outbound: Arc<Semaphore>,
}

pub struct Loop {
    inner: EventLoop,
    connection: tokio::sync::watch::Sender<Connection>,
}

pub struct Publish {
    pub topic: String,
    pub payload: Vec<u8>,
    pub retain: bool,
}

pub enum Event {
    Connected,
    Publish(Publish),
    Other,
}

fn qos5(q: QoS) -> rumqttc::v5::mqttbytes::QoS {
    match q {
        QoS::AtMostOnce => rumqttc::v5::mqttbytes::QoS::AtMostOnce,
        QoS::AtLeastOnce => rumqttc::v5::mqttbytes::QoS::AtLeastOnce,
        QoS::ExactlyOnce => rumqttc::v5::mqttbytes::QoS::ExactlyOnce,
    }
}

pub struct Prepared {
    host: String,
    port: u16,
    v5: bool,
    tls: Option<Arc<rustls::ClientConfig>>,
    username: Option<String>,
    password: String,
}

/// TLS with the machine's own root certificates (as HomeSM's modules use them).
fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    let mut roots = rustls::RootCertStore::empty();
    let found = rustls_native_certs::load_native_certs();
    for c in found.certs {
        let _ = roots.add(c);
    }
    if roots.is_empty() {
        return Err(err("no root certificates found on this machine for mqtts://"));
    }
    let config =
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| err(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(Arc::new(config))
}

impl Prepared {
    /// From `mqtt://host[:port]`, `mqtts://host[:port]`; `mqtt5://` and `mqtts5://` choose
    /// MQTT 5.
    pub fn new(config: &MqttConfig) -> Result<Self> {
        let url = config.url.trim();
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| err(format!("invalid MQTT URL {url}")))?;
        let (tls, v5, default_port) = match scheme {
            "mqtt" | "tcp" => (false, false, 1883),
            "mqtts" | "ssl" => (true, false, 8883),
            "mqtt5" => (false, true, 1883),
            "mqtts5" => (true, true, 8883),
            other => return Err(err(format!("unsupported MQTT scheme {other}"))),
        };
        let rest = rest.trim_end_matches('/');
        let parse_port = |p: &str| {
            p.parse::<u16>()
                .map_err(|_| err(format!("invalid MQTT port in {url}")))
        };
        let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
            // [IPv6]:port or [IPv6]
            let (h, after) = v6
                .split_once(']')
                .ok_or_else(|| err(format!("invalid MQTT host in {url}")))?;
            match after.strip_prefix(':') {
                Some(p) => (h.to_string(), parse_port(p)?),
                None => (h.to_string(), default_port),
            }
        } else {
            match rest.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), parse_port(p)?),
                None => (rest.to_string(), default_port),
            }
        };
        if host.is_empty() {
            return Err(err(format!("no MQTT host in {url}")));
        }
        Ok(Self {
            host,
            port,
            v5,
            tls: if tls { Some(tls_config()?) } else { None },
            username: (!config.username.is_empty()).then(|| config.username.clone()),
            password: config.password.clone(),
        })
    }
}

/// A client and its event loop; the last will marks the gateway offline on `will_topic`.
pub fn connect(
    prepared: &Prepared,
    client_id: &str,
    will_topic: &str,
    will_payload: &str,
    outbound: Arc<Semaphore>,
) -> (Client, Loop) {
    let host = prepared.host.clone();
    let port = prepared.port;
    let (status, connection) = tokio::sync::watch::channel(Connection::default());
    let tls = prepared.tls.clone();
    if prepared.v5 {
        let mut options = rumqttc::v5::MqttOptions::new(client_id, host, port);
        options.set_keep_alive(Duration::from_secs(30));
        options.set_clean_start(true);
        options.set_session_expiry_interval(Some(0));
        options.set_max_packet_size(Some(PACKET_BYTES as u32));
        options.set_receive_maximum(Some(4));
        options.set_outgoing_inflight_upper_limit(4);
        options.set_connection_timeout(5);
        options.set_last_will(rumqttc::v5::mqttbytes::v5::LastWill::new(
            will_topic,
            will_payload.to_string(),
            qos5(QoS::AtLeastOnce),
            true,
            None,
        ));
        if let Some(tls) = tls {
            options.set_transport(Transport::Tls(TlsConfiguration::Rustls(tls)));
        }
        if let Some(user) = &prepared.username {
            options.set_credentials(user, &prepared.password);
        }
        let (client, events) = rumqttc::v5::AsyncClient::new(options, 4);
        (
            Client {
                inner: Sender::V5(client),
                connection,
                outbound,
            },
            Loop {
                inner: EventLoop::V5(Box::new(events)),
                connection: status,
            },
        )
    } else {
        let mut options = rumqttc::MqttOptions::new(client_id, host, port);
        options.set_keep_alive(Duration::from_secs(30));
        options.set_clean_session(true);
        options.set_max_packet_size(PACKET_BYTES, PACKET_BYTES);
        options.set_inflight(4);
        let mut net = rumqttc::NetworkOptions::new();
        net.set_connection_timeout(5);
        options.set_last_will(rumqttc::LastWill::new(
            will_topic,
            will_payload.to_string(),
            QoS::AtLeastOnce,
            true,
        ));
        if let Some(tls) = tls {
            options.set_transport(Transport::Tls(TlsConfiguration::Rustls(tls)));
        }
        if let Some(user) = &prepared.username {
            options.set_credentials(user, &prepared.password);
        }
        let (client, mut events) = rumqttc::AsyncClient::new(options, 4);
        events.set_network_options(net);
        (
            Client {
                inner: Sender::V4(client),
                connection,
                outbound,
            },
            Loop {
                inner: EventLoop::V4(Box::new(events)),
                connection: status,
            },
        )
    }
}

impl Client {
    pub fn connection(&self) -> tokio::sync::watch::Receiver<Connection> {
        self.connection.clone()
    }

    async fn send(&self, future: impl std::future::Future<Output = Result<()>>) -> Result<()> {
        let mut connection = self.connection.clone();
        if !connection.borrow_and_update().ready {
            return Err(err("MQTT disconnected"));
        }
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(1), future) => result.map_err(|_| err("MQTT send timed out"))??,
            _ = connection.changed() => return Err(err("MQTT connection changed")),
        }
        Ok(())
    }

    pub async fn publish(
        &self,
        topic: impl Into<String>,
        qos: QoS,
        retain: bool,
        payload: impl Into<Vec<u8>>,
    ) -> Result<()> {
        let topic = topic.into();
        let payload = payload.into();
        if topic.len() + payload.len() + 16 > PACKET_BYTES {
            return Err(err("MQTT publication exceeds packet budget"));
        }
        let payload = reserve(payload, &topic, &self.outbound)?;
        self.send(async {
            match &self.inner {
                Sender::V4(c) => c
                    .publish_bytes(topic, qos, retain, payload)
                    .await
                    .map_err(|e| err(e.to_string()))?,
                Sender::V5(c) => c
                    .publish_bytes(topic, qos5(qos), retain, payload)
                    .await
                    .map_err(|e| err(e.to_string()))?,
            };
            Ok(())
        })
        .await
    }

    pub async fn subscribe(&self, topic: impl Into<String>, qos: QoS) -> Result<()> {
        let topic = topic.into();
        self.send(async {
            match &self.inner {
                Sender::V4(c) => c.subscribe(topic, qos).await.map_err(|e| err(e.to_string()))?,
                Sender::V5(c) => {
                    let command = topic.ends_with("/set");
                    let mut filter = rumqttc::v5::mqttbytes::v5::Filter::new(topic, qos5(qos));
                    filter.preserve_retain = command;
                    c.subscribe_many([filter]).await.map_err(|e| err(e.to_string()))?;
                }
            }
            Ok(())
        })
        .await
    }

    /// A clean DISCONNECT, so the broker discards the last-will message.
    pub async fn disconnect(&self) -> Result<()> {
        self.send(async {
            match &self.inner {
                Sender::V4(c) => c.disconnect().await.map_err(|e| err(e.to_string()))?,
                Sender::V5(c) => c.disconnect().await.map_err(|e| err(e.to_string()))?,
            };
            Ok(())
        })
        .await
    }
}

impl Loop {
    pub async fn poll(&mut self) -> Result<Event> {
        if !self.connection.borrow().ready {
            match &mut self.inner {
                EventLoop::V4(e) => {
                    e.clean();
                    e.pending.clear();
                }
                EventLoop::V5(e) => {
                    e.clean();
                    e.pending.clear();
                }
            }
        }
        let result: Result<Event> = async {
            Ok(match &mut self.inner {
                EventLoop::V4(e) => match e.poll().await.map_err(|x| err(x.to_string()))? {
                    // A clean session has no state on the broker; a broker claiming one breaks
                    // the protocol, and the client closes the connection (MQTT 3.1.1 3.2.2.2).
                    rumqttc::Event::Incoming(rumqttc::Incoming::ConnAck(ack)) if ack.session_present => {
                        e.clean();
                        e.pending.clear();
                        return Err(stale_session());
                    }
                    rumqttc::Event::Incoming(rumqttc::Incoming::ConnAck(_)) => Event::Connected,
                    rumqttc::Event::Incoming(rumqttc::Incoming::Publish(p)) => Event::Publish(Publish {
                        topic: p.topic,
                        payload: p.payload.to_vec(),
                        retain: p.retain,
                    }),
                    _ => Event::Other,
                },
                EventLoop::V5(e) => match e.poll().await.map_err(|x| err(x.to_string()))? {
                    // Clean Start with a zero session expiry leaves no session (MQTT 5 3.2.2.1.1).
                    rumqttc::v5::Event::Incoming(rumqttc::v5::mqttbytes::v5::Packet::ConnAck(ack))
                        if ack.session_present =>
                    {
                        e.clean();
                        e.pending.clear();
                        return Err(stale_session());
                    }
                    rumqttc::v5::Event::Incoming(rumqttc::v5::mqttbytes::v5::Packet::ConnAck(_)) => {
                        Event::Connected
                    }
                    rumqttc::v5::Event::Incoming(rumqttc::v5::mqttbytes::v5::Packet::Publish(p)) => {
                        Event::Publish(Publish {
                            topic: std::str::from_utf8(&p.topic)
                                .map_err(|e| err(e.to_string()))?
                                .into(),
                            payload: p.payload.to_vec(),
                            retain: p.retain,
                        })
                    }
                    _ => Event::Other,
                },
            })
        }
        .await;
        if matches!(result, Ok(Event::Connected)) {
            self.connection.send_modify(|s| {
                s.generation = s.generation.wrapping_add(1);
                s.ready = true;
            });
        } else if result.is_err() && self.connection.borrow().ready {
            self.connection.send_modify(|s| {
                s.generation = s.generation.wrapping_add(1);
                s.ready = false;
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_budget_follows_shared_bytes_through_clones_and_slices() {
        let pool = Arc::new(Semaphore::new(4096));
        let topic = "test/device";
        let bytes = reserve(vec![7; 1024], topic, &pool).unwrap();
        let remaining = pool.available_permits();
        assert!(remaining < 2048);
        assert!(reserve(vec![8; 1024], topic, &pool).is_err());
        let queued = bytes.clone();
        let inflight = queued.slice(128..256);
        drop(bytes);
        drop(queued);
        assert_eq!(pool.available_permits(), remaining);
        assert_eq!(inflight.len(), 128);
        drop(inflight);
        assert_eq!(pool.available_permits(), 4096);
    }

    #[test]
    fn urls_choose_host_port_and_version() {
        let mut c = MqttConfig {
            url: "mqtt://broker.local".into(),
            ..MqttConfig::default()
        };
        let p = Prepared::new(&c).unwrap();
        assert_eq!((p.host.as_str(), p.port, p.v5), ("broker.local", 1883, false));
        c.url = "mqtt5://10.0.0.2:1884".into();
        let p = Prepared::new(&c).unwrap();
        assert_eq!((p.host.as_str(), p.port, p.v5), ("10.0.0.2", 1884, true));
        c.url = "http://x".into();
        assert!(Prepared::new(&c).is_err());
    }

    /// A one-connection broker on the wire: it reads CONNECT, answers CONNACK with the given
    /// Session Present flag and reports whether the client then closed the connection.
    async fn connack_broker(v5: bool, session_present: bool) -> (u16, tokio::task::JoinHandle<bool>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let broker = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(socket.read_u8().await.unwrap() >> 4, 1, "CONNECT expected");
            let (mut length, mut scale) = (0usize, 1usize);
            loop {
                let byte = socket.read_u8().await.unwrap();
                length += usize::from(byte & 127) * scale;
                if byte & 128 == 0 {
                    break;
                }
                scale *= 128;
            }
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            let flag = u8::from(session_present);
            let connack: &[u8] = if v5 {
                &[0x20, 3, flag, 0, 0]
            } else {
                &[0x20, 2, flag, 0]
            };
            socket.write_all(connack).await.unwrap();
            let mut rest = [0u8; 64];
            matches!(
                tokio::time::timeout(Duration::from_secs(3), socket.read(&mut rest)).await,
                Ok(Ok(0))
            )
        });
        (port, broker)
    }

    #[tokio::test]
    async fn a_broker_claiming_a_stored_session_for_a_clean_session_is_disconnected() {
        for v5 in [false, true] {
            for session_present in [true, false] {
                let (port, broker) = connack_broker(v5, session_present).await;
                let prepared = Prepared {
                    host: "127.0.0.1".into(),
                    port,
                    v5,
                    tls: None,
                    username: None,
                    password: String::new(),
                };
                let (client, mut events) = connect(
                    &prepared,
                    "session-test",
                    "test/status",
                    "{\"value\":false}",
                    Arc::new(Semaphore::new(1 << 20)),
                );
                let event = events.poll().await;
                if session_present {
                    let error = event.err().expect("a stored session is refused");
                    assert!(error.to_string().contains("stored session"), "{error}");
                    assert!(!client.connection().borrow().ready);
                    assert!(broker.await.unwrap(), "the client closes the connection");
                } else {
                    assert!(matches!(event, Ok(Event::Connected)), "v5={v5}");
                    assert!(client.connection().borrow().ready);
                    drop(events);
                    broker.abort();
                }
            }
        }
    }
}
