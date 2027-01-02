//! Association, Multi Channel Association and Association Group Information: a node's groups,
//! their members, names and the commands they send. The Lifeline (group 1) gets this
//! controller during the interview, so that the node reports to it.

use std::collections::BTreeMap;

use serde_json::json;
use tracing::info;
use zwsm_proto::cc::id;

use super::{Ctx, Rx};
use crate::driver::{Driver, DriverError};
use crate::node::AssociationGroup;
use crate::tx::SendOptions;

/// Groups at most per endpoint, and members at most per group (bounds against bad reports).
const MAX_GROUPS: u8 = 64;
const MAX_MEMBERS: usize = 232;

fn groups_mut(n: &mut crate::node::Node, ep: u8) -> &mut BTreeMap<u8, AssociationGroup> {
    n.cache.association_groups.entry(ep).or_default()
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    let (node, ep) = (rx.meta.node, rx.meta.endpoint);
    match (rx.cc, cmd) {
        // Groupings Report: count.
        (id::ASSOCIATION, 0x06) | (id::MULTI_CHANNEL_ASSOCIATION, 0x06) => {
            let count = p.first().copied().unwrap_or(0).min(MAX_GROUPS);
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                let g = groups_mut(n, ep);
                for i in 1..=count {
                    g.entry(i).or_default();
                }
                g.retain(|k, _| *k <= count);
            }
        }
        // Association Report: group, max nodes, reports to follow, nodes.
        (id::ASSOCIATION, 0x03) => {
            if p.len() < 3 {
                return;
            }
            let (group, max) = (p[0], p[1]);
            let members: Vec<(u16, Option<u8>)> = p[3..]
                .iter()
                .take(MAX_MEMBERS)
                .map(|n| (u16::from(*n), None))
                .collect();
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                let g = groups_mut(n, ep).entry(group).or_default();
                g.max_nodes = max;
                // A report may follow another: the first of a series replaces the members.
                g.members.retain(|(_, e)| e.is_some());
                g.members.extend(members);
            }
            rx.d.cache_changed(node);
        }
        // Multi Channel Association Report: group, max, follow, nodes, marker, (node, endpoint)…
        (id::MULTI_CHANNEL_ASSOCIATION, 0x03) => {
            if p.len() < 3 {
                return;
            }
            let (group, max) = (p[0], p[1]);
            let mut members = Vec::new();
            let rest = &p[3..];
            let marker = rest.iter().position(|b| *b == 0x00);
            let (plain, mc) = match marker {
                Some(i) => (&rest[..i], &rest[i + 1..]),
                None => (rest, &[][..]),
            };
            members.extend(plain.iter().map(|n| (u16::from(*n), None)));
            for pair in mc.chunks(2).filter(|c| c.len() == 2) {
                let ep_byte = pair[1];
                if ep_byte & 0x80 != 0 {
                    // A bitmask of endpoints 1–7.
                    for bit in 0..7 {
                        if ep_byte & (1 << bit) != 0 {
                            members.push((u16::from(pair[0]), Some(bit + 1)));
                        }
                    }
                } else {
                    members.push((u16::from(pair[0]), Some(ep_byte)));
                }
            }
            members.truncate(MAX_MEMBERS);
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                let g = groups_mut(n, ep).entry(group).or_default();
                g.max_nodes = max;
                g.multi_channel = true;
                g.members = members;
            }
            rx.d.cache_changed(node);
        }
        // AGI Name Report: group, length, name.
        (id::ASSOCIATION_GROUP_INFO, 0x02) => {
            if p.len() < 2 {
                return;
            }
            let name = String::from_utf8_lossy(p.get(2..2 + p[1] as usize).unwrap_or(&[])).to_string();
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                groups_mut(n, ep).entry(p[0]).or_default().label = Some(name);
            }
        }
        // AGI Info Report: flags and count, then 7 bytes per group.
        (id::ASSOCIATION_GROUP_INFO, 0x04) => {
            let Some(first) = p.first() else { return };
            rx.store_internal("hasDynamicInfo", json!(first & 0x40 != 0));
            let count = (first & 0x3F) as usize;
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                for i in 0..count {
                    let Some(g) = p.get(1 + i * 7..8 + i * 7) else {
                        break;
                    };
                    let profile = u16::from_be_bytes([g[2], g[3]]);
                    let e = groups_mut(n, ep).entry(g[0]).or_default();
                    e.profile = Some(profile);
                    e.lifeline = profile == 0x0001;
                }
            }
        }
        // AGI Command List Report: group, length, (CC, command) pairs.
        (id::ASSOCIATION_GROUP_INFO, 0x06) => {
            if p.len() < 2 {
                return;
            }
            let list = p.get(2..2 + p[1] as usize).unwrap_or(&[]);
            let mut cmds: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
            let mut i = 0;
            while i + 1 < list.len() {
                let (cc, cmd, step) = if list[i] >= 0xF1 && i + 2 < list.len() {
                    ((u16::from(list[i]) << 8) | u16::from(list[i + 1]), list[i + 2], 3)
                } else {
                    (u16::from(list[i]), list[i + 1], 2)
                };
                cmds.entry(cc).or_default().push(cmd);
                i += step;
            }
            if let Some(n) = rx.d.lock().nodes.get_mut(&node) {
                groups_mut(n, ep).entry(p[0]).or_default().commands = cmds;
            }
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    // Multi Channel Association covers Association when both are there.
    if c.cc == id::ASSOCIATION && c.supports(id::MULTI_CHANNEL_ASSOCIATION) {
        return Ok(());
    }
    match c.cc {
        id::ASSOCIATION | id::MULTI_CHANNEL_ASSOCIATION => {
            let ccb = c.cc as u8;
            let p = c.get(vec![ccb, 0x05], 0x06).await?;
            let count = p.first().copied().unwrap_or(0).min(MAX_GROUPS);
            for group in 1..=count {
                let g = group;
                let _ = c
                    .get_where(vec![ccb, 0x02, group], 0x03, move |p| p.first() == Some(&g))
                    .await;
            }
            ensure_lifeline(c).await;
            Ok(())
        }
        id::ASSOCIATION_GROUP_INFO => {
            let count =
                c.d.with_node(c.node, |n| {
                    n.cache
                        .association_groups
                        .get(&c.ep)
                        .map(|g| g.len())
                        .unwrap_or(0)
                })
                .unwrap_or(0)
                .min(MAX_GROUPS as usize) as u8;
            for group in 1..=count {
                let g = group;
                let _ = c
                    .get_where(vec![0x59, 0x01, group], 0x02, move |p| p.first() == Some(&g))
                    .await;
                let _ = c
                    .get_where(vec![0x59, 0x03, 0x00, group], 0x04, move |p| p.get(1) == Some(&g))
                    .await;
                let _ = c
                    .get_where(vec![0x59, 0x05, 0x00, group], 0x06, move |p| {
                        p.first() == Some(&g)
                    })
                    .await;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The Lifeline (group 1, or the group AGI names Lifeline) gets this controller.
async fn ensure_lifeline(c: &Ctx<'_>) {
    let own = c.d.controller().own_node_id;
    let lifeline =
        c.d.with_node(c.node, |n| {
            n.cache.association_groups.get(&c.ep).and_then(|g| {
                g.iter()
                    .find(|(_, x)| x.lifeline)
                    .map(|(k, _)| *k)
                    .or_else(|| g.contains_key(&1).then_some(1))
            })
        })
        .flatten();
    let Some(group) = lifeline else { return };
    let present =
        c.d.with_node(c.node, |n| {
            n.cache
                .association_groups
                .get(&c.ep)
                .and_then(|g| g.get(&group))
                .is_some_and(|g| g.members.iter().any(|(m, _)| *m == own))
        })
        .unwrap_or(false);
    if present {
        return;
    }
    // A node with endpoints reports per endpoint: a multi channel lifeline to endpoint 0.
    let mc = c.supports(id::MULTI_CHANNEL_ASSOCIATION);
    let has_endpoints =
        c.d.with_node(c.node, |n| n.cache.endpoints.len() > 1)
            .unwrap_or(false);
    let cmd = if mc && has_endpoints {
        vec![0x8E, 0x01, group, 0x00, own as u8, 0x00]
    } else if mc {
        vec![0x8E, 0x01, group, own as u8]
    } else {
        vec![0x85, 0x01, group, own as u8]
    };
    if c.send(cmd).await.is_ok() {
        info!(node = c.node, group, "lifeline set to this controller");
        let ccb = if mc { 0x8E } else { 0x85 };
        let g = group;
        let _ = c
            .get_where(vec![ccb, 0x02, group], 0x03, move |p| p.first() == Some(&g))
            .await;
    }
}

/// An association target: a node, or an endpoint of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub node_id: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<u8>,
}

impl Driver {
    pub fn association_groups(&self, node: u16, ep: u8) -> BTreeMap<u8, AssociationGroup> {
        self.with_node(node, |n| {
            n.cache.association_groups.get(&ep).cloned().unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Adds (or with `remove`, removes) members of a group.
    pub async fn change_associations(
        &self,
        node: u16,
        ep: u8,
        group: u8,
        targets: &[Target],
        remove: bool,
    ) -> Result<(), DriverError> {
        let (mc, max) = self
            .with_node(node, |n| {
                (
                    n.supports(ep, id::MULTI_CHANNEL_ASSOCIATION),
                    n.cache
                        .association_groups
                        .get(&ep)
                        .and_then(|g| g.get(&group))
                        .map(|g| g.max_nodes)
                        .unwrap_or(0),
                )
            })
            .ok_or(DriverError::UnknownNode(node))?;
        if !remove && targets.iter().any(|t| t.endpoint.is_some()) && !mc {
            return Err(DriverError::Unsupported(
                "the node does not support associations to endpoints".into(),
            ));
        }
        if !remove && max > 0 && targets.len() > max as usize {
            return Err(DriverError::InvalidArgument(format!(
                "group {group} takes at most {max} members"
            )));
        }
        let ccb: u8 = if mc { 0x8E } else { 0x85 };
        let mut cmd = vec![ccb, if remove { 0x04 } else { 0x01 }, group];
        for t in targets.iter().filter(|t| t.endpoint.is_none()) {
            cmd.push(t.node_id as u8);
        }
        let with_ep: Vec<&Target> = targets.iter().filter(|t| t.endpoint.is_some()).collect();
        if !with_ep.is_empty() {
            cmd.push(0x00);
            for t in with_ep {
                cmd.push(t.node_id as u8);
                cmd.push(t.endpoint.unwrap_or(0));
            }
        }
        self.send(
            node,
            ep,
            cmd,
            SendOptions::supervised().waiting(std::time::Duration::from_secs(0)),
        )
        .await?;
        let g = group;
        let _ = self
            .request_matching(
                node,
                ep,
                vec![ccb, 0x02, group],
                u16::from(ccb),
                Box::new(move |c, p| c == 0x03 && p.first() == Some(&g)),
                SendOptions::default(),
            )
            .await;
        Ok(())
    }
}
