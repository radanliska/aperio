//! `GET /c/{c}/healthcheck/dated-streams` against the mock ES with its dated data stream groups:
//! the order (still growing first), the filters, server-side paging and sorting, the names, the
//! ignore prefixes (configured and requested), and the validation of the query.

mod common;

use std::sync::Arc;

use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState as MockState, app};
use axum::http::StatusCode;
use common::Harness;
use serde_json::Value;

async fn setup(extra: &str) -> Harness {
    let cluster = tokio::task::spawn_blocking(|| {
        let mut c = generate(&GenOptions {
            indices: 200,
            nodes: 4,
            seed: 7,
            es_version: "8.15.0".to_owned(),
            shard_factor: 1,
        });
        ap_mockes::dated::add_dated_streams(&mut c, false);
        c
    })
    .await
    .expect("generate");
    let state = MockState::new(cluster, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let served = Arc::clone(&state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app(served)).await;
    });
    let mut h = Harness::dev(&url, extra);
    h.login("alice", "pw").await;
    h
}

async fn page(h: &Harness, query: &str) -> Value {
    let r = h
        .get(&format!("/api/c/mock/healthcheck/dated-streams?{query}"))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.value()
}

fn bases(p: &Value) -> Vec<String> {
    p["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["base"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn growing_groups_come_first_and_the_filters_narrow_the_list() {
    let h = setup("").await;
    let all = page(&h, "").await;
    assert_eq!(all["matched"], 8);
    assert_eq!(
        (all["active"].as_u64(), all["inactive"].as_u64()),
        (Some(5), Some(3))
    );
    let order = bases(&all);
    for (i, g) in all["groups"].as_array().unwrap().iter().enumerate() {
        assert_eq!(g["active"].as_bool().unwrap(), i < 5, "{}", g["base"]);
    }
    assert!(order[5..].contains(&"resolved-dated-".to_owned()));

    let active = page(&h, "only_active=true").await;
    assert_eq!(active["matched"], 5);
    assert!(bases(&active).iter().all(|b| !b.starts_with("quiet")));

    let live = page(&h, "hide_resolved=true").await;
    assert_eq!(live["matched"], 6);
    let live_bases = bases(&live);
    assert!(live_bases.contains(&"quiet-dated-".to_owned()));
    assert!(!live_bases.contains(&"resolved-dated-".to_owned()));
}

#[tokio::test]
async fn windows_sorting_and_names_are_done_on_the_server() {
    let h = setup("").await;
    let second = page(&h, "offset=3&limit=3").await;
    assert_eq!(
        (second["matched"].as_u64(), second["offset"].as_u64()),
        (Some(8), Some(3))
    );
    assert_eq!(second["groups"].as_array().unwrap().len(), 3);
    let past = page(&h, "offset=100").await;
    assert_eq!(past["groups"].as_array().unwrap().len(), 0);
    assert_eq!(past["matched"], 8);

    let by_name = page(&h, "sort=group&dir=desc").await;
    let mut want = bases(&by_name);
    want.sort();
    want.reverse();
    assert_eq!(bases(&by_name), want);
    let by_members = page(&h, "sort=members&dir=desc").await;
    assert_eq!(by_members["groups"][0]["base"], "logs-dated-");
    for key in [
        "group", "members", "new", "shards", "size", "forecast", "first", "last",
    ] {
        let p = page(&h, &format!("sort={key}")).await;
        assert_eq!(p["groups"].as_array().unwrap().len(), 8, "{key}");
    }

    let names = page(&h, "hide_resolved=true&limit=1&names=true").await;
    assert_eq!(names["groups"].as_array().unwrap().len(), 1);
    let mut n: Vec<String> = names["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    n.sort();
    assert_eq!(n.len(), 6);
    assert!(n.contains(&"logs-dated-*".to_owned()));
    assert!(page(&h, "limit=1").await.get("names").is_none());
}

#[tokio::test]
async fn ignored_prefixes_from_the_config_and_the_request_leave_the_list() {
    let h = setup("[health_check]\ndated_ds_ignore = [\"legacy-dated-\"]").await;
    let p = page(&h, "").await;
    assert_eq!(
        (p["matched"].as_u64(), p["ignored"].as_u64()),
        (Some(7), Some(1))
    );
    assert!(!bases(&p).contains(&"legacy-dated-".to_owned()));
    let p = page(&h, "ignore=quiet-,metrics-dated-").await;
    assert_eq!(
        (p["matched"].as_u64(), p["ignored"].as_u64()),
        (Some(5), Some(3))
    );
    assert_eq!(p["inactive"], 1);
}

#[tokio::test]
async fn a_bad_query_is_a_400() {
    let h = setup("").await;
    for q in ["sort=nope", "dir=sideways"] {
        let r = h
            .get(&format!("/api/c/mock/healthcheck/dated-streams?{q}"))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
    }
}

#[tokio::test]
async fn the_check_counts_only_growing_groups_for_the_severity() {
    let h = setup("[health_check]\ndated_ds_ignore = [\"legacy-dated-\"]").await;
    let r = h.get("/api/c/mock/healthcheck").await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    let check = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "datastream_dated_names")
        .expect("the check");
    assert_eq!(check["status"], "critical");
    let summary = check["summary"].as_str().unwrap();
    assert!(
        summary.contains("17 old streams to clean up in 2 groups"),
        "{summary}"
    );
}
