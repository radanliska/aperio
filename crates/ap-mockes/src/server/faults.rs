//! Test controls of the mock: artificial latency and injected failures for write requests, plus
//! a log of the write requests that reached the server. Reads are never delayed or failed.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::{ApiError, AppState};

/// What a proxy, a load balancer, or a sick Elasticsearch answers to EVERY request (see
/// [`Faults::set_front`]): for trying the connection doctor against failures that a healthy
/// mock never shows. The default (no front) leaves the mock as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    /// 503 with an HTML page, as a load balancer without a healthy backend.
    Gateway503Html,
    /// 502 with an empty body.
    Gateway502Empty,
    /// 504 with a plain text body.
    Gateway504Text,
    /// 302 to somewhere else (never followed).
    Redirect,
    /// 200 with an HTML page: something that is not Elasticsearch.
    NotEsHtml,
    /// 401 with an HTML page and no Elasticsearch error: a proxy that wants its own login.
    ProxyAuth401Html,
    /// 403 with an HTML page: a proxy or firewall that refuses the request.
    Forbidden403Html,
    /// 503 `master_not_discovered_exception`.
    MasterNotDiscovered,
    /// 503 `cluster_block_exception`: state not recovered.
    NotRecovered,
    /// 503 `cluster_block_exception`: no master.
    NoMaster,
    /// 429 `es_rejected_execution_exception`.
    Rejected429,
    /// 503 `no_shard_available_action_exception`.
    NoShard,
}

impl Front {
    /// The value of the `--front` flag.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "503-html" => Self::Gateway503Html,
            "502-empty" => Self::Gateway502Empty,
            "504-text" => Self::Gateway504Text,
            "redirect" => Self::Redirect,
            "html-200" => Self::NotEsHtml,
            "401-html" => Self::ProxyAuth401Html,
            "403-html" => Self::Forbidden403Html,
            "master-not-discovered" => Self::MasterNotDiscovered,
            "not-recovered" => Self::NotRecovered,
            "no-master" => Self::NoMaster,
            "rejected-429" => Self::Rejected429,
            "no-shard" => Self::NoShard,
            _ => return None,
        })
    }

    /// The names `--front` accepts.
    pub const NAMES: [&'static str; 12] = [
        "503-html",
        "502-empty",
        "504-text",
        "redirect",
        "html-200",
        "401-html",
        "403-html",
        "master-not-discovered",
        "not-recovered",
        "no-master",
        "rejected-429",
        "no-shard",
    ];

    pub(super) fn response(self) -> Response {
        use axum::http::header::{CONTENT_TYPE, LOCATION};
        let html =
            "<html><head><title>Service Unavailable</title></head><body>front page</body></html>";
        let es = |status: StatusCode, kind: &'static str, reason: &str| {
            ApiError::new(status, kind, reason).into_response()
        };
        match self {
            Self::Gateway503Html => (
                StatusCode::SERVICE_UNAVAILABLE,
                [(CONTENT_TYPE, "text/html")],
                html,
            )
                .into_response(),
            Self::Gateway502Empty => StatusCode::BAD_GATEWAY.into_response(),
            Self::Gateway504Text => (
                StatusCode::GATEWAY_TIMEOUT,
                [(CONTENT_TYPE, "text/plain")],
                "upstream request timeout",
            )
                .into_response(),
            Self::Redirect => (
                StatusCode::FOUND,
                [(LOCATION, "https://elsewhere.invalid/")],
            )
                .into_response(),
            Self::NotEsHtml => (
                StatusCode::OK,
                [(CONTENT_TYPE, "text/html")],
                "<html><body>admin console</body></html>",
            )
                .into_response(),
            Self::ProxyAuth401Html => (
                StatusCode::UNAUTHORIZED,
                [(CONTENT_TYPE, "text/html")],
                "<html><body>401 Authorization Required</body></html>",
            )
                .into_response(),
            Self::Forbidden403Html => (
                StatusCode::FORBIDDEN,
                [(CONTENT_TYPE, "text/html")],
                "<html><body>403 Forbidden</body></html>",
            )
                .into_response(),
            Self::MasterNotDiscovered => es(
                StatusCode::SERVICE_UNAVAILABLE,
                "master_not_discovered_exception",
                "null",
            ),
            Self::NotRecovered => es(
                StatusCode::SERVICE_UNAVAILABLE,
                "cluster_block_exception",
                "blocked by: [SERVICE_UNAVAILABLE/1/state not recovered / initialized];",
            ),
            Self::NoMaster => es(
                StatusCode::SERVICE_UNAVAILABLE,
                "cluster_block_exception",
                "blocked by: [SERVICE_UNAVAILABLE/2/no master];",
            ),
            Self::Rejected429 => es(
                StatusCode::TOO_MANY_REQUESTS,
                "es_rejected_execution_exception",
                "rejected execution of a task on a full queue",
            ),
            Self::NoShard => es(
                StatusCode::SERVICE_UNAVAILABLE,
                "no_shard_available_action_exception",
                "no shard available for the request",
            ),
        }
    }
}

#[derive(Default)]
pub struct Faults {
    front: Mutex<Option<Front>>,
    delay_ms: AtomicU64,
    read_delay_ms: AtomicU64,
    unavailable: AtomicBool,
    reject_auth: AtomicBool,
    refusals_as_403: AtomicBool,
    requests: AtomicU64,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    record_requests: AtomicBool,
    seen: Mutex<Vec<String>>,
    security_disabled: AtomicBool,
    forbidden_marker: Mutex<Option<String>>,
    refused_with_401: Mutex<Option<String>>,
    log: Mutex<Vec<String>>,
}

impl Faults {
    /// Answers EVERY request (any method, any path, authentication skipped) with `front` while it
    /// is set, except the mock's own `/_ap_mock/...` helpers. `None` is the normal mock.
    pub fn set_front(&self, front: Option<Front>) {
        *self.front.lock().unwrap_or_else(|e| e.into_inner()) = front;
    }

    pub(super) fn front(&self) -> Option<Front> {
        *self.front.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Delays every write request by `delay` before it is handled.
    pub fn set_delay(&self, delay: Duration) {
        self.delay_ms.store(
            u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// Delays every `GET` by `delay` before it is handled (on top of `APERIO_MOCK_READ_DELAY_MS`),
    /// to imitate a slow cluster in a test; zero turns it off.
    pub fn set_read_delay(&self, delay: Duration) {
        self.read_delay_ms.store(
            u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    pub(super) fn read_delay(&self) -> Duration {
        Duration::from_millis(self.read_delay_ms.load(Ordering::Relaxed))
    }

    /// Answers every write request with 503 while `on`.
    pub fn set_unavailable(&self, on: bool) {
        self.unavailable.store(on, Ordering::Relaxed);
    }

    /// Number of requests of every kind that reached the mock so far (before authentication).
    pub fn request_count(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    /// The largest number of requests that were being handled at the same time since the start or
    /// the last [`Faults::reset_max_in_flight`] (a load test reads it to see the effect of the
    /// client's cap on concurrent requests; `/_ap_mock/stats` is not counted).
    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::Relaxed)
    }

    /// Restarts the maximum at the number of requests being handled right now.
    pub fn reset_max_in_flight(&self) {
        self.max_in_flight
            .store(self.in_flight.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    pub(super) fn enter(&self) -> InFlight<'_> {
        let now = self.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
        self.max_in_flight.fetch_max(now, Ordering::Relaxed);
        InFlight(self)
    }

    /// Starts or stops keeping the method and decoded path of every request for
    /// [`Faults::requests_seen`] (off by default: a long-running mock would grow without bound).
    pub fn record_requests(&self, on: bool) {
        self.record_requests.store(on, Ordering::Relaxed);
    }

    /// `METHOD /path` of every request since [`Faults::record_requests`] was switched on.
    pub fn requests_seen(&self) -> Vec<String> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(super) fn note_request(&self, method: &str, path: &str) {
        self.requests.fetch_add(1, Ordering::Relaxed);
        if self.record_requests.load(Ordering::Relaxed) {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(format!("{method} {}", percent_decode(path)));
        }
    }

    /// Answers every request, reads included, with 401 `security_exception` while `on`: the
    /// credentials stopped being valid (a password changed, an account was disabled).
    pub fn set_reject_auth(&self, on: bool) {
        self.reject_auth.store(on, Ordering::Relaxed);
    }

    /// Like ReadonlyREST 1.72: unknown or missing credentials and a path refused by
    /// `refuse_paths_containing_with_401` are answered with 403 `forbidden_response` (ReadonlyREST
    /// 1.59 answers them with 401) while `on`.
    pub fn set_refusals_as_403(&self, on: bool) {
        self.refusals_as_403.store(on, Ordering::Relaxed);
    }

    pub(super) fn refusals_are_403(&self) -> bool {
        self.refusals_as_403.load(Ordering::Relaxed)
    }

    pub(super) fn rejects_auth(&self) -> bool {
        self.reject_auth.load(Ordering::Relaxed)
    }

    /// Makes `GET /_security/_authenticate` behave like Elasticsearch with security disabled
    /// (405, the endpoint only exists for `POST` there) while `on`.
    pub fn set_security_disabled(&self, on: bool) {
        self.security_disabled.store(on, Ordering::Relaxed);
    }

    pub(super) fn security_disabled(&self) -> bool {
        self.security_disabled.load(Ordering::Relaxed)
    }

    /// Answers a write request with 403 `security_exception` when its (decoded) path contains
    /// `marker`: the user lacks the privilege on that index.
    pub fn forbid_indices_containing(&self, marker: Option<&str>) {
        *self
            .forbidden_marker
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = marker.map(str::to_owned);
    }

    /// Answers a request whose path contains `marker` (a comma list: any of them) with 401 `forbidden_response` although its
    /// credentials are valid, the way ReadonlyREST refuses an action that no rule allows (it uses
    /// 401, not 403, and cannot be told apart from a wrong password by the body).
    pub fn refuse_paths_containing_with_401(&self, marker: Option<&str>) {
        *self
            .refused_with_401
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = marker.map(str::to_owned);
    }

    pub(super) fn refuses_with_401(&self, path: &str) -> bool {
        self.refused_with_401
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .is_some_and(|markers| {
                markers
                    .split(',')
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .any(|m| path.contains(m))
            })
    }

    /// Method and decoded path of every write request so far.
    pub fn write_requests(&self) -> Vec<String> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Number of write requests logged so far, without copying the log.
    pub fn write_request_count(&self) -> usize {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn clear_log(&self) {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Counts a request as being handled until it is dropped.
pub(super) struct InFlight<'a>(&'a Faults);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn fault_layer(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if req.method() == Method::GET || req.method() == Method::HEAD {
        return next.run(req).await;
    }
    let faults = st.faults();
    let path = percent_decode(req.uri().path());
    // The permission pre-check is a read sent as a POST: not a write, never delayed or failed.
    if path == "/_security/user/_has_privileges" {
        return next.run(req).await;
    }
    faults
        .log
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(format!("{} {path}", req.method()));
    let delay = faults.delay_ms.load(Ordering::Relaxed);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    if faults.unavailable.load(Ordering::Relaxed) {
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "cluster_block_exception",
            "mock cluster is unavailable",
        )
        .into_response();
    }
    let marker = faults
        .forbidden_marker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(marker) = marker
        && path.contains(&marker)
    {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "security_exception",
            format!(
                "action [indices:admin/mock] is unauthorized for user [mock] with effective roles [] on indices [{path}], this action is granted by the index privileges [manage,all]"
            ),
        )
        .into_response();
    }
    next.run(req).await
}

pub(super) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
