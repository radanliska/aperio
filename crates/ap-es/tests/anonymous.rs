//! An anonymous `BasicAuth` sends no `Authorization` header, on reads and on writes; a real one
//! sends exactly one.

use std::sync::{Arc, Mutex};

use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget, WriteMethod};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, header};
use axum::routing::any;
use bytes::Bytes;

type Seen = Arc<Mutex<Vec<Option<String>>>>;

async fn record(State(seen): State<Seen>, headers: HeaderMap) -> &'static str {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    seen.lock().unwrap().push(value);
    "{}"
}

async fn client() -> (EsClient, Seen) {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .fallback(any(record))
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = EsClient::new(
        &EsTarget {
            base_url: format!("http://{addr}"),
            insecure: false,
            ca_pem: None,
            client_identity: None,
        },
        ClientOptions::default(),
    )
    .unwrap();
    (client, seen)
}

#[tokio::test]
async fn anonymous_sends_no_authorization_header() {
    let (client, seen) = client().await;
    let anon = BasicAuth::anonymous();
    client.get_bytes(&anon, "/").await.unwrap();
    client
        .put_json(&anon, "/_cluster/settings", Bytes::from_static(b"{}"))
        .await
        .unwrap();
    client
        .send_write(
            &anon,
            WriteMethod::Post,
            "/x/_refresh",
            None,
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(Option::is_none), "{seen:?}");
}

#[tokio::test]
async fn real_credentials_send_one_basic_header() {
    let (client, seen) = client().await;
    client
        .get_bytes(&BasicAuth::new("elastic", "changeme"), "/")
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    // base64("elastic:changeme")
    assert_eq!(
        seen.as_slice(),
        [Some("Basic ZWxhc3RpYzpjaGFuZ2VtZQ==".to_owned())]
    );
}
