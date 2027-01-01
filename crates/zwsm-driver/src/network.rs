//! Network maintenance: neighbour updates, routes, the network map, background noise.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::json;
use tracing::{info, warn};
use zwsm_proto::cc::id;
use zwsm_proto::func;
use zwsm_proto::serialapi::{self, neighbor_update, parse_node_mask};

use crate::driver::{Driver, DriverError, Event};
use crate::node::NodeStatus;
use crate::serial::{Expect, LONG_CALLBACK_TIMEOUT, Priority, Session};

impl Driver {
    /// Asks a node to find its neighbours again; true when it reported done.
    pub async fn update_neighbors(&self, node: u16) -> Result<bool, DriverError> {
        let t = self.controller().node_id_type();
        let r = self
            .api()?
            .request(
                serialapi::request_node_neighbor_update(t, node),
                Expect::Callback {
                    timeout: LONG_CALLBACK_TIMEOUT,
                    until: Some(|s| s != neighbor_update::STARTED),
                },
                Priority::Controller,
                Session::Last,
            )
            .await?;
        Ok(r.last_callback().get(1) == Some(&neighbor_update::DONE))
    }

    /// The node's neighbours as the controller knows them.
    pub async fn neighbors(&self, node: u16) -> Result<Vec<u16>, DriverError> {
        let t = self.controller().node_id_type();
        let r = self
            .call(serialapi::get_routing_info(t, node, false, false))
            .await?;
        Ok(parse_node_mask(&r, 1)
            .into_iter()
            .filter(|n| *n != node)
            .collect())
    }

    /// Return routes from `node` to `destination` (the controller: SUC return route).
    pub async fn assign_return_route(&self, node: u16, destination: u16) -> Result<bool, DriverError> {
        let t = self.controller().node_id_type();
        let own = self.controller().own_node_id;
        let frame = if destination == own {
            serialapi::node_request(func::ASSIGN_SUC_RETURN_ROUTE, t, node)
        } else {
            serialapi::assign_return_route(t, node, destination)
        };
        let r = self
            .api()?
            .request(
                frame,
                Expect::ResponseThenCallback {
                    timeout: LONG_CALLBACK_TIMEOUT,
                    until: None,
                },
                Priority::Controller,
                Session::Last,
            )
            .await?;
        Ok(r.last_callback().get(1) == Some(&0))
    }

    pub async fn delete_return_routes(&self, node: u16) -> Result<(), DriverError> {
        let t = self.controller().node_id_type();
        for f in [func::DELETE_RETURN_ROUTE, func::DELETE_SUC_RETURN_ROUTE] {
            if self.controller().supports(f) {
                let _ = self
                    .api()?
                    .request(
                        serialapi::node_request(f, t, node),
                        Expect::ResponseThenCallback {
                            timeout: LONG_CALLBACK_TIMEOUT,
                            until: None,
                        },
                        Priority::Controller,
                        Session::Last,
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// Rebuilds a node's routes: its neighbours, then return routes to this controller and to
    /// every node its associations report to.
    pub async fn rebuild_node_routes(&self, node: u16) -> Result<bool, DriverError> {
        let own = self.controller().own_node_id;
        if node == own {
            return Err(DriverError::InvalidArgument(
                "the controller's own routes are not rebuilt".into(),
            ));
        }
        let ok = self.update_neighbors(node).await?;
        self.delete_return_routes(node).await?;
        self.assign_return_route(node, own).await?;
        let mut targets: Vec<u16> = self
            .with_node(node, |n| {
                n.cache
                    .association_groups
                    .values()
                    .flat_map(|g| g.values())
                    .flat_map(|g| g.members.iter().map(|(m, _)| *m))
                    .collect()
            })
            .unwrap_or_default();
        targets.sort_unstable();
        targets.dedup();
        for t in targets.into_iter().filter(|t| *t != own && *t != node).take(4) {
            let _ = self.assign_return_route(node, t).await;
        }
        Ok(ok)
    }

    /// Rebuilds the routes of every listening node, one at a time, reporting progress.
    pub async fn rebuild_routes(&self) {
        let own = self.controller().own_node_id;
        let ids: Vec<u16> = self
            .node_ids()
            .into_iter()
            .filter(|n| *n != own)
            .filter(|n| {
                self.with_node(*n, |x| !x.can_sleep() && x.status != NodeStatus::Dead)
                    .unwrap_or(false)
            })
            .collect();
        let mut progress: BTreeMap<u16, &'static str> = ids.iter().map(|n| (*n, "pending")).collect();
        self.emit(Event::RebuildRoutes {
            node_id: None,
            state: "started".into(),
            progress: Some(json!(progress)),
        });
        for n in ids {
            let r = self.rebuild_node_routes(n).await;
            let state = match r {
                Ok(true) => "done",
                Ok(false) => "failed",
                Err(e) => {
                    warn!(node = n, error = %e, "rebuilding routes failed");
                    "failed"
                }
            };
            progress.insert(n, state);
            self.emit(Event::RebuildRoutes {
                node_id: Some(n),
                state: state.into(),
                progress: Some(json!(progress)),
            });
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        info!("routes rebuilt");
        self.emit(Event::RebuildRoutes {
            node_id: None,
            state: "done".into(),
            progress: Some(json!(progress)),
        });
    }

    /// The background noise per channel (dBm).
    pub async fn background_rssi(&self) -> Result<Vec<Option<i8>>, DriverError> {
        let r = self.call(serialapi::empty(func::GET_BACKGROUND_RSSI)).await?;
        Ok(r.iter().map(|b| serialapi::Rssi::from_byte(*b).dbm()).collect())
    }

    /// Every node's neighbours, for the network map.
    pub async fn network_map(&self) -> BTreeMap<u16, Vec<u16>> {
        let mut out = BTreeMap::new();
        for n in self.node_ids() {
            if let Ok(nb) = self.neighbors(n).await {
                out.insert(n, nb);
            }
        }
        out
    }

    /// Tests the link to a node: `count` frames at a power level, through Powerlevel.
    pub async fn powerlevel_test(
        &self,
        node: u16,
        target: u16,
        powerlevel: u8,
        count: u16,
    ) -> Result<(), DriverError> {
        let c = count.to_be_bytes();
        self.send(
            node,
            0,
            vec![id::POWERLEVEL as u8, 0x04, target as u8, powerlevel, c[0], c[1]],
            crate::tx::SendOptions::default(),
        )
        .await?;
        Ok(())
    }
}
