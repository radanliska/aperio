//! The Snapshots endpoints against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there and
//! when no `fs` repository can be registered: the dev stack needs `path.repo` and a backup volume
//! (`docker/compose.yaml`, docs/DEPLOYMENT.md "Snapshot repositories in the dev stack"); until the
//! containers were recreated with it, Elasticsearch answers that `path.repo` is not set and this
//! test prints SKIPPED.
//!
//! Registers the repository `ap-repo-test`, snapshots the throwaway index `ap-snap-test-src`,
//! lists, restores with a rename into `restored-ap-snap-test-src`, deletes the snapshot and the
//! repository, and removes both indices again, also after a failed assertion.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use common::{Harness, state_with};
use serde_json::{Value, json};

const REPO: &str = "ap-repo-test";
const SRC: &str = "ap-snap-test-src";
const RESTORED: &str = "restored-ap-snap-test-src";
const SNAP: &str = "ap-snap-1";
const LOCATION: &str = "/usr/share/elasticsearch/backups/ap-repo-test";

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

fn text(r: &common::Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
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
    let mut h = harness(port);
    h.login("elastic", "changeme").await;
    let cleanup = || {
        let (client, auth, h) = (client.clone(), auth.clone(), &h);
        async move {
            let _ = h
                .post(
                    &format!("/api/c/es/repositories/{REPO}/snapshots/_delete"),
                    &json!({"names": [SNAP]}),
                )
                .await;
            let _ = h.delete(&format!("/api/c/es/repositories/{REPO}")).await;
            for index in [SRC, RESTORED] {
                let _ = client
                    .send_write(
                        &auth,
                        WriteMethod::Delete,
                        &format!("/{index}"),
                        None,
                        Duration::from_secs(60),
                    )
                    .await;
            }
        }
    };
    cleanup().await;
    // An fs repository needs path.repo on every node.
    let r = h
        .put(
            &format!("/api/c/es/repositories/{REPO}"),
            &json!({"type": "fs", "settings": {"location": LOCATION}}),
        )
        .await;
    if r.status != StatusCode::OK {
        let body = text(&r);
        if body.contains("path.repo")
            || (body.contains("repository_exception") && body.contains("location"))
        {
            eprintln!(
                "SKIPPED: localhost:{port} has no path.repo (apply docker/compose.yaml, see docs/DEPLOYMENT.md)"
            );
            return;
        }
        panic!("registering the repository failed: {} {body}", r.status);
    }
    let body = br#"{"settings":{"number_of_shards":1,"number_of_replicas":0}}"#;
    client
        .put_json(&auth, &format!("/{SRC}"), bytes::Bytes::from_static(body))
        .await
        .expect("create the source index");
    client
        .put_json(
            &auth,
            &format!("/{SRC}/_doc/1?refresh=true"),
            bytes::Bytes::from_static(br#"{"message":"hello"}"#),
        )
        .await
        .expect("index a document");

    let result = tokio::spawn(async move { scenario(port).await }).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn wait_for<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..60 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;
    let repo = format!("/api/c/es/repositories/{REPO}");
    // The repository is listed, with its location and without secrets.
    let r = h.get("/api/c/es/repositories").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    let row = v["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == REPO)
        .expect("listed");
    assert_eq!(row["type"], "fs");
    assert_eq!(row["summary"], LOCATION);
    // Verify names the nodes (one on ES 8, eight on the ES 9 stack).
    let r = h.post(&format!("{repo}/verify"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert!(!r.value()["nodes"].as_array().unwrap().is_empty());
    // An error of Elasticsearch comes back verbatim.
    let r = h
        .put(
            "/api/c/es/repositories/ap-repo-bad",
            &json!({"type": "fs", "settings": {"location": "/nowhere/at/all"}}),
        )
        .await;
    assert!(r.status.is_client_error() || r.status.is_server_error());
    assert!(
        r.value()["error"]["es"]["reason"].is_string(),
        "{}",
        text(&r)
    );

    // Create a snapshot of the source index; it finishes in a moment.
    let r = h
        .put(
            &format!("{repo}/snapshots/{SNAP}"),
            &json!({"indices": [SRC], "include_global_state": false, "metadata": {"by": "ap-test"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["accepted"], true);
    let detail_path = format!("{repo}/snapshots/{SNAP}");
    wait_for("the snapshot to finish", || async {
        let r = h.get(&detail_path).await;
        r.status == StatusCode::OK && r.value()["state"] == "SUCCESS"
    })
    .await;
    let d = h.get(&detail_path).await.value();
    assert_eq!(d["indices"], json!([SRC]));
    assert_eq!(d["shards"]["failed"], 0);
    assert_eq!(d["metadata"]["by"], "ap-test");
    assert_eq!(d["include_global_state"], false);

    // The list shows it (the write invalidated the cached list).
    let r = h.get(&format!("{repo}/snapshots?q={SNAP}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let w = r.value();
    assert_eq!(w["rows"][0]["name"], SNAP);
    assert_eq!(w["rows"][0]["state"], "SUCCESS");
    assert_eq!(w["rows"][0]["indices"], 1);
    let w = h
        .get(&format!("{repo}/snapshots?state=FAILED&q={SNAP}"))
        .await
        .value();
    assert_eq!(w["matched"], 0);
    let r = h.get("/api/c/es/snapshot-status").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));

    // The preview flags the open source index when restoring under the same name, and not under
    // the renamed one.
    let preview = format!("{repo}/snapshots/{SNAP}/restore-preview");
    let p = h.get(&preview).await.value();
    assert_eq!(p["matched"], 1);
    assert_eq!(p["rows"][0]["open"], true, "{p}");
    assert_eq!(p["conflicts"], 1);
    let p = h
        .get(&format!(
            "{preview}?rename_pattern=(.%2B)&rename_replacement=restored-$1"
        ))
        .await
        .value();
    assert_eq!(p["rows"][0]["target"], RESTORED);
    assert_eq!(p["conflicts"], 0);
    // Restoring over the open index is Elasticsearch's refusal, shown as it is.
    let r = h
        .post(&format!("{repo}/snapshots/{SNAP}/restore"), &json!({}))
        .await;
    assert!(r.status.is_server_error() || r.status.is_client_error());
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("already exists"),
        "{}",
        text(&r)
    );
    // Restore with a rename.
    let r = h
        .post(
            &format!("{repo}/snapshots/{SNAP}/restore"),
            &json!({
                "indices": [SRC], "rename_pattern": "(.+)", "rename_replacement": "restored-$1",
                "include_aliases": false, "include_global_state": false,
                "index_settings": {"index.number_of_replicas": 0},
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["accepted"], true);
    let (client, auth) = admin(port);
    wait_for("the restored index", || async {
        client
            .get_bytes(
                &auth,
                &format!("/_cluster/health/{RESTORED}?wait_for_status=yellow&timeout=1s"),
            )
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["timed_out"] == false)
    })
    .await;
    let r = h.get("/api/c/es/restores").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));

    // Deletion: a wildcard alone is refused, the concrete name works.
    let delete = format!("{repo}/snapshots/_delete");
    let r = h.post(&delete, &json!({"names": ["*"]})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Elasticsearch refuses a delete (503) until the restore has left the cluster state, which
    // happens a moment after the shards started.
    let mut r = h.post(&delete, &json!({"names": [SNAP]})).await;
    for _ in 0..50 {
        if r.status != StatusCode::SERVICE_UNAVAILABLE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        r = h.post(&delete, &json!({"names": [SNAP]})).await;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["deleted"], json!([SNAP]));
    let w = h.get(&format!("{repo}/snapshots?q={SNAP}")).await.value();
    assert_eq!(w["matched"], 0);
    // Deleting it again is Elasticsearch's 404.
    let r = h.post(&delete, &json!({"names": [SNAP]})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));

    // Cleanup and removing the registration (the data stays on disk).
    let r = h.post(&format!("{repo}/cleanup"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert!(r.value()["deleted_bytes"].is_u64());
    let r = h.delete(&repo).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = h.get("/api/c/es/repositories").await.value();
    assert!(
        v["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["name"] != REPO)
    );
}

#[tokio::test]
async fn snapshots_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn snapshots_on_elasticsearch_8() {
    run(9201).await;
}
