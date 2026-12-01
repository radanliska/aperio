//! `GET /api/c/{c}/snapshot/progress` against an in-process ap-mockes.

mod common;

use ap_api::SnapshotProgress;
use axum::http::StatusCode;
use common::{Harness, start_mock};

#[tokio::test]
async fn requires_a_session() {
    let url = start_mock(50, 3, None).await;
    let h = Harness::dev(&url, "[ui]\npublic_cluster_list = false");
    let r = h.get("/api/c/mock/snapshot/progress").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn is_idle_without_a_build_and_never_starts_one() {
    let url = start_mock(200, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    let r = h.get("/api/c/mock/snapshot/progress").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let p: SnapshotProgress = r.json();
    assert_eq!(p.phase, None);
    assert_eq!(p.elapsed_ms, 0);
    assert!(p.done.is_empty() && p.pending.is_empty());

    // Polling the progress did not build a snapshot: the next overview does, and afterwards the
    // progress is idle again.
    let r = h.get("/api/c/mock/overview?limit=5").await;
    assert_eq!(r.status, StatusCode::OK);
    let p: SnapshotProgress = h.get("/api/c/mock/snapshot/progress").await.json();
    assert_eq!(p.phase, None);
}
