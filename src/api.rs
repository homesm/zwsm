//! The HTTP API and the event WebSocket (`/api/v1/...`), and the web UI's files. Everything
//! about one network is under `/api/v1/networks/<id>/`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use zwsm_driver::cc::association::Target;
use zwsm_driver::cc::{SetOptions, set_value};
use zwsm_driver::inclusion::{Grant, Provisioning, Strategy};
use zwsm_driver::{DriverError, Node};
use zwsm_proto::cc::spec::{cc_name, device_class_name};
use zwsm_proto::security::SecurityClass;
use zwsm_proto::value::{Duration as ZDuration, ValueId};

use crate::app::{App, AppError, Change, MqttChoice, Net};
use crate::config::NetworkConfig;

/// A WebSocket client that falls this far behind is sent a new snapshot.
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Request bodies at most.
const BODY_LIMIT: usize = 64 * 1024;

type AppState = Arc<App>;

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<DriverError> for ApiError {
    fn from(e: DriverError) -> Self {
        let code = match &e {
            DriverError::NotReady => StatusCode::SERVICE_UNAVAILABLE,
            DriverError::UnknownNode(_) => StatusCode::NOT_FOUND,
            DriverError::InvalidArgument(_) | DriverError::Unsupported(_) => StatusCode::BAD_REQUEST,
            DriverError::Busy(_) => StatusCode::CONFLICT,
            DriverError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            _ => StatusCode::BAD_GATEWAY,
        };
        ApiError(code, e.to_string())
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

pub fn router(app: AppState) -> Router {
    let network = Router::new()
        .route("/", get(network).put(update_network).delete(remove_network))
        .route("/actions/{action}", post(network_action))
        .route("/controller", get(controller))
        .route("/nodes", get(nodes))
        .route("/nodes/{id}", get(node).delete(remove_failed))
        .route("/nodes/{id}/values", post(write_value))
        .route("/nodes/{id}/actions/{action}", post(node_action))
        .route(
            "/nodes/{id}/associations",
            get(associations).post(change_associations),
        )
        .route("/nodes/{id}/config/{param}", get(get_config).post(set_config))
        .route("/nodes/{id}/name", post(set_names))
        .route("/rebuild-routes", post(rebuild_routes))
        .route("/map", get(network_map))
        .route("/inclusion", post(inclusion))
        .route("/inclusion/grant", post(grant))
        .route("/inclusion/dsk", post(dsk))
        .route(
            "/provisioning",
            get(provisioning).post(provision).delete(unprovision),
        );
    let api = Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/networks", get(networks).post(add_network))
        .route("/api/v1/search", post(search))
        .nest("/api/v1/networks/{net}", network)
        .route("/api/v1/events", get(events))
        .layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::from_fn_with_state(app.clone(), access));
    #[cfg(feature = "ui")]
    let ui = if app.api.ui {
        crate::ui::router()
    } else {
        Router::new()
    };
    #[cfg(not(feature = "ui"))]
    let ui = Router::new();
    api.merge(ui).with_state(app)
}

/// A running network named in the path.
struct N(Arc<Net>);

impl FromRequestParts<AppState> for N {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let Path(p) = Path::<NetPath>::from_request_parts(parts, app)
            .await
            .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
        match app.net(&p.net) {
            Some(n) => Ok(N(n)),
            None if app.config().network(&p.net).is_some() => Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                format!("network {} is stopped", p.net),
            )),
            None => Err(ApiError(
                StatusCode::NOT_FOUND,
                format!("no network is called {}", p.net),
            )),
        }
    }
}

#[derive(Deserialize)]
struct NetPath {
    net: String,
}

#[derive(Deserialize)]
struct NodePath {
    id: u16,
}

#[derive(Deserialize)]
struct NodeActionPath {
    id: u16,
    action: String,
}

#[derive(Deserialize)]
struct ConfigPath {
    id: u16,
    param: u16,
}

impl From<AppError> for ApiError {
    fn from(e: AppError) -> Self {
        ApiError(StatusCode::BAD_REQUEST, e.0)
    }
}

/// Only this machine, unless a token is configured (then the token) or the API is open; without
/// a token, not for the pages of other sites.
async fn access(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Response {
    let token = &app.api.token;
    if !token.is_empty() {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let query = req
            .uri()
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("token=")));
        let given = bearer.or(query).unwrap_or("");
        if !constant_eq(given.as_bytes(), token.as_bytes()) {
            return ApiError(StatusCode::UNAUTHORIZED, "a valid token is needed".into()).into_response();
        }
    } else if !app.api.open && !peer.ip().is_loopback() {
        return ApiError(
            StatusCode::FORBIDDEN,
            "the API accepts only this machine; set [api] token or open".into(),
        )
        .into_response();
    } else if let Err(why) = from_own_page(&headers, app.api.open) {
        return ApiError(StatusCode::FORBIDDEN, why.into()).into_response();
    }
    next.run(req).await
}

/// Without a token the only proof is where a request comes from, and a browser here sends what
/// any web page asks of it. A page of another site names its `Origin`; one whose name was made
/// to resolve to this machine names itself as the `Host`. Programs that are no browser send no
/// `Origin`, and this machine's address or `localhost` as the `Host`.
fn from_own_page(headers: &HeaderMap, open: bool) -> Result<(), &'static str> {
    let host = headers.get(header::HOST).map(|v| v.to_str().unwrap_or(""));
    // An open API has names zwsm does not know.
    if !open && host.is_some_and(|h| !names_this_machine(h)) {
        return Err("the API answers here only to localhost; set [api] token or open for another name");
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return Ok(());
    };
    // `null` and what is no text match no host.
    let origin = origin.to_str().unwrap_or("");
    let page = origin.split_once("://").map(|(_, authority)| authority);
    let same = page.is_some_and(|p| host.is_some_and(|h| h.eq_ignore_ascii_case(p)));
    // A page served by this machine itself on another port is not another site's.
    if same || (!open && page.is_some_and(names_this_machine)) {
        Ok(())
    } else {
        Err("a page of another site may not use the API; set [api] token")
    }
}

/// Whether `host[:port]` is `localhost` or a loopback address.
fn names_this_machine(authority: &str) -> bool {
    let host = match authority.strip_prefix('[').and_then(|a| a.split_once(']')) {
        Some((v6, _)) => v6,
        None => authority.split_once(':').map_or(authority, |(h, _)| h),
    };
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn health(State(app): State<AppState>) -> ApiResult {
    let nets = app.network_views();
    let ready = nets.iter().filter(|n| n["state"] == "ready").count();
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_s": app.started.elapsed().as_secs(),
        "networks": nets.len(),
        "ready": ready,
        "nodes": app.nets().iter().map(|n| n.driver.node_ids().len()).sum::<usize>(),
    })))
}

async fn networks(State(app): State<AppState>) -> ApiResult {
    Ok(Json(
        json!({ "networks": app.network_views(), "limit": crate::config::NETWORK_LIMIT }),
    ))
}

fn view_of(app: &App, id: &str) -> Result<Value, ApiError> {
    app.network_views()
        .into_iter()
        .find(|v| v["id"] == id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no network is called {id}")))
}

/// A network as the API takes it: what people set; keys only when given.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NetworkBody {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    port: String,
    #[serde(default)]
    rf_region: String,
    #[serde(default = "yes")]
    soft_reset: bool,
    #[serde(default = "yes")]
    enabled: bool,
    /// Published over MQTT (when MQTT is on); left out keeps it as it is.
    #[serde(default)]
    mqtt: Option<bool>,
    /// The MQTT base topic; empty is `zwsm/<id>`; left out keeps it as it is.
    #[serde(default)]
    mqtt_base_topic: Option<String>,
}

fn yes() -> bool {
    true
}

impl NetworkBody {
    fn into_config(self, keep: Option<&NetworkConfig>) -> (NetworkConfig, MqttChoice) {
        let mut n = NetworkConfig::new(&self.id, self.name.trim(), self.port.trim());
        n.rf_region = self.rf_region.trim().to_ascii_lowercase();
        n.soft_reset = self.soft_reset;
        n.enabled = self.enabled;
        // Keys are never sent back and forth: the configured ones stay.
        if let Some(k) = keep {
            n.security = k.security.clone();
        }
        (
            n,
            MqttChoice {
                publish: self.mqtt,
                base_topic: self.mqtt_base_topic,
            },
        )
    }
}

async fn add_network(State(app): State<AppState>, Json(b): Json<NetworkBody>) -> ApiResult {
    if b.port.trim().is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "the controller's port is needed".into(),
        ));
    }
    let (n, mqtt) = b.into_config(None);
    let n = app.add_network(n, mqtt).await?;
    Ok(Json(json!({ "network": view_of(&app, &n.id)? })))
}

#[derive(Deserialize, Default)]
struct SearchBody {
    /// Only this port or device address.
    #[serde(default)]
    address: Option<String>,
}

/// Searches for Z-Wave controllers (USB ports, SLZB and SMHUB devices, or one address).
async fn search(State(app): State<AppState>, body: Option<Json<SearchBody>>) -> ApiResult {
    let address = body
        .and_then(|Json(b)| b.address)
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty());
    let report = app
        .search(crate::search::Options { address })
        .await
        .map_err(|e| ApiError(StatusCode::CONFLICT, e.0))?;
    Ok(Json(json!(report)))
}

async fn network(State(app): State<AppState>, Path(p): Path<NetPath>) -> ApiResult {
    Ok(Json(json!({ "network": view_of(&app, &p.net)? })))
}

async fn update_network(
    State(app): State<AppState>,
    Path(p): Path<NetPath>,
    Json(b): Json<NetworkBody>,
) -> ApiResult {
    let config = app.config();
    let Some(old) = config.network(&p.net) else {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("no network is called {}", p.net),
        ));
    };
    let (n, mqtt) = b.into_config(Some(old));
    let n = app.update_network(&p.net, n, mqtt).await?;
    Ok(Json(json!({ "network": view_of(&app, &n.id)? })))
}

#[derive(Deserialize)]
struct RemoveQuery {
    #[serde(default)]
    forget: bool,
}

async fn remove_network(
    State(app): State<AppState>,
    Path(p): Path<NetPath>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult {
    app.remove_network(&p.net, q.forget).await?;
    Ok(Json(json!({ "removed": p.net, "forgotten": q.forget })))
}

#[derive(Deserialize)]
struct NetActionPath {
    net: String,
    action: String,
}

async fn network_action(State(app): State<AppState>, Path(p): Path<NetActionPath>) -> ApiResult {
    match p.action.as_str() {
        "start" => app.set_enabled(&p.net, true).await?,
        "stop" => app.set_enabled(&p.net, false).await?,
        "restart" => app.restart_network(&p.net).await?,
        other => return Err(ApiError(StatusCode::NOT_FOUND, format!("unknown action {other}"))),
    }
    Ok(Json(json!({ "network": view_of(&app, &p.net)? })))
}

async fn controller(N(net): N) -> ApiResult {
    let d = &net.driver;
    Ok(Json(
        json!({ "state": d.controller_state(), "controller": d.controller(), "inclusion": d.last_inclusion() }),
    ))
}

pub fn node_summary(n: &Node) -> Value {
    let root = n.root();
    let p = n.cache.protocol.as_ref();
    json!({
        "id": n.id(),
        "name": n.cache.name,
        "location": n.cache.location,
        "status": n.status.label(),
        "ready": n.ready,
        "interviewStage": n.cache.interview_stage.label(),
        "interviewing": n.interviewing,
        "failedInterview": n.cache.failed_interview,
        "manufacturerId": n.cache.manufacturer_id,
        "productType": n.cache.product_type,
        "productId": n.cache.product_id,
        "firmwareVersion": n.cache.firmware_versions.first(),
        "isListening": p.map(|p| p.listening),
        "isFrequentListening": p.map(|p| p.flirs != 0),
        "isRouting": p.map(|p| p.routing),
        "isControllerNode": n.is_controller(),
        "highestSecurityClass": n.highest_security_class().map(SecurityClass::api_name),
        "deviceClass": {
            "basic": p.map(|p| p.basic),
            "generic": root.generic,
            "specific": root.specific,
            "label": device_class_name(root.generic, Some(root.specific)).or_else(|| device_class_name(root.generic, None)),
        },
        "endpoints": n.cache.endpoints.len(),
        "lastSeen": n.stats.last_seen,
        "zwavePlus": n.cache.zwave_plus,
    })
}

pub fn node_full(n: &Node) -> Value {
    let mut v = node_summary(n);
    let values: Vec<Value> = n
        .values
        .iter()
        .filter(|(_, s)| s.metadata.is_some())
        .map(|(id, s)| {
            json!({
                "commandClass": id.command_class,
                "commandClassName": cc_name(id.command_class),
                "endpoint": id.endpoint,
                "property": id.property,
                "propertyKey": id.property_key,
                "value": s.value,
                "metadata": s.metadata,
                "lastUpdate": s.updated_ms,
            })
        })
        .collect();
    let endpoints: Vec<Value> = n
        .cache
        .endpoints
        .values()
        .map(|e| {
            json!({
                "index": e.index,
                "generic": e.generic,
                "specific": e.specific,
                "commandClasses": e.ccs.iter().filter(|(_, c)| c.supported).map(|(id, c)| json!({
                    "id": id, "name": cc_name(*id), "version": c.version, "isSecure": c.secure,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    if let Some(o) = v.as_object_mut() {
        o.insert("values".into(), Value::Array(values));
        o.insert("endpoints".into(), Value::Array(endpoints));
        o.insert("securityClasses".into(), json!(n.cache.security_classes));
        o.insert("statistics".into(), json!(n.stats));
        o.insert("protocol".into(), json!(n.cache.protocol));
        o.insert("sdkVersion".into(), json!(n.cache.sdk_version));
        o.insert("firmwareVersions".into(), json!(n.cache.firmware_versions));
        o.insert("wakeUpInterval".into(), json!(n.cache.wake_up_interval));
    }
    v
}

async fn nodes(N(net): N) -> ApiResult {
    let list: Vec<Value> = net
        .driver
        .node_ids()
        .into_iter()
        .filter_map(|id| net.driver.with_node(id, node_summary))
        .collect();
    Ok(Json(json!({ "nodes": list })))
}

async fn node(N(net): N, Path(NodePath { id }): Path<NodePath>) -> ApiResult {
    net.driver
        .with_node(id, node_full)
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("node {id} is not in the network")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteBody {
    value_id: ValueId,
    value: Value,
    #[serde(default)]
    options: Option<Value>,
}

pub fn set_options(o: Option<&Value>) -> SetOptions {
    let mut s = SetOptions::default();
    if let Some(o) = o {
        s.transition = o.get("transitionDuration").and_then(ZDuration::from_json);
        s.volume = o.get("volume").and_then(|v| v.as_u64()).map(|v| v.min(100) as u8);
    }
    s
}

async fn write_value(
    N(net): N,
    Path(NodePath { id }): Path<NodePath>,
    Json(b): Json<WriteBody>,
) -> ApiResult {
    let r = set_value(
        &net.driver,
        id,
        &b.value_id,
        &b.value,
        &set_options(b.options.as_ref()),
    )
    .await?;
    Ok(Json(json!({ "result": r })))
}

async fn node_action(N(net): N, Path(NodeActionPath { id, action }): Path<NodeActionPath>) -> ApiResult {
    let d = &net.driver;
    if d.node(id).is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("node {id} is not in the network"),
        ));
    }
    match action.as_str() {
        "ping" => Ok(Json(json!({ "alive": d.ping(id).await }))),
        "refresh" => {
            let d2 = d.clone();
            tokio::spawn(async move { d2.refresh_node(id).await });
            Ok(Json(json!({ "started": true })))
        }
        "reinterview" => {
            d.reinterview(id).await?;
            Ok(Json(json!({ "started": true })))
        }
        "neighbors" => Ok(Json(json!({ "result": d.update_neighbors(id).await? }))),
        "routes" => Ok(Json(json!({ "result": d.rebuild_node_routes(id).await? }))),
        "replace" => {
            d.replace_failed_node(id, Strategy::Default).await?;
            Ok(Json(json!({ "started": true })))
        }
        other => Err(ApiError(StatusCode::NOT_FOUND, format!("unknown action {other}"))),
    }
}

async fn remove_failed(N(net): N, Path(NodePath { id }): Path<NodePath>) -> ApiResult {
    net.driver.remove_failed_node(id).await?;
    Ok(Json(json!({ "removed": id })))
}

#[derive(Deserialize)]
struct EndpointQuery {
    #[serde(default)]
    endpoint: u8,
}

async fn associations(
    N(net): N,
    Path(NodePath { id }): Path<NodePath>,
    Query(q): Query<EndpointQuery>,
) -> ApiResult {
    Ok(Json(
        json!({ "groups": net.driver.association_groups(id, q.endpoint) }),
    ))
}

#[derive(Deserialize)]
struct AssocBody {
    #[serde(default)]
    endpoint: u8,
    group: u8,
    targets: Vec<Target>,
    #[serde(default)]
    remove: bool,
}

async fn change_associations(
    N(net): N,
    Path(NodePath { id }): Path<NodePath>,
    Json(b): Json<AssocBody>,
) -> ApiResult {
    net.driver
        .change_associations(id, b.endpoint, b.group, &b.targets, b.remove)
        .await?;
    Ok(Json(
        json!({ "groups": net.driver.association_groups(id, b.endpoint) }),
    ))
}

async fn get_config(
    N(net): N,
    Path(ConfigPath { id, param }): Path<ConfigPath>,
    Query(q): Query<EndpointQuery>,
) -> ApiResult {
    Ok(Json(
        json!({ "value": net.driver.get_config_param(id, q.endpoint, param).await? }),
    ))
}

#[derive(Deserialize)]
struct ConfigBody {
    value: i64,
    size: u8,
    #[serde(default)]
    endpoint: u8,
}

async fn set_config(
    N(net): N,
    Path(ConfigPath { id, param }): Path<ConfigPath>,
    Json(b): Json<ConfigBody>,
) -> ApiResult {
    Ok(Json(
        json!({ "result": net.driver.set_config_param(id, b.endpoint, param, b.value, b.size).await? }),
    ))
}

#[derive(Deserialize)]
struct NamesBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    location: Option<String>,
}

async fn set_names(N(net): N, Path(NodePath { id }): Path<NodePath>, Json(b): Json<NamesBody>) -> ApiResult {
    if let Some(n) = &b.name {
        net.driver.set_node_name(id, n.trim()).await?;
    }
    if let Some(l) = &b.location {
        net.driver.set_node_location(id, l.trim()).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

async fn rebuild_routes(N(net): N) -> ApiResult {
    let d = net.driver.clone();
    tokio::spawn(async move { d.rebuild_routes().await });
    Ok(Json(json!({ "started": true })))
}

async fn network_map(N(net): N) -> ApiResult {
    Ok(Json(json!({ "neighbors": net.driver.network_map().await })))
}

#[derive(Deserialize)]
struct InclusionBody {
    action: String,
    #[serde(default)]
    strategy: Strategy,
    #[serde(default)]
    seconds: Option<u64>,
}

async fn inclusion(N(net): N, Json(b): Json<InclusionBody>) -> ApiResult {
    let window = Duration::from_secs(b.seconds.unwrap_or(60).clamp(1, 600));
    let d = &net.driver;
    match b.action.as_str() {
        "start" => d.begin_inclusion(b.strategy, window).await?,
        "stop" => d.stop_inclusion().await?,
        "start_exclusion" => d.begin_exclusion(window).await?,
        "stop_exclusion" => d.stop_exclusion().await?,
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown action {other}"),
            ));
        }
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrantBody {
    security_classes: Vec<SecurityClass>,
    #[serde(default)]
    client_side_auth: bool,
}

async fn grant(N(net): N, Json(b): Json<GrantBody>) -> ApiResult {
    net.driver.grant_security_classes(Grant {
        classes: b.security_classes,
        client_side_auth: b.client_side_auth,
    })?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct DskBody {
    pin: String,
}

async fn dsk(N(net): N, Json(b): Json<DskBody>) -> ApiResult {
    net.driver.validate_dsk(&b.pin)?;
    Ok(Json(json!({ "ok": true })))
}

async fn provisioning(N(net): N) -> ApiResult {
    Ok(Json(json!({ "entries": net.driver.provisioning_entries() })))
}

async fn provision(State(app): State<AppState>, N(net): N, Json(entry): Json<Provisioning>) -> ApiResult {
    net.driver.provision(entry)?;
    app.save_provisioning(&net);
    let _ = net.driver.enable_smart_start().await;
    Ok(Json(json!({ "entries": net.driver.provisioning_entries() })))
}

#[derive(Deserialize)]
struct DskQuery {
    dsk: String,
}

async fn unprovision(State(app): State<AppState>, N(net): N, Query(q): Query<DskQuery>) -> ApiResult {
    let removed = net.driver.unprovision(&q.dsk);
    app.save_provisioning(&net);
    Ok(Json(json!({ "removed": removed })))
}

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    network: Option<String>,
}

/// The event stream: the networks, then a snapshot of the named network and every one of its
/// events as it happens; the networks again whenever they change.
async fn events(State(app): State<AppState>, Query(q): Query<EventsQuery>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(BODY_LIMIT)
        .on_upgrade(move |socket| stream(app, q.network, socket))
}

fn snapshot(net: &Net) -> Value {
    let d = &net.driver;
    let nodes: Vec<Value> = d
        .node_ids()
        .into_iter()
        .filter_map(|id| d.with_node(id, node_full))
        .collect();
    json!({
        "type": "snapshot",
        "network": net.id,
        "state": d.controller_state(),
        "controller": d.controller(),
        "inclusion": d.last_inclusion(),
        "nodes": nodes,
    })
}

fn networks_message(app: &App) -> Value {
    json!({ "type": "networks", "networks": app.network_views() })
}

async fn stream(app: AppState, network: Option<String>, mut socket: WebSocket) {
    let mut changes = app.subscribe();
    if send(&mut socket, networks_message(&app)).await.is_err() {
        return;
    }
    let mut net = network.as_deref().and_then(|id| app.net(id));
    let mut rx = net.as_ref().map(|n| n.driver.subscribe());
    if let Some(n) = &net
        && send(&mut socket, snapshot(n)).await.is_err()
    {
        return;
    }
    loop {
        let msg = tokio::select! {
            e = async {
                match rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => match e {
                Ok(ev) => json!({ "type": "event", "network": network, "event": ev }),
                Err(broadcast::error::RecvError::Lagged(_)) => match &net {
                    Some(n) => snapshot(n),
                    None => continue,
                },
                Err(broadcast::error::RecvError::Closed) => {
                    rx = None;
                    continue;
                }
            },
            c = changes.recv() => {
                match c {
                    Ok(Change::Started(id)) | Ok(Change::Stopped(id)) if network.as_deref() == Some(id.as_str()) => {
                        // The named network has another driver now (or none).
                        net = app.net(&id);
                        rx = net.as_ref().map(|n| n.driver.subscribe());
                        if let Some(n) = &net
                            && send(&mut socket, snapshot(n)).await.is_err() {
                                return;
                            }
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                }
                networks_message(&app)
            }
            m = socket.recv() => match m {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => continue,
            }
        };
        if send(&mut socket, msg).await.is_err() {
            return;
        }
    }
}

async fn send(socket: &mut WebSocket, v: Value) -> Result<(), ()> {
    let text = v.to_string();
    match tokio::time::timeout(WS_SEND_TIMEOUT, socket.send(Message::Text(text.into()))).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ApiConfig, Config};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The API of an application without networks; its address.
    async fn served(dir: &std::path::Path, api: ApiConfig) -> SocketAddr {
        let config = Config {
            api,
            ..Config::default()
        };
        let app = App::start(config, dir.join("zwsm.toml"), dir.to_path_buf())
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, service).await });
        at
    }

    /// The status of `GET /api/v1/health` with these header lines.
    async fn status(at: SocketAddr, headers: &str) -> u16 {
        let mut s = tokio::net::TcpStream::connect(at).await.unwrap();
        let request = format!("GET /api/v1/health HTTP/1.1\r\nConnection: close\r\n{headers}\r\n");
        s.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).await.unwrap();
        answer
            .split(' ')
            .nth(1)
            .and_then(|x| x.parse().ok())
            .unwrap_or_else(|| panic!("no status: {answer}"))
    }

    #[tokio::test]
    async fn a_page_of_another_site_does_not_reach_the_api() {
        let dir = tempfile::tempdir().unwrap();
        let at = served(dir.path(), ApiConfig::default()).await;
        let port = at.port();
        for ok in [
            format!("Host: 127.0.0.1:{port}\r\n"),
            format!("Host: localhost:{port}\r\n"),
            format!("Host: [::1]:{port}\r\n"),
            format!("Host: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n"),
            // A development server on this machine in front of it.
            "Host: 127.0.0.1:5173\r\nOrigin: http://127.0.0.1:5173\r\n".into(),
        ] {
            assert_eq!(status(at, &ok).await, 200, "{ok}");
        }
        for no in [
            // A name that another site had resolve to this machine.
            "Host: evil.example\r\n".to_string(),
            "Host: localhost.evil.example\r\n".into(),
            "Host: 127.0.0.1.evil.example\r\n".into(),
            // Another site's page asking this machine.
            format!("Host: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\n"),
            format!("Host: 127.0.0.1:{port}\r\nOrigin: null\r\n"),
        ] {
            assert_eq!(status(at, &no).await, 403, "{no}");
        }
    }

    #[tokio::test]
    async fn an_open_api_answers_its_own_pages_and_a_token_answers_for_itself() {
        let dir = tempfile::tempdir().unwrap();
        let open = ApiConfig {
            open: true,
            ..ApiConfig::default()
        };
        let at = served(dir.path(), open).await;
        assert_eq!(status(at, "Host: 192.168.1.20:8091\r\n").await, 200);
        let own = "Host: hub.local:8091\r\nOrigin: http://hub.local:8091\r\n";
        assert_eq!(status(at, own).await, 200);
        let foreign = "Host: 192.168.1.20:8091\r\nOrigin: https://evil.example\r\n";
        assert_eq!(status(at, foreign).await, 403);

        let dir = tempfile::tempdir().unwrap();
        let token = ApiConfig {
            token: "secret".into(),
            ..ApiConfig::default()
        };
        let at = served(dir.path(), token).await;
        let proxied = "Host: zwave.example\r\nOrigin: https://zwave.example\r\n";
        assert_eq!(status(at, proxied).await, 401);
        let with = format!("{proxied}Authorization: Bearer secret\r\n");
        assert_eq!(status(at, &with).await, 200);
    }
}
