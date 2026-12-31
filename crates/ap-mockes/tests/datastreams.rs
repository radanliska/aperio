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
        shard_factor: 1,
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

async fn post(app: &Router, uri: &str, body: &Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(body).unwrap()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn add(stream: &str, index: &str) -> Value {
    serde_json::json!({"add_backing_index": {"data_stream": stream, "index": index}})
}

fn backing(v: &Value, stream: &str) -> Vec<String> {
    let s = streams(v).iter().find(|s| s["name"] == stream).unwrap();
    s["indices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["index_name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn modify_adds_an_index_to_a_stream_and_refuses_what_elasticsearch_refuses() {
    let (app, state) = router();
    let (_, all) = get(&app, "/_data_stream").await;
    let stream = names(&all, "name")[0].clone();
    let other = names(&all, "name")[1].clone();
    let before = backing(&all, &stream);
    let plain = state
        .snapshot_full()
        .indices
        .iter()
        .find(|i| !i.name.starts_with('.') && !i.closed)
        .unwrap()
        .name
        .clone();

    let (status, ok) = post(
        &app,
        "/_data_stream/_modify",
        &serde_json::json!({"actions": [add(&stream, &plain)]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ok}");
    assert_eq!(ok["acknowledged"], true);
    // The index keeps its name and is listed first (the oldest); the generation is unchanged.
    let (_, after) = get(&app, "/_data_stream").await;
    let now = backing(&after, &stream);
    assert_eq!(now.len(), before.len() + 1);
    assert_eq!(now[0], plain);
    assert_eq!(&now[1..], &before[..]);
    let (_, one) = get(&app, &format!("/_data_stream/{stream}")).await;
    assert_eq!(backing(&one, &stream)[0], plain);
    assert_eq!(
        after["data_streams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == stream)
            .unwrap()["generation"],
        all["data_streams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == stream)
            .unwrap()["generation"]
    );

    // Already a backing index (of the same or of another stream).
    for target in [&stream, &other] {
        let (status, err) = post(
            &app,
            "/_data_stream/_modify",
            &serde_json::json!({"actions": [add(target, &plain)]}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        assert_eq!(err["error"]["type"], "illegal_argument_exception");
        assert!(
            err["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("already a backing index")
        );
    }
    let derived = before[0].clone();
    let (status, _) = post(
        &app,
        "/_data_stream/_modify",
        &serde_json::json!({"actions": [add(&other, &derived)]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Unknown stream or index: 404; one bad action leaves the others unapplied.
    let (status, err) = post(
        &app,
        "/_data_stream/_modify",
        &serde_json::json!({"actions": [add("nope", &plain)]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["type"], "resource_not_found_exception");
    let (status, err) = post(
        &app,
        "/_data_stream/_modify",
        &serde_json::json!({"actions": [add(&stream, "no-such-index")]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["type"], "index_not_found_exception");
    let second = state
        .snapshot_full()
        .indices
        .iter()
        .filter(|i| !i.name.starts_with('.') && !i.closed && i.name != plain)
        .nth(3)
        .unwrap()
        .name
        .clone();
    let (status, _) = post(
        &app,
        "/_data_stream/_modify",
        &serde_json::json!({"actions": [add(&stream, &second), add(&stream, "no-such-index")]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, unchanged) = get(&app, "/_data_stream").await;
    assert_eq!(backing(&unchanged, &stream), now);

    // A malformed body and a removal (not supported by the mock) are 400s.
    for body in [
        serde_json::json!({}),
        serde_json::json!({"actions": []}),
        serde_json::json!({"actions": [{"remove_backing_index": {"data_stream": stream, "index": plain}}]}),
        serde_json::json!({"actions": [{"add_backing_index": {"data_stream": stream}}]}),
    ] {
        let (status, _) = post(&app, "/_data_stream/_modify", &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    // A deleted index leaves the stream.
    state.mutate(|c| c.indices.retain(|i| i.name != plain));
    let (_, gone) = get(&app, "/_data_stream").await;
    assert_eq!(backing(&gone, &stream), before);
}
