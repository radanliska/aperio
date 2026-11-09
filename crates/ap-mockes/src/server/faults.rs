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

#[derive(Default)]
pub struct Faults {
    delay_ms: AtomicU64,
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
    /// Delays every write request by `delay` before it is handled.
    pub fn set_delay(&self, delay: Duration) {
        self.delay_ms.store(
            u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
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
