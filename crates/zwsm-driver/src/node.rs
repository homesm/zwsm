//! A node as the driver knows it: what the controller says about it, what its interview found,
//! its values, and how it is reached. The part that survives a restart is `NodeCache`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tracing::debug;
use zwsm_proto::cc::id;
use zwsm_proto::security::SecurityClass;
use zwsm_proto::serialapi::{CcId, NodeProtocolInfo};
use zwsm_proto::value::{Metadata, ValueId};

use crate::driver::MAX_VALUES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Unknown,
    Asleep,
    Awake,
    Dead,
    Alive,
}

impl NodeStatus {
    /// zwave-js's numbers (the API's `status`).
    pub fn api_number(self) -> u8 {
        match self {
            NodeStatus::Unknown => 0,
            NodeStatus::Asleep => 1,
            NodeStatus::Awake => 2,
            NodeStatus::Dead => 3,
            NodeStatus::Alive => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NodeStatus::Unknown => "Unknown",
            NodeStatus::Asleep => "Asleep",
            NodeStatus::Awake => "Awake",
            NodeStatus::Dead => "Dead",
            NodeStatus::Alive => "Alive",
        }
    }
}

/// How far a node's interview got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum InterviewStage {
    #[default]
    None,
    ProtocolInfo,
    NodeInfo,
    CommandClasses,
    OverwriteConfig,
    Complete,
}

impl InterviewStage {
    pub fn label(self) -> &'static str {
        match self {
            InterviewStage::None => "None",
            InterviewStage::ProtocolInfo => "ProtocolInfo",
            InterviewStage::NodeInfo => "NodeInfo",
            InterviewStage::CommandClasses => "CommandClasses",
            InterviewStage::OverwriteConfig => "OverwriteConfig",
            InterviewStage::Complete => "Complete",
        }
    }

    pub fn api_number(self) -> u8 {
        self as u8
    }
}

/// A command class on an endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CcInfo {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub controlled: bool,
    /// Supported only within security encapsulation.
    #[serde(default)]
    pub secure: bool,
    /// The version the node implements (Version CC), 0 while unknown.
    #[serde(default)]
    pub version: u8,
    /// This command class's own interview is done.
    #[serde(default)]
    pub interviewed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub index: u8,
    #[serde(default)]
    pub generic: u8,
    #[serde(default)]
    pub specific: u8,
    #[serde(default)]
    pub ccs: BTreeMap<CcId, CcInfo>,
    /// Endpoints whose capability is the same as another's (Multi Channel "identical").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Endpoint {
    pub fn new(index: u8) -> Self {
        Endpoint {
            index,
            ..Default::default()
        }
    }

    pub fn supports(&self, cc: CcId) -> bool {
        self.ccs.get(&cc).is_some_and(|c| c.supported)
    }

    pub fn controls(&self, cc: CcId) -> bool {
        self.ccs.get(&cc).is_some_and(|c| c.controlled)
    }

    pub fn version(&self, cc: CcId) -> u8 {
        self.ccs.get(&cc).map(|c| c.version).unwrap_or(0)
    }

    pub fn add_supported(&mut self, cc: CcId, secure: bool) {
        let e = self.ccs.entry(cc).or_default();
        e.supported = true;
        if secure {
            e.secure = true;
        }
    }

    pub fn add_controlled(&mut self, cc: CcId) {
        self.ccs.entry(cc).or_default().controlled = true;
    }
}

/// The Z-Wave Plus Info a node reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZwavePlusInfo {
    pub version: u8,
    pub role_type: u8,
    pub node_type: u8,
    pub installer_icon: u16,
    pub user_icon: u16,
}

/// What a restart keeps about a node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeCache {
    pub id: u16,
    #[serde(default)]
    pub protocol: Option<NodeProtocolInfo>,
    #[serde(default = "default_stage")]
    pub interview_stage: InterviewStage,
    #[serde(default)]
    pub interview_attempts: u8,
    /// Endpoint 0 is the node itself.
    #[serde(default)]
    pub endpoints: BTreeMap<u8, Endpoint>,
    #[serde(default)]
    pub security_classes: BTreeMap<String, bool>,
    #[serde(default)]
    pub manufacturer_id: Option<u16>,
    #[serde(default)]
    pub product_type: Option<u16>,
    #[serde(default)]
    pub product_id: Option<u16>,
    #[serde(default)]
    pub firmware_versions: Vec<String>,
    #[serde(default)]
    pub zwave_plus: Option<ZwavePlusInfo>,
    #[serde(default)]
    pub sdk_version: Option<String>,
    #[serde(default)]
    pub protocol_version: Option<String>,
    #[serde(default)]
    pub hardware_version: Option<u8>,
    #[serde(default)]
    pub library_type: Option<u8>,
    #[serde(default)]
    pub wake_up_interval: Option<u32>,
    #[serde(default)]
    pub endpoints_identical: bool,
    #[serde(default)]
    pub endpoints_dynamic: bool,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    /// Values with their metadata as last known.
    #[serde(default)]
    pub values: Vec<StoredValue>,
    /// Metadata of values that have no value yet.
    #[serde(default)]
    pub metadata_only: Vec<(ValueId, Metadata)>,
    #[serde(default)]
    pub association_groups: BTreeMap<u8, BTreeMap<u8, AssociationGroup>>,
    #[serde(default)]
    pub failed_interview: Option<String>,
    #[serde(default)]
    pub last_seen_ms: Option<u64>,
}

fn default_stage() -> InterviewStage {
    InterviewStage::None
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredValue {
    pub id: ValueId,
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
    #[serde(default)]
    pub updated_ms: u64,
}

/// An association group, with its AGI description.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssociationGroup {
    pub max_nodes: u8,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub profile: Option<u16>,
    #[serde(default)]
    pub multi_channel: bool,
    #[serde(default)]
    pub lifeline: bool,
    /// Commands the group sends, by command class.
    #[serde(default)]
    pub commands: BTreeMap<CcId, Vec<u8>>,
    /// Members: node and, for multi channel associations, endpoint.
    #[serde(default)]
    pub members: Vec<(u16, Option<u8>)>,
}

/// Link statistics, kept in memory only.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStatistics {
    pub commands_tx: u64,
    pub commands_rx: u64,
    pub commands_dropped_tx: u64,
    pub commands_dropped_rx: u64,
    pub timeout_response: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rssi: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lwr: Option<RouteStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteStats {
    pub repeaters: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rssi: Option<i8>,
    pub repeater_rssi: Vec<Option<i8>>,
    pub protocol_data_rate: u8,
}

/// A value as held in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueSlot {
    pub value: Option<serde_json::Value>,
    pub metadata: Option<Metadata>,
    pub updated_ms: u64,
}

/// A node in memory.
#[derive(Debug, Clone)]
pub struct Node {
    pub cache: NodeCache,
    pub status: NodeStatus,
    pub ready: bool,
    pub values: BTreeMap<ValueId, ValueSlot>,
    pub stats: NodeStatistics,
    /// A sleeping node's wake-up was announced and it has not been sent back to sleep.
    pub awake_since_ms: Option<u64>,
    /// The interview is running now.
    pub interviewing: bool,
    /// The read its last hail asked for.
    pub hail: crate::interview::HailRead,
}

impl Node {
    pub fn new(id: u16) -> Node {
        let mut cache = NodeCache {
            id,
            ..Default::default()
        };
        cache.endpoints.insert(0, Endpoint::new(0));
        Node::from_cache(cache)
    }

    pub fn from_cache(mut cache: NodeCache) -> Node {
        let root = cache.endpoints.entry(0).or_insert_with(|| Endpoint::new(0));
        // The device class from the protocol information until the node information has it.
        if let (0, Some(p)) = (root.generic, cache.protocol.as_ref()) {
            root.generic = p.generic;
            root.specific = p.specific;
        }
        let mut values = BTreeMap::new();
        for sv in cache.values.drain(..) {
            values.insert(
                sv.id,
                ValueSlot {
                    value: Some(sv.value),
                    metadata: sv.metadata,
                    updated_ms: sv.updated_ms,
                },
            );
        }
        for (vid, meta) in cache.metadata_only.drain(..) {
            values.entry(vid).or_insert(ValueSlot {
                value: None,
                metadata: Some(meta),
                updated_ms: 0,
            });
        }
        let ready = cache.interview_stage == InterviewStage::Complete;
        Node {
            cache,
            status: NodeStatus::Unknown,
            ready,
            values,
            stats: NodeStatistics::default(),
            awake_since_ms: None,
            interviewing: false,
            hail: Default::default(),
        }
    }

    /// The place of a value, made when it is new; none when the node has as many values as one
    /// may have.
    pub fn slot(&mut self, vid: &ValueId) -> Option<&mut ValueSlot> {
        if !self.values.contains_key(vid) && self.values.len() >= MAX_VALUES {
            debug!(node = self.cache.id, value = %vid.short(), "the node has {MAX_VALUES} values; another one is not kept");
            return None;
        }
        Some(self.values.entry(vid.clone()).or_insert(ValueSlot {
            value: None,
            metadata: None,
            updated_ms: 0,
        }))
    }

    /// The cache with the current values folded in, for storage.
    pub fn to_cache(&self) -> NodeCache {
        let mut c = self.cache.clone();
        c.values = Vec::new();
        c.metadata_only = Vec::new();
        for (vid, slot) in &self.values {
            match &slot.value {
                Some(v) => c.values.push(StoredValue {
                    id: vid.clone(),
                    value: v.clone(),
                    metadata: slot.metadata.clone(),
                    updated_ms: slot.updated_ms,
                }),
                None => {
                    if let Some(m) = &slot.metadata {
                        c.metadata_only.push((vid.clone(), m.clone()));
                    }
                }
            }
        }
        c
    }

    pub fn id(&self) -> u16 {
        self.cache.id
    }

    pub fn endpoint(&self, ep: u8) -> Option<&Endpoint> {
        self.cache.endpoints.get(&ep)
    }

    pub fn endpoint_mut(&mut self, ep: u8) -> &mut Endpoint {
        self.cache
            .endpoints
            .entry(ep)
            .or_insert_with(|| Endpoint::new(ep))
    }

    pub fn root(&self) -> &Endpoint {
        // Endpoint 0 is created with every node.
        self.cache.endpoints.get(&0).unwrap_or(&EMPTY_ENDPOINT)
    }

    pub fn supports(&self, ep: u8, cc: CcId) -> bool {
        self.endpoint(ep).is_some_and(|e| e.supports(cc))
    }

    pub fn version(&self, ep: u8, cc: CcId) -> u8 {
        let v = self.endpoint(ep).map(|e| e.version(cc)).unwrap_or(0);
        if v == 0 && ep != 0 {
            self.root().version(cc)
        } else {
            v
        }
    }

    /// Listening or FLiRS: reachable at any time.
    pub fn can_sleep(&self) -> bool {
        self.cache
            .protocol
            .as_ref()
            .is_some_and(|p| !p.listening && p.flirs == 0)
    }

    pub fn is_listening(&self) -> bool {
        self.cache.protocol.as_ref().is_some_and(|p| p.listening)
    }

    pub fn is_flirs(&self) -> bool {
        self.cache.protocol.as_ref().is_some_and(|p| p.flirs != 0)
    }

    pub fn is_controller(&self) -> bool {
        self.cache.protocol.as_ref().is_some_and(|p| p.is_controller)
    }

    /// The highest security class the node was granted, if any is known.
    pub fn highest_security_class(&self) -> Option<SecurityClass> {
        for c in [
            SecurityClass::S2AccessControl,
            SecurityClass::S2Authenticated,
            SecurityClass::S2Unauthenticated,
            SecurityClass::S0Legacy,
        ] {
            if self.cache.security_classes.get(c.api_name()) == Some(&true) {
                return Some(c);
            }
        }
        if !self.cache.security_classes.is_empty()
            && self.cache.security_classes.values().all(|granted| !granted)
        {
            return Some(SecurityClass::None);
        }
        None
    }

    pub fn has_security_class(&self, c: SecurityClass) -> Option<bool> {
        self.cache.security_classes.get(c.api_name()).copied()
    }

    pub fn set_security_class(&mut self, c: SecurityClass, granted: bool) {
        self.cache
            .security_classes
            .insert(c.api_name().to_string(), granted);
    }

    /// Whether commands of `cc` go to this endpoint inside security encapsulation.
    pub fn is_secure(&self, ep: u8, cc: CcId) -> bool {
        if matches!(
            cc,
            id::SECURITY | id::SECURITY_2 | id::TRANSPORT_SERVICE | id::NO_OPERATION
        ) {
            return false;
        }
        let Some(class) = self.highest_security_class() else {
            return false;
        };
        if class == SecurityClass::None {
            return false;
        }
        // An endpoint's command classes are secure when the root's are (Multi Channel's
        // endpoints share the node's security).
        let ep_secure = self
            .endpoint(ep)
            .and_then(|e| e.ccs.get(&cc))
            .is_some_and(|c| c.secure);
        let root_secure = self.root().ccs.get(&cc).is_some_and(|c| c.secure);
        ep_secure || (ep != 0 && root_secure)
    }

    pub fn value(&self, vid: &ValueId) -> Option<&serde_json::Value> {
        self.values.get(vid).and_then(|s| s.value.as_ref())
    }

    pub fn metadata(&self, vid: &ValueId) -> Option<&Metadata> {
        self.values.get(vid).and_then(|s| s.metadata.as_ref())
    }

    pub fn device_key(&self) -> Option<(u16, u16, u16)> {
        Some((
            self.cache.manufacturer_id?,
            self.cache.product_type?,
            self.cache.product_id?,
        ))
    }
}

static EMPTY_ENDPOINT: Endpoint = Endpoint {
    index: 0,
    generic: 0,
    specific: 0,
    ccs: BTreeMap::new(),
    label: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trip_keeps_values_and_metadata() {
        let mut n = Node::new(5);
        let vid = ValueId::new(0x25, 0, "currentValue");
        n.values.insert(
            vid.clone(),
            ValueSlot {
                value: Some(serde_json::json!(true)),
                metadata: Some(Metadata::read_only_boolean()),
                updated_ms: 7,
            },
        );
        let only = ValueId::new(0x25, 0, "targetValue");
        n.values.insert(
            only.clone(),
            ValueSlot {
                value: None,
                metadata: Some(Metadata::boolean()),
                updated_ms: 0,
            },
        );
        let json = serde_json::to_string(&n.to_cache()).unwrap();
        let back = Node::from_cache(serde_json::from_str(&json).unwrap());
        assert_eq!(back.value(&vid), Some(&serde_json::json!(true)));
        assert!(back.metadata(&only).is_some());
        assert_eq!(back.value(&only), None);
    }

    #[test]
    fn security_class_selection() {
        let mut n = Node::new(3);
        assert_eq!(n.highest_security_class(), None);
        n.set_security_class(SecurityClass::S2AccessControl, false);
        n.set_security_class(SecurityClass::S2Authenticated, true);
        n.set_security_class(SecurityClass::S0Legacy, true);
        assert_eq!(n.highest_security_class(), Some(SecurityClass::S2Authenticated));
        n.endpoint_mut(0).add_supported(0x25, true);
        n.endpoint_mut(0).add_supported(0x5e, false);
        assert!(n.is_secure(0, 0x25));
        assert!(!n.is_secure(0, 0x5e));
        assert!(!n.is_secure(0, 0x9f));
    }
}
