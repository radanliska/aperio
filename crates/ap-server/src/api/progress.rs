//! Streamed progress of a slow read (`Accept: application/x-ndjson` on the same endpoint).
//!
//! A client that sends `Accept: application/x-ndjson` gets `200 application/x-ndjson` with lines
//!
//! ```text
//! {"type":"progress","phase":"Reading segments","done":3,"total":120,"detail":"3 of 120 chunks"}
//! {"type":"result","result":{...the body of the plain answer...}}
//! ```
//!
//! or, when the work fails, `{"type":"error","status":403,"error":{...the error envelope...}}`
//! instead of the result (the status of a started stream cannot change). `total` is `null` while
//! the phase is one call of unknowable duration. Without that header the endpoint answers exactly
//! as before. The work runs inside the response body, so a client that disconnects drops it, and
//! with it the Elasticsearch requests it had in flight.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ap_es::workprogress::{Progress, Tracker, Update};
use axum::body::{Body, Bytes};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use serde::Serialize;
use tokio::sync::watch;

use crate::error::ApiErr;
use crate::state::AppState;

const NDJSON: &str = "application/x-ndjson";
/// A line is repeated at least this often while nothing changes, so proxies keep the connection.
const KEEPALIVE: Duration = Duration::from_secs(10);

/// Whether the caller asked for the streamed answer, and the raw query (to key identical runs).
pub struct Streaming {
    pub wanted: bool,
    query: String,
}

impl Streaming {
    /// The key of one run: the same cluster, account, route and query share one tracker.
    pub fn key(&self, cluster: &str, user_key: &str, route: &str) -> String {
        format!("{cluster}\u{1}{user_key}\u{1}{route}\u{1}{}", self.query)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Streaming {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let wanted = parts
            .headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.split(',').any(|m| m.trim().starts_with(NDJSON)));
        Ok(Self {
            wanted,
            query: parts.uri.query().unwrap_or("").to_owned(),
        })
    }
}

/// Serializes an `Arc<T>` as its content (serde's `rc` feature is not enabled).
pub struct Shared<T>(pub Arc<T>);

impl<T: Serialize> Serialize for Shared<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

fn line(value: &impl Serialize) -> Bytes {
    let mut out = serde_json::to_vec(value).unwrap_or_default();
    out.push(b'\n');
    Bytes::from(out)
}

#[derive(Serialize)]
struct ProgressLine<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    phase: &'a str,
    done: u64,
    total: Option<u64>,
    detail: String,
}

fn progress_line(u: &Update) -> Bytes {
    line(&ProgressLine {
        kind: "progress",
        phase: &u.phase,
        done: u.total.map_or(u.done, |t| u.done.min(t)),
        total: u.total,
        detail: u.detail(),
    })
}

#[derive(Serialize)]
struct ResultLine<'a, T: Serialize> {
    #[serde(rename = "type")]
    kind: &'static str,
    result: &'a T,
}

#[derive(Serialize)]
struct ErrorLine {
    #[serde(rename = "type")]
    kind: &'static str,
    status: u16,
    error: ap_api::ApiError,
}

type Work<T> = Pin<Box<dyn Future<Output = Result<T, ApiErr>> + Send>>;

enum Stage {
    Running,
    Done,
}

struct Flow<T> {
    work: Work<T>,
    rx: watch::Receiver<Update>,
    stage: Stage,
    /// The tracker is held for the life of the stream, so identical requests keep sharing it.
    _tracker: Arc<Tracker>,
}

/// Runs `work` and answers it: plain JSON (`private, no-cache`) without `Accept:
/// application/x-ndjson`, else the NDJSON stream described above. `work` receives the handle it
/// reports progress to (a no-op for the plain answer).
pub async fn respond<T, Fut>(
    state: &AppState,
    streaming: &Streaming,
    key: String,
    work: impl FnOnce(Progress) -> Fut,
) -> Result<Response, ApiErr>
where
    T: Serialize + Send + 'static,
    Fut: Future<Output = Result<T, ApiErr>> + Send + 'static,
{
    if !streaming.wanted {
        let body = work(Progress::none()).await?;
        let mut response = axum::Json(body).into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-cache"),
        );
        return Ok(response);
    }
    let tracker = state.progress.acquire(&key);
    let flow = Flow {
        work: Box::pin(work(Progress::tracked(Arc::clone(&tracker)))),
        rx: tracker.subscribe(),
        stage: Stage::Running,
        _tracker: tracker,
    };
    let body = stream::unfold(flow, |mut flow| async move {
        if matches!(flow.stage, Stage::Done) {
            return None;
        }
        loop {
            tokio::select! {
                biased;
                changed = flow.rx.changed() => {
                    if changed.is_err() {
                        // Cannot happen while `_tracker` is held; end the stream if it does.
                        return None;
                    }
                    let bytes = progress_line(&flow.rx.borrow_and_update());
                    return Some((Ok::<Bytes, Infallible>(bytes), flow));
                }
                result = &mut flow.work => {
                    flow.stage = Stage::Done;
                    let bytes = match result {
                        Ok(value) => line(&ResultLine { kind: "result", result: &value }),
                        Err(e) => {
                            let (status, error) = e.into_parts();
                            line(&ErrorLine { kind: "error", status: status.as_u16(), error })
                        }
                    };
                    return Some((Ok(bytes), flow));
                }
                () = tokio::time::sleep(KEEPALIVE) => {
                    let bytes = progress_line(&flow.rx.borrow());
                    return Some((Ok(bytes), flow));
                }
            }
        }
    });
    let mut response = Response::new(Body::from_stream(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(NDJSON));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_carry_the_phase_counts_and_null_total() {
        let u = Update {
            phase: "Reading segments".to_owned(),
            done: 3,
            total: Some(120),
            units: Some(ap_es::workprogress::Units {
                done: 3,
                total: 120,
                name: "chunks",
            }),
        };
        let v: serde_json::Value = serde_json::from_slice(&progress_line(&u)).unwrap();
        assert_eq!(v["type"], "progress");
        assert_eq!(v["phase"], "Reading segments");
        assert_eq!(v["done"], 3);
        assert_eq!(v["total"], 120);
        assert_eq!(v["detail"], "3 of 120 chunks");
        let u = Update {
            phase: "Reading the index list".to_owned(),
            ..Update::default()
        };
        let v: serde_json::Value = serde_json::from_slice(&progress_line(&u)).unwrap();
        assert!(v["total"].is_null());
    }

    #[test]
    fn a_line_ends_with_a_newline() {
        assert_eq!(line(&1).last(), Some(&b'\n'));
    }
}
