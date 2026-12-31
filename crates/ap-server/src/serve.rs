//! Serving with a bounded graceful shutdown.
//!
//! axum's graceful shutdown waits for every open connection, and an event stream never ends on
//! its own, so a plain `with_graceful_shutdown` hangs until the supervisor sends SIGKILL (and a
//! replacement process could bind while the old one still serves). [`run`] fixes that:
//!
//! 1. when `shutdown` resolves, the listener stops accepting and [`AppState::begin_shutdown`]
//!    tells the long-lived streams to end: SSE streams close at once (the client reconnects
//!    with backoff and `Last-Event-ID`), bulk-operation streams stop starting batches and end
//!    with a complete `result` once the running batch is done;
//! 2. connections that finish are closed; the rest are cut when `grace` has passed.

use std::future::{Future, IntoFuture};
use std::sync::Arc;
use std::time::Duration;

use std::net::SocketAddr;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};

use crate::AppState;
use crate::edge::PeerAddr;

/// Default time connections get to finish after the shutdown signal.
pub const DEFAULT_GRACE: Duration = Duration::from_secs(10);

/// How [`run`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Every connection finished within the grace period (or no shutdown was requested and the
    /// server stopped by itself).
    Clean,
    /// The grace period passed with connections still open. The listener is gone, but the
    /// tasks of the stuck connections still run: the caller is expected to exit the process
    /// (`main` does).
    TimedOut,
}

/// Serves the app on `listener` (plain TCP, or the TLS listener of [`crate::tls`]) until
/// `shutdown` resolves, then drains for at most `grace`. Every request carries the TCP peer
/// address ([`PeerAddr`]), which the trust rules of [`crate::edge`] are about.
pub async fn run<L>(
    listener: L,
    state: Arc<AppState>,
    shutdown: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
) -> std::io::Result<Outcome>
where
    L: Listener<Addr = SocketAddr>,
    PeerAddr: for<'a> Connected<IncomingStream<'a, L>>,
{
    let app = crate::router(Arc::clone(&state));
    let mut started = state.shutdown_rx();
    let trigger = Arc::clone(&state);
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<PeerAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        trigger.begin_shutdown();
    })
    .into_future();
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => return result.map(|()| Outcome::Clean),
        _ = started.wait_for(|stopping| *stopping) => {}
    }
    tracing::info!(
        grace_secs = grace.as_secs(),
        "shutting down: closing event streams and waiting for open requests"
    );
    match tokio::time::timeout(grace, server).await {
        Ok(result) => result.map(|()| Outcome::Clean),
        Err(_) => Ok(Outcome::TimedOut),
    }
}
