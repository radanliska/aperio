//! Helpers of the tests that run against a real Elasticsearch (`real_*.rs`): the dev stacks listen
//! on `localhost:9201` (ES 8 or the ReadonlyREST 8 stack) and `localhost:9202` (ES 9 or the
//! ReadonlyREST 9 stack), user `elastic` / `changeme`. A test is skipped when nothing listens,
//! and tolerates a stack whose access control refuses an action: the refusal must then reach the
//! caller as a clear 403 instead of failing the test.

use std::sync::Arc;
use std::time::Duration;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsError, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use serde_json::Value;

use super::{Harness, Resp, state_with};

pub async fn reachable(port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await,
        Ok(Ok(_))
    )
}

pub fn admin(port: u16) -> (EsClient, BasicAuth) {
    (
        EsClient::new(
            &EsTarget {
                base_url: format!("https://localhost:{port}"),
                insecure: true,
                ca_pem: None,
                client_identity: None,
            },
            ClientOptions::default(),
        )
        .unwrap(),
        BasicAuth::new("elastic", "changeme"),
    )
}

/// The admin client when a cluster listens on `port` and accepts `elastic` / `changeme`; prints
/// `SKIPPED` and returns `None` otherwise.
pub async fn connect(port: u16) -> Option<(EsClient, BasicAuth)> {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return None;
    }
    let (client, auth) = admin(port);
    if client.info(&auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return None;
    }
    Some((client, auth))
}

pub fn harness(port: u16) -> Harness {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    Harness::new(state_with(config, Arc::new(DevAuthProvider)))
}

pub fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// A direct call to Elasticsearch as `elastic` (test setup, checks, and cleanup). The answer is
/// parsed JSON, `Null` when the body is empty or not JSON.
pub async fn es(
    client: &EsClient,
    auth: &BasicAuth,
    method: WriteMethod,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, EsError> {
    let bytes = client
        .send_write(
            auth,
            method,
            path,
            body.map(|b| bytes::Bytes::from(serde_json::to_vec(b).unwrap())),
            Duration::from_secs(60),
        )
        .await?;
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `es` for cleanup: every error is ignored.
pub async fn quiet(client: &EsClient, auth: &BasicAuth, method: WriteMethod, path: &str) {
    let _ = es(client, auth, method, path, None).await;
}

/// True when the stack refused the action of a test request: 403 with the clear error envelope
/// (`kind` forbidden and a message). The test then ends early, because it is meant for a stack
/// where the account may do everything (a ReadonlyREST stack may refuse an action).
pub fn refused(what: &str, r: &Resp) -> bool {
    if r.status != StatusCode::FORBIDDEN {
        return false;
    }
    let v = r.value();
    assert_eq!(v["error"]["kind"], "forbidden", "{what}: {}", text(r));
    assert!(
        v["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.trim().is_empty()),
        "{what}: the refusal has no message: {}",
        text(r)
    );
    eprintln!(
        "NOTE: {what} refused with 403 on stack {} ({}); the rest of this test is skipped",
        super::real_stack(),
        v["error"]["message"].as_str().unwrap_or_default()
    );
    true
}

/// Runs `check` until it returns true; panics after `secs` seconds.
pub async fn wait_for<F, Fut>(what: &str, secs: u64, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..secs * 5 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Runs `scenario(port)` on its own task so the cleanup that follows runs after a failed
/// assertion too, then re-raises the panic.
pub async fn guarded<F, Fut, C, CFut>(port: u16, scenario: F, cleanup: C)
where
    F: FnOnce(u16) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
    C: Fn() -> CFut,
    CFut: std::future::Future<Output = ()>,
{
    let result = tokio::spawn(async move { scenario(port).await }).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

/// A direct `GET` as `elastic`, parsed JSON.
pub async fn es_get(client: &EsClient, auth: &BasicAuth, path: &str) -> Result<Value, EsError> {
    client.get_json(auth, path).await
}
