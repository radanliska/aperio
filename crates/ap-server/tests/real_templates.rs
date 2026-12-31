//! The Templates endpoints against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there.
//! Creates the component template `ap-tpl-test-comp` and the composable template `ap-tpl-test`
//! (pattern `ap-tpl-test-*`) and removes them again, also after a failed assertion.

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

const COMP: &str = "ap-tpl-test-comp";
const TPL: &str = "ap-tpl-test";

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

fn ok(r: &Resp) {
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
}

fn url(kind: &str, name: &str) -> String {
    format!("/api/c/es/templates/{kind}/{name}")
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
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            // In the right order: the composable template first, it uses the component one.
            for path in [
                format!("/_index_template/{TPL}"),
                format!("/_component_template/{COMP}"),
            ] {
                let _ = client
                    .send_write(
                        &auth,
                        WriteMethod::Delete,
                        &path,
                        None,
                        Duration::from_secs(60),
                    )
                    .await;
            }
        }
    };
    cleanup().await;
    let result = tokio::spawn(async move { scenario(port).await }).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn client_version(port: u16) -> String {
    let (client, auth) = admin(port);
    client.info(&auth).await.unwrap().version.number
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // A component template, with the create option.
    let component = json!({"template": {
            "settings": {"index": {"number_of_shards": 2}},
            "mappings": {"properties": {"host": {"type": "keyword"}}}},
        "version": 1, "_meta": {"note": "ap test"}});
    let path = format!("{}?create=true", url("component", COMP));
    ok(&h.put(&path, &component).await);
    let r = h.put(&path, &component).await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "create must not overwrite"
    );
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("already exists"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );

    // A composable template that uses it.
    let composable = json!({"index_patterns": ["ap-tpl-test-*"], "priority": 4242,
        "composed_of": [COMP],
        "template": {"settings": {"index": {"refresh_interval": "7s"}},
                      "aliases": {"ap-tpl-test-all": {}}},
        "_meta": {"owner": "ap"}});
    ok(&h
        .put(
            &format!("{}?create=true", url("composable", TPL)),
            &composable,
        )
        .await);

    // Lists (the write made the cached list stale at once).
    let w = h
        .get("/api/c/es/templates/composable?q=ap-tpl-test")
        .await
        .value();
    let row = w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == TPL)
        .unwrap_or_else(|| panic!("{w}"))
        .clone();
    assert_eq!(row["priority"], 4242);
    assert_eq!(row["composed_of"], json!([COMP]));
    assert_eq!(row["has_meta"], true);
    assert_eq!(row["index_patterns"], json!(["ap-tpl-test-*"]));
    let w = h
        .get(&format!("/api/c/es/templates/component?q={COMP}"))
        .await
        .value();
    let row = &w["rows"][0];
    assert_eq!(row["name"], COMP, "{w}");
    assert_eq!(row["used_by"], json!([TPL]));
    assert_eq!(row["version"], 1);
    assert_eq!(row["has_meta"], true);

    // Details.
    let d = h.get(&url("composable", TPL)).await.value();
    assert_eq!(d["body"]["priority"], 4242, "{d}");
    let d = h.get(&url("component", COMP)).await.value();
    assert_eq!(d["used_by"], json!([TPL]), "{d}");
    assert_eq!(
        d["body"]["template"]["mappings"]["properties"]["host"]["type"],
        "keyword"
    );

    // Legacy templates are readable (the list may be empty).
    let r = h.get("/api/c/es/templates/legacy").await;
    ok(&r);

    // Simulation of the body being edited and of the stored template.
    // Simulated on its own, the body clashes with the stored template (same patterns and
    // priority): Elasticsearch says so. Naming the stored template makes the body replace it.
    let r = h.post("/api/c/es/template-simulate", &composable).await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let r = h
        .post(
            &format!("/api/c/es/template-simulate?name={TPL}"),
            &composable,
        )
        .await;
    ok(&r);
    let v: Value = r.value();
    assert_eq!(v["settings"]["index.number_of_shards"], "2", "{v}");
    assert_eq!(v["settings"]["index.refresh_interval"], "7s", "{v}");
    assert_eq!(v["mappings"]["properties"]["host"]["type"], "keyword");
    // Observed: Elasticsearch 8.15.1 and 9.4.8 leave the aliases of a template body out of
    // `_index_template/_simulate` (they are there in `_simulate_index` of the stored template); the
    // versions of the native dev stack return them. The application passes the answer through.
    if v["aliases"]["ap-tpl-test-all"].is_object() {
        eprintln!("the simulation returns the alias");
    } else {
        let version = client_version(port).await;
        assert!(
            common::real_stack().starts_with("ror")
                || ["8.15.", "9.4."].iter().any(|v| version.starts_with(v)),
            "no alias in the simulation on ES {version}: {v}"
        );
        eprintln!("NOTE: ES {version} leaves the aliases out of the simulation");
    }
    let r = h
        .post(&format!("{}/simulate", url("composable", TPL)), &json!({}))
        .await;
    ok(&r);
    assert_eq!(r.value()["settings"]["index.refresh_interval"], "7s");

    // The generic preview of the Create index screen finds it.
    let r = h
        .get("/api/c/es/index-template-preview?name=ap-tpl-test-1")
        .await;
    ok(&r);
    assert_eq!(r.value()["template"]["name"], TPL, "{}", r.value());

    // A component template in use cannot be deleted: Elasticsearch's reason, verbatim.
    let r = h.delete(&url("component", COMP)).await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let reason = r.value()["error"]["es"]["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reason.contains(TPL) && reason.contains(COMP), "{reason}");

    // An invalid template is Elasticsearch's own refusal.
    let r = h
        .put(
            &url("composable", "ap-tpl-test-bad"),
            &json!({"index_patterns": ["ap-tpl-bad-*"], "composed_of": ["ap-tpl-test-nothing"]}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&r.body)
    );

    // Delete in the right order.
    ok(&h.delete(&url("composable", TPL)).await);
    ok(&h.delete(&url("component", COMP)).await);
    let w = h
        .get("/api/c/es/templates/composable?q=ap-tpl-test")
        .await
        .value();
    assert!(
        w["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["name"] != TPL),
        "{w}"
    );
    let r = h.get(&url("component", COMP)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn templates_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn templates_on_elasticsearch_8() {
    run(9201).await;
}
