//! Shard-state and node filters of the overview against real Elasticsearch 8 (9201) and 9 (9202)
//! of the dev stack. Read only: no index is created and no shard is moved. Skipped (passes) when
//! nothing listens.

mod common;

use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use common::{Harness, state_with};

fn reachable(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().expect("addr"),
        Duration::from_millis(500),
    )
    .is_ok()
}

async fn check(port: u16) {
    if !reachable(port) {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let config = ap_config::Config::from_toml(&format!(
        "[cache]\nrefresh_interval = \"1s\"\n[[clusters]]\nid = \"real\"\nname = \"Real\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .expect("config");
    let mut h = Harness::new(state_with(config, Arc::new(DevAuthProvider)));
    h.login("elastic", "changeme").await;
    let probe = h.get("/api/c/real/summary").await;
    if probe.status != StatusCode::OK {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    }
    let summary = probe.value();
    let healthy = summary["counts"]["unassigned"].as_u64() == Some(0)
        && summary["counts"]["relocating"].as_u64() == Some(0)
        && summary["counts"]["initializing"].as_u64() == Some(0);

    let all = h.get("/api/c/real/overview?limit=60").await.value();
    let nodes = all["nodes"].as_array().expect("nodes").len();
    assert!(nodes >= 1);
    assert_eq!(all["hidden_node_shards"], 0);

    // a node name that exists nowhere: no node rows, indices stay, assigned shards are hidden
    let none = h
        .get("/api/c/real/overview?limit=60&node=zz-no-such-node")
        .await
        .value();
    assert!(none["nodes"].as_array().expect("nodes").is_empty());
    assert_eq!(none["matched"], all["matched"]);
    assert_eq!(
        none["shards"].as_array().expect("s").len() as u64
            + none["hidden_node_shards"].as_u64().expect("hidden"),
        all["shards"].as_array().expect("s").len() as u64
    );

    // all three endpoints take the filter and agree
    for states in ["unassigned", "relocating", "initializing", "started"] {
        let list = h
            .get(&format!("/api/c/real/indices?shard_state={states}&limit=1"))
            .await
            .value();
        let o = h
            .get(&format!(
                "/api/c/real/overview?shard_state={states}&limit=1"
            ))
            .await
            .value();
        let g = h
            .get(&format!("/api/c/real/grid?shard_state={states}&limit=1"))
            .await
            .value();
        assert_eq!(list["matched"], o["matched"], "{states}");
        assert_eq!(list["matched"], g["matched"], "{states}");
        if healthy && states != "started" {
            assert_eq!(list["matched"], 0, "{states} on a healthy cluster");
        }
    }
    let r = h.get("/api/c/real/overview?shard_state=bogus").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Capability, not stack: dedicated warm nodes whose names say so (the filter is a name filter).
    let cat = common::cat_nodes(port).await;
    let warm_named: Vec<&(String, String)> =
        cat.iter().filter(|(n, _)| n.contains("warm")).collect();
    let dedicated_warm = common::dedicated_tier_nodes(&cat, 'w');
    if warm_named.is_empty() || warm_named.len() != dedicated_warm {
        eprintln!("NOTE: no dedicated warm nodes named warm*: the node filter checks are skipped");
    } else {
        // the cluster has hot, warm, and cold tiers
        let warm = h.get("/api/c/real/overview?node=warm").await.value();
        let rows = warm["nodes"].as_array().expect("nodes");
        assert_eq!(rows.len(), warm_named.len(), "{rows:?}");
        assert!(warm["hidden_node_shards"].as_u64().expect("hidden") > 0);
        assert!(
            warm["shards"]
                .as_array()
                .expect("s")
                .iter()
                .all(|s| s[3] == 3
                    || s[4].as_u64().is_some_and(|p| p < warm_named.len() as u64)
                    || s[4].is_null())
        );
    }
}

#[tokio::test]
async fn es8_filters() {
    check(9201).await;
}

#[tokio::test]
async fn es9_filters() {
    check(9202).await;
}
