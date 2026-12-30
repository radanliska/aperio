//! Stale-while-revalidate of the list reads (ARCHITECTURE 3.7) through the HTTP API against an
//! in-process ap-mockes: a read past the refresh interval is answered from memory at once, the
//! refresh runs in the background, the state header says what the answer is, a change made
//! through Aperio is visible in the very next read, and an unreachable cluster keeps the old data
//! on screen with its age.

mod common;

use std::time::{Duration, Instant};

use ap_mockes::server::Front;
use common::{Harness, Resp, start_mock_state};
use serde_json::json;

/// Short interval, 60 s hard limit.
const CACHE: &str = "[cache]\nrefresh_interval = \"1s\"\nmax_stale_secs = 60\n";

fn state_of(r: &Resp) -> String {
    r.header("x-aperio-data-state")
        .unwrap_or("(none)")
        .to_owned()
}

fn version_of(r: &Resp) -> u64 {
    r.value()["version"].as_u64().expect("version")
}

/// Waits for the snapshot to be past its refresh interval (1 s, or twice the build time).
async fn age_past_the_interval() {
    tokio::time::sleep(Duration::from_millis(1400)).await;
}

#[tokio::test]
async fn a_read_past_the_interval_is_answered_at_once_and_the_new_data_arrives_after() {
    let (url, mock) = start_mock_state(600, 10, None).await;
    let mut h = Harness::dev(&url, CACHE);
    h.login("alice", "pw").await;

    let first = h.get("/api/c/mock/indices?limit=10").await;
    assert_eq!(first.status, 200);
    assert_eq!(state_of(&first), "fresh");
    assert_eq!(first.header("x-aperio-data-age"), Some("0"));
    let v1 = version_of(&first);

    // Every screen has been opened once (the first visit loads), then the cluster gets slow.
    for path in ["/api/c/mock/nodes?limit=10", "/api/c/mock/overview"] {
        assert_eq!(h.get(path).await.status, 200, "{path}");
    }
    // The cluster is slow now; nobody may wait for it.
    mock.faults().set_read_delay(Duration::from_millis(700));
    age_past_the_interval().await;
    for path in [
        "/api/c/mock/indices?limit=10",
        "/api/c/mock/nodes?limit=10",
        "/api/c/mock/summary",
        "/api/c/mock/overview",
    ] {
        let started = Instant::now();
        let r = h.get(path).await;
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "{path} waited {:?}",
            started.elapsed()
        );
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(state_of(&r), "refreshing", "{path}");
        assert!(
            r.header("x-aperio-data-age")
                .and_then(|a| a.parse::<u64>().ok())
                .is_some_and(|a| a >= 1),
            "{path}: the age is shown"
        );
    }
    // The old snapshot answered, so the windows still carry the old version.
    let stale = h.get("/api/c/mock/indices?limit=10").await;
    assert_eq!(version_of(&stale), v1);

    // The refresh finishes in the background; then the same read gives the new snapshot.
    mock.faults().set_read_delay(Duration::ZERO);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    let fresh = h.get("/api/c/mock/indices?limit=10").await;
    assert!(
        version_of(&fresh) > v1,
        "the new snapshot replaced the old one"
    );
}

#[tokio::test]
async fn a_change_through_aperio_is_visible_in_the_next_read() {
    let (url, _mock) = start_mock_state(300, 6, None).await;
    let mut h = Harness::dev(&url, CACHE);
    h.login("alice", "pw").await;
    let before = h.get("/api/c/mock/indices?q=swr-new&limit=10").await;
    assert_eq!(before.value()["rows"].as_array().expect("rows").len(), 0);
    age_past_the_interval().await;

    // Without the change the old snapshot would be served now. After it, it must not be.
    let r = h
        .put(
            "/api/c/mock/indices/swr-new",
            &json!({"settings": {"index.number_of_shards": "1", "index.number_of_replicas": "0"}}),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body_text());
    let after = h.get("/api/c/mock/indices?q=swr-new&limit=10").await;
    assert_eq!(after.value()["rows"].as_array().expect("rows").len(), 1);
    assert_eq!(state_of(&after), "fresh");
    // The `_cat` tables of the Cat browser follow the same rule.
    let cat = h.get("/api/c/mock/cat/indices?limit=5").await;
    assert_eq!(cat.status, 200);
    assert!(cat.header("x-aperio-data-state").is_some());
}

#[tokio::test]
async fn an_unreachable_cluster_keeps_the_old_data_with_its_age_until_the_hard_limit() {
    let (url, mock) = start_mock_state(300, 6, None).await;
    let mut h = Harness::dev(
        &url,
        "[cache]\nrefresh_interval = \"1s\"\nmax_stale_secs = 10\n",
    );
    h.login("alice", "pw").await;
    let first = h.get("/api/c/mock/summary").await;
    assert_eq!(first.status, 200);
    let v1 = version_of(&first);

    mock.faults().set_front(Some(Front::Gateway503Html));
    age_past_the_interval().await;
    // The reader that triggers the failing refresh still gets the old data.
    let stale = h.get("/api/c/mock/summary").await;
    assert_eq!(stale.status, 200);
    assert_eq!(version_of(&stale), v1);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let marked = h.get("/api/c/mock/summary").await;
    assert_eq!(marked.status, 200);
    assert_eq!(state_of(&marked), "unreachable");
    assert!(marked.header("x-aperio-data-age").is_some());

    // The failure is counted and shown in Diagnostics.
    let diag = ap_server_bundle(&h).await;
    let clusters = diag["clusters"].as_array().expect("clusters");
    let refresh = &clusters[0]["snapshot_refresh"];
    assert!(
        refresh["refresh_failures"].as_u64().unwrap_or(0) >= 1,
        "{refresh}"
    );
    assert!(
        refresh["stale_served"].as_u64().unwrap_or(0) >= 1,
        "{refresh}"
    );
    assert!(refresh["last_failure"]["category"].is_string(), "{refresh}");

    // Past the hard limit the failure is shown instead of data that old.
    tokio::time::sleep(Duration::from_secs(10)).await;
    let gone = h.get("/api/c/mock/summary").await;
    assert_ne!(
        gone.status, 200,
        "data older than the hard limit is never served"
    );

    // The cluster is back: the next read waits for the new snapshot.
    mock.faults().set_front(None);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let healed = h.get("/api/c/mock/summary").await;
    assert_eq!(healed.status, 200);
    assert_eq!(state_of(&healed), "fresh");
    assert!(version_of(&healed) > v1);
}

#[tokio::test]
async fn max_stale_zero_waits_for_the_refresh_as_before() {
    let (url, mock) = start_mock_state(300, 6, None).await;
    let mut h = Harness::dev(
        &url,
        "[cache]\nrefresh_interval = \"1s\"\nmax_stale_secs = 0\n",
    );
    h.login("alice", "pw").await;
    h.get("/api/c/mock/summary").await;
    mock.faults().set_read_delay(Duration::from_millis(500));
    age_past_the_interval().await;
    let started = Instant::now();
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, 200);
    assert!(started.elapsed() >= Duration::from_millis(400), "it waited");
    assert_eq!(state_of(&r), "fresh");
}

#[tokio::test]
async fn snapshots_of_two_accounts_are_separate_while_stale() {
    let (url, mock) = start_mock_state(300, 6, Some(("elastic", "changeme"))).await;
    let mut h = Harness::dev(&url, CACHE);
    h.login("elastic", "changeme").await;
    let ok = h.get("/api/c/mock/summary").await;
    assert_eq!(ok.status, 200);
    age_past_the_interval().await;
    // Another login, with a wrong ES password, shares nothing with the first one's snapshot.
    let mut other = Harness::dev(&url, CACHE);
    other.login("elastic", "wrong").await;
    let denied = other.get("/api/c/mock/summary").await;
    assert_ne!(denied.status, 200, "no data of another account");
    drop(mock);
}

/// The diagnostic bundle (extended debug mode is not needed for the cache counters).
async fn ap_server_bundle(h: &Harness) -> serde_json::Value {
    let r = h.get("/api/debug/bundle").await;
    assert_eq!(r.status, 200, "{}", r.body_text());
    r.value()
}
