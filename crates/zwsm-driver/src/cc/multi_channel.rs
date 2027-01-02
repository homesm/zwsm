//! Multi Channel: a node's endpoints and their command classes.

use serde_json::json;
use zwsm_proto::cc::id;
use zwsm_proto::security::SecurityClass;
use zwsm_proto::serialapi;

use super::{Ctx, Rx};
use crate::driver::DriverError;
use crate::tx::{Security, SendOptions};

/// Endpoints at most (the specification allows 127).
const MAX_ENDPOINTS: u8 = 127;

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match cmd {
        // Capability Report: endpoint, generic, specific, CCs.
        0x0A => {
            if p.len() < 3 {
                return;
            }
            let ep = p[0] & 0x7F;
            if ep == 0 || ep > MAX_ENDPOINTS {
                return;
            }
            let (supported, controlled) = serialapi::parse_cc_list(&p[3..]);
            if let Some(n) = rx.d.lock().nodes.get_mut(&rx.meta.node) {
                let e = n.endpoint_mut(ep);
                e.generic = p[1];
                e.specific = p[2];
                for cc in supported {
                    e.add_supported(cc, false);
                }
                for cc in controlled {
                    e.add_controlled(cc);
                }
            }
        }
        // Aggregated Members Report: endpoint, mask length, mask.
        0x0F => {
            if p.len() < 2 {
                return;
            }
            let members = serialapi::parse_node_mask(p.get(2..2 + p[1] as usize).unwrap_or(&[]), 1);
            rx.store_internal(
                "aggregatedMembers",
                json!({ "endpoint": p[0] & 0x7F, "members": members }),
            );
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    if c.ep != 0 {
        return Ok(());
    }
    if c.version() < 2 {
        // Multi Instance (version 1): instances per command class.
        let ccs: Vec<u16> =
            c.d.with_node(c.node, |n| {
                n.root()
                    .ccs
                    .iter()
                    .filter(|(_, i)| i.supported)
                    .map(|(cc, _)| *cc)
                    .collect()
            })
            .unwrap_or_default();
        for cc in ccs.into_iter().filter(|cc| *cc <= 0xFF) {
            let target = cc as u8;
            if let Ok(p) = c
                .get_where(vec![0x60, 0x04, target], 0x05, move |p| {
                    p.first() == Some(&target)
                })
                .await
            {
                let count = p.get(1).copied().unwrap_or(0).min(MAX_ENDPOINTS);
                if let Some(n) = c.d.lock().nodes.get_mut(&c.node) {
                    for ep in 1..=count {
                        n.endpoint_mut(ep).add_supported(cc, false);
                    }
                }
            }
        }
        return Ok(());
    }
    let r = c.get(vec![0x60, 0x07], 0x08).await?;
    let flags = r.first().copied().unwrap_or(0);
    let individual = r.get(1).map(|b| b & 0x7F).unwrap_or(0).min(MAX_ENDPOINTS);
    let aggregated = r
        .get(2)
        .map(|b| b & 0x7F)
        .unwrap_or(0)
        .min(MAX_ENDPOINTS - individual);
    let identical = flags & 0x40 != 0;
    if let Some(n) = c.d.lock().nodes.get_mut(&c.node) {
        n.cache.endpoints_identical = identical;
        n.cache.endpoints_dynamic = flags & 0x80 != 0;
    }
    c.store_internal("individualCount", json!(individual));
    c.store_internal("aggregatedCount", json!(aggregated));
    let count = individual + aggregated;
    for ep in 1..=count {
        if identical && ep > 1 && ep <= individual {
            // Same capabilities as endpoint 1.
            if let Some(n) = c.d.lock().nodes.get_mut(&c.node) {
                let first = n.endpoint(1).cloned();
                if let Some(mut e) = first {
                    e.index = ep;
                    for i in e.ccs.values_mut() {
                        i.interviewed = false;
                    }
                    n.cache.endpoints.insert(ep, e);
                }
            }
            continue;
        }
        let _ = c
            .get_where(vec![0x60, 0x09, ep], 0x0A, move |p| {
                p.first().map(|b| b & 0x7F) == Some(ep)
            })
            .await?;
        if ep > individual {
            let _ = c
                .get_where(vec![0x60, 0x0E, ep], 0x0F, move |p| {
                    p.first().map(|b| b & 0x7F) == Some(ep)
                })
                .await;
        }
    }
    // For a secure node: which endpoint command classes need security.
    let class = c.d.with_node(c.node, |n| n.highest_security_class()).flatten();
    if let Some(class) = class.filter(|c| *c != SecurityClass::None) {
        for ep in 1..=count {
            let (security, cmd, report) = if class.is_s2() {
                (Security::S2(class), vec![0x9F, 0x0D], (id::SECURITY_2, 0x0E))
            } else {
                (Security::S0, vec![0x98, 0x02], (id::SECURITY, 0x03))
            };
            let opts = SendOptions::default().with_security(security);
            if let Ok(p) = c.d.request(c.node, ep, cmd, report.0, report.1, opts).await {
                let list = if report.0 == id::SECURITY {
                    p.get(1..).unwrap_or(&[]).to_vec()
                } else {
                    p
                };
                let (secure, _) = serialapi::parse_cc_list(&list);
                if let Some(n) = c.d.lock().nodes.get_mut(&c.node) {
                    let e = n.endpoint_mut(ep);
                    for cc in secure {
                        e.add_supported(cc, true);
                    }
                }
            }
        }
    }
    Ok(())
}
