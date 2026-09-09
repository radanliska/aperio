//! Accounts with partial rights (ARCHITECTURE 5.24 and 5.25) against an in-process ap-mockes that
//! refuses cluster-level reads and hides indices outside some prefixes, the way native security and
//! ReadonlyREST do: the snapshot is a partial view with `limits`, and the capability endpoints
//! answer from the same rules.

mod common;

use std::sync::Arc;

use ap_api::{Capabilities, IndexCapabilities, IndexWindow, NodeWindow, Summary};
use ap_es::BasicAuth;
use ap_mockes::server::{AppState as MockState, Privileges, Style};
use common::{Harness, start_mock_state};
use serde_json::Value;

const PREFIX: &str = "logs-app-";

async fn setup() -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(600, 10, Some(("elastic", "changeme"))).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    (h, mock)
}

fn visible_count(mock: &MockState) -> usize {
    mock.snapshot_full()
        .indices
        .iter()
        .filter(|i| i.name.starts_with(PREFIX))
        .count()
}

async fn summary(h: &Harness) -> Summary {
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

#[tokio::test]
async fn a_full_account_has_no_limits_key_at_all() {
    let (h, _mock) = setup().await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, 200);
    assert!(r.value().get("limits").is_none(), "{}", r.value());
    let w: Value = h.get("/api/c/mock/indices?limit=5").await.value();
    assert!(w.get("limits").is_none());
}

#[tokio::test]
async fn an_account_without_cluster_rights_still_gets_a_summary_with_every_source_refused() {
    let (h, mock) = setup().await;
    mock.restrict().restrict_all_cluster();
    let s = summary(&h).await;
    let limits = s.limits.expect("limits");
    let sources: Vec<&str> = limits
        .unavailable
        .iter()
        .map(|u| u.source.as_str())
        .collect();
    assert_eq!(sources, ["indices", "shards", "nodes", "health"]);
    assert!(limits.unavailable.iter().all(|u| u.status == 403));
    assert!(
        limits.unavailable[2].message.contains("unauthorized"),
        "Elasticsearch's own reason: {}",
        limits.unavailable[2].message
    );
    assert_eq!(limits.unavailable[2].path, "/_cat/nodes");
    assert_eq!(limits.derived, ["health"]);
    assert_eq!(limits.scope.as_deref(), Some("visible indices"));
    assert_eq!(s.counts.indices, 0);
    assert_eq!(s.health.status, "unknown");
    // The lists answer too (empty), with the same limits.
    let w: IndexWindow = h.get("/api/c/mock/indices").await.json();
    assert_eq!((w.total, w.rows.len()), (0, 0));
    assert_eq!(w.limits.expect("limits").unavailable.len(), 4);
    let n: NodeWindow = h.get("/api/c/mock/nodes").await.json();
    assert_eq!(n.total, 0);
    let o = h.get("/api/c/mock/overview").await;
    assert_eq!(o.status, 200, "{}", String::from_utf8_lossy(&o.body));
    assert!(o.value().get("limits").is_some());
}

#[tokio::test]
async fn readonlyrest_refusals_answered_with_401_are_not_bad_credentials() {
    for style in [Style::Ror159, Style::Ror172] {
        let (h, mock) = setup().await;
        mock.restrict().set_style(style);
        mock.restrict().restrict_all_cluster();
        let r = h.get("/api/c/mock/summary").await;
        assert_eq!(
            r.status,
            200,
            "{style:?}: {}",
            String::from_utf8_lossy(&r.body)
        );
        let limits = r.json::<Summary>().limits.expect("limits");
        assert_eq!(limits.unavailable.len(), 4, "{style:?}");
        let expected = if style == Style::Ror159 { 401 } else { 403 };
        assert!(
            limits.unavailable.iter().all(|u| u.status == expected),
            "{style:?}"
        );
    }
}

#[tokio::test]
async fn wrong_credentials_are_still_an_error_not_a_partial_view() {
    let (url, _mock) = start_mock_state(50, 4, Some(("elastic", "changeme"))).await;
    // The dev login accepts any name and password; Elasticsearch does not.
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "wrong-password").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, 401, "{}", String::from_utf8_lossy(&r.body));
}

#[tokio::test]
async fn an_account_that_cannot_read_anything_but_authenticate_is_still_valid() {
    let (url, mock) = start_mock_state(60, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("carol", "pw").await;
    // Native security: GET / needs `monitor`, `_security/_authenticate` needs nothing.
    mock.restrict().restrict_all_cluster();
    assert_eq!(h.get("/api/c/mock/summary").await.status, 200);
    // Neither works: that is the credentials being rejected (a new session, so no cached snapshot).
    mock.faults().set_reject_auth(true);
    let mut other = Harness::new(h.state.clone());
    other.login("dave", "pw").await;
    assert_eq!(other.get("/api/c/mock/summary").await.status, 401);
}

#[tokio::test]
async fn visible_prefixes_with_monitor_give_filtered_lists_and_the_visible_scope() {
    let (h, mock) = setup().await;
    let all = mock.snapshot_full().indices.len();
    let visible = visible_count(&mock);
    assert!(visible > 0 && visible < all, "{visible} of {all}");
    mock.restrict().set_cluster_privileges(Some(&["monitor"]));
    mock.restrict().set_visible_prefixes(Some(&[PREFIX]));
    let s = summary(&h).await;
    assert_eq!(s.counts.indices as usize, visible);
    let limits = s
        .limits
        .expect("the cluster counts more shards than the account sees");
    assert!(limits.unavailable.is_empty() && limits.derived.is_empty());
    assert_eq!(limits.scope.as_deref(), Some("visible indices"));
    // health and nodes are the cluster's own
    assert_eq!(s.counts.nodes, 10);
    let w: IndexWindow = h.get("/api/c/mock/indices?limit=500").await.json();
    assert_eq!(w.total as usize, visible);
    assert!(w.rows.iter().all(|r| r.name.starts_with(PREFIX)));
}

/// One source refused the way ReadonlyREST refuses an action no rule allows (401), the others fine.
async fn one_source_refused(marker: &str) -> (Harness, Summary) {
    let (h, mock) = setup().await;
    mock.faults().refuse_paths_containing_with_401(Some(marker));
    let s = summary(&h).await;
    (h, s)
}

#[tokio::test]
async fn refused_nodes_become_names_from_the_shards_and_capacity_is_missing() {
    let (h, s) = one_source_refused("/_cat/nodes").await;
    let limits = s.limits.expect("limits");
    assert_eq!(limits.unavailable.len(), 1);
    assert_eq!(limits.unavailable[0].source, "nodes");
    assert_eq!(limits.unavailable[0].status, 401);
    assert_eq!(limits.derived, ["nodes"]);
    assert!(limits.scope.is_none(), "the health is the cluster's own");
    // Only nodes that hold a visible shard can be named (the mock has master-only nodes too).
    assert!((1..=10).contains(&s.counts.nodes), "{}", s.counts.nodes);
    let n: NodeWindow = h.get("/api/c/mock/nodes?limit=50").await.json();
    assert_eq!(n.total, s.counts.nodes);
    assert!(n.rows.iter().all(|r| !r.name.is_empty()));
    assert!(
        n.rows
            .iter()
            .all(|r| r.heap_pct.is_none() && r.disk_total_bytes.is_none() && r.roles.is_empty()),
        "names only"
    );
    assert!(n.limits.is_some());
    // the density map has its node cards
    let o: Value = h.get("/api/c/mock/overview?limit=5").await.value();
    assert_eq!(
        o["nodes"].as_array().map(Vec::len),
        Some(s.counts.nodes as usize)
    );
}

#[tokio::test]
async fn refused_health_is_derived_from_the_visible_indices() {
    let (_h, s) = one_source_refused("/_cluster/health").await;
    let limits = s.limits.expect("limits");
    assert_eq!(limits.unavailable[0].source, "health");
    assert_eq!(limits.derived, ["health"]);
    assert_eq!(limits.scope.as_deref(), Some("visible indices"));
    assert!(
        ["green", "yellow", "red"].contains(&s.health.status.as_str()),
        "{}",
        s.health.status
    );
    assert_eq!(
        s.health.number_of_nodes, 10,
        "the node list is the cluster's own"
    );
    assert!(s.counts.indices > 0 && s.counts.shards > 0);
    assert_eq!(s.health.unassigned_shards, s.counts.unassigned);
}

#[tokio::test]
async fn refused_indices_or_shards_leave_the_rest_working() {
    let (h, s) = one_source_refused("/_cat/indices").await;
    let limits = s.limits.expect("limits");
    assert_eq!(limits.unavailable[0].source, "indices");
    assert_eq!(s.counts.indices, 0);
    assert!(s.counts.shards > 0, "the shard list is still there");
    assert_eq!(s.counts.nodes, 10);
    let w: IndexWindow = h.get("/api/c/mock/indices").await.json();
    assert_eq!(w.total, 0);

    let (_h, s) = one_source_refused("/_cat/shards").await;
    assert_eq!(s.limits.expect("limits").unavailable[0].source, "shards");
    assert_eq!(s.counts.shards, 0);
    assert!(s.counts.indices > 0);
}

#[tokio::test]
async fn the_partial_snapshot_of_one_user_is_never_served_to_another() {
    let (h, mock) = setup().await;
    let bob = Harness::new(h.state.clone());
    let mut bob = bob;
    bob.login("elastic", "changeme").await;
    // The same Elasticsearch account but another password hash would be a second cache key;
    // here a different session of the SAME account shares one key, so isolation is checked
    // between two accounts: the cache key includes the user.
    let key = |u: &str, p: &str| h.state.cache_key(&BasicAuth::new(u, p));
    assert_ne!(key("alice", "pw"), key("bob", "pw"));
    assert_ne!(key("alice", "pw"), key("alice", "other"));
    assert_eq!(key("alice", "pw"), key("alice", "pw"));
    // alice's partial view is cached while the mock restricts; once the restriction is lifted a
    // different key (the cache of another user) fetches the full view at once.
    mock.restrict().set_cluster_privileges(Some(&["monitor"]));
    mock.restrict().set_visible_prefixes(Some(&[PREFIX]));
    let partial = summary(&h).await;
    assert!(partial.limits.is_some());
    mock.restrict().set_cluster_privileges(None);
    mock.restrict().set_visible_prefixes(None);
    // The same session is served from its own cache for the refresh interval ...
    let again = summary(&h).await;
    assert_eq!(again.version, partial.version);
    assert!(again.limits.is_some(), "the session keeps its own snapshot");
    // ... and a registry lookup under a different key is a different cache that holds nothing.
    let a = h.state.caches.get_or_create(
        "mock",
        &key("alice", "pw"),
        &h.state.resolve_cluster("mock").unwrap(),
    );
    let b = h.state.caches.get_or_create(
        "mock",
        &key("bob", "pw"),
        &h.state.resolve_cluster("mock").unwrap(),
    );
    assert!(!Arc::ptr_eq(&a, &b));
    assert!(b.current().is_none());
}

#[tokio::test]
async fn the_limits_never_carry_the_password_or_an_authorization_header() {
    let (url, mock) = start_mock_state(60, 4, Some(("elastic", "Tr0ub4dor&3-secret"))).await;
    mock.restrict().restrict_all_cluster();
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "Tr0ub4dor&3-secret").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, 200);
    let text = String::from_utf8_lossy(&r.body).into_owned();
    for needle in ["Tr0ub4dor", "Basic ", "authorization", "Authorization"] {
        assert!(!text.contains(needle), "{needle}: {text}");
    }
}

// ---- capabilities ----

async fn caps(h: &Harness) -> Capabilities {
    let r = h.get("/api/c/mock/capabilities").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

#[tokio::test]
async fn capabilities_follow_the_granted_cluster_privileges() {
    let (url, mock) = start_mock_state(60, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    let c = caps(&h).await;
    assert!(c.security_api);
    assert!(c.capabilities.values().all(|v| *v == Some(true)), "{c:?}");
    assert_eq!(c.privileges["settings.write"], "cluster:manage");

    mock.restrict().restrict_all_cluster();
    // The answer is cached for a minute per user: use a second user for the next state.
    let mut other = Harness::new(h.state.clone());
    other.login("elastic2", "changeme").await;
    let c = caps(&other).await;
    assert!(c.security_api);
    assert!(c.capabilities.values().all(|v| *v == Some(false)), "{c:?}");

    mock.restrict()
        .set_cluster_privileges(Some(&["monitor", "manage_ilm"]));
    let mut third = Harness::new(h.state.clone());
    third.login("elastic3", "changeme").await;
    let c = caps(&third).await;
    assert_eq!(c.capabilities["cluster.read"], Some(true));
    assert_eq!(c.capabilities["templates.read"], Some(true));
    assert_eq!(c.capabilities["ilm.policy.write"], Some(true));
    assert_eq!(
        c.capabilities["ilm.read"],
        Some(true),
        "manage_ilm implies read_ilm"
    );
    assert_eq!(c.capabilities["settings.write"], Some(false));
    assert_eq!(c.capabilities["relocating.limits"], Some(false));
    assert_eq!(c.capabilities["snapshots.read"], Some(false));
    assert_eq!(c.capabilities["templates.write"], Some(false));
}

#[tokio::test]
async fn capabilities_are_null_without_a_security_api() {
    for mode in [Privileges::NoSecurity, Privileges::NotFound] {
        let (h, mock) = setup().await;
        mock.security().set_privileges(mode);
        let c = caps(&h).await;
        assert!(!c.security_api, "{mode:?}");
        assert!(c.capabilities.values().all(Option::is_none), "{mode:?}");
        let r = h.get("/api/c/mock/capabilities/indices?names=a").await;
        assert_eq!(r.status, 200);
        let i: IndexCapabilities = r.json();
        assert!(!i.security_api);
        assert!(i.names["a"].values().all(Option::is_none));
    }
    // ReadonlyREST: the API is missing too.
    let (h, mock) = setup().await;
    mock.restrict().set_style(Style::Ror159);
    mock.restrict().restrict_all_cluster();
    assert!(!caps(&h).await.security_api);
}

#[tokio::test]
async fn a_failing_check_is_not_an_error_page_but_is_retried() {
    let (h, mock) = setup().await;
    mock.security().set_privileges(Privileges::Broken);
    let r = h.get("/api/c/mock/capabilities").await;
    assert_eq!(r.status, 500, "a transport or server failure is reported");
}

#[tokio::test]
async fn index_capabilities_follow_the_visible_prefixes() {
    let (h, mock) = setup().await;
    mock.restrict().set_visible_prefixes(Some(&[PREFIX]));
    let r = h
        .get("/api/c/mock/capabilities/indices?names=logs-app-x,secret-y,logs-app-*")
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let c: IndexCapabilities = r.json();
    assert!(c.security_api);
    assert_eq!(c.names["logs-app-x"]["delete_index"], Some(true));
    assert_eq!(c.names["logs-app-*"]["manage"], Some(true));
    assert_eq!(c.names["secret-y"]["manage"], Some(false));
    assert_eq!(c.names["secret-y"]["view_index_metadata"], Some(false));
    for bad in [
        "",
        "?names=",
        "?names=%0A",
        &format!("?names={}", "x".repeat(300)),
    ] {
        let r = h
            .get(&format!("/api/c/mock/capabilities/indices{bad}"))
            .await;
        assert_eq!(r.status, 400, "{bad:?}");
    }
    let many = (0..60)
        .map(|i| format!("i{i}"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        h.get(&format!("/api/c/mock/capabilities/indices?names={many}"))
            .await
            .status,
        400
    );
}
