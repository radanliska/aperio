//! `GET /api/c/{c}/nodes/{name}/shards` against an in-process ap-mockes (2000 indices, 20 nodes).

mod common;

use ap_api::{NodeIndexRow, NodeShardRow, NodeShardsWindow, NodeWindow};
use axum::http::StatusCode;
use common::{Harness, start_mock};

async fn logged_in() -> Harness {
    let url = start_mock(2000, 20, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    h
}

async fn first_node(h: &Harness) -> (String, u32) {
    let r = h
        .get("/api/c/mock/nodes?sort=shards&dir=desc&limit=1")
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let w: NodeWindow = r.json();
    (w.rows[0].name.clone(), w.rows[0].shards)
}

#[tokio::test]
async fn requires_a_session() {
    let url = start_mock(50, 3, None).await;
    let h = Harness::dev(&url, "[ui]\npublic_cluster_list = false");
    let r = h.get("/api/c/mock/nodes/x/shards").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn windows_match_the_node_table_and_page_consistently() {
    let h = logged_in().await;
    let (node, count) = first_node(&h).await;
    assert!(count > 100, "the busiest node holds many shards");

    let path = format!("/api/c/mock/nodes/{node}/shards?limit=50&sort=size&dir=desc");
    let r = h.get(&path).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let w: NodeShardsWindow<NodeShardRow> = r.json();
    assert_eq!(
        (w.node.as_str(), w.view.as_str()),
        (node.as_str(), "shards")
    );
    assert_eq!(w.total, count);
    assert_eq!(w.matched, count);
    assert_eq!(w.rows.len(), 50);
    let sizes: Vec<u64> = w.rows.iter().map(|r| r.store_bytes.unwrap_or(0)).collect();
    assert!(sizes.windows(2).all(|p| p[0] >= p[1]), "sorted by size");

    // The next page continues where the first ended.
    let r = h
        .get(&format!(
            "/api/c/mock/nodes/{node}/shards?limit=50&offset=50&sort=size&dir=desc"
        ))
        .await;
    let next: NodeShardsWindow<NodeShardRow> = r.json();
    assert_eq!(next.offset, 50);
    assert!(next.rows[0].store_bytes.unwrap_or(0) <= *sizes.last().unwrap());

    // The filter narrows `matched` but not `total`.
    let q = &w.rows[0].index;
    let r = h
        .get(&format!(
            "/api/c/mock/nodes/{node}/shards?q={q}&copy=primary"
        ))
        .await;
    let f: NodeShardsWindow<NodeShardRow> = r.json();
    assert_eq!(f.total, count);
    assert!(f.matched >= 1 && f.matched < count);
    assert!(
        f.rows
            .iter()
            .all(|r| r.primary && r.index.contains(q.as_str()))
    );
}

#[tokio::test]
async fn grouped_view_sums_to_the_shard_count() {
    let h = logged_in().await;
    let (node, count) = first_node(&h).await;
    let r = h
        .get(&format!(
            "/api/c/mock/nodes/{node}/shards?view=indices&limit=500"
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let w: NodeShardsWindow<NodeIndexRow> = r.json();
    assert_eq!(w.view, "indices");
    assert_eq!(w.total, count);
    assert_eq!(w.rows.len(), w.matched.min(500) as usize);
    if w.matched <= 500 {
        let sum: u32 = w.rows.iter().map(|r| r.shards).sum();
        assert_eq!(sum, count);
    }
    assert!(w.rows.iter().all(|r| r.shards == r.primaries + r.replicas));
}

#[tokio::test]
async fn etag_errors_and_validation() {
    let h = logged_in().await;
    let (node, _) = first_node(&h).await;
    let path = format!("/api/c/mock/nodes/{node}/shards?limit=10");
    let first = h.get(&path).await;
    let etag = first.header("etag").unwrap().to_owned();
    let again = h.get_with(&path, &[("if-none-match", &etag)]).await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
    // The query is part of the tag.
    let other = h.get(&format!("{path}&sort=docs")).await;
    assert_ne!(other.header("etag"), Some(etag.as_str()));

    let r = h.get("/api/c/mock/nodes/no-such-node/shards").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    for bad in [
        "view=x",
        "sort=nope",
        "dir=up",
        "copy=x",
        "state=unassigned",
    ] {
        let r = h
            .get(&format!("/api/c/mock/nodes/{node}/shards?{bad}"))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    for bad in ["*", "a%2Cb", "_all", "%2F"] {
        let r = h.get(&format!("/api/c/mock/nodes/{bad}/shards")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}
