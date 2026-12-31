//! The extended debug mode on the server side (ARCHITECTURE 5.26): switching it, the request
//! layer, the redacted configuration view, the diagnostic bundle, and the intake of browser
//! events. The machinery (level, ring buffers, redaction, events) is the `ap-debug` crate.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ap_api::{
    ClientDebugAck, ClientDebugBatch, ClientDebugEvent, DebugLevel, DebugStatus, DebugToggle,
};
use ap_config::{Config, DebugLevelSetting};
use ap_debug::{Level, clock, redact};
use axum::extract::{MatchedPath, Request, State};
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{Map, Value, json};

use crate::error::ApiErr;
use crate::state::AppState;

/// Header every API answer carries while debug mode is on (value: the level). Its absence means
/// off; the browser uses it to learn about switches without polling.
pub const DEBUG_HEADER: &str = "x-aperio-debug";

/// Most events accepted in one `POST /api/debug/client`.
pub const MAX_CLIENT_EVENTS: usize = 100;
/// Body limit of `POST /api/debug/client`.
pub const CLIENT_BODY_LIMIT: usize = 64 * 1024;
/// Kinds of browser events that are kept.
const CLIENT_KINDS: &[&str] = &["api", "sse", "worker_error", "error", "rejection", "route"];
/// Most fields of one browser event, and the longest field name and string value.
const MAX_CLIENT_FIELDS: usize = 20;
const MAX_CLIENT_KEY: usize = 40;
const MAX_CLIENT_STRING: usize = 300;
/// Burst and refill of the intake of browser events: a burst of batches, then one per refill.
const CLIENT_BURST: f64 = 12.0;
const CLIENT_REFILL: Duration = Duration::from_secs(2);
/// Period of the process samples while the mode is on.
const SAMPLE_EVERY: Duration = Duration::from_secs(30);

/// Debug-related state of the application.
pub struct DebugState {
    /// The level a switch-on without a level uses (`Level as u8`).
    default_level: AtomicU8,
    /// Test hook: replaces the configured auto-off period of run-time switch-ons.
    auto_off_override: Mutex<Option<Option<Duration>>>,
    gate: Mutex<ClientGate>,
    sampler_running: AtomicBool,
    /// Facts main records at start (effective listen address, login provider, ...).
    facts: Mutex<Map<String, Value>>,
}

struct ClientGate {
    tokens: f64,
    at: Instant,
}

impl DebugState {
    pub(crate) fn new(config: &Config) -> Self {
        ap_debug::configure(config.debug.buffer_mb);
        Self {
            default_level: AtomicU8::new(configured_level(config) as u8),
            auto_off_override: Mutex::new(None),
            gate: Mutex::new(ClientGate {
                tokens: CLIENT_BURST,
                at: Instant::now(),
            }),
            sampler_running: AtomicBool::new(false),
            facts: Mutex::new(Map::new()),
        }
    }

    /// The level a switch-on without a level uses.
    pub fn default_level(&self) -> Level {
        match self.default_level.load(Ordering::Relaxed) {
            2 => Level::Trace,
            _ => Level::Debug,
        }
    }

    /// Records a fact for the configuration view (`listen`, `login_provider`, ...).
    pub fn set_fact(&self, key: &str, value: impl Into<Value>) {
        self.facts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_owned(), value.into());
    }

    /// Replaces the auto-off period of run-time switch-ons (tests; `None` = never).
    pub fn set_auto_off_override(&self, period: Option<Duration>) {
        *self
            .auto_off_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(period);
    }

    fn auto_off(&self, config: &Config) -> Option<Duration> {
        let forced = *self
            .auto_off_override
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        forced.unwrap_or_else(|| {
            (config.debug.auto_off_minutes > 0)
                .then(|| Duration::from_secs(u64::from(config.debug.auto_off_minutes) * 60))
        })
    }

    /// One token of the intake bucket, when there is one.
    fn allow_client_batch(&self) -> bool {
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let refill = now.duration_since(gate.at).as_secs_f64() / CLIENT_REFILL.as_secs_f64();
        gate.tokens = (gate.tokens + refill).min(CLIENT_BURST);
        gate.at = now;
        if gate.tokens >= 1.0 {
            gate.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

fn configured_level(config: &Config) -> Level {
    match config.debug.level {
        DebugLevelSetting::Debug => Level::Debug,
        DebugLevelSetting::Trace => Level::Trace,
    }
}

fn to_api(level: Level) -> DebugLevel {
    match level {
        Level::Off => DebugLevel::Off,
        Level::Debug => DebugLevel::Debug,
        Level::Trace => DebugLevel::Trace,
    }
}

/// Called once by `main`: installs the panic hook and applies the switches of the start
/// (`--debug` / `APERIO_DEBUG` over `debug.enabled` and `debug.level`).
pub fn start(state: &Arc<AppState>, switch: Option<Level>) {
    ap_debug::init_clock();
    ap_debug::install_panic_hook();
    let configured = configured_level(&state.config);
    let (level, source) = match switch {
        Some(Level::Off) => (Level::Off, "cli"),
        Some(level) => {
            state
                .debug
                .default_level
                .store(level as u8, Ordering::Relaxed);
            (level, "cli")
        }
        None if state.config.debug.enabled => (configured, "config"),
        None => (Level::Off, "config"),
    };
    if level != Level::Off {
        switch_on(state, level, source, false);
        tracing::warn!(
            level = level.as_str(),
            "extended debug mode is ON: structured diagnostics go to stderr and into an in-memory \
             buffer (never credentials, cookies, headers, or document data)"
        );
    }
}

/// Switches the mode on at `level` (a run-time switch-on honors `auto_off_minutes`).
pub fn switch_on(state: &Arc<AppState>, level: Level, source: &'static str, runtime: bool) {
    let auto_off = if runtime {
        state.debug.auto_off(&state.config)
    } else {
        None
    };
    let generation = ap_debug::enable(level, auto_off);
    ap_debug::emit(Level::Debug, "debug", "enabled", |f| {
        f.str("level", level.as_str())
            .str("source", source)
            .u("auto_off_secs", auto_off.map_or(0, |d| d.as_secs()))
            .u("buffer_mb", u64::from(state.config.debug.buffer_mb))
            .value("build", build_view())
            .value("config", config_view(state));
    });
    if let Some(period) = auto_off {
        tokio::spawn(async move {
            tokio::time::sleep(period).await;
            ap_debug::disable_if_generation(generation);
        });
    }
    spawn_sampler(state);
}

/// Switches the mode off (the buffers are dropped).
pub fn switch_off(reason: &'static str) {
    ap_debug::emit(Level::Debug, "debug", "disabled", |f| {
        f.str("reason", reason);
    });
    ap_debug::disable();
}

fn spawn_sampler(state: &Arc<AppState>) {
    if state
        .debug
        .sampler_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let state = Arc::clone(state);
    tokio::spawn(async move {
        loop {
            while ap_debug::on() {
                let rss = tokio::task::spawn_blocking(ap_debug::process::rss_bytes)
                    .await
                    .ok()
                    .flatten();
                let workers = tokio::runtime::Handle::current().metrics().num_workers();
                let (entries, with_snapshot, subscribers) = cache_totals(&state);
                ap_debug::emit(Level::Debug, "process", "stats", |f| {
                    f.u("uptime_secs", ap_debug::uptime().as_secs())
                        .u("tokio_workers", workers as u64)
                        .u("cache_entries", entries as u64)
                        .u("cache_snapshots", with_snapshot as u64)
                        .u("event_subscribers", subscribers as u64)
                        .u(
                            "login_slots_free",
                            state.login_slots.available_permits() as u64,
                        );
                    if let Some(rss) = rss {
                        f.u("rss_bytes", rss);
                    }
                });
                tokio::time::sleep(SAMPLE_EVERY).await;
            }
            state.debug.sampler_running.store(false, Ordering::Release);
            // A switch-on may have slipped in between the check and the store.
            if !ap_debug::on()
                || state
                    .debug
                    .sampler_running
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                break;
            }
        }
    });
}

fn cache_totals(state: &AppState) -> (usize, usize, usize) {
    let info = state.caches.describe();
    (
        info.iter().map(|c| c.entries).sum(),
        info.iter().map(|c| c.with_snapshot).sum(),
        info.iter().map(|c| c.subscribers).sum(),
    )
}

/// The status endpoint's answer.
pub fn status(state: &AppState) -> DebugStatus {
    let s = ap_debug::status();
    let debug = &state.config.debug;
    DebugStatus {
        enabled: s.level != Level::Off,
        level: to_api(s.level),
        configured_level: to_api(state.debug.default_level()),
        allow_runtime_toggle: debug.allow_runtime_toggle,
        auto_off_minutes: debug.auto_off_minutes,
        remaining_seconds: s.remaining.map(|d| d.as_secs()),
        started_at: s.started_ms,
        buffer_mb: debug.buffer_mb,
        buffer_events: s.buffer_events,
        buffer_bytes: s.buffer_bytes,
        dropped_events: s.dropped_events,
        browser_events: s.browser_events,
        uptime_seconds: ap_debug::uptime().as_secs(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

/// `PUT /api/debug`: validates and applies a toggle.
pub fn apply_toggle(state: &Arc<AppState>, toggle: &DebugToggle) -> Result<DebugStatus, ApiErr> {
    if !state.config.debug.allow_runtime_toggle {
        return Err(ApiErr::forbidden(
            "switching the debug mode at run time is disabled on this server \
             (debug.allow_runtime_toggle = false)",
        ));
    }
    if toggle.enabled {
        let level = match toggle.level {
            Some(DebugLevel::Debug) => Level::Debug,
            Some(DebugLevel::Trace) => Level::Trace,
            Some(DebugLevel::Off) => {
                return Err(ApiErr::bad_request(
                    "level must be \"debug\" or \"trace\"; to switch off send enabled = false",
                ));
            }
            None => state.debug.default_level(),
        };
        switch_on(state, level, "runtime", true);
    } else if ap_debug::on() {
        switch_off("user");
    }
    Ok(status(state))
}

// ---- the request layer ----

/// Outermost layer of the API router. While the mode is off it costs one atomic load. While on it
/// gives the request a context (id, cluster, user), writes one `http.request` event when it ends,
/// and adds the [`DEBUG_HEADER`] to the answer.
pub async fn layer(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let level = ap_debug::level();
    if level == Level::Off {
        let mut response = next.run(req).await;
        // The request that switched it on carries the header too.
        tag_response(&mut response);
        return response;
    }
    let ctx = ap_debug::new_ctx();
    let started = Instant::now();
    let method = req.method().as_str().to_owned();
    let uri_path = req.uri().path().to_owned();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_owned());
    let query = req.uri().query().map(redact::query_shape);
    let is_docs_route = route.as_deref().is_some_and(|r| r.contains("/docs"));
    let prefix = format!("{}api", state.config.server.base_path);
    let trace = (level == Level::Trace).then(|| {
        let headers = req.headers();
        let names: Vec<&str> = headers.keys().map(|k| k.as_str()).collect();
        json!({
            "header_names": names,
            "content_length": headers.get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()),
            "accept_encoding": headers.get("accept-encoding").and_then(|v| v.to_str().ok()).map(|v| redact::text(v, 80)),
            "user_agent": headers.get("user-agent").and_then(|v| v.to_str().ok()).map(|v| redact::text(v, 120)),
            "if_none_match": headers.contains_key("if-none-match"),
            "app_session_sent": headers
                .get_all("cookie")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|v| v.contains("ap_session=")),
        })
    });
    let finish_ctx = Arc::clone(&ctx);
    ap_debug::scope(ctx, async move {
        let mut response = next.run(req).await;
        let status = response.status().as_u16();
        let bytes = response.body().size_hint_exact();
        let error_note = response
            .extensions()
            .get::<crate::error::ErrorNote>()
            .cloned();
        ap_debug::emit(Level::Debug, "http", "request", |f| {
            let template = route
                .as_deref()
                .map(|r| {
                    r.strip_prefix(prefix.trim_end_matches('/'))
                        .unwrap_or(r)
                        .to_owned()
                })
                .unwrap_or_else(|| "(unmatched)".to_owned());
            f.str("method", &method)
                .str("route", &template)
                .u("status", u64::from(status))
                .ms("ms", started.elapsed());
            if route.is_none() {
                f.str(
                    "path_shape",
                    &redact::path_template(
                        uri_path
                            .strip_prefix(prefix.trim_end_matches('/'))
                            .unwrap_or(&uri_path),
                    ),
                );
            }
            if let Some(bytes) = bytes {
                f.u("resp_bytes", bytes);
            }
            if status == 304 {
                f.b("not_modified", true);
            }
            if let Some(query) = query.as_deref().filter(|q| !q.is_empty()) {
                f.str("query", query);
            }
            if let Some(note) = &error_note {
                f.str("error_kind", note.kind);
                // The message of a Data explorer error may quote the id or a value.
                if !is_docs_route {
                    f.text("error_message", &note.message, 300);
                }
            }
            if let Some(trace) = trace {
                f.value("request", trace);
            }
            finish_ctx.finish_fields(f);
        });
        // Still on at the end of the request: tell the browser.
        tag_response(&mut response);
        response
    })
    .await
}

/// Adds [`DEBUG_HEADER`] when the mode is on now.
fn tag_response(response: &mut Response) {
    let now = ap_debug::level();
    if now != Level::Off
        && let Ok(value) = HeaderValue::from_str(now.as_str())
    {
        response.headers_mut().insert(DEBUG_HEADER, value);
    }
}

/// `size_hint().exact()` of a response body, through a small trait so the call site reads well.
trait ExactSize {
    fn size_hint_exact(&self) -> Option<u64>;
}

impl ExactSize for axum::body::Body {
    fn size_hint_exact(&self) -> Option<u64> {
        use axum::body::HttpBody as _;
        self.size_hint().exact()
    }
}

// ---- views ----

fn host_id(host: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for b in host.to_ascii_lowercase().bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("host-{hash:08x}")
}

/// A URL reduced to what troubleshooting needs: scheme, port, a stable host id, whether there is
/// a path prefix. The host name itself and any credentials are left out.
fn url_view(url: &str) -> Value {
    match url::Url::parse(url) {
        Ok(u) => json!({
            "scheme": u.scheme(),
            "port": u.port_or_known_default(),
            "host_id": host_id(u.host_str().unwrap_or("")),
            "path_prefix": !u.path().trim_matches('/').is_empty(),
        }),
        Err(_) => json!({ "invalid": true }),
    }
}

/// The effective configuration, without secrets, host names, paths, or patterns.
pub fn config_view(state: &AppState) -> Value {
    let c = &state.config;
    let codec = &state.sessions;
    let allow = &c.safeguards.custom_url_allowlist;
    let cidr = allow.iter().filter(|p| p.contains('/')).count();
    let clusters: Vec<Value> = c
        .clusters
        .iter()
        .map(|cl| {
            let mut v = url_view(&cl.url);
            let o = v.as_object_mut().expect("object");
            o.insert("id".into(), json!(cl.id));
            o.insert("name".into(), json!(cl.name));
            o.insert("insecure".into(), json!(cl.insecure));
            o.insert("ca_file_set".into(), json!(!cl.ca_file.is_empty()));
            o.insert(
                "auth_mode".into(),
                json!(cl.auth.map(|m| format!("{m:?}").to_lowercase())),
            );
            o.insert(
                "auth_check".into(),
                json!(format!("{:?}", cl.auth_check).to_lowercase()),
            );
            v
        })
        .collect();
    let facts = state
        .debug
        .facts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    json!({
        "server": {
            "listen": c.server.listen,
            "base_path": c.server.base_path,
            "hsts": c.server.hsts_enabled(),
            "hsts_max_age_secs": c.server.hsts_max_age_secs,
            "tls": c.server.tls_enabled(),
            "trusted_proxies": c.server.trusted_proxies.len(),
            "session_key_file_set": c.server.session_key_file.is_some(),
            "secure_cookies": state.secure_cookies,
        },
        "safeguards": {
            "allow_custom_urls": c.safeguards.allow_custom_urls,
            "allow_insecure": c.safeguards.allow_insecure,
            "custom_url_allowlist": { "entries": allow.len(), "cidr_ranges": cidr, "host_patterns": allow.len() - cidr },
        },
        "session": {
            "idle_timeout": crate::secret::describe_limit(codec.idle_timeout(), codec.idle_is_never()),
            "max_age": crate::secret::describe_limit(codec.max_age(), codec.max_age_is_never()),
        },
        "cache": {
            "refresh_interval_secs": c.cache.refresh_interval.as_secs(),
            "max_inflight_per_cluster": c.cache.max_inflight_per_cluster,
            "ttl_static_secs": c.cache.ttl_static_secs,
            "ttl_dynamic_secs": c.cache.ttl_dynamic_secs,
            "max_entries": c.cache.max_entries,
            "cat_max_bytes": c.cache.cat_max_bytes,
            "cat_max_entries_per_user": c.cache.cat_max_entries_per_user,
            "max_stale_secs": c.cache.max_stale_secs,
        },
        "console": {
            "max_request_bytes": c.console.max_request_bytes,
            "max_response_bytes": c.console.max_response_bytes,
            "timeout_secs": c.console.timeout.as_secs(),
        },
        "debug": {
            "enabled": c.debug.enabled,
            "level": format!("{:?}", c.debug.level).to_lowercase(),
            "allow_runtime_toggle": c.debug.allow_runtime_toggle,
            "auto_off_minutes": c.debug.auto_off_minutes,
            "buffer_mb": c.debug.buffer_mb,
        },
        "login": {
            "required": state.login_required(),
            "provider": c.auth.provider_name(),
            "ldap": c.auth.ldap.as_ref().map(|l| {
                let mut v = url_view(&l.url);
                if let Some(o) = v.as_object_mut() {
                    o.insert("dn_template_has_placeholder".into(), json!(l.user_dn_template.contains("{username}")));
                    o.insert("ca_file_set".into(), json!(!l.ca_file.is_empty()));
                }
                v
            }),
            // Never the secret or its file path: only whether one is configured.
            "oidc": c.auth.oidc.as_ref().map(|o| json!({
                "issuer": o.issuer,
                "client_id": o.client_id,
                "client_secret_configured": o.client_secret.is_some() || o.client_secret_file.is_some(),
                "client_auth": format!("{:?}", o.client_auth).to_lowercase(),
                "scopes": o.effective_scopes(),
                "username_claim": o.username_claim,
                "groups_claim": o.groups_claim,
                "allowed_groups": o.allowed_groups.len(),
                "public_url_configured": o.external_url.is_some() || o.redirect_url.is_some(),
                "ca_file_set": !o.ca_file.is_empty(),
                "clock_skew_secs": o.clock_skew_secs,
                "logout_redirect": o.logout_redirect,
            })),
        },
        "clusters": clusters,
        "ca_bundles": c.ca_bundles.iter().map(|b| b.name.clone()).collect::<Vec<_>>(),
        "runtime": facts,
    })
}

/// Build facts.
pub fn build_view() -> Value {
    json!({
        "name": "aperio",
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
    })
}

// ---- the browser events ----

/// Keeps one browser event: a known kind, a few flat fields, every string redacted and cut.
fn sanitize_client_event(event: &ClientDebugEvent, user: Option<&str>) -> Option<String> {
    if !CLIENT_KINDS.contains(&event.kind.as_str()) {
        return None;
    }
    let now = clock::now_ms();
    let t = if (event.t - now).abs() > 7 * 86_400_000 {
        now
    } else {
        event.t
    };
    let mut data = Map::new();
    for (key, value) in event.data.iter().take(MAX_CLIENT_FIELDS) {
        let key = redact::text(key, MAX_CLIENT_KEY);
        let cleaned = if redact::is_secret_key(&key) {
            Value::String(redact::MASK.to_owned())
        } else {
            match value {
                Value::String(s) => Value::String(redact::text(s, MAX_CLIENT_STRING)),
                Value::Number(_) | Value::Bool(_) | Value::Null => value.clone(),
                // Nested values are not part of the contract; keep their size only.
                other => Value::String(format!("<{} bytes>", other.to_string().len())),
            }
        };
        data.insert(key, cleaned);
    }
    let mut line = json!({
        "t": t,
        "received": now,
        "kind": event.kind,
        "data": data,
    });
    if let Some(user) = user {
        line["user"] = Value::String(redact::text(user, 128));
    }
    Some(line.to_string())
}

/// `POST /api/debug/client`: stores the browser's events (while the mode is on).
pub fn accept_client(
    state: &AppState,
    batch: &ClientDebugBatch,
    user: Option<&str>,
) -> Result<ClientDebugAck, ApiErr> {
    if !ap_debug::on() {
        return Ok(ClientDebugAck {
            accepted: 0,
            dropped: 0,
        });
    }
    if batch.events.len() > MAX_CLIENT_EVENTS {
        return Err(ApiErr::bad_request(format!(
            "at most {MAX_CLIENT_EVENTS} events per batch"
        )));
    }
    if !state.debug.allow_client_batch() {
        return Err(ApiErr::too_many_requests(
            "too many diagnostic batches, slow down",
            2,
        ));
    }
    let (mut accepted, mut dropped) = (0u32, 0u32);
    for event in &batch.events {
        let stored = sanitize_client_event(event, user).is_some_and(ap_debug::push_client);
        if stored {
            accepted += 1;
        } else {
            dropped += 1;
        }
    }
    ap_debug::emit(Level::Debug, "debug", "client_batch", |f| {
        f.u("accepted", u64::from(accepted))
            .u("dropped", u64::from(dropped));
    });
    Ok(ClientDebugAck { accepted, dropped })
}

// ---- the bundle ----

fn parse_lines(lines: Vec<String>) -> Vec<Value> {
    lines
        .into_iter()
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
        .collect()
}

/// The counters of the stale-while-revalidate path (counts and one error class, never a message).
fn swr_view(c: &ap_es::cache::SwrCounters) -> Value {
    json!({
        "stale_served": c.stale_served,
        "background_refreshes": c.background_refreshes,
        "refresh_failures": c.refresh_failures,
        "reads_that_waited": c.waited,
        "last_failure": c.last_failure.as_ref().map(|f| json!({
            "category": f.category,
            "seconds_ago": f.age_secs,
        })),
    })
}

/// Hit ratio and stale-served counters of the two TTL classes since the start (counts only).
fn cache_classes_view(state: &AppState) -> Value {
    let one = |stats: &ap_es::ttlcache::ClassStats| {
        let (hits, stale, misses) = stats.snapshot();
        let total = hits + stale + misses;
        json!({
            "hits": hits,
            "stale_served": stale,
            "misses": misses,
            // Fresh and stale answers count as served from the cache.
            "hit_ratio": if total == 0 { Value::Null } else { json!((hits + stale) as f64 / total as f64) },
        })
    };
    json!({
        "static": one(&state.cache_classes.static_stats),
        "dynamic": one(&state.cache_classes.dynamic_stats),
        "cat_tables": swr_view(&state.cat_cache.counters()),
    })
}

/// The facts the caches hold about each cluster, merged with the configuration of the cluster.
fn clusters_view(state: &AppState, server_events: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for info in state.caches.describe() {
        let label = ap_debug::cluster_label(&info.cluster);
        let configured = state.config.clusters.iter().find(|c| c.id == info.cluster);
        let capabilities = server_events
            .iter()
            .rev()
            .find(|e| e["cat"] == "capabilities" && e["cluster"] == label.as_str())
            .cloned();
        out.push(json!({
            "cluster": label,
            "configured": configured.is_some(),
            "cache_entries": info.entries,
            "cache_snapshots": info.with_snapshot,
            "event_subscribers": info.subscribers,
            "snapshot_refresh": swr_view(&info.swr),
            "snapshot": info.snapshot.map(|s| json!({
                "version": s.version,
                "taken_at": s.taken_at,
                "es_version": s.es_version,
                "indices": s.indices,
                "shards": s.shards,
                "nodes": s.nodes,
                "insecure": s.insecure,
                "unavailable_sources": s.unavailable,
                "derived": s.derived,
                "nodeattrs_read": s.nodeattrs_read,
            })),
            "capabilities": capabilities,
        }));
    }
    out
}

/// The diagnostic bundle: one self-contained JSON document, redacted as a whole.
pub async fn bundle(state: &Arc<AppState>) -> Result<Value, ApiErr> {
    let status = status(state);
    let rss = tokio::task::spawn_blocking(ap_debug::process::rss_bytes)
        .await
        .ok()
        .flatten();
    let workers = tokio::runtime::Handle::current().metrics().num_workers();
    let state = Arc::clone(state);
    tokio::task::spawn_blocking(move || {
        let (server_lines, client_lines) = ap_debug::bundle_parts();
        let summary = ap_debug::summary::summarize(&server_lines);
        let server_events = parse_lines(server_lines);
        let browser_events = parse_lines(client_lines);
        let now = clock::now_ms();
        let mut notes: Vec<&str> = Vec::new();
        if !status.enabled {
            notes.push("debug mode is off: the buffers are empty (they are dropped when it is switched off)");
        }
        if status.dropped_events > 0 {
            notes.push("the ring buffer is full: the oldest events were dropped (see debug.dropped_events)");
        }
        let mut doc = json!({
            "schema": 1,
            "generated_at": clock::rfc3339(now),
            "generated_at_ms": now,
            "build": build_view(),
            "process": {
                "uptime_seconds": ap_debug::uptime().as_secs(),
                "rss_bytes": rss,
                "tokio_workers": workers,
            },
            "debug": {
                "enabled": status.enabled,
                "level": ap_debug::level().as_str(),
                "started_at": status.started_at,
                "auto_off_remaining_seconds": status.remaining_seconds,
                "buffer_mb": status.buffer_mb,
                "buffer_events": status.buffer_events,
                "buffer_bytes": status.buffer_bytes,
                "dropped_events": status.dropped_events,
                "browser_events": status.browser_events,
            },
            "config": config_view(&state),
            "clusters": clusters_view(&state, &server_events),
            "cache_classes": cache_classes_view(&state),
            "summary": summary,
            "server_events": server_events,
            "browser_events": browser_events,
            "notes": notes,
        });
        // The same redaction layer as every event, over the whole document.
        redact::value(&mut doc);
        doc
    })
    .await
    .map_err(|_| ApiErr::internal("cannot build the diagnostic bundle"))
}

/// Name of the downloaded file.
pub fn bundle_filename() -> String {
    let stamp = clock::rfc3339(clock::now_ms())
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect::<String>();
    format!("aperio-diagnostics-{stamp}.json")
}
