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
    let mut h = Harness::dev(&url, "[cache]\nttl_static_secs = 1\n");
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

// ---- adding existing indices to a stream ----

/// Names of indices that can be added (plain, visible, not backing any stream).
async fn spare_indices(h: &Harness, n: usize) -> Vec<String> {
    let w = h
        .get("/api/c/mock/indices?limit=500&sort=name")
        .await
        .value();
    rows(&w)
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .filter(|name| !name.starts_with('.') && r_status_open(&w, name))
        .take(n)
        .collect()
}

fn r_status_open(w: &Value, name: &str) -> bool {
    rows(w)
        .iter()
        .any(|r| r["name"] == name && r["status"] == "open")
}

/// A stream with an ILM policy and one without, from the list.
async fn streams_by_policy(h: &Harness) -> (String, String, String) {
    let w = list(h, "limit=500").await;
    let with = rows(&w)
        .iter()
        .find(|r| r["ilm_policy"].is_string())
        .expect("a stream with a policy");
    let without = rows(&w)
        .iter()
        .find(|r| r["ilm_policy"].is_null())
        .expect("a stream without a policy");
    (
        with["name"].as_str().unwrap().to_owned(),
        with["ilm_policy"].as_str().unwrap().to_owned(),
        without["name"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn candidates_leave_out_hidden_and_backing_indices_and_search_by_name() {
    let (h, _) = setup().await;
    let (stream, _, _) = streams_by_policy(&h).await;
    let all = mock_streams(&h).await;
    let backing: Vec<&String> = all.iter().flat_map(|(_, b)| b).collect();
    let path = format!("/api/c/mock/data-streams/{stream}/candidates");
    let r = h.get(&format!("{path}?limit=100")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let w = r.value();
    assert!(w["matched"].as_u64().unwrap() > 20);
    assert_eq!(
        w["rows"].as_array().unwrap().len(),
        100.min(w["matched"].as_u64().unwrap() as usize)
    );
    for row in rows(&w) {
        let name = row["name"].as_str().unwrap();
        assert!(!name.starts_with('.'), "{name}");
        assert!(!backing.contains(&&name.to_owned()), "{name}");
    }
    let names: Vec<&str> = rows(&w)
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert!(
        names
            .windows(2)
            .all(|p| p[0].to_lowercase() <= p[1].to_lowercase())
    );

    // Search and paging happen on the server; the default window is small.
    let piece = &names[0][..4];
    let r = h.get(&format!("{path}?q={piece}")).await.value();
    assert!(r["matched"].as_u64().unwrap() < w["matched"].as_u64().unwrap() || piece.len() < 4);
    assert!(r["rows"].as_array().unwrap().len() <= 20);
    assert_eq!(r["total"], w["total"]);
    let p2 = h.get(&format!("{path}?limit=5&offset=5")).await.value();
    assert_eq!(p2["offset"], 5);
    assert_eq!(rows(&p2)[0]["name"], names[5]);

    // ETag, unknown stream, bad query.
    let first = h.get(&format!("{path}?limit=5")).await;
    let tag = first.header("etag").unwrap().to_owned();
    let again = h
        .get_with(&format!("{path}?limit=5"), &[("if-none-match", &tag)])
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    let r = h
        .get("/api/c/mock/data-streams/no-such-stream/candidates")
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h.get(&format!("{path}?limit=abc")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn assign_adds_the_indices_and_writes_the_policy_of_the_stream() {
    let (h, _) = setup().await;
    let (stream, policy, _) = streams_by_policy(&h).await;
    let spare = spare_indices(&h, 2).await;
    let before = h
        .get(&format!("/api/c/mock/data-streams/{stream}"))
        .await
        .value();
    let r = h
        .post(
            &format!("/api/c/mock/data-streams/{stream}/assign"),
            &serde_json::json!({"indices": spare, "apply_policy": true}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let a = r.value();
    assert_eq!(
        (
            a["added"].as_u64(),
            a["failed"].as_u64(),
            a["policy_failed"].as_u64()
        ),
        (Some(2), Some(0), Some(0))
    );
    assert_eq!(a["policy"], policy.as_str());
    for (i, name) in spare.iter().enumerate() {
        let res = &a["results"][i];
        assert_eq!(res["index"], name.as_str());
        assert_eq!(
            (&res["added"], &res["policy_applied"]),
            (&Value::Bool(true), &Value::Bool(true))
        );
    }

    // The stream (list and detail, fresh: the caches were dropped) holds them as backing indices.
    let after = h
        .get(&format!("/api/c/mock/data-streams/{stream}"))
        .await
        .value();
    assert_eq!(
        after["backing"].as_array().unwrap().len(),
        before["backing"].as_array().unwrap().len() + 2
    );
    let listed: Vec<&str> = after["backing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(spare.iter().all(|n| listed.contains(&n.as_str())));
    let row = rows(&list(&h, "limit=500").await)
        .iter()
        .find(|r| r["name"] == stream.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        row["indices"],
        before["backing"].as_array().unwrap().len() + 2
    );

    // The index detail now names the stream and carries the policy.
    let d = h
        .get(&format!(
            "/api/c/mock/indices/{}?sections=settings",
            spare[0]
        ))
        .await
        .value();
    assert_eq!(d["data_stream"], stream.as_str());
    assert_eq!(
        d["settings"]["data"]["settings"]["index.lifecycle.name"],
        policy.as_str()
    );

    // They are no candidates any more.
    let c = h
        .get(&format!(
            "/api/c/mock/data-streams/{stream}/candidates?q={}&limit=100",
            spare[0]
        ))
        .await
        .value();
    assert!(rows(&c).iter().all(|r| r["name"] != spare[0].as_str()));
}

#[tokio::test]
async fn assign_without_the_policy_option_leaves_the_settings_alone() {
    let (h, _) = setup().await;
    let (_, _, plain_stream) = streams_by_policy(&h).await;
    let spare = spare_indices(&h, 1).await;
    let r = h
        .post(
            &format!("/api/c/mock/data-streams/{plain_stream}/assign"),
            &serde_json::json!({"indices": spare}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let a = r.value();
    assert_eq!(a["added"], 1);
    assert!(a["policy"].is_null());
    assert_eq!(a["results"][0]["policy_applied"], false);
    let d = h
        .get(&format!(
            "/api/c/mock/indices/{}?sections=settings",
            spare[0]
        ))
        .await
        .value();
    assert!(
        d["settings"]["data"]["settings"]
            .get("index.lifecycle.name")
            .is_none()
    );
}

#[tokio::test]
async fn assign_reports_each_index_when_some_cannot_be_added() {
    let (h, _) = setup().await;
    let (stream, _, _) = streams_by_policy(&h).await;
    let spare = spare_indices(&h, 1).await;
    let r = h
        .post(
            &format!("/api/c/mock/data-streams/{stream}/assign"),
            &serde_json::json!({"indices": [spare[0], "no-such-index-xyz"], "apply_policy": true}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let a = r.value();
    assert_eq!(
        (a["added"].as_u64(), a["failed"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(a["results"][0]["added"], true);
    let bad = &a["results"][1];
    assert_eq!(bad["added"], false);
    assert_eq!(bad["add_error"]["status"], 404);
    assert!(
        bad["add_error"]["reason"]
            .as_str()
            .unwrap()
            .contains("no such index")
    );
    assert_eq!(bad["policy_applied"], false);
    assert!(bad["policy_error"].is_null());
}

#[tokio::test]
async fn assign_refuses_a_bad_request_before_anything_is_written() {
    let (h, _) = setup().await;
    let (stream, _, plain_stream) = streams_by_policy(&h).await;
    let all = mock_streams(&h).await;
    let backed = all.iter().find(|(n, _)| n == &stream).unwrap().1[0].clone();
    let spare = spare_indices(&h, 1).await;
    let path = format!("/api/c/mock/data-streams/{stream}/assign");
    for (body, why) in [
        (serde_json::json!({"indices": []}), "empty"),
        (serde_json::json!({"indices": [backed]}), "already backing"),
        (serde_json::json!({"indices": [".kibana"]}), "hidden"),
        (
            serde_json::json!({"indices": [spare[0], spare[0]]}),
            "twice",
        ),
        (serde_json::json!({"indices": ["a*"]}), "wildcard"),
        (
            serde_json::json!({"indices": spare, "bogus": 1}),
            "unknown field",
        ),
        (
            serde_json::json!({"indices": (0..101).map(|i| format!("i{i}")).collect::<Vec<_>>()}),
            "too many",
        ),
    ] {
        let r = h.post(&path, &body).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{why}: {}",
            r.body_text()
        );
    }
    // The stream has no policy to apply.
    let r = h
        .post(
            &format!("/api/c/mock/data-streams/{plain_stream}/assign"),
            &serde_json::json!({"indices": spare, "apply_policy": true}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body_text().contains("no ILM policy"));
    let r = h
        .post(
            "/api/c/mock/data-streams/no-such-stream/assign",
            &serde_json::json!({"indices": spare}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Nothing was added by any of them.
    let d = h
        .get(&format!(
            "/api/c/mock/indices/{}?sections=settings",
            spare[0]
        ))
        .await
        .value();
    assert!(d.get("data_stream").is_none());
}

#[tokio::test]
async fn a_dry_run_rollover_changes_nothing_and_a_real_one_adds_the_next_generation() {
    let (h, _) = setup().await;
    let (stream, _, _) = streams_by_policy(&h).await;
    let path = format!("/api/c/mock/data-streams/{stream}/rollover");
    let before = h
        .get(&format!("/api/c/mock/data-streams/{stream}"))
        .await
        .value();
    let write = before["backing"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["write_index"] == true)
        .unwrap()["name"]
        .as_str()
        .unwrap()
        .to_owned();

    let r = h.post(&path, &serde_json::json!({"dry_run": true})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let dry = r.value();
    assert_eq!(
        (&dry["dry_run"], &dry["rolled_over"]),
        (&Value::Bool(true), &Value::Bool(false))
    );
    assert_eq!(dry["old_index"], write.as_str());
    let new_index = dry["new_index"].as_str().unwrap().to_owned();
    let same = h
        .get(&format!("/api/c/mock/data-streams/{stream}"))
        .await
        .value();
    assert_eq!(same["generation"], before["generation"]);

    // A condition that is not met leaves the stream alone.
    let r = h
        .post(
            &path,
            &serde_json::json!({"conditions": {"max_docs": 1_000_000_000_000u64}}),
        )
        .await;
    let held = r.value();
    assert_eq!(held["rolled_over"], false);
    assert_eq!(held["conditions"][0]["met"], false);
    assert!(
        held["conditions"][0]["condition"]
            .as_str()
            .unwrap()
            .starts_with("max_docs")
    );

    let r = h.post(&path, &serde_json::json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let done = r.value();
    assert_eq!(done["rolled_over"], true);
    assert_eq!(done["new_index"], new_index.as_str());
    let after = h
        .get(&format!("/api/c/mock/data-streams/{stream}"))
        .await
        .value();
    assert_eq!(
        after["generation"].as_u64().unwrap(),
        before["generation"].as_u64().unwrap() + 1
    );
    let last = after["backing"].as_array().unwrap().last().unwrap();
    assert_eq!(
        (last["name"].as_str(), &last["write_index"]),
        (Some(new_index.as_str()), &Value::Bool(true))
    );
}

#[tokio::test]
async fn rollover_and_delete_refuse_wildcards_and_bad_conditions() {
    let (h, _) = setup().await;
    let (stream, _, _) = streams_by_policy(&h).await;
    for name in ["logs-*", "a%2Cb", "_all"] {
        let r = h
            .post(
                &format!("/api/c/mock/data-streams/{name}/rollover"),
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name}");
        let r = h.delete(&format!("/api/c/mock/data-streams/{name}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name}");
    }
    let r = h
        .post(
            &format!("/api/c/mock/data-streams/{stream}/rollover"),
            &serde_json::json!({"conditions": {"max_age": "soon"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post(
            "/api/c/mock/data-streams/no-such-stream/rollover",
            &serde_json::json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_removes_the_stream_with_its_backing_indices_and_drops_the_caches() {
    let (h, _) = setup().await;
    let all = mock_streams(&h).await;
    let (stream, backing) = all
        .iter()
        .find(|(n, _)| !n.starts_with('.'))
        .unwrap()
        .clone();
    // Warm the cached list first, so the test sees the invalidation.
    assert!(names(&list(&h, "hidden=true&limit=500").await).contains(&stream));
    let r = h
        .delete(&format!("/api/c/mock/data-streams/{stream}"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    assert_eq!(r.value()["acknowledged"], true);
    assert!(!names(&list(&h, "hidden=true&limit=500").await).contains(&stream));
    let r = h.get(&format!("/api/c/mock/data-streams/{stream}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h.get(&format!("/api/c/mock/indices/{}", backing[0])).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h
        .delete(&format!("/api/c/mock/data-streams/{stream}"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
