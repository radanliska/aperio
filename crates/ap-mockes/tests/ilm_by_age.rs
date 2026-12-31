//! `--ilm-by-age`: the phase of the synthetic managed indices follows their age, a few were
//! rolled over (lifecycle date after the creation), and the tiered nodes report disk figures.

use std::sync::Arc;

use ap_mockes::generator::{GenOptions, NOW_MS, generate};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

const DAY: i64 = 86_400_000;

fn router(by_age: bool) -> (Router, Arc<AppState>) {
    let c = generate(&GenOptions {
        indices: 600,
        nodes: 12,
        seed: 5,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    let state = AppState::new(c, None);
    state.ilm().set_managed(100);
    state.ilm().set_by_age(by_age);
    (app(Arc::clone(&state)), state)
}

async fn get(app: &Router, uri: &str) -> Value {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn the_phase_follows_the_age_of_the_policy() {
    let (app, _) = router(true);
    let explain = get(&app, "/*/_ilm/explain?only_managed=true").await;
    let entries = explain["indices"].as_object().unwrap();
    assert!(entries.len() >= 50);
    let mut rolled = 0;
    let mut phases = std::collections::HashSet::new();
    for (name, e) in entries {
        let created = get(
            &app,
            &format!("/_cat/indices/{name}?format=json&h=creation.date"),
        )
        .await[0]["creation.date"]
            .as_str()
            .unwrap()
            .parse::<i64>()
            .unwrap();
        let lifecycle = e["lifecycle_date_millis"].as_i64().unwrap();
        assert!(lifecycle >= created);
        if lifecycle > created {
            rolled += 1;
        }
        let age_days = (NOW_MS - lifecycle) / DAY;
        let phase = e["phase"].as_str().unwrap();
        phases.insert(phase.to_owned());
        if e["policy"] == "ap-hot-warm-delete" {
            // warm after 7 days; delete (30 d) has not run, so the index waits in warm.
            let expected = if age_days >= 7 { "warm" } else { "hot" };
            assert_eq!(phase, expected, "{name} {age_days} d");
        }
    }
    assert!(rolled > 0, "some indices were rolled over");
    assert!(phases.len() >= 2, "{phases:?}");
}

#[tokio::test]
async fn the_default_keeps_the_random_phases() {
    let (app, _) = router(false);
    let explain = get(&app, "/*/_ilm/explain?only_managed=true").await;
    for (_, e) in explain["indices"].as_object().unwrap() {
        let created = e["lifecycle_date_millis"].as_i64().unwrap();
        let phase_time = e["phase_time_millis"].as_i64().unwrap();
        assert_eq!(phase_time, created + 3_600_000);
    }
}

#[tokio::test]
async fn tiered_nodes_report_disks() {
    let (app, _) = router(true);
    let nodes = get(
        &app,
        "/_cat/nodes?format=json&bytes=b&h=name,node.role,disk.total,disk.used",
    )
    .await;
    let nodes = nodes.as_array().unwrap();
    for letter in ["h", "w", "c"] {
        assert!(
            nodes
                .iter()
                .any(|n| n["node.role"].as_str().unwrap().contains(letter)),
            "a node with role {letter}"
        );
    }
    for n in nodes {
        let total: u64 = n["disk.total"].as_str().unwrap().parse().unwrap();
        let used: u64 = n["disk.used"].as_str().unwrap().parse().unwrap();
        assert!(total > 0 && used <= total);
    }
}
