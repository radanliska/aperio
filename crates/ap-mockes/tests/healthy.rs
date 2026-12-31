//! `--healthy`: every shard is started and the health sources agree on green.

use ap_mockes::generator::{GenOptions, ShardState, generate};
use ap_mockes::server::relocation::{seed_relocations, settle};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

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

#[tokio::test]
async fn healthy_cluster_is_green_in_every_source() {
    let mut cluster = generate(&GenOptions {
        indices: 5000,
        nodes: 24,
        seed: 3,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    let before = cluster.counts();
    assert!(
        before.unassigned > 0 && before.relocating + before.initializing > 0,
        "the default data must have something to repair"
    );
    ap_mockes::dated::add_dated_streams(&mut cluster, false);
    cluster.make_healthy();
    let counts = cluster.counts();
    assert_eq!(
        (counts.unassigned, counts.relocating, counts.initializing),
        (0, 0, 0)
    );
    assert!(
        cluster
            .shards
            .iter()
            .all(|s| s.state == ShardState::Started)
    );
    // No node holds two copies of one shard.
    for pair in cluster.shards.windows(2) {
        if pair[0].index == pair[1].index && pair[0].shard == pair[1].shard {
            assert_ne!(pair[0].node, pair[1].node);
        }
    }

    let app = app(AppState::new(cluster, None));
    let (_, h) = get(&app, "/_cluster/health").await;
    assert_eq!(h["status"], "green");
    for key in [
        "unassigned_shards",
        "relocating_shards",
        "initializing_shards",
    ] {
        assert_eq!(h[key], 0, "{key}");
    }
    let (_, indices) = get(&app, "/_cat/indices?format=json&h=index,health").await;
    // Closed indices have no health.
    let rows = indices.as_array().unwrap();
    assert!(
        rows.iter()
            .all(|r| r["health"].is_null() || r["health"] == "green")
    );
    assert!(rows.iter().filter(|r| r["health"] == "green").count() > 4000);
    let (_, shards) = get(&app, "/_cat/shards?format=json&h=index,state").await;
    assert!(
        shards
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["state"] == "STARTED")
    );
}

#[test]
fn healthy_contradicts_broken_on_the_command_line() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ap-mockes"))
        .args(["--healthy", "--broken"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be used with"));
}

#[tokio::test]
async fn healthy_cluster_with_relocations_stays_green() {
    let mut cluster = generate(&GenOptions {
        indices: 2000,
        nodes: 12,
        seed: 3,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    cluster.make_healthy();
    settle(&mut cluster);
    assert_eq!(seed_relocations(&mut cluster, 40), 40);
    let app = app(AppState::new(cluster, None));
    let (_, h) = get(&app, "/_cluster/health").await;
    assert_eq!(h["status"], "green");
    assert_eq!(h["relocating_shards"], 40);
    assert_eq!(h["unassigned_shards"], 0);
    assert_eq!(h["initializing_shards"], 0);
}
