//! The mock's Relocating-tab sources (recoveries, desired balance, allocation explain) agree
//! with its `_cat/shards`.

use std::collections::HashSet;
use std::sync::Arc;

use ap_mockes::generator::{GenOptions, ShardState, generate};
use ap_mockes::server::relocation::{DesiredBalance, seed_planned, seed_relocations, settle};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

fn setup(relocating: usize, planned: usize) -> (Router, Arc<AppState>) {
    let mut cluster = generate(&GenOptions {
        indices: 600,
        nodes: 12,
        seed: 5,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    settle(&mut cluster);
    assert_eq!(cluster.counts().relocating, 0);
    assert_eq!(cluster.counts().initializing, 0);
    assert_eq!(seed_relocations(&mut cluster, relocating), relocating);
    let moves = seed_planned(&cluster, planned);
    assert_eq!(moves.len(), planned);
    let state = AppState::new(cluster, None);
    state.relocation().set_planned(moves);
    (app(Arc::clone(&state)), state)
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const ACTIVE: &str = "/_cat/recovery?active_only=true&format=json&bytes=b&time=ms";

#[tokio::test]
async fn active_recoveries_are_the_relocating_shards() {
    let (app, state) = setup(7, 0);
    let (status, body) = get(&app, ACTIVE).await;
    assert_eq!(status, 200);
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 7);
    let cluster = state.snapshot();
    let moving: HashSet<(String, String, String)> = cluster
        .shards
        .iter()
        .filter(|s| s.state == ShardState::Relocating)
        .map(|s| {
            (
                cluster.indices[s.index as usize].name.clone(),
                s.shard.to_string(),
                cluster.nodes[s.target as usize].name.clone(),
            )
        })
        .collect();
    for r in rows {
        let key = (
            r["index"].as_str().unwrap().to_owned(),
            r["shard"].as_str().unwrap().to_owned(),
            r["target_node"].as_str().unwrap().to_owned(),
        );
        assert!(moving.contains(&key), "{key:?}");
        assert_eq!(r["type"], "peer");
        assert_ne!(r["source_node"], r["target_node"]);
        // Plain milliseconds with time=ms, a percent with one decimal.
        assert!(r["time"].as_str().unwrap().parse::<u64>().is_ok());
        assert!(r["bytes_percent"].as_str().unwrap().ends_with('%'));
    }
    // A quiet cluster answers an empty array, like ES.
    let (app, _) = setup(0, 0);
    assert_eq!(get(&app, ACTIVE).await.1, Value::Array(vec![]));
}

#[tokio::test]
async fn progress_advances_with_the_clock() {
    let (app, _) = setup(3, 0);
    let pct = |body: &Value| -> Vec<f64> {
        body.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r["bytes_percent"]
                    .as_str()
                    .unwrap()
                    .trim_end_matches('%')
                    .parse()
                    .unwrap()
            })
            .collect()
    };
    let first = pct(&get(&app, ACTIVE).await.1);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let second = pct(&get(&app, ACTIVE).await.1);
    assert!(
        first.iter().zip(&second).all(|(a, b)| b > a || *b < 5.0),
        "{first:?} then {second:?}"
    );
}

#[tokio::test]
async fn the_desired_balance_lists_planned_moves_and_relocation_targets() {
    let (app, state) = setup(4, 6);
    let (status, body) = get(
        &app,
        "/_internal/desired_balance?filter_path=stats,routing_table.*.*.current.node,routing_table.*.*.desired.node_ids",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["stats"]["undesired_allocations"], 6);
    let cluster = state.snapshot();
    let ids: Vec<&str> = cluster.nodes.iter().map(|n| n.id.as_str()).collect();
    let (mut moves, mut relocating_seen) = (0, 0);
    for (index, shards) in body["routing_table"].as_object().unwrap() {
        for (shard, entry) in shards.as_object().unwrap() {
            let current: HashSet<&str> = entry["current"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|c| c["node"].as_str())
                .collect();
            let desired: HashSet<&str> = entry["desired"]["node_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_str().unwrap())
                .collect();
            assert!(desired.iter().all(|d| ids.contains(d)), "{index} {shard}");
            // A relocating copy is desired on its target, so it is not counted as a move.
            if entry["current"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["state"] == "RELOCATING")
            {
                relocating_seen += 1;
            }
            moves += current.difference(&desired).count();
        }
    }
    assert_eq!(relocating_seen, 4);
    // Copies on a node the desired set does not list: the 6 planned moves and the sources of
    // the 4 relocations (their targets are desired, which is why aperio treats a relocating
    // copy as already arrived).
    assert_eq!(moves, 6 + 4);
}

#[tokio::test]
async fn the_desired_balance_can_be_unavailable() {
    let (app, state) = setup(0, 0);
    for (how, status) in [
        (DesiredBalance::NotFound, 404),
        (DesiredBalance::Forbidden, 403),
    ] {
        state.relocation().set_desired_balance(how);
        assert_eq!(get(&app, "/_internal/desired_balance").await.0, status);
    }
    state
        .relocation()
        .set_desired_balance(DesiredBalance::BadShape);
    let (status, body) = get(&app, "/_internal/desired_balance").await;
    assert_eq!(status, 200);
    assert!(body.get("routing_table").is_none());
}
