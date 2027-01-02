//! The connection to the Z-Wave module: a serial port, or a TCP socket to a network adapter
//! that bridges a serial port (`tcp://host:port`).

use std::pin::Pin;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

/// Where the module is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PortSpec {
    /// A serial device (`/dev/ttyUSB0`, `COM3`). Z-Wave modules run at 115,200 baud, 8N1.
    Serial { path: String, baud: u32 },
    /// A TCP bridge (`host:port`).
    Tcp { address: String },
}

impl PortSpec {
    /// `tcp://host:port`, else a serial path at 115,200 baud.
    pub fn parse(s: &str) -> PortSpec {
        if let Some(rest) = s.strip_prefix("tcp://") {
            PortSpec::Tcp {
                address: rest.to_string(),
            }
        } else {
            PortSpec::Serial {
                path: s.to_string(),
                baud: 115_200,
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            PortSpec::Serial { path, baud } => format!("{path} at {baud} baud"),
            PortSpec::Tcp { address } => format!("tcp://{address}"),
        }
    }
}

pub trait Port: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Port for T {}

pub type BoxPort = Pin<Box<dyn Port>>;

#[derive(Debug)]
pub struct OpenError(pub String);

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OpenError {}

/// How long a TCP connection attempt may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A bridge that lost its power or its network says nothing, and neither does a quiet Z-Wave
/// network: after 30 s of silence the bridge is asked every 10 s, and after 3 missed answers the
/// connection is over.
const KEEPALIVE_AFTER: Duration = Duration::from_secs(30);
const KEEPALIVE_EVERY: Duration = Duration::from_secs(10);
const KEEPALIVE_TRIES: u32 = 3;

/// A USB serial port as the system lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbSerialPort {
    /// `/dev/ttyUSB0`, `COM3`.
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
}

/// The USB serial ports; `None` where they cannot be listed.
pub fn usb_serial_ports() -> Option<Vec<UsbSerialPort>> {
    // On Linux the list comes from /sys/class/tty, without which serialport panics (a bare
    // container).
    if cfg!(target_os = "linux") && !std::path::Path::new("/sys/class/tty").is_dir() {
        return None;
    }
    let list = tokio_serial::available_ports().ok()?;
    Some(
        list.into_iter()
            .filter_map(|p| match p.port_type {
                tokio_serial::SerialPortType::UsbPort(u) => Some(UsbSerialPort {
                    path: p.port_name,
                    vid: u.vid,
                    pid: u.pid,
                    serial_number: u.serial_number,
                    manufacturer: u.manufacturer,
                    product: u.product,
                }),
                _ => None,
            })
            .collect(),
    )
}

pub async fn open(spec: &PortSpec) -> Result<BoxPort, OpenError> {
    match spec {
        PortSpec::Tcp { address } => {
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(address))
                .await
                .map_err(|_| OpenError(format!("connecting to {address} timed out")))?
                .map_err(|e| OpenError(format!("connecting to {address}: {e}")))?;
            // Frames are small and latency matters more than throughput.
            stream
                .set_nodelay(true)
                .map_err(|e| OpenError(format!("{address}: {e}")))?;
            socket2::SockRef::from(&stream)
                .set_tcp_keepalive(
                    &socket2::TcpKeepalive::new()
                        .with_time(KEEPALIVE_AFTER)
                        .with_interval(KEEPALIVE_EVERY)
                        .with_retries(KEEPALIVE_TRIES),
                )
                .map_err(|e| OpenError(format!("{address}: {e}")))?;
            Ok(Box::pin(stream))
        }
        PortSpec::Serial { path, baud } => {
            use tokio_serial::SerialPortBuilderExt;
            let port = tokio_serial::new(path, *baud)
                .data_bits(tokio_serial::DataBits::Eight)
                .parity(tokio_serial::Parity::None)
                .stop_bits(tokio_serial::StopBits::One)
                .flow_control(tokio_serial::FlowControl::None)
                .open_native_async()
                .map_err(|e| OpenError(format!("opening {path}: {e}")))?;
            Ok(Box::pin(port))
        }
    }
}
