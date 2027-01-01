//! Identifying a Z-Wave controller at a port without taking it over: a few read-only Serial API
//! requests (capabilities, init data, version, controller capabilities, home ID, Long Range
//! nodes), then the port is closed. Nothing is written to the controller and it is not reset.
//!
//! A serial port is opened exclusively (TIOCEXCL and flock on Linux, by the system on Windows),
//! so a port another program holds that way is reported busy instead of being disturbed. A TCP
//! bridge cannot say whether it has a client, and SLZB devices and ser2net hand the connection
//! to the newest client: callers probe a TCP port only when the person asked for it.

use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc;
use zwsm_proto::frame::DataFrame;
use zwsm_proto::func;
use zwsm_proto::serialapi::{
    self, ControllerCapabilities, ControllerVersion, InitData, SerialApiCapabilities,
};

use crate::link;
use crate::serial::{self, Unsolicited};
use crate::transport::{self, PortSpec};

/// What a controller says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub home_id: u32,
    pub own_node_id: u16,
    /// Nodes other than the controller itself, Long Range ones included.
    pub nodes: usize,
    pub manufacturer_id: u16,
    pub product_type: u16,
    pub product_id: u16,
    pub firmware_version: String,
    pub library_version: String,
    /// "Static Controller", "Bridge Controller" and so on.
    pub library_type: String,
    pub chip: Option<String>,
    pub is_primary: bool,
    pub is_sis: bool,
}

/// Why a port gave no identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum ProbeError {
    /// The port could not be opened: missing, or held by another program.
    Unavailable(String),
    /// The port opened but nothing answered as a Z-Wave controller in time.
    NoAnswer,
    /// Something answered, but not as the Serial API expects.
    NotZwave(String),
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProbeError::Unavailable(e) => write!(f, "cannot be opened: {e}"),
            ProbeError::NoAnswer => write!(f, "no Z-Wave controller answered"),
            ProbeError::NotZwave(e) => write!(f, "did not answer as a Z-Wave controller: {e}"),
        }
    }
}

/// Long Range node list segments read at most (128 nodes each).
const LR_SEGMENTS: u8 = 32;

/// Asks the controller at `spec` who it is, within `wait` (opening included).
pub async fn identify(spec: &PortSpec, wait: Duration) -> Result<Identity, ProbeError> {
    match tokio::time::timeout(wait, run(spec)).await {
        Ok(r) => r,
        Err(_) => Err(ProbeError::NoAnswer),
    }
}

async fn run(spec: &PortSpec) -> Result<Identity, ProbeError> {
    let port = transport::open(spec)
        .await
        .map_err(|e| ProbeError::Unavailable(e.to_string()))?;
    let (link_tx, link_rx) = mpsc::channel::<DataFrame>(link::INBOUND_QUEUE);
    let (link_handle, link_task) = link::spawn(port, link_tx);
    // Unsolicited frames (a node's report on a running network) are read and dropped: the
    // Serial API task waits while its queue is full and stops when it is closed.
    let (u_tx, mut u_rx) = mpsc::channel::<Unsolicited>(4);
    let drain = tokio::spawn(async move { while u_rx.recv().await.is_some() {} });
    let (api, api_task) = serial::spawn(link_handle, link_rx, u_tx);
    let result = ask(&api).await;
    drop(api);
    api_task.abort();
    link_task.abort();
    drain.abort();
    result
}

async fn ask(api: &serial::SerialApi) -> Result<Identity, ProbeError> {
    let call = |frame: DataFrame| async move {
        api.call(frame).await.map_err(|e| match e {
            serial::ApiError::ResponseTimeout | serial::ApiError::Link(link::LinkError::NoAck) => {
                ProbeError::NoAnswer
            }
            other => ProbeError::NotZwave(other.to_string()),
        })
    };
    let bad = |e: serialapi::ParseError| ProbeError::NotZwave(e.to_string());
    let caps =
        SerialApiCapabilities::parse(&call(serialapi::empty(func::GET_CAPABILITIES)).await?).map_err(bad)?;
    let init = InitData::parse(&call(serialapi::empty(func::GET_INIT_DATA)).await?).map_err(bad)?;
    let version = ControllerVersion::parse(&call(serialapi::empty(func::GET_VERSION)).await?).map_err(bad)?;
    let ccaps = ControllerCapabilities(
        *call(serialapi::empty(func::GET_CONTROLLER_CAPABILITIES))
            .await?
            .first()
            .unwrap_or(&0),
    );
    // The home ID leads; the node ID that follows is 8 or 16 bits as the module was set up.
    let id = call(serialapi::empty(func::MEMORY_GET_ID)).await?;
    let home: [u8; 4] = id
        .get(..4)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| ProbeError::NotZwave("short home ID".into()))?;
    let own_node_id = match id.len() {
        n if n >= 6 => u16::from_be_bytes([id[4], id[5]]),
        5 => u16::from(id[4]),
        _ => 0,
    };
    let mut nodes = init.node_ids.iter().filter(|n| **n != own_node_id).count();
    if caps.supports(func::GET_LR_NODES) {
        for segment in 0..LR_SEGMENTS {
            let Ok(r) = call(serialapi::get_lr_nodes(segment)).await else {
                break;
            };
            let Ok((more, ids)) = serialapi::parse_lr_nodes(&r) else {
                break;
            };
            nodes += ids.len();
            if !more {
                break;
            }
        }
    }
    Ok(Identity {
        home_id: u32::from_be_bytes(home),
        own_node_id,
        nodes,
        manufacturer_id: caps.manufacturer_id,
        product_type: caps.product_type,
        product_id: caps.product_id,
        firmware_version: format!("{}.{}", caps.app_version, caps.app_revision),
        library_version: version.library_version.clone(),
        library_type: serialapi::library_type_name(version.library_type).to_string(),
        chip: match (init.chip_type, init.chip_version) {
            (Some(t), Some(v)) => Some(serialapi::chip_name(t, v)),
            _ => None,
        },
        is_primary: !ccaps.is_secondary(),
        is_sis: init.is_sis(),
    })
}
