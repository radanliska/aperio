//! The REST console against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there.
//! Creates the throwaway index `ap-console-test` (and a user and a role with unique names) and
//! removes them again, also after a failed assertion.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use common::{Harness, Resp, state_with};
use serde_json::{Value, json};

const INDEX: &str = "ap-console-test";

async fn reachable(port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await,
        Ok(Ok(_))
    )
}

fn admin(port: u16) -> (EsClient, BasicAuth) {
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

fn harness(port: u16) -> Harness {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    Harness::new(state_with(config, Arc::new(DevAuthProvider)))
}

async fn send(h: &Harness, method: &str, path: &str, body: Option<&str>, confirmed: bool) -> Resp {
    let mut request = json!({"method": method, "path": path});
    if let Some(b) = body {
        request["body"] = json!(b);
    }
    if confirmed {
        request["confirmed"] = json!(true);
    }
    h.post("/api/c/es/console", &request).await
}

/// The console answer, which must be HTTP 200, as a JSON value, plus the parsed body when it is JSON.
fn answer(r: &Resp) -> (Value, Value) {
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.value();
    let body = serde_json::from_str(v["body"].as_str().unwrap()).unwrap_or(Value::Null);
    (v, body)
}

async fn run(port: u16) {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let (client, auth) = admin(port);
    if client.info(&auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    }
    let suffix = std::process::id();
    let user = format!("ap-console-ro-{suffix}");
    let role = format!("ap-console-ro-{suffix}");
    let (u, r) = (user.clone(), role.clone());
    let result = tokio::spawn(async move { scenario(port, &u, &r).await }).await;
    // Always clean up.
    let send = |method, path: String| {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            let _ = client
                .send_write(&auth, method, &path, None, Duration::from_secs(60))
                .await;
        }
    };
    send(WriteMethod::Delete, format!("/{INDEX}")).await;
    send(WriteMethod::Delete, format!("/{INDEX}-2")).await;
    send(WriteMethod::Delete, format!("/_security/user/{user}")).await;
    send(WriteMethod::Delete, format!("/_security/role/{role}")).await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn scenario(port: u16, user: &str, role: &str) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // A read: text and JSON bodies, the product header, the sizes.
    let (v, body) = answer(&send(&h, "GET", "/_cluster/health", None, false).await);
    assert_eq!(v["status"], 200);
    assert_eq!(v["status_text"], "OK");
    assert!(body["status"].is_string(), "{body}");
    assert_eq!(v["headers"]["x-elastic-product"], "Elasticsearch");
    assert!(
        v["headers"]["content-type"]
            .as_str()
            .unwrap()
            .contains("json")
    );
    assert_eq!(v["body_bytes"], v["body"].as_str().unwrap().len());
    assert_eq!(v["truncated"], false);
    let (v, _) = answer(&send(&h, "GET", "/_cat/indices?v&h=index,health", None, false).await);
    assert!(
        v["headers"]["content-type"]
            .as_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(v["body"].as_str().unwrap().starts_with("index"), "{v}");

    // Create an index, bulk (ndjson without a final newline), search, count.
    let create = r#"{"settings":{"number_of_shards":1,"number_of_replicas":0}}"#;
    let (v, body) = answer(&send(&h, "PUT", &format!("/{INDEX}"), Some(create), false).await);
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(body["acknowledged"], true);
    let bulk = concat!(
        "{\"index\":{\"_id\":\"1\"}}\n{\"n\":1,\"t\":\"one\"}\n",
        "{\"index\":{\"_id\":\"2\"}}\n{\"n\":2,\"t\":\"two\"}\n",
        "{\"index\":{\"_id\":\"3\"}}\n{\"n\":3,\"t\":\"three\"}",
    );
    let (v, body) = answer(
        &send(
            &h,
            "POST",
            &format!("/{INDEX}/_bulk?refresh=true"),
            Some(bulk),
            false,
        )
        .await,
    );
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(body["errors"], false, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 3);
    let query = r#"{"query":{"range":{"n":{"gte":2}}},"size":1}"#;
    let (v, body) =
        answer(&send(&h, "GET", &format!("/{INDEX}/_search"), Some(query), false).await);
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(body["hits"]["total"]["value"], 2);
    let (_, body) = answer(
        &send(
            &h,
            "POST",
            &format!("/{INDEX}/_search?size=0"),
            Some("{}"),
            false,
        )
        .await,
    );
    assert_eq!(body["hits"]["total"]["value"], 3);
    let msearch = "{}\n{\"query\":{\"match_all\":{}},\"size\":0}\n";
    let (v, body) = answer(
        &send(
            &h,
            "POST",
            &format!("/{INDEX}/_msearch"),
            Some(msearch),
            false,
        )
        .await,
    );
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(body["responses"][0]["hits"]["total"]["value"], 3);

    // HEAD: no body, the status carries the answer.
    let (v, _) = answer(&send(&h, "HEAD", &format!("/{INDEX}"), None, false).await);
    assert_eq!(
        (v["status"].clone(), v["body"].clone()),
        (json!(200), json!(""))
    );
    let (v, _) = answer(&send(&h, "HEAD", "/ap-console-no-such-index", None, false).await);
    assert_eq!(v["status"], 404);

    // Elasticsearch's own errors are results with their status and body.
    let (v, body) =
        answer(&send(&h, "GET", "/ap-console-no-such-index/_search", None, false).await);
    assert_eq!(v["status"], 404);
    assert_eq!(body["error"]["type"], "index_not_found_exception");
    let (v, body) = answer(
        &send(
            &h,
            "POST",
            &format!("/{INDEX}/_search"),
            Some("{\"query\":{\"bogus\":{}}}"),
            false,
        )
        .await,
    );
    assert_eq!(v["status"], 400, "{v}");
    assert!(body["error"]["type"].is_string());
    // A body that is not JSON is Elasticsearch's 400, not a console refusal.
    let (v, _) = answer(
        &send(
            &h,
            "POST",
            &format!("/{INDEX}/_search"),
            Some("{not json"),
            false,
        )
        .await,
    );
    assert_eq!(v["status"], 400);

    // Confirmation: refused without it, nothing deleted; with it, done.
    let dbq = r#"{"query":{"term":{"n":1}}}"#;
    let path = format!("/{INDEX}/_delete_by_query?refresh=true");
    let r = send(&h, "POST", &path, Some(dbq), false).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "confirmation_required");
    let (_, body) = answer(&send(&h, "POST", &format!("/{INDEX}/_count"), None, false).await);
    assert_eq!(body["count"], 3);
    let (v, body) = answer(&send(&h, "POST", &path, Some(dbq), true).await);
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(body["deleted"], 1);
    let (_, body) = answer(&send(&h, "GET", &format!("/{INDEX}/_count"), None, false).await);
    assert_eq!(body["count"], 2);

    // An account with fewer rights gets the refusal as the result: Elasticsearch's 403 with X-Pack
    // security; a ReadonlyREST stack has no `_security` API and answers 401 to the built-in `reader`.
    let security = common::has_xpack_security(port).await;
    let (client, auth) = admin(port);
    let (limited_user, limited_pass) = if security {
        client
            .send_write(
                &auth,
                WriteMethod::Put,
                &format!("/_security/role/{role}"),
                Some(
                    serde_json::to_vec(&json!({"cluster": ["monitor"]}))
                        .unwrap()
                        .into(),
                ),
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        client
            .send_write(
                &auth,
                WriteMethod::Put,
                &format!("/_security/user/{user}"),
                Some(
                    serde_json::to_vec(
                        &json!({"password": "console-ro-pw-12345", "roles": [role]}),
                    )
                    .unwrap()
                    .into(),
                ),
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        (user, "console-ro-pw-12345")
    } else {
        eprintln!(
            "NOTE: no X-Pack security: the refusal is checked with the ReadonlyREST account reader"
        );
        ("reader", "secret")
    };
    let mut limited = harness(port);
    limited.login(limited_user, limited_pass).await;
    let (v, body) = answer(&send(&limited, "GET", "/_cluster/health", None, false).await);
    assert_eq!(v["status"], 200, "{v}");
    assert!(body["status"].is_string());
    let (v, body) = answer(&send(&limited, "PUT", &format!("/{INDEX}-2"), Some("{}"), false).await);
    if security {
        assert_eq!(v["status"], 403, "{v}");
        assert_eq!(body["error"]["type"], "security_exception");
    } else {
        assert!(v["status"] == 401 || v["status"] == 403, "{v}");
    }
    let (v, _) = answer(&send(&limited, "DELETE", &format!("/{INDEX}"), None, true).await);
    assert!(
        v["status"] == 403 || (!security && v["status"] == 401),
        "{v}"
    );

    // Delete the index (confirmed) and see it gone.
    let r = send(&h, "DELETE", &format!("/{INDEX}"), None, false).await;
    assert_eq!(r.error_kind(), "confirmation_required");
    let (v, body) = answer(&send(&h, "DELETE", &format!("/{INDEX}"), None, true).await);
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(body["acknowledged"], true);
    let (v, _) = answer(&send(&h, "HEAD", &format!("/{INDEX}"), None, false).await);
    assert_eq!(v["status"], 404);

    // The limits hold against a real cluster too: a path that leaves the cluster is refused.
    let r = send(&h, "GET", "/_cat/../_cluster/health", None, false).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn es8_console() {
    run(9201).await;
}

#[tokio::test]
async fn es9_console() {
    run(9202).await;
}
