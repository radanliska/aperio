//! `_data_stream` of the mock: the list and one stream (wildcards, comma lists, 404), the backing
//! indices that really exist in the cluster, `_data_stream/_stats` with its delay, and what a
//! restricted account sees.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState, Style, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

fn router() -> (Router, Arc<AppState>) {
    let c = generate(&GenOptions {
        indices: 400,
        nodes: 12,
        seed: 5,
        es_version: "8.15.0".to_owned(),
    });
    let state = AppState::new(c, None);
    (app(Arc::clone(&state)), state)
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn streams(v: &Value) -> &Vec<Value> {
    v["data_streams"].as_array().unwrap()
}

fn names(v: &Value, key: &str) -> Vec<String> {
    streams(v)
        .iter()
        .map(|s| s[key].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn streams_exist_with_backing_indices_that_are_real_indices() {
    let (app, state) = router();
    let (status, v) = get(&app, "/_data_stream").await;
    assert_eq!(status, StatusCode::OK);
    assert!(streams(&v).len() >= 3);
    let cluster = state.snapshot_full();
    let mut kinds = std::collections::BTreeSet::new();
    for s in streams(&v) {
        let indices = s["indices"].as_array().unwrap();
        assert!((2..=12).contains(&indices.len()), "{}", s["name"]);
        for i in indices {
            let name = i["index_name"].as_str().unwrap();
            assert!(cluster.find_index(name).is_some(), "{name} is not an index");
            assert!(name.starts_with(&format!(".ds-{}-", s["name"].as_str().unwrap())));
        }
        assert!(["GREEN", "YELLOW", "RED"].contains(&s["status"].as_str().unwrap()));
        assert_eq!(s["timestamp_field"]["name"], "@timestamp");
        kinds.insert(if s.get("lifecycle").is_some() {
            "dsl"
        } else if s.get("ilm_policy").is_some() {
            "ilm"
        } else {
            "none"
        });
    }
    // A list of this size shows more than one kind of retention.
    assert!(kinds.len() >= 2, "{kinds:?}");
}

#[tokio::test]
async fn one_stream_by_name_wildcard_and_comma_list() {
    let (app, _) = router();
    let (_, all) = get(&app, "/_data_stream").await;
    let first = names(&all, "name")[0].clone();
    let second = names(&all, "name")[1].clone();
    let (status, one) = get(&app, &format!("/_data_stream/{first}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names(&one, "name"), [first.as_str()]);
    let (_, two) = get(&app, &format!("/_data_stream/{first},{second}")).await;
    assert_eq!(streams(&two).len(), 2);
    let (_, star) = get(&app, "/_data_stream/*").await;
    assert_eq!(streams(&star).len(), streams(&all).len());
    let (status, body) = get(&app, "/_data_stream/does-not-exist").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["type"], "resource_not_found_exception");
    // A wildcard without a match is an empty list, not an error.
    let (status, none) = get(&app, "/_data_stream/zzz*").await;
    assert_eq!(status, StatusCode::OK);
    assert!(streams(&none).is_empty());
}

#[tokio::test]
async fn filter_path_applies_like_everywhere_else() {
    let (app, _) = router();
    let (_, v) = get(
        &app,
        "/_data_stream?filter_path=data_streams.name,data_streams.indices.index_name",
    )
    .await;
    let s = &streams(&v)[0];
    assert!(s.get("name").is_some() && s.get("generation").is_none());
    assert!(s["indices"][0].get("index_uuid").is_none());
}

#[tokio::test]
async fn stats_report_size_and_the_newest_timestamp() {
    let (app, state) = router();
    let (status, v) = get(
        &app,
        "/_data_stream/_stats?human=false&expand_wildcards=all",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = get(&app, "/_data_stream").await;
    let n = streams(&list).len();
    assert_eq!(v["data_stream_count"], n);
    assert_eq!(v["data_streams"].as_array().unwrap().len(), n);
    let cluster = state.snapshot_full();
    let mut with_docs = 0;
    for (stat, ds) in streams(&v).iter().zip(streams(&list)) {
        assert_eq!(stat["data_stream"], ds["name"]);
        let store: u64 = ds["indices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                let ix = cluster
                    .find_index(i["index_name"].as_str().unwrap())
                    .unwrap();
                cluster.indices[ix as usize].store
            })
            .sum();
        assert_eq!(stat["store_size_bytes"], store);
        let ts = stat["maximum_timestamp"].as_i64().unwrap();
        assert!((0..=ap_mockes::generator::NOW_MS).contains(&ts));
        with_docs += i32::from(ts > 0);
    }
    assert!(with_docs >= 1);
}

#[tokio::test]
async fn a_restricted_account_sees_only_the_streams_with_a_visible_name() {
    let (app, state) = router();
    let (_, all) = get(&app, "/_data_stream").await;
    let wanted = names(&all, "name")[0].clone();
    let other = names(&all, "name")[1].clone();
    state.restrict().set_visible_prefixes(Some(&[&wanted]));
    let (status, v) = get(&app, "/_data_stream").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names(&v, "name"), [wanted.as_str()]);
    let (status, body) = get(&app, &format!("/_data_stream/{other}")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (_, stats) = get(&app, "/_data_stream/_stats").await;
    assert_eq!(stats["data_stream_count"], 1);
    state.restrict().set_style(Style::Ror172);
    let (status, _) = get(&app, &format!("/_data_stream/{other}")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The only test that sets the variable; the other tests in this file do not mind the wait.
#[tokio::test]
async fn the_stats_delay_comes_from_the_environment() {
    let (app, _) = router();
    let started = Instant::now();
    get(&app, "/_data_stream/_stats").await;
    assert!(started.elapsed() < Duration::from_millis(150));
    // SAFETY: no other thread of this test binary reads or writes the environment while the
    // variable changes (the other tests only read it, and a stale read costs them a short wait).
    unsafe { std::env::set_var("APERIO_MOCK_DS_STATS_DELAY_MS", "200") };
    let started = Instant::now();
    get(&app, "/_data_stream/_stats").await;
    let took = started.elapsed();
    unsafe { std::env::remove_var("APERIO_MOCK_DS_STATS_DELAY_MS") };
    assert!(took >= Duration::from_millis(200), "{took:?}");
    let started = Instant::now();
    get(&app, "/_data_stream").await;
    assert!(started.elapsed() < Duration::from_millis(200));
}
