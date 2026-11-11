//! The Data Streams endpoints (ARCHITECTURE 5.28) against the mock ES: the list (paging, sorting,
//! search, hidden streams, ETag), the size and documents joined from the cluster snapshot, the
//! optional last-write column and its degradation, one stream with its backing indices, the
//! `data_stream` field of the index detail, and a restricted account.

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::StatusCode;
use common::{Harness, start_mock_state};
use serde_json::Value;

async fn setup() -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(600, 8, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    (h, mock)
}

async fn list(h: &Harness, query: &str) -> Value {
    let r = h.get(&format!("/api/c/mock/data-streams?{query}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    r.value()
}

fn rows(w: &Value) -> &Vec<Value> {
    w["rows"].as_array().unwrap()
}

fn names(w: &Value) -> Vec<String> {
    rows(w)
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Streams of the mock with their backing index names, as `_data_stream` lists them.
async fn mock_streams(h: &Harness) -> Vec<(String, Vec<String>)> {
    let w = list(h, "hidden=true&limit=500").await;
    let mut out = Vec::new();
    for name in names(&w) {
        let d = h
            .get(&format!("/api/c/mock/data-streams/{name}"))
            .await
            .value();
        let backing = d["backing"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["name"].as_str().unwrap().to_owned())
            .collect();
        out.push((name, backing));
    }
    out
}

#[tokio::test]
async fn the_list_carries_the_stream_fields_and_the_joined_sizes() {
    let (h, mock) = setup().await;
    let w = list(&h, "").await;
    assert!(w["total"].as_u64().unwrap() >= 3);
    assert_eq!(w["matched"], w["total"]);
    assert_eq!(w["last_write_loaded"], false);
    assert!(w["version"].as_u64().unwrap() > 0);
    let cluster = mock.snapshot_full();
    let all = mock_streams(&h).await;
    for r in rows(&w) {
        assert!(["green", "yellow", "red"].contains(&r["status"].as_str().unwrap()));
        assert!(["ilm", "dsl", "none"].contains(&r["retention_kind"].as_str().unwrap()));
        assert_eq!(r["hidden"], false);
        assert!(r["last_write"].is_null());
        let backing = &all.iter().find(|(n, _)| n == &r["name"]).unwrap().1;
        assert_eq!(r["indices"], backing.len());
        let (size, docs) = backing.iter().fold((0u64, 0u64), |(s, d), n| {
            let i = &cluster.indices[cluster.find_index(n).unwrap() as usize];
            (s + i.store, d + i.docs)
        });
        assert_eq!(r["size_bytes"], size, "{}", r["name"]);
        assert_eq!(r["docs"], docs, "{}", r["name"]);
    }
}

#[tokio::test]
async fn hidden_streams_need_the_flag() {
    let (h, _) = setup().await;
    let shown = list(&h, "limit=500").await;
    let all = list(&h, "limit=500&hidden=true").await;
    assert!(all["total"].as_u64() > shown["total"].as_u64());
    assert!(
        names(&all)
            .iter()
            .any(|n| n.starts_with('.') && !names(&shown).contains(n))
    );
    assert!(names(&shown).iter().all(|n| !n.starts_with('.')));
}

#[tokio::test]
async fn paging_sorting_and_search() {
    let (h, _) = setup().await;
    let all = list(&h, "limit=500").await;
    let total = all["total"].as_u64().unwrap() as usize;
    let page = list(&h, "limit=2&offset=1").await;
    assert_eq!(names(&page), names(&all)[1..3]);
    assert_eq!(page["offset"], 1);
    assert_eq!(page["matched"], total);

    for dir in ["asc", "desc"] {
        let w = list(&h, &format!("limit=500&sort=size&dir={dir}")).await;
        let sizes: Vec<u64> = rows(&w)
            .iter()
            .map(|r| r["size_bytes"].as_u64().unwrap())
            .collect();
        let mut sorted = sizes.clone();
        sorted.sort_unstable();
        if dir == "desc" {
            sorted.reverse();
        }
        assert_eq!(sizes, sorted, "{dir}");
    }
    for key in [
        "name",
        "status",
        "generation",
        "indices",
        "size",
        "docs",
        "template",
        "policy",
        "retention",
        "last_write",
    ] {
        let w = list(&h, &format!("limit=500&sort={key}&dir=desc")).await;
        assert_eq!(rows(&w).len(), total, "{key}");
    }
    let one = names(&all)[0].clone();
    let found = list(&h, &format!("q={}", one.to_uppercase())).await;
    assert!(names(&found).contains(&one));
    assert!(found["matched"].as_u64().unwrap() <= total as u64);
    let by_template = list(&h, "q=mock-*-ds").await;
    assert!(by_template["matched"].as_u64().unwrap() >= 1);
    assert_eq!(list(&h, "q=zzz-no-such").await["matched"], 0);

    assert_eq!(
        h.get("/api/c/mock/data-streams?sort=nope").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.get("/api/c/mock/data-streams?dir=up").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn etag_answers_304_while_nothing_changed() {
    let (h, _) = setup().await;
    let r = h.get("/api/c/mock/data-streams?limit=10").await;
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/data-streams?limit=10",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    // Another query is another tag.
    let other = h.get("/api/c/mock/data-streams?limit=11").await;
    assert_ne!(other.header("etag"), Some(tag.as_str()));
}

#[tokio::test]
async fn last_write_is_only_fetched_when_asked_for() {
    let (h, mock) = setup().await;
    mock.faults().record_requests(true);
    list(&h, "").await;
    assert!(
        !mock
            .faults()
            .requests_seen()
            .iter()
            .any(|r| r.contains("_data_stream/_stats")),
        "the default list must not call _stats"
    );
    let w = list(&h, "last_write=true&limit=500").await;
    assert_eq!(w["last_write_loaded"], true);
    let filled: Vec<i64> = rows(&w)
        .iter()
        .filter_map(|r| r["last_write"].as_i64())
        .collect();
    assert!(!filled.is_empty());
    assert!(filled.iter().all(|&t| t > 0));
    // The column sorts, newest first, streams without a time last.
    let w = list(&h, "last_write=true&limit=500&sort=last_write&dir=desc").await;
    let times: Vec<Option<i64>> = rows(&w).iter().map(|r| r["last_write"].as_i64()).collect();
    let known: Vec<i64> = times.iter().flatten().copied().collect();
    let mut sorted = known.clone();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(known, sorted);
    assert!(times.iter().skip(known.len()).all(Option::is_none));
}

#[tokio::test]
async fn a_failing_stats_call_leaves_the_column_empty_instead_of_failing_the_list() {
    let (h, mock) = setup().await;
    mock.faults().set_refusals_as_403(true);
    mock.faults()
        .refuse_paths_containing_with_401(Some("_data_stream/_stats"));
    let r = h.get("/api/c/mock/data-streams?last_write=true").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let w = r.value();
    assert_eq!(w["last_write_loaded"], false);
    assert!(rows(&w).len() >= 3);
    assert!(rows(&w).iter().all(|r| r["last_write"].is_null()));
    // Sizes are still there.
    assert!(rows(&w).iter().all(|r| r["size_bytes"].is_u64()));
}

#[tokio::test]
async fn one_stream_lists_its_backing_indices_with_the_write_index_last() {
    let (h, mock) = setup().await;
    let (name, backing) = mock_streams(&h).await.remove(0);
    let d = h
        .get(&format!("/api/c/mock/data-streams/{name}"))
        .await
        .value();
    assert_eq!(d["name"], name.as_str());
    assert_eq!(d["timestamp_field"], "@timestamp");
    assert!(d["generation"].as_u64().unwrap() >= backing.len() as u64);
    let b = d["backing"].as_array().unwrap();
    assert_eq!(b.len(), backing.len());
    let cluster = mock.snapshot_full();
    let mut size = 0;
    for (i, item) in b.iter().enumerate() {
        assert_eq!(item["write_index"], i == b.len() - 1);
        let ix =
            &cluster.indices[cluster.find_index(item["name"].as_str().unwrap()).unwrap() as usize];
        assert_eq!(item["size_bytes"], ix.store);
        assert_eq!(item["docs"], ix.docs);
        assert!(item["health"].is_string());
        // The mock answers the settings call for the whole stream at once.
        assert!(["hot", "warm", "cold", "content"].contains(&item["tier"].as_str().unwrap()));
        size += ix.store;
    }
    assert_eq!(d["size_bytes"], size);
    let missing = h.get("/api/c/mock/data-streams/does-not-exist").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_index_detail_names_the_data_stream_of_a_backing_index() {
    let (h, _) = setup().await;
    let (name, backing) = mock_streams(&h).await.remove(0);
    let r = h
        .get(&format!(
            "/api/c/mock/indices/{}?sections=settings",
            backing[0]
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    assert_eq!(r.value()["data_stream"], name.as_str());
    // A plain index has no such field at all.
    let plain = h.get("/api/c/mock/indices?limit=500").await.value();
    let plain = plain["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .find(|n| !n.starts_with(".ds-") && !n.starts_with('.'))
        .unwrap()
        .to_owned();
    let r = h
        .get(&format!("/api/c/mock/indices/{plain}?sections=settings"))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.value().get("data_stream").is_none());
}

#[tokio::test]
async fn the_index_detail_survives_a_refused_data_stream_list() {
    let (h, mock) = setup().await;
    let (_, backing) = mock_streams(&h).await.remove(0);
    mock.faults().set_refusals_as_403(true);
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_data_stream"));
    // The cached list may still be fresh: make sure it is not.
    tokio::time::sleep(std::time::Duration::from_millis(5_200)).await;
    let r = h
        .get(&format!(
            "/api/c/mock/indices/{}?sections=settings",
            backing[0]
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    assert!(r.value().get("data_stream").is_none());
}

#[tokio::test]
async fn a_restricted_account_gets_its_streams_without_sizes() {
    let (h, mock) = setup().await;
    // Restricted before the first request, so no cached list or snapshot predates it.
    let wanted = mock
        .snapshot_full()
        .indices
        .iter()
        .filter_map(|i| ap_mockes::generator::split_backing_name(&i.name))
        .map(|(stream, _)| stream.to_owned())
        .find(|s| !s.starts_with('.'))
        .unwrap();
    mock.restrict().set_visible_prefixes(Some(&[&wanted]));
    let w = list(&h, "limit=500").await;
    assert_eq!(names(&w), [wanted.as_str()]);
    // The backing indices are not visible to the account, so the snapshot cannot size them.
    assert!(rows(&w)[0]["size_bytes"].is_null() && rows(&w)[0]["docs"].is_null());
    let d = h
        .get(&format!("/api/c/mock/data-streams/{wanted}"))
        .await
        .value();
    assert!(d["size_bytes"].is_null());
    assert!(d["backing"][0]["size_bytes"].is_null());
}

#[tokio::test]
async fn a_refusal_of_the_list_is_the_usual_error() {
    let (h, mock) = setup().await;
    mock.faults().set_refusals_as_403(true);
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_data_stream"));
    let r = h.get("/api/c/mock/data-streams").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
    assert_eq!(r.value()["error"]["es"]["status"], 403);
}
