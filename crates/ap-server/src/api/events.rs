//! `GET /c/{c}/events`: the live change stream (ARCHITECTURE 5.5).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ap_api::{ClusterAuthMode, SseError};
use ap_auth::Session;
use ap_auth::session::unix_now;
use ap_es::events::{EventHub, Frame, SseMessage, SubGuard};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::state::{ANONYMOUS_CACHE_KEY, AppState, MAX_ANONYMOUS_STREAMS};

fn to_event(m: &SseMessage) -> Event {
    let event = Event::default().event(m.event).data(&m.data);
    match m.id {
        Some(id) => event.id(id.to_string()),
        None => event,
    }
}

/// Debug bookkeeping of one open stream (present only when the mode was on at connect). The
/// stream runs after the handler returned, so it carries the request id and cluster itself.
struct SseDebug {
    rid: String,
    cluster: String,
    started: std::time::Instant,
    messages: u64,
    bytes: u64,
}

impl SseDebug {
    fn sent(&mut self, event: &str, id: Option<u64>, bytes: usize) {
        if !ap_debug::on() {
            return;
        }
        self.messages += 1;
        self.bytes += bytes as u64;
        let keepalive = event == "keepalive";
        let level = if keepalive {
            ap_debug::Level::Trace
        } else {
            ap_debug::Level::Debug
        };
        ap_debug::emit(level, "sse", "send", |f| {
            f.str("conn", &self.rid)
                .str("cluster", &self.cluster)
                .str("event", event)
                .u("bytes", bytes as u64);
            if let Some(id) = id {
                f.u("id", id);
            }
        });
    }
}

impl Drop for SseDebug {
    fn drop(&mut self) {
        ap_debug::emit(ap_debug::Level::Debug, "sse", "disconnect", |f| {
            f.str("conn", &self.rid)
                .str("cluster", &self.cluster)
                .ms("duration_ms", self.started.elapsed())
                .u("messages", self.messages)
                .u("bytes", self.bytes);
        });
    }
}

struct Stream {
    dbg: Option<SseDebug>,
    initial: VecDeque<Arc<SseMessage>>,
    rx: broadcast::Receiver<Frame>,
    hub: Arc<EventHub>,
    ticker: tokio::time::Interval,
    state: Arc<AppState>,
    /// The session whose absolute end ends the stream; none for a cluster without credentials.
    session: Option<Arc<Session>>,
    /// The application session (when there is an application login): the stream ends with it too.
    app_session: Option<Arc<Session>>,
    /// Credentials mode of the cluster: it decides how a rejection by Elasticsearch is reported.
    mode: ClusterAuthMode,
    done: bool,
    /// Turns true when the server shuts down: the stream then just closes (the client
    /// reconnects with backoff and `Last-Event-ID`).
    shutdown: tokio::sync::watch::Receiver<bool>,
    /// Unregisters the subscriber when the stream is dropped (client gone, stream ended).
    _guard: SubGuard,
}

/// For a cluster that does not use the application login, Elasticsearch rejecting the
/// credentials is `cluster_unauthenticated` (the UI asks for them again), as on the plain
/// endpoints; the other messages pass unchanged.
fn adapt(m: &SseMessage, mode: ClusterAuthMode) -> Event {
    if mode != ClusterAuthMode::Login
        && m.event == "error"
        && serde_json::from_str::<SseError>(&m.data).is_ok_and(|e| e.kind == "unauthorized")
    {
        return Event::default().event("error").data(
            r#"{"kind":"cluster_unauthenticated","message":"this cluster needs credentials"}"#,
        );
    }
    to_event(m)
}

/// One step of the stream: the next event, or `None` when the stream ends.
async fn next(mut st: Stream) -> Option<(Result<Event, Infallible>, Stream)> {
    if let Some(m) = st.initial.pop_front() {
        if let Some(d) = st.dbg.as_mut() {
            d.sent(m.event, m.id, m.data.len());
        }
        return Some((Ok(to_event(&m)), st));
    }
    if st.done || *st.shutdown.borrow() {
        return None;
    }
    let event = tokio::select! {
        // Also fires when the sender is dropped (the state is gone): either way, end.
        _ = st.shutdown.changed() => return None,
        frame = st.rx.recv() => match frame {
            Ok(Frame::Message(m)) => {
                if let Some(d) = st.dbg.as_mut() {
                    d.sent(m.event, m.id, m.data.len());
                }
                to_event(&m)
            }
            Ok(Frame::End(m)) => {
                st.done = true;
                if let Some(d) = st.dbg.as_mut() {
                    d.sent(m.event, m.id, m.data.len());
                }
                adapt(&m, st.mode)
            }
            Err(RecvError::Lagged(skipped)) => {
                if let Some(d) = st.dbg.as_mut() {
                    d.sent("reset", None, 0);
                    ap_debug::emit(ap_debug::Level::Debug, "sse", "lagged", |f| {
                        f.str("conn", &d.rid).u("skipped", skipped);
                    });
                }
                to_event(&st.hub.reset_message("the consumer fell behind"))
            }
            Err(RecvError::Closed) => return None,
        },
        _ = st.ticker.tick() => {
            // The cookie cannot be renewed on an open stream, so the stream ends at the
            // absolute end of the session; the idle timeout does not apply to it.
            let expired = st.session.iter().chain(st.app_session.iter()).any(|session| {
                st.state.sessions.remaining_lifetime(session, unix_now()).is_zero()
            });
            if expired {
                st.done = true;
                if let Some(d) = st.dbg.as_mut() {
                    d.sent("error", None, 0);
                }
                Event::default().event("error").data(
                    r#"{"kind":"session_expired","message":"the session has expired"}"#,
                )
            } else {
                if let Some(d) = st.dbg.as_mut() {
                    d.sent("keepalive", None, 0);
                }
                Event::default().comment("keepalive")
            }
        }
    };
    Some((Ok(event), st))
}

pub async fn events(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    let ClusterCreds {
        cluster,
        client,
        mode,
        auth,
        cache_key,
        session,
        app_session,
    } = creds;
    let cache = state.caches.get_or_create(&cluster, &cache_key, &client);
    if cache_key == ANONYMOUS_CACHE_KEY {
        cache.hub().set_max_subscribers(MAX_ANONYMOUS_STREAMS);
    }
    // Credentials and connectivity are checked before the stream starts, so a bad login is an
    // ordinary 401/403/503 answer (and the snapshot the `hello` version refers to exists).
    cache.get(&auth).await?;
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let subscription = cache
        .subscribe(&auth, last_event_id.as_deref())
        .map_err(|_| ApiErr::too_many_requests("too many event streams for this cluster", 5))?;

    let period = Duration::from_millis(state.sse_keepalive_ms.load(Ordering::Relaxed).max(1));
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let dbg = ap_debug::current().filter(|_| ap_debug::on()).map(|ctx| {
        ap_debug::emit(ap_debug::Level::Debug, "sse", "connect", |f| {
            f.u("initial_messages", subscription.initial.len() as u64)
                .b("resume", last_event_id.is_some())
                .u("subscribers", cache.hub().subscriber_count() as u64);
        });
        SseDebug {
            rid: ctx.rid().to_owned(),
            cluster: ap_debug::cluster_label(&cluster),
            started: std::time::Instant::now(),
            messages: 0,
            bytes: 0,
        }
    });
    let st = Stream {
        dbg,
        initial: subscription.initial.into(),
        rx: subscription.rx,
        hub: Arc::clone(cache.hub()),
        ticker,
        state: Arc::clone(&state),
        session,
        app_session,
        mode,
        done: false,
        shutdown: state.shutdown_rx(),
        _guard: subscription.guard,
    };
    let mut response = Sse::new(stream::unfold(st, next)).into_response();
    let out = response.headers_mut();
    // No proxy may buffer or transform the stream.
    out.insert("x-accel-buffering", HeaderValue::from_static("no"));
    out.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    Ok(response)
}
