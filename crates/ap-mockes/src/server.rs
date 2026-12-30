//! HTTP layer: routing, auth, handlers and ES-shaped errors.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, VARY, WWW_AUTHENTICATE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tower_http::compression::CompressionLayer;

pub mod aliases;
mod analysis;
mod cat_more;
mod cluster_settings;
mod console;
mod create;
mod datastreams;
mod detail;
mod docs;
mod faults;
mod health;
pub mod ilm;
pub mod insight;
pub mod relocation;
mod restrict;
pub mod security;
pub mod slm;
mod slowlog;
pub mod snapshots;
mod templates;

pub use detail::cores_of;
pub use faults::{Faults, Front};
pub use restrict::{Restrict, Style};
pub use security::{Privileges, Security};

use crate::cat::{CatApi, CatParams, indices_response, nodes_response, shards_response};
use crate::filter::{filter_path, resolve_indices};
use crate::generator::{Cluster, NO_NODE, NOW_MS, mix};

pub struct Credentials {
    pub user: String,
    pub password: String,
}

#[derive(Default)]
struct Settings {
    persistent: BTreeMap<String, Value>,
    transient: BTreeMap<String, Value>,
}

pub struct AppState {
    cluster: RwLock<Arc<Cluster>>,
    settings: Mutex<Settings>,
    credentials: Option<Credentials>,
    extra: detail::Extra,
    faults: Faults,
    relocation: relocation::Plan,
    security: Security,
    restrict: Restrict,
    aliases: aliases::Aliases,
    ilm: ilm::Ilm,
    slm: slm::Slm,
    snapshots: snapshots::Snapshots,
    created: create::Created,
    templates: templates::Templates,
    datastreams: datastreams::Members,
    insight: insight::Insight,
    docs: docs::Store,
}

impl AppState {
    pub fn new(cluster: Cluster, credentials: Option<Credentials>) -> Arc<Self> {
        let aliases = aliases::Aliases::default();
        aliases.seed_default(&cluster);
        let snapshots = snapshots::Snapshots::default();
        snapshots.seed_default(&cluster);
        Arc::new(AppState {
            cluster: RwLock::new(Arc::new(cluster)),
            settings: Mutex::new(Settings::default()),
            credentials,
            extra: detail::Extra::default(),
            faults: Faults::default(),
            relocation: relocation::Plan::default(),
            security: Security::default(),
            restrict: Restrict::default(),
            aliases,
            ilm: ilm::Ilm::default(),
            slm: slm::Slm::default(),
            snapshots,
            created: create::Created::default(),
            templates: templates::Templates::seeded(),
            datastreams: datastreams::Members::default(),
            insight: insight::Insight::default(),
            docs: docs::Store::default(),
        })
    }

    /// Cheap handle to the current data as the account sees it (only the visible indices when
    /// `restrict()` hides some); the lock is not held while the caller uses it.
    pub fn snapshot(&self) -> Arc<Cluster> {
        self.restrict.view(self.snapshot_full())
    }

    /// The current data, whatever the account may see (the cluster-wide APIs).
    pub fn snapshot_full(&self) -> Arc<Cluster> {
        Arc::clone(&self.cluster.read().expect("cluster lock poisoned"))
    }

    /// Planned moves and availability of the internal desired-balance API (tests, `--planned`).
    pub fn relocation(&self) -> &relocation::Plan {
        &self.relocation
    }

    /// The aliases (tests, `--aliases`).
    pub fn aliases(&self) -> &aliases::Aliases {
        &self.aliases
    }

    /// Policies, managed indices, and the mode of ILM (tests, `--ilm-managed`).
    pub fn ilm(&self) -> &ilm::Ilm {
        &self.ilm
    }

    /// Snapshot lifecycle policies and their mode (tests).
    pub fn slm(&self) -> &slm::Slm {
        &self.slm
    }

    /// Repositories and snapshots (tests, `--snapshots`).
    pub fn snapshots(&self) -> &snapshots::Snapshots {
        &self.snapshots
    }

    /// The permission pre-check and the refused marker setting (tests, `--privileges`).
    pub fn security(&self) -> &Security {
        &self.security
    }

    /// The rights of the account: cluster privileges, visible indices, and the style of the
    /// refusals (tests, `--restrict-cluster`, `--grant-cluster`, `--visible-prefixes`).
    pub fn restrict(&self) -> &Restrict {
        &self.restrict
    }

    /// The cancelled tasks and the `--broken` switch (tests).
    pub fn insight(&self) -> &insight::Insight {
        &self.insight
    }

    /// Latency and failure injection for write requests, and their log (tests).
    pub fn faults(&self) -> &Faults {
        &self.faults
    }

    /// Changes the dataset like a live cluster would (tests): applies `f` to a copy and
    /// publishes it.
    pub fn mutate<R>(&self, f: impl FnOnce(&mut Cluster) -> R) -> R {
        let mut guard = self.cluster.write().expect("cluster lock poisoned");
        let mut copy: Cluster = (**guard).clone();
        let result = f(&mut copy);
        *guard = Arc::new(copy);
        result
    }

    /// Applies `f` to a copy and publishes it only on success, so a failing multi-step
    /// request leaves the data untouched and readers never see partial changes.
    fn update<R, E>(&self, f: impl FnOnce(&mut Cluster) -> Result<R, E>) -> Result<R, E> {
        let mut guard = self.cluster.write().expect("cluster lock poisoned");
        let mut copy: Cluster = (**guard).clone();
        let result = f(&mut copy)?;
        *guard = Arc::new(copy);
        Ok(result)
    }
}

type Shared = State<Arc<AppState>>;
type Params = Query<HashMap<String, String>>;

pub struct ApiError {
    status: StatusCode,
    kind: &'static str,
    reason: String,
    extra: Vec<(&'static str, Value)>,
}

impl ApiError {
    fn new(status: StatusCode, kind: &'static str, reason: impl Into<String>) -> Self {
        ApiError {
            status,
            kind,
            reason: reason.into(),
            extra: Vec::new(),
        }
    }

    fn bad_request(reason: impl Into<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "illegal_argument_exception",
            reason,
        )
    }

    fn internal(reason: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "exception", reason)
    }

    fn index_not_found(name: &str) -> Self {
        let mut e = Self::new(
            StatusCode::NOT_FOUND,
            "index_not_found_exception",
            format!("no such index [{name}]"),
        );
        e.extra = vec![
            ("resource.type", json!("index_or_alias")),
            ("resource.id", json!(name)),
            ("index_uuid", json!("_na_")),
            ("index", json!(name)),
        ];
        e
    }

    /// What ReadonlyREST answers for an action no rule allows: 401 (1.59), or 403 (1.72, also for
    /// unknown credentials) when `forbidden` is set.
    fn forbidden_response(forbidden: bool) -> Self {
        let status = if forbidden {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::UNAUTHORIZED
        };
        let mut e = Self::new(status, "forbidden_response", "forbidden");
        e.extra = vec![("due_to", json!("OPERATION_NOT_ALLOWED"))];
        e
    }

    fn unauthorized(reason: String) -> Self {
        let mut e = Self::new(StatusCode::UNAUTHORIZED, "security_exception", reason);
        e.extra = vec![("header", json!({"WWW-Authenticate": [WWW_AUTH]}))];
        e
    }
}

const WWW_AUTH: &str = "Basic realm=\"security\", charset=\"UTF-8\"";

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut cause = json!({"type": self.kind, "reason": self.reason});
        for (k, v) in self.extra {
            cause[k] = v;
        }
        let mut error = cause.clone();
        error["root_cause"] = json!([cause]);
        let body = json!({"error": error, "status": self.status.as_u16()});
        let mut resp = (self.status, Json(body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            resp.headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static(WWW_AUTH));
        }
        resp
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("worker failed: {e}")))
}

fn flag(q: &HashMap<String, String>, key: &str) -> bool {
    q.get(key).is_some_and(|v| v.is_empty() || v == "true")
}

fn json_response(status: StatusCode, mut value: Value, q: &HashMap<String, String>) -> Response {
    if let Some(expr) = q.get("filter_path") {
        value = filter_path(value, expr);
    }
    let bytes = if flag(q, "pretty") {
        serde_json::to_vec_pretty(&value)
    } else {
        serde_json::to_vec(&value)
    }
    .unwrap_or_default();
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    resp
}

fn ok_json(value: Value, q: &HashMap<String, String>) -> Response {
    json_response(StatusCode::OK, value, q)
}

fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let encoded = value
        .strip_prefix("Basic ")
        .or_else(|| value.strip_prefix("basic "))?;
    let decoded = String::from_utf8(STANDARD.decode(encoded.trim()).ok()?).ok()?;
    let (user, pass) = decoded.split_once(':')?;
    Some((user.to_owned(), pass.to_owned()))
}

#[derive(Clone)]
struct AuthUser(Option<String>);

async fn auth_layer(State(st): Shared, mut req: Request, next: Next) -> Response {
    // Unknown credentials: X-Pack and ReadonlyREST 1.59 say 401, ReadonlyREST 1.72 says 403.
    let unknown = |st: &AppState, reason: String| -> Response {
        if st.faults.refusals_are_403() || st.restrict.style() == Style::Ror172 {
            ApiError::forbidden_response(true).into_response()
        } else {
            ApiError::unauthorized(reason).into_response()
        }
    };
    let creds = basic_credentials(req.headers());
    st.faults
        .note_request(req.method().as_str(), req.uri().path());
    if let Some(front) = st.faults.front()
        && !req.uri().path().starts_with("/_ap_mock/")
    {
        return front.response();
    }
    if st.faults.rejects_auth() {
        return unknown(
            &st,
            format!(
                "unable to authenticate for REST request [{}]",
                req.uri().path()
            ),
        );
    }
    if let Some(expected) = &st.credentials {
        let path = req.uri().path();
        match &creds {
            None => {
                return unknown(
                    &st,
                    format!("missing authentication credentials for REST request [{path}]"),
                );
            }
            Some((u, p)) if *u != expected.user || *p != expected.password => {
                return unknown(
                    &st,
                    format!("unable to authenticate user [{u}] for REST request [{path}]"),
                );
            }
            Some(_) => {}
        }
    }
    if st.faults.refuses_with_401(req.uri().path()) {
        return ApiError::forbidden_response(st.faults.refusals_are_403()).into_response();
    }
    req.extensions_mut().insert(AuthUser(creds.map(|c| c.0)));
    next.run(req).await
}

async fn product_header_layer(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    resp.headers_mut().insert(
        "x-elastic-product",
        HeaderValue::from_static("Elasticsearch"),
    );
    resp
}

/// Artificial latency for reads, from `APERIO_MOCK_READ_DELAY_MS`: a comma-separated list of
/// `TEXT=MS` (for example `_cat/shards=800,_cat/indices=200`); a request whose path contains
/// `TEXT` waits `MS` milliseconds before it is handled. Unset: no delay.
fn read_delays() -> &'static [(String, u64)] {
    static DELAYS: std::sync::OnceLock<Vec<(String, u64)>> = std::sync::OnceLock::new();
    DELAYS.get_or_init(|| {
        std::env::var("APERIO_MOCK_READ_DELAY_MS")
            .unwrap_or_default()
            .split(',')
            .filter_map(|part| {
                let (text, ms) = part.split_once('=')?;
                Some((text.trim().to_owned(), ms.trim().parse().ok()?))
            })
            .collect()
    })
}

async fn read_delay_layer(State(st): Shared, req: Request, next: Next) -> Response {
    if req.method() == axum::http::Method::GET {
        let runtime = st.faults.read_delay();
        if !runtime.is_zero() && !req.uri().path().starts_with("/_ap_mock/") {
            tokio::time::sleep(runtime).await;
        }
        let path = req.uri().path();
        let wait = read_delays()
            .iter()
            .find(|(text, _)| path.contains(text.as_str()))
            .map(|(_, ms)| *ms);
        if let Some(ms) = wait {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
    }
    next.run(req).await
}

/// Logs method, path, status and latency. Headers (Authorization) are never logged.
async fn log_layer(State(st): Shared, req: Request, next: Next) -> Response {
    let start = Instant::now();
    let _in_flight = (req.uri().path() != "/_ap_mock/stats").then(|| st.faults.enter());
    let method = req.method().clone();
    let uri: Uri = req.uri().clone();
    let resp = next.run(req).await;
    let size = http_body::Body::size_hint(resp.body()).exact();
    let query = uri.query().unwrap_or("");
    let query: String = query.chars().take(200).collect();
    tracing::info!(
        %method,
        path = uri.path(),
        query,
        status = resp.status().as_u16(),
        ms = format_args!("{:.1}", start.elapsed().as_secs_f64() * 1000.0),
        bytes = size,
        "request"
    );
    resp
}

pub fn app(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/_security/_authenticate", get(authenticate))
        .route(
            "/_security/user/_has_privileges",
            post(security::has_privileges),
        )
        .route("/_resolve/index", get(restrict::resolve_all))
        .route("/_resolve/index/{expr}", get(restrict::resolve_named))
        .route("/_cluster/health", get(cluster_health))
        .route("/_cluster/settings", get(get_settings).put(put_settings))
        .route("/_cluster/reroute", post(reroute))
        .route(
            "/_cluster/allocation/explain",
            post(relocation::allocation_explain).get(relocation::allocation_explain),
        )
        .route(
            "/_internal/desired_balance",
            get(relocation::desired_balance),
        )
        .route("/_nodes/stats", get(nodes_stats))
        .route("/_nodes/stats/{metric}", get(nodes_stats_metric))
        .route("/_nodes/stats/{metric}/{sub}", get(nodes_stats_sub))
        .route("/_cat/indices", get(cat_indices))
        .route("/_cat/indices/{index}", get(cat_indices_pattern))
        .route("/_cat/shards", get(cat_shards))
        .route("/_cat/shards/{index}", get(cat_shards_pattern))
        .route("/_cat/nodes", get(cat_nodes))
        .route("/_refresh", post(refresh_all).get(refresh_all))
        .route("/_flush", post(flush_all).get(flush_all))
        .route("/_forcemerge", post(forcemerge_all))
        .route("/_cache/clear", post(clear_cache_all))
        .route("/{index}", delete(delete_index).put(create::put_index))
        .route("/{index}/_close", post(close_index))
        .route("/{index}/_open", post(open_index))
        .route("/{index}/_refresh", post(refresh_index).get(refresh_index))
        .route("/{index}/_flush", post(flush_index).get(flush_index))
        .route("/{index}/_forcemerge", post(forcemerge_index))
        .route("/{index}/_cache/clear", post(clear_cache_index))
        .merge(detail::routes())
        .merge(analysis::routes())
        .merge(console::routes())
        .merge(aliases::routes())
        .merge(snapshots::routes())
        .merge(ilm::routes())
        .merge(slm::routes())
        .merge(templates::routes())
        .merge(datastreams::routes())
        .merge(insight::routes())
        .merge(health::routes())
        .merge(slowlog::routes())
        .merge(docs::routes())
        .fallback(no_handler)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            faults::fault_layer,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            restrict::restrict_layer,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            auth_layer,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            read_delay_layer,
        ))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn(product_header_layer))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            log_layer,
        ))
        .with_state(state)
}

async fn no_handler(req: Request) -> ApiError {
    // Elasticsearch answers unknown routes with a bare string error and status 400.
    let reason = format!(
        "no handler found for uri [{}] and method [{}]",
        req.uri(),
        req.method()
    );
    ApiError {
        status: StatusCode::BAD_REQUEST,
        kind: "illegal_argument_exception",
        reason,
        extra: Vec::new(),
    }
}

async fn root(State(st): Shared, q: Params) -> Response {
    let c = st.snapshot();
    let major: u32 = c
        .version
        .split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .unwrap_or(8);
    let (lucene, wire, index_compat) = if major >= 9 {
        ("10.1.0", "8.18.0", "8.0.0")
    } else {
        ("9.11.1", "7.17.0", "7.0.0")
    };
    ok_json(
        json!({
            "name": c.elected_master().name,
            "cluster_name": c.name,
            "cluster_uuid": c.uuid,
            "version": {
                "number": c.version,
                "build_flavor": "default",
                "build_type": "docker",
                "build_hash": "1a77947f34deddb41af25e6f0ddb8e830159c179",
                "build_date": "2024-08-05T10:05:34.233336849Z",
                "build_snapshot": false,
                "lucene_version": lucene,
                "minimum_wire_compatibility_version": wire,
                "minimum_index_compatibility_version": index_compat,
            },
            "tagline": "You Know, for Search",
        }),
        &q,
    )
}

/// `GET /_security/_authenticate`: the signed-in user as Elasticsearch describes it. Without
/// `--user`/`--password` the mock accepts everything and answers for the user named in the
/// request, or `anonymous`. With [`Faults::set_security_disabled`] it answers like a cluster that
/// runs without security: 405, because there the endpoint only exists for `POST`.
async fn authenticate(
    State(st): Shared,
    Extension(user): Extension<AuthUser>,
    q: Params,
) -> Response {
    if st.faults.security_disabled() {
        let path = "/_security/_authenticate";
        let body = json!({
            "error": format!(
                "Incorrect HTTP method for uri [{path}] and method [GET], allowed: [POST]"
            ),
            "status": 405,
        });
        let mut resp = (StatusCode::METHOD_NOT_ALLOWED, Json(body)).into_response();
        resp.headers_mut()
            .insert("allow", HeaderValue::from_static("POST"));
        return resp;
    }
    let username = user.0.unwrap_or_else(|| "anonymous".to_owned());
    ok_json(
        json!({
            "username": username,
            "roles": ["superuser"],
            "full_name": null,
            "email": null,
            "metadata": {},
            "enabled": true,
            "authentication_realm": {"name": "mock", "type": "file"},
            "lookup_realm": {"name": "mock", "type": "file"},
            "authentication_type": "realm",
        }),
        &q,
    )
}

async fn cluster_health(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let c = st.snapshot_full();
    let broken = st.insight.broken();
    let value = blocking(move || {
        let counts = c.counts();
        let (pending, longest) = insight::pending_summary(&c, broken);
        let total = counts.active + counts.initializing + counts.unassigned;
        let pct = if total == 0 {
            100.0
        } else {
            (counts.active as f64 * 10_000.0 / total as f64).round() / 100.0
        };
        json!({
            "cluster_name": c.name,
            "status": c.status().as_str(),
            "timed_out": false,
            "number_of_nodes": c.nodes.len(),
            "number_of_data_nodes": c.data_node_count(),
            "active_primary_shards": counts.active_primary,
            "active_shards": counts.active,
            "relocating_shards": counts.relocating,
            "initializing_shards": counts.initializing,
            "unassigned_shards": counts.unassigned,
            "delayed_unassigned_shards": 0,
            "number_of_pending_tasks": pending,
            "number_of_in_flight_fetch": 0,
            "task_max_waiting_in_queue_millis": longest,
            "active_shards_percent_as_number": pct,
        })
    })
    .await?;
    Ok(ok_json(value, &q))
}

// ---- cluster settings -----------------------------------------------------------------

/// Flattens nested settings into dotted keys; scalars become strings, `null` stays `null`.
fn flatten(prefix: &str, value: &Value, out: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&key, v, out);
            }
        }
        Value::Null => {
            out.insert(prefix.to_owned(), Value::Null);
        }
        Value::String(_) => {
            out.insert(prefix.to_owned(), value.clone());
        }
        Value::Array(items) => {
            let strings = items.iter().map(|v| {
                v.as_str()
                    .map_or_else(|| Value::String(v.to_string()), Value::from)
            });
            out.insert(prefix.to_owned(), Value::Array(strings.collect()));
        }
        other => {
            out.insert(prefix.to_owned(), Value::String(other.to_string()));
        }
    }
}

fn nest<'a>(flat: impl Iterator<Item = (&'a String, &'a Value)>) -> Value {
    let mut root = serde_json::Map::new();
    for (key, value) in flat {
        let mut node = &mut root;
        let parts: Vec<&str> = key.split('.').collect();
        let mut rest = &parts[..];
        // Like Elasticsearch: a key that is both a value and the prefix of another key
        // (`flood_stage` and `flood_stage.frozen`) keeps the value and lists the longer key flat
        // in the same object, instead of replacing the value with an object.
        while rest.len() > 1 {
            if node.get(rest[0]).is_some_and(|v| !v.is_object()) {
                break;
            }
            let entry = node
                .entry(rest[0].to_string())
                .or_insert_with(|| Value::Object(Default::default()));
            node = entry.as_object_mut().expect("object");
            rest = &rest[1..];
        }
        node.insert(rest.join("."), value.clone());
    }
    Value::Object(root)
}

fn render_settings(map: &BTreeMap<String, Value>, flat: bool) -> Value {
    if flat {
        Value::Object(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    } else {
        nest(map.iter())
    }
}

async fn get_settings(State(st): Shared, q: Params) -> Response {
    let flat = flag(&q, "flat_settings");
    let s = st.settings.lock().expect("settings lock poisoned");
    let mut body = json!({
        "persistent": render_settings(&s.persistent, flat),
        "transient": render_settings(&s.transient, flat),
    });
    if flag(&q, "include_defaults") {
        let defaults: BTreeMap<String, Value> = cluster_settings::known()
            .iter()
            .filter(|k| !s.persistent.contains_key(&k.key) && !s.transient.contains_key(&k.key))
            .map(|k| (k.key.clone(), k.default.clone()))
            .collect();
        body["defaults"] = render_settings(&defaults, flat);
    }
    ok_json(body, &q)
}

async fn put_settings(State(st): Shared, q: Params, body: Bytes) -> Result<Response, ApiError> {
    let parsed: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "x_content_parse_exception",
                format!("[1:1] failed to parse: {e}"),
            )
        })?
    };
    let obj = parsed.as_object().ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "parse_exception",
            "request body must be an object",
        )
    })?;
    let mut updates: [BTreeMap<String, Value>; 2] = Default::default();
    for (i, scope) in ["persistent", "transient"].into_iter().enumerate() {
        if let Some(v) = obj.get(scope) {
            if !v.is_object() {
                return Err(ApiError::bad_request(format!(
                    "[{scope}] must be an object"
                )));
            }
            flatten("", v, &mut updates[i]);
        }
    }
    if let Some(unknown) = obj.keys().find(|k| *k != "persistent" && *k != "transient") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            format!("[1:1] [cluster_update_settings_request] unknown field [{unknown}]"),
        ));
    }
    let flat = flag(&q, "flat_settings");
    // ES validates the whole request before it applies any of it.
    for (scope, update) in ["persistent", "transient"].into_iter().zip(&updates) {
        for (k, v) in update {
            st.security.refuse(k)?;
            cluster_settings::check(scope, k, v)?;
        }
    }
    let mut guard = st.settings.lock().expect("settings lock poisoned");
    let s = &mut *guard;
    let [persistent, transient] = updates;
    let mut echo = Vec::new();
    for (target, update) in [
        (&mut s.persistent, persistent),
        (&mut s.transient, transient),
    ] {
        let mut applied = BTreeMap::new();
        for (k, v) in update {
            if v.is_null() {
                target.remove(&k);
            } else {
                target.insert(k.clone(), v.clone());
                applied.insert(k, v);
            }
        }
        echo.push(render_settings(&applied, flat));
    }
    let [p, t]: [Value; 2] = echo.try_into().expect("two scopes");
    Ok(ok_json(
        json!({"acknowledged": true, "persistent": p, "transient": t}),
        &q,
    ))
}

// ---- reroute --------------------------------------------------------------------------

fn command_str<'a>(cmd: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    cmd.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request(format!("[reroute] missing required field [{key}]")))
}

fn apply_commands(c: &mut Cluster, commands: &[Value]) -> Result<(), ApiError> {
    let shard = |args: &Value| {
        args.get("shard")
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| ApiError::bad_request("[reroute] missing required field [shard]"))
    };
    for command in commands {
        let (name, args) = command
            .as_object()
            .and_then(|m| m.iter().next())
            .ok_or_else(|| ApiError::bad_request("[reroute] malformed command"))?;
        let result = match name.as_str() {
            "move" => c.move_shard(
                command_str(args, "index")?,
                shard(args)?,
                command_str(args, "from_node")?,
                command_str(args, "to_node")?,
            ),
            "allocate_replica" => c.allocate_replica(
                command_str(args, "index")?,
                shard(args)?,
                command_str(args, "node")?,
            ),
            other => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "parsing_exception",
                    format!(
                        "unknown or unsupported reroute command [{other}] (the mock supports move and allocate_replica)"
                    ),
                ));
            }
        };
        result.map_err(ApiError::bad_request)?;
    }
    Ok(())
}

async fn reroute(State(st): Shared, q: Params, body: Bytes) -> Result<Response, ApiError> {
    let parsed: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "x_content_parse_exception",
                format!("[1:1] failed to parse: {e}"),
            )
        })?
    };
    let commands = parsed
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let dry_run = flag(&q, "dry_run");
    let (version, uuid) = blocking(move || -> Result<_, ApiError> {
        if dry_run {
            apply_commands(&mut (*st.snapshot_full()).clone(), &commands)?;
        } else {
            st.update(|c| apply_commands(c, &commands))?;
        }
        let c = st.snapshot_full();
        Ok((mix(c.seed ^ c.shards.len() as u64) >> 40, c.uuid.clone()))
    })
    .await??;
    let mut resp =
        json!({"acknowledged": true, "state": {"cluster_uuid": uuid, "version": version}});
    if flag(&q, "explain") {
        resp["explanations"] = json!([]);
    }
    Ok(ok_json(resp, &q))
}

// ---- _nodes/stats ---------------------------------------------------------------------

/// The metrics `_nodes/stats/{metric}` accepts (ES spells the section `breakers` as `breaker`).
const NODE_METRICS: &[&str] = &[
    "indices",
    "os",
    "process",
    "jvm",
    "thread_pool",
    "fs",
    "transport",
    "http",
    "breaker",
    "indexing_pressure",
];

/// The index sub-metrics of `_nodes/stats/indices/{sub}` and the key of each in the answer.
const INDEX_METRICS: &[(&str, &str)] = &[
    ("docs", "docs"),
    ("store", "store"),
    ("search", "search"),
    ("indexing", "indexing"),
    ("get", "get"),
    ("merge", "merges"),
    ("shard_stats", "shard_stats"),
    ("query_cache", "query_cache"),
    ("request_cache", "request_cache"),
    ("fielddata", "fielddata"),
];

/// How much the used space of node `i` has grown after `clock_s` seconds (negative: shrunk).
fn disk_total_growth(i: usize, total: u64, clock_s: u64) -> i128 {
    let per_s = i128::from(total / 40_000);
    let t = i128::from(clock_s);
    match i % 4 {
        0 => per_s * t,
        1 => per_s * t / 20,
        2 => 0,
        _ => -(per_s * t / 50),
    }
}

/// Bytes received and sent over the transport layer of a node after `clock_s` seconds. A single
/// node has no peer, so both stay at zero.
fn transport_bytes(h: u64, clock_s: u64, nodes: usize) -> (u64, u64) {
    if nodes < 2 {
        return (0, 0);
    }
    (
        h % 3_000_000_000 + clock_s * (400_000 + h % 300_000),
        h % 5_000_000_000 + clock_s * (700_000 + h % 500_000),
    )
}

fn nodes_stats_value(c: &Cluster, metrics: Option<&[String]>, broken: bool) -> Value {
    let n = c.nodes.len();
    let (mut docs, mut store, mut shards) = (vec![0u64; n], vec![0u64; n], vec![0u64; n]);
    for s in &c.shards {
        if s.node != NO_NODE {
            shards[s.node as usize] += 1;
            if s.state.is_live() {
                docs[s.node as usize] += s.docs;
                store[s.node as usize] += s.store;
            }
        }
    }
    let mut nodes = serde_json::Map::new();
    for (i, node) in c.nodes.iter().enumerate() {
        let h = mix(c.seed ^ ((i as u64 + 1) * 0x9E37));
        let uptime = crate::cat::node_uptime_ms(c.seed, i);
        let ram_used = node.ram_used();
        let heap_used = node.heap_used();
        let disk_free = node.disk_total - node.disk_used();
        let ctr = crate::cat::node_counters(c.seed, i, crate::cat::uptime_ms());
        let (open_fds, max_fds) = insight::file_descriptors(c, i, broken);
        let clock_s = crate::cat::uptime_ms() / 1000;
        let clock_ms = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
        )
        .unwrap_or(0);
        // Disk growth by node: every fourth node fills fast (the low watermark in a few hours),
        // one slowly, one stays flat, one shrinks; the figure follows the clock, so estimates can
        // be tried. The thresholds are the defaults (85%, 90%, 95% used) as free bytes.
        let grow = disk_total_growth(i, node.disk_total, clock_s);
        let disk_avail =
            (i128::from(disk_free) - grow).clamp(0, i128::from(node.disk_total)) as u64;
        let (rx_t, tx_t) = transport_bytes(h, clock_s, n);
        let mut stats = json!({
            "timestamp": NOW_MS,
            "name": node.name,
            "transport_address": format!("{}:9300", node.ip),
            "host": node.ip,
            "ip": format!("{}:9300", node.ip),
            "roles": node.role_names(),
            "attributes": {"ml.machine_memory": node.ram_total.to_string(), "xpack.installed": "true"},
            "indices": {
                "docs": {"count": docs[i], "deleted": docs[i] / 64},
                "store": {"size_in_bytes": store[i]},
                "shard_stats": {"total_count": shards[i]},
                "search": {"open_contexts": h % 12, "query_total": ctr[2],
                           "query_time_in_millis": ctr[2] * 3,
                           "fetch_total": ctr[3], "fetch_time_in_millis": ctr[3] * 2},
                "indexing": {"index_total": ctr[0], "index_time_in_millis": ctr[0] / 4,
                             "delete_total": ctr[1]},
                "get": {"total": ctr[4], "time_in_millis": ctr[4] / 8},
            },
            "os": {
                "timestamp": NOW_MS,
                "cpu": {"percent": node.cpu, "load_average": {
                    "1m": f64::from(node.load[0]) / 100.0,
                    "5m": f64::from(node.load[1]) / 100.0,
                    "15m": f64::from(node.load[2]) / 100.0,
                }},
                "mem": {
                    "total_in_bytes": node.ram_total,
                    "adjusted_total_in_bytes": node.ram_total,
                    "free_in_bytes": node.ram_total - ram_used,
                    "used_in_bytes": ram_used,
                    "free_percent": 100 - u32::from(node.ram_percent),
                    "used_percent": node.ram_percent,
                },
            },
            "process": {
                "timestamp": NOW_MS,
                "open_file_descriptors": open_fds,
                "max_file_descriptors": max_fds,
                "cpu": {"percent": node.cpu, "total_in_millis": uptime / 20},
            },
            "jvm": {
                "timestamp": NOW_MS,
                "uptime_in_millis": uptime,
                "mem": {
                    "heap_used_in_bytes": heap_used,
                    "heap_used_percent": node.heap_percent,
                    "heap_committed_in_bytes": node.heap_max,
                    "heap_max_in_bytes": node.heap_max,
                    "non_heap_used_in_bytes": 200_000_000 + h % 100_000_000,
                },
                "threads": {"count": 100 + h % 200, "peak_count": 300 + h % 200},
                "gc": {"collectors": {
                    "young": {"collection_count": h % 900_000, "collection_time_in_millis": h % 4_000_000},
                    "old": {"collection_count": h % 20, "collection_time_in_millis": h % 9000},
                }},
            },
            "thread_pool": insight::thread_pool_stats(c, i, broken),
            "indexing_pressure": insight::indexing_pressure(c, i, broken),
            "fs": {
                "timestamp": clock_ms,
                "total": {
                    "total_in_bytes": node.disk_total,
                    "free_in_bytes": disk_avail,
                    "available_in_bytes": disk_avail,
                },
                "data": [{
                    "path": "/usr/share/elasticsearch/data",
                    "total_in_bytes": node.disk_total,
                    "free_in_bytes": disk_avail,
                    "available_in_bytes": disk_avail,
                    "low_watermark_free_space_in_bytes": node.disk_total / 100 * 15,
                    "high_watermark_free_space_in_bytes": node.disk_total / 100 * 10,
                    "flood_stage_free_space_in_bytes": node.disk_total / 100 * 5,
                }],
            },
            "transport": {"server_open": 13, "rx_count": rx_t / 4096, "rx_size_in_bytes": rx_t,
                          "tx_count": tx_t / 4096, "tx_size_in_bytes": tx_t},
            "http": {"current_open": 10 + h % 50, "total_opened": h % 1_000_000,
                     "routes": {
                         "/_cluster/health": {
                             "requests": {"count": clock_s, "total_size_in_bytes": 0},
                             "responses": {"count": clock_s, "total_size_in_bytes": clock_s * 420},
                         },
                         "/_bulk": {
                             "requests": {"count": clock_s / 2, "total_size_in_bytes": h % 70_000_000 + clock_s * (90_000 + h % 40_000)},
                             "responses": {"count": clock_s / 2, "total_size_in_bytes": clock_s * 1_800},
                         },
                     }},
            "breakers": insight::breakers(node, i, broken),
        });
        if let Some(extra) = insight::index_extras(c, i).as_object() {
            let indices = stats["indices"].as_object_mut().expect("indices");
            indices.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        if let Some(wanted) = metrics {
            let obj = stats.as_object_mut().expect("object");
            for m in NODE_METRICS {
                let section = if *m == "breaker" { "breakers" } else { m };
                if !wanted.iter().any(|w| w == m) {
                    obj.remove(section);
                }
            }
        }
        nodes.insert(node.id.clone(), stats);
    }
    json!({
        "_nodes": {"total": n, "successful": n, "failed": 0},
        "cluster_name": c.name,
        "nodes": nodes,
    })
}

async fn nodes_stats_common(
    st: Arc<AppState>,
    q: HashMap<String, String>,
    metric: Option<String>,
    sub: Option<String>,
) -> Result<Response, ApiError> {
    let metrics: Option<Vec<String>> = match metric.as_deref() {
        None | Some("_all") | Some("*") => None,
        Some(m) => {
            let list: Vec<String> = m.split(',').map(str::to_owned).collect();
            if let Some(bad) = list.iter().find(|m| !NODE_METRICS.contains(&m.as_str())) {
                return Err(ApiError::bad_request(format!(
                    "request [/_nodes/stats/{m}] contains unrecognized metric: [{bad}]"
                )));
            }
            Some(list)
        }
    };
    // `_nodes/stats/indices/merge,search`: only those parts of the indices section.
    let sub_keys: Option<Vec<&'static str>> = match sub.as_deref() {
        None | Some("_all") | Some("*") => None,
        Some(s) => {
            let mut keys = Vec::new();
            for name in s.split(',') {
                let Some((_, key)) = INDEX_METRICS.iter().find(|(n, _)| *n == name) else {
                    return Err(ApiError::bad_request(format!(
                        "request [/_nodes/stats/{}/{s}] contains unrecognized index metric: [{name}]",
                        metric.as_deref().unwrap_or("indices")
                    )));
                };
                keys.push(*key);
            }
            Some(keys)
        }
    };
    if sub.is_some()
        && !metrics
            .as_ref()
            .is_some_and(|m| m.iter().any(|x| x == "indices"))
    {
        return Err(ApiError::bad_request(
            "the second metric level is only allowed for [indices]".to_owned(),
        ));
    }
    let c = st.snapshot_full();
    let broken = st.insight.broken();
    let filter = q.get("filter_path").cloned();
    let bytes = blocking(move || {
        let mut value = nodes_stats_value(&c, metrics.as_deref(), broken);
        if let Some(keys) = &sub_keys
            && let Some(nodes) = value["nodes"].as_object_mut()
        {
            for stats in nodes.values_mut() {
                if let Some(indices) = stats["indices"].as_object_mut() {
                    indices.retain(|k, _| keys.contains(&k.as_str()));
                }
            }
        }
        if let Some(expr) = filter {
            value = filter_path(value, &expr);
        }
        serde_json::to_vec(&value).unwrap_or_default()
    })
    .await?;
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    Ok(resp)
}

async fn nodes_stats(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    nodes_stats_common(st, q.0, None, None).await
}

async fn nodes_stats_metric(
    State(st): Shared,
    Path(metric): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    nodes_stats_common(st, q.0, Some(metric), None).await
}

async fn nodes_stats_sub(
    State(st): Shared,
    Path((metric, sub)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    nodes_stats_common(st, q.0, Some(metric), Some(sub)).await
}

// ---- _cat -----------------------------------------------------------------------------

fn accepts_gzip(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(ACCEPT_ENCODING).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    value.split(',').any(|part| {
        let mut params = part.split(';');
        let name = params.next().unwrap_or("").trim();
        let rejected = params
            .filter_map(|p| p.trim().strip_prefix("q="))
            .any(|q| q.trim().parse::<f32>().is_ok_and(|q| q == 0.0));
        name.eq_ignore_ascii_case("gzip") && !rejected
    })
}

/// Large responses are compressed here, on the blocking pool, so the compression layer
/// (which runs on the async workers) leaves them alone.
fn maybe_gzip(body: Vec<u8>, gzip: bool) -> (Vec<u8>, bool) {
    if !gzip || body.len() < 16 * 1024 {
        return (body, false);
    }
    let mut enc = flate2::write::GzEncoder::new(
        Vec::with_capacity(body.len() / 8),
        flate2::Compression::fast(),
    );
    if enc.write_all(&body).is_err() {
        return (body, false);
    }
    match enc.finish() {
        Ok(compressed) => (compressed, true),
        Err(_) => (body, false),
    }
}

async fn cat(
    st: Arc<AppState>,
    api: CatApi,
    pattern: Option<String>,
    q: HashMap<String, String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let params = CatParams::from_query(api, &q)
        .map_err(|r| ApiError::new(StatusCode::NOT_ACCEPTABLE, "illegal_argument_exception", r))?;
    let content_type = params.content_type();
    let gzip = accepts_gzip(&headers);
    let cluster = st.snapshot();
    let (body, gzipped) = blocking(move || -> Result<_, ApiError> {
        let mask = match (&pattern, api) {
            (Some(p), CatApi::Indices | CatApi::Shards) => Some(
                resolve_indices(&cluster, p).map_err(|name| ApiError::index_not_found(&name))?,
            ),
            _ => None,
        };
        let raw = match api {
            CatApi::Indices => indices_response(&cluster, mask.as_deref(), &params),
            CatApi::Shards => shards_response(&cluster, mask.as_deref(), &params),
            CatApi::Nodes => nodes_response(&cluster, &params),
        };
        Ok(maybe_gzip(raw, gzip))
    })
    .await??;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    if gzipped {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    Ok(resp)
}

async fn cat_indices(State(st): Shared, q: Params, h: HeaderMap) -> Result<Response, ApiError> {
    cat(st, CatApi::Indices, None, q.0, h).await
}

async fn cat_indices_pattern(
    State(st): Shared,
    Path(p): Path<String>,
    q: Params,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    cat(st, CatApi::Indices, Some(p), q.0, h).await
}

async fn cat_shards(State(st): Shared, q: Params, h: HeaderMap) -> Result<Response, ApiError> {
    cat(st, CatApi::Shards, None, q.0, h).await
}

async fn cat_shards_pattern(
    State(st): Shared,
    Path(p): Path<String>,
    q: Params,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    cat(st, CatApi::Shards, Some(p), q.0, h).await
}

async fn cat_nodes(State(st): Shared, q: Params, h: HeaderMap) -> Result<Response, ApiError> {
    cat(st, CatApi::Nodes, None, q.0, h).await
}

// ---- index operations -----------------------------------------------------------------

#[derive(Clone, Copy)]
enum Op {
    Delete,
    Close,
    Open,
    Touch, // refresh, flush, forcemerge, cache clear: no state change
}

/// Resolves `expr`, applies the operation and returns the matched index names plus the number
/// of shard copies they hold (for `_shards` responses).
async fn index_op(
    st: Arc<AppState>,
    expr: String,
    op: Op,
) -> Result<(Vec<String>, usize), ApiError> {
    blocking(move || {
        let resolve = |c: &Cluster| -> Result<(Vec<bool>, Vec<String>), ApiError> {
            let mut mask = resolve_indices(c, &expr).map_err(|n| ApiError::index_not_found(&n))?;
            st.restrict.narrow_mask(c, &mut mask);
            let names = c
                .indices
                .iter()
                .zip(&mask)
                .filter(|(_, m)| **m)
                .map(|(i, _)| i.name.clone())
                .collect();
            Ok((mask, names))
        };
        match op {
            Op::Touch => {
                let c = st.snapshot();
                let (mask, names) = resolve(&c)?;
                let shards = c.shards.iter().filter(|s| mask[s.index as usize]).count();
                Ok((names, shards))
            }
            _ => st.update(|c| {
                let (mask, names) = resolve(c)?;
                match op {
                    Op::Delete => c.delete_indices(&mask),
                    Op::Close => c.close_indices(&mask),
                    Op::Open => c.open_indices(&mask),
                    Op::Touch => {}
                }
                Ok((names, 0))
            }),
        }
    })
    .await?
}

fn shards_ack(total: usize, q: &HashMap<String, String>) -> Response {
    ok_json(
        json!({"_shards": {"total": total, "successful": total, "failed": 0}}),
        q,
    )
}

async fn touch(
    st: Arc<AppState>,
    expr: String,
    q: HashMap<String, String>,
) -> Result<Response, ApiError> {
    let (_, shards) = index_op(st, expr, Op::Touch).await?;
    Ok(shards_ack(shards, &q))
}

async fn delete_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    index_op(st, expr, Op::Delete).await?;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn close_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let (names, _) = index_op(st, expr, Op::Close).await?;
    let indices: serde_json::Map<String, Value> = names
        .into_iter()
        .map(|n| (n, json!({"closed": true})))
        .collect();
    Ok(ok_json(
        json!({"acknowledged": true, "shards_acknowledged": true, "indices": indices}),
        &q,
    ))
}

async fn open_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    index_op(st, expr, Op::Open).await?;
    Ok(ok_json(
        json!({"acknowledged": true, "shards_acknowledged": true}),
        &q,
    ))
}

async fn refresh_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    touch(st, expr, q.0).await
}

async fn flush_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    touch(st, expr, q.0).await
}

async fn forcemerge_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    touch(st, expr, q.0).await
}

async fn clear_cache_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    touch(st, expr, q.0).await
}

async fn refresh_all(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    touch(st, "_all".to_owned(), q.0).await
}

async fn flush_all(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    touch(st, "_all".to_owned(), q.0).await
}

async fn forcemerge_all(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    touch(st, "_all".to_owned(), q.0).await
}

async fn clear_cache_all(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    touch(st, "_all".to_owned(), q.0).await
}
