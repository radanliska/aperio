//! Accounts with partial rights against a REAL cluster (ARCHITECTURE 5.24 and 5.25): the native dev
//! stack (X-Pack security; ES 8 on 9201, ES 9 on 9202) and the ReadonlyREST stacks
//! (`scripts/stack.sh ror8` and `ror9`). Each test decides by capability and prints `SKIPPED` when
//! the cluster is not there or is the other kind of stack.
//!
//! Native: this test creates the roles `apda_a` (no cluster privilege) and `apda_b` (cluster
//! `monitor`), both with `read`, `view_index_metadata`, `monitor`, `manage`, `create_index`,
//! `delete_index` and `write` on `apda-a-*` and `apda-b-*`, the users of the same names, and the
//! indices `apda-a-rt`, `apda-b-rt` and `apda-secret-rt`; everything is removed again at the end
//! (also when an assertion fails). ReadonlyREST: the account `dataadmin` / `secret` of
//! `docker/ror/readonlyrest.yml`; the indices are created through `elastic` and removed again.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_api::{Capabilities, IndexCapabilities, IndexWindow, Summary};
use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::body::Bytes;
use common::{Harness, has_xpack_security, real_stack, state_with};
use serde_json::{Value, json};

const INDICES: [&str; 3] = ["apda-a-rt", "apda-b-rt", "apda-secret-rt"];
const PASSWORD: &str = "apda-test-pw-1";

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

struct Admin {
    client: EsClient,
    auth: BasicAuth,
}

impl Admin {
    fn new(port: u16) -> Self {
        Self {
            client: EsClient::new(
                &EsTarget {
                    base_url: format!("https://localhost:{port}"),
                    insecure: true,
                    ca_pem: None,
                    client_identity: None,
                },
                ClientOptions::default(),
            )
            .unwrap(),
            auth: BasicAuth::new("elastic", "changeme"),
        }
    }

    /// Sends a write; failures are returned, not raised (a clean-up must not stop at the first).
    async fn send(&self, method: WriteMethod, path: &str, body: Option<Value>) -> bool {
        self.client
            .send_write(
                &self.auth,
                method,
                path,
                body.map(|b| Bytes::from(serde_json::to_vec(&b).unwrap())),
                Duration::from_secs(60),
            )
            .await
            .is_ok()
    }

    async fn create_indices(&self) {
        for name in INDICES {
            self.send(
                WriteMethod::Put,
                &format!("/{name}"),
                Some(json!({"settings": {"number_of_shards": 1, "number_of_replicas": 0}})),
            )
            .await;
            self.send(
                WriteMethod::Post,
                &format!("/{name}/_doc?refresh=true"),
                Some(json!({"x": 1})),
            )
            .await;
        }
    }

    async fn cleanup(&self, native: bool) {
        for name in INDICES {
            self.send(WriteMethod::Delete, &format!("/{name}"), None)
                .await;
        }
        if native {
            for n in ["apda_a", "apda_b"] {
                self.send(WriteMethod::Delete, &format!("/_security/user/{n}"), None)
                    .await;
                self.send(WriteMethod::Delete, &format!("/_security/role/{n}"), None)
                    .await;
            }
        }
    }

    async fn native_setup(&self) {
        let privileges = json!([
            "read",
            "view_index_metadata",
            "monitor",
            "manage",
            "create_index",
            "delete_index",
            "write"
        ]);
        for (name, cluster) in [("apda_a", json!([])), ("apda_b", json!(["monitor"]))] {
            self.send(
                WriteMethod::Put,
                &format!("/_security/role/{name}"),
                Some(json!({
                    "cluster": cluster,
                    "indices": [{"names": ["apda-a-*", "apda-b-*"], "privileges": privileges}],
                })),
            )
            .await;
            self.send(
                WriteMethod::Put,
                &format!("/_security/user/{name}"),
                Some(json!({"password": PASSWORD, "roles": [name]})),
            )
            .await;
        }
        self.create_indices().await;
    }
}

async fn login(port: u16, user: &str, pass: &str) -> Option<Harness> {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    let mut h = Harness::new(state_with(config, Arc::new(DevAuthProvider)));
    if h.try_login(user, pass).await.status != 200 {
        return None;
    }
    h.login(user, pass).await;
    Some(h)
}

async fn summary(h: &Harness) -> Summary {
    let r = h.get("/api/c/es/summary").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

async fn caps(h: &Harness) -> Capabilities {
    let r = h.get("/api/c/es/capabilities").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

async fn index_caps(h: &Harness, names: &str) -> IndexCapabilities {
    let r = h
        .get(&format!("/api/c/es/capabilities/indices?names={names}"))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

/// A refusal or a missing index is a 4xx answer, never a 5xx and never a crash.
fn assert_not_a_server_error(status: u16, what: &str) {
    assert!((200..500).contains(&status), "{what}: {status}");
}

async fn native(port: u16) {
    if !reachable(port).await {
        eprintln!("SKIPPED: nothing listens on localhost:{port}");
        return;
    }
    if common::skip_without_xpack_security(port, "the data admin roles").await {
        return;
    }
    let admin = Admin::new(port);
    admin.cleanup(true).await;
    admin.native_setup().await;
    // A spawned task, so the clean-up below runs when an assertion fails.
    let outcome = tokio::spawn(async move { native_checks(port).await }).await;
    admin.cleanup(true).await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn native_checks(port: u16) {
    // Variant A: no cluster privilege at all.
    let Some(h) = login(port, "apda_a", PASSWORD).await else {
        panic!("the user apda_a was not created on localhost:{port}");
    };
    let s = summary(&h).await;
    let limits = s.limits.expect("every source is refused");
    let sources: Vec<&str> = limits
        .unavailable
        .iter()
        .map(|u| u.source.as_str())
        .collect();
    assert_eq!(sources, ["indices", "shards", "nodes", "health"]);
    assert!(
        limits.unavailable.iter().all(|u| u.status == 403),
        "{limits:?}"
    );
    assert!(
        limits.unavailable[0].message.contains("unauthorized"),
        "Elasticsearch's reason is kept: {}",
        limits.unavailable[0].message
    );
    assert_eq!(limits.derived, ["health"]);
    let c = caps(&h).await;
    assert!(c.security_api);
    assert_eq!(c.capabilities["cluster.read"], Some(false));
    assert_eq!(c.capabilities["settings.write"], Some(false));
    assert_eq!(c.capabilities["ilm.policy.write"], Some(false));
    let i = index_caps(&h, "apda-a-rt,apda-secret-rt,apda-b-*").await;
    assert_eq!(i.names["apda-a-rt"]["manage"], Some(true));
    assert_eq!(i.names["apda-a-rt"]["delete_index"], Some(true));
    assert_eq!(i.names["apda-b-*"]["create_index"], Some(true));
    assert_eq!(i.names["apda-secret-rt"]["manage"], Some(false));
    // Per-index reads work; an invisible index is refused or unknown, never a 5xx.
    let r = h.get("/api/c/es/indices/apda-a-rt").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = h.get("/api/c/es/indices/apda-secret-rt").await;
    assert!(matches!(r.status.as_u16(), 403 | 404), "{}", r.status);
    let r = h.get("/api/c/es/relocations/settings").await;
    assert_not_a_server_error(
        r.status.as_u16(),
        "relocation settings of an account without cluster rights",
    );
    let w: IndexWindow = h.get("/api/c/es/indices").await.json();
    assert_eq!(w.total, 0, "the list needs cluster:monitor/state");

    // Variant B: cluster monitor.
    let Some(h) = login(port, "apda_b", PASSWORD).await else {
        panic!("the user apda_b was not created on localhost:{port}");
    };
    let s = summary(&h).await;
    let limits = s.limits.expect("the account sees only part of the cluster");
    assert!(
        limits.unavailable.is_empty() && limits.derived.is_empty(),
        "{limits:?}"
    );
    assert_eq!(limits.scope.as_deref(), Some("visible indices"));
    let w: IndexWindow = h.get("/api/c/es/indices?limit=500").await.json();
    let names: Vec<&str> = w.rows.iter().map(|r| r.name.as_str()).collect();
    assert!(
        names.contains(&"apda-a-rt") && names.contains(&"apda-b-rt"),
        "{names:?}"
    );
    assert!(!names.contains(&"apda-secret-rt"), "{names:?}");
    assert!(
        names
            .iter()
            .all(|n| n.starts_with("apda-a-") || n.starts_with("apda-b-")),
        "{names:?}"
    );
    let c = caps(&h).await;
    assert_eq!(c.capabilities["cluster.read"], Some(true));
    assert_eq!(c.capabilities["templates.read"], Some(true));
    assert_eq!(c.capabilities["settings.write"], Some(false));
    assert_eq!(c.capabilities["relocating.limits"], Some(false));
    assert_eq!(c.capabilities["ilm.policy.write"], Some(false));
    let r: ap_api::RelocationSettings = h.get("/api/c/es/relocations/settings").await.json();
    assert_eq!(r.can_edit, Some(false), "the contract of can_edit is kept");
    // The refusals of the cluster reads are 403 with Elasticsearch's own words.
    let r = h.get("/api/c/es/ilm/policies").await;
    assert_eq!(r.status, 403, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.error_kind(), "forbidden");
}

async fn readonlyrest(port: u16) {
    if !reachable(port).await {
        eprintln!("SKIPPED: nothing listens on localhost:{port}");
        return;
    }
    if has_xpack_security(port).await {
        eprintln!(
            "SKIPPED: localhost:{port} (stack {}) is not a ReadonlyREST stack",
            real_stack()
        );
        return;
    }
    let Some(h) = login(port, "dataadmin", "secret").await else {
        eprintln!("SKIPPED: no account dataadmin on localhost:{port}");
        return;
    };
    let admin = Admin::new(port);
    admin.cleanup(false).await;
    admin.create_indices().await;
    let outcome = tokio::spawn(async move {
        // ReadonlyREST lets `_cat/indices` through for an account with index actions (it filters the
        // list itself); the shard list, the node list and the health are cluster actions.
        let s = summary(&h).await;
        let limits = s.limits.expect("the cluster reads are refused");
        let sources: Vec<&str> = limits
            .unavailable
            .iter()
            .map(|u| u.source.as_str())
            .collect();
        assert_eq!(sources, ["shards", "nodes", "health"], "{limits:?}");
        // ReadonlyREST 1.59 refuses an action with 401, 1.72 with 403.
        assert!(
            limits
                .unavailable
                .iter()
                .all(|u| matches!(u.status, 401 | 403)),
            "{limits:?}"
        );
        assert_eq!(limits.derived, ["health"]);
        assert_eq!(limits.scope.as_deref(), Some("visible indices"));
        let w: IndexWindow = h.get("/api/c/es/indices?limit=500").await.json();
        let names: Vec<&str> = w.rows.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"apda-a-rt") && names.contains(&"apda-b-rt"),
            "{names:?}"
        );
        assert!(!names.contains(&"apda-secret-rt"), "{names:?}");
        assert!(
            names
                .iter()
                .all(|n| n.starts_with("apda-a-") || n.starts_with("apda-b-")),
            "{names:?}"
        );
        let c = caps(&h).await;
        assert!(!c.security_api, "ReadonlyREST has no _security API");
        assert!(c.capabilities.values().all(Option::is_none));
        // Index reads on the allowed prefixes work; the others are refused or unknown.
        let r = h.get("/api/c/es/indices/apda-a-rt").await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let r = h.get("/api/c/es/indices/apda-secret-rt").await;
        assert!(matches!(r.status.as_u16(), 401 | 403 | 404), "{}", r.status);
        let r = h.get("/api/c/es/ilm/policies").await;
        assert!(matches!(r.status.as_u16(), 401 | 403), "{}", r.status);
    })
    .await;
    admin.cleanup(false).await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

#[tokio::test]
async fn real_es8_native_data_admins() {
    native(9201).await;
}

#[tokio::test]
async fn real_es9_native_data_admins() {
    native(9202).await;
}

#[tokio::test]
async fn real_es8_readonlyrest_data_admin() {
    readonlyrest(9201).await;
}

#[tokio::test]
async fn real_es9_readonlyrest_data_admin() {
    readonlyrest(9202).await;
}

/// The account with every right sees no limits at all (no false label from the scope check).
async fn full_access(port: u16) {
    if !reachable(port).await {
        eprintln!("SKIPPED: nothing listens on localhost:{port}");
        return;
    }
    let Some(h) = login(port, "elastic", "changeme").await else {
        return;
    };
    for _ in 0..3 {
        let r = h.get("/api/c/es/summary").await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(r.value().get("limits").is_none(), "{}", r.value());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let c = caps(&h).await;
    if has_xpack_security(port).await {
        assert!(c.security_api);
        assert!(c.capabilities.values().all(|v| *v == Some(true)), "{c:?}");
    } else {
        assert!(!c.security_api);
    }
}

#[tokio::test]
async fn real_es8_full_access_has_no_limits() {
    full_access(9201).await;
}

#[tokio::test]
async fn real_es9_full_access_has_no_limits() {
    full_access(9202).await;
}
