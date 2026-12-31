//! Stage 3 and 5 against real Elasticsearch 8 (9201) and 9 (9202) of the dev stack: grid, shards,
//! bulk operations, relocation (error path: the stack has a single node), allocation, and the
//! event stream. Skipped (passes) when nothing listens. Throwaway indices are named
//! `aptest-s3-...` and removed at the start and the end.

mod common;

use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget, WriteMethod};
use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use bytes::Bytes;
use common::sse::Stream;
use common::{Harness, state_with};
use serde_json::{Value, json};

fn reachable(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().expect("addr"),
        Duration::from_millis(500),
    )
    .is_ok()
}

fn es(port: u16) -> (EsClient, BasicAuth) {
    (
        EsClient::new(
            &EsTarget {
                base_url: format!("https://localhost:{port}"),
                insecure: true,
                ca_pem: None,
                client_identity: None,
            },
            ClientOptions::default(),
        )
        .expect("client"),
        BasicAuth::new("elastic", "changeme"),
    )
}

async fn create(client: &EsClient, auth: &BasicAuth, name: &str) {
    client
        .send_write(
            auth,
            WriteMethod::Put,
            &format!("/{}", ap_es::ops::encode_name(name)),
            Some(Bytes::from_static(b"{}")),
            Duration::from_secs(60),
        )
        .await
        .unwrap_or_else(|e| panic!("create {name}: {e}"));
}

async fn remove_all(client: &EsClient, auth: &BasicAuth) {
    // Every throwaway index of earlier runs, by concrete name.
    let listed: Value = client
        .get_json(
            auth,
            "/_cat/indices?format=json&h=index&expand_wildcards=all",
        )
        .await
        .unwrap_or(Value::Null);
    for row in listed.as_array().cloned().unwrap_or_default() {
        let name = row["index"].as_str().unwrap_or_default();
        if name.contains("aptest-s3-") {
            let _ = client
                .send_write(
                    auth,
                    WriteMethod::Delete,
                    &format!("/{}?expand_wildcards=none", ap_es::ops::encode_name(name)),
                    None,
                    Duration::from_secs(60),
                )
                .await;
        }
    }
}

fn ndjson(body: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(body)
        .lines()
        .map(|l| serde_json::from_str(l).expect("ndjson"))
        .collect()
}

async fn run_ops(h: &Harness, action: &str, target: Value, params: Value) -> Value {
    let r = h
        .post(
            "/api/c/real/indices/ops",
            &json!({"action": action, "target": target, "params": params}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{action}: {:?}",
        String::from_utf8_lossy(&r.body)
    );
    let lines = ndjson(&r.body);
    let last = lines.last().expect("lines").clone();
    assert_eq!(last["type"], "result");
    last
}

async fn matched(h: &Harness, prefix: &str) -> u64 {
    h.get(&format!("/api/c/real/indices?q={prefix}&limit=1"))
        .await
        .value()["matched"]
        .as_u64()
        .expect("matched")
}

async fn wait_for(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn check(port: u16) {
    if !reachable(port) {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let (client, auth) = es(port);
    if client.info(&auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    }
    remove_all(&client, &auth).await;

    let config = ap_config::Config::from_toml(&format!(
        "[cache]\nrefresh_interval = \"1s\"\n[[clusters]]\nid = \"real\"\nname = \"Real\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .expect("config");
    let mut h = Harness::new(state_with(config, Arc::new(DevAuthProvider)));
    h.login("elastic", "changeme").await;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    let prefix = format!("aptest-s3-{stamp}");
    let (a, b, c) = (
        format!("{prefix}-a"),
        format!("{prefix}-b"),
        format!("{prefix}-c"),
    );
    let hidden = format!(".{prefix}-hidden");
    for n in [&a, &b, &c, &hidden] {
        create(&client, &auth, n).await;
    }

    // ---- the snapshot sees them (hidden index included)
    wait_for("the new indices in the snapshot", async || {
        matched(&h, &prefix).await == 4
    })
    .await;

    // The dev stack's ES 8 has one node (replicas stay unassigned), ES 9 has four (replicas are
    // placed on another node); the assertions below follow the node count.
    let node_count = h.get("/api/c/real/nodes?limit=1").await.value()["total"]
        .as_u64()
        .expect("node total");
    let multi = node_count > 1;
    if multi {
        wait_for("all replicas started", async || {
            let o = h
                .get(&format!("/api/c/real/overview?q={prefix}&limit=60"))
                .await
                .value();
            let shards = o["shards"].as_array().expect("shards");
            shards.len() == 8 && shards.iter().all(|e| e[3] == 0)
        })
        .await;
    }

    // ---- grid: one primary on a node; the replica is unassigned (pseudo column) on a single
    // node, or started on another node
    let g = h
        .get(&format!("/api/c/real/grid?q={prefix}&limit=50"))
        .await
        .value();
    assert_eq!(g["mode"], "slice");
    let rows = g["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 4);
    let ncols = g["cols"]["names"].as_array().expect("cols").len();
    assert!(
        g["cols"]["names"][ncols - 1].is_null(),
        "pseudo column last"
    );
    let cells = g["cells"].as_array().expect("cells");
    for (r, row) in rows.iter().enumerate() {
        let mine: Vec<&[Value]> = cells.chunks(3).filter(|c| c[0] == r).collect();
        if multi {
            let packed: Vec<u64> = mine.iter().map(|c| c[2].as_u64().expect("v")).collect();
            assert_eq!(
                packed.iter().map(|p| p >> 3).sum::<u64>(),
                2,
                "{}: two shards",
                row["name"]
            );
            assert_eq!(
                packed.iter().filter(|p| *p >> 2 & 1 == 1).count(),
                1,
                "{}: exactly one primary",
                row["name"]
            );
            assert!(
                mine.iter().all(|c| c[1] != (ncols - 1) as u64),
                "{}: nothing unassigned",
                row["name"]
            );
            continue;
        }
        assert_eq!(
            mine.len(),
            2,
            "{}: primary cell and unassigned replica cell",
            row["name"]
        );
        let pseudo = mine
            .iter()
            .find(|c| c[1] == (ncols - 1) as u64)
            .expect("pseudo cell");
        let packed = pseudo[2].as_u64().expect("v");
        assert_eq!(
            (packed >> 3, packed & 3, packed >> 2 & 1),
            (1, 3, 0),
            "unassigned replica"
        );
        let node = mine
            .iter()
            .find(|c| c[1] != (ncols - 1) as u64)
            .expect("node cell");
        assert_eq!(node[2].as_u64().expect("v") >> 3, 1);
        assert_eq!(node[2].as_u64().expect("v") >> 2 & 1, 1, "primary");
    }
    let agg = h
        .get(&format!("/api/c/real/grid?q={prefix}&bucket=2"))
        .await
        .value();
    assert_eq!(agg["mode"], "aggregate");
    assert_eq!(agg["buckets"].as_array().expect("b").len(), 2);
    let total: u64 = agg["tiles"]
        .as_array()
        .expect("t")
        .chunks(7)
        .map(|t| t[2].as_u64().expect("n"))
        .sum();
    assert_eq!(total, 8);

    // ---- overview page: the same four indices, shards as compact arrays
    let o = h
        .get(&format!("/api/c/real/overview?q={prefix}&limit=60"))
        .await
        .value();
    assert_eq!(o["matched"], 4);
    let indices = o["indices"].as_array().expect("indices");
    assert_eq!(indices.len(), 4);
    assert!(!o["nodes"].as_array().expect("nodes").is_empty());
    let shards = o["shards"].as_array().expect("shards");
    assert_eq!(shards.len(), 8);
    for pos in 0..indices.len() as u64 {
        let mine: Vec<&Value> = shards.iter().filter(|e| e[0] == pos).collect();
        assert_eq!(mine.len(), 2, "{}", indices[pos as usize]["name"]);
        // [index_pos, shard, primary, state, node_pos, docs, store, relocating_to_pos]
        assert_eq!(
            (mine[0][1].as_u64(), mine[0][2].as_bool()),
            (Some(0), Some(true))
        );
        assert_eq!(mine[0][3], 0, "started primary");
        assert!(mine[0][4].is_u64() && mine[0][7].is_null());
        assert_eq!(
            (mine[1][1].as_u64(), mine[1][2].as_bool()),
            (Some(0), Some(false))
        );
        if multi {
            assert_eq!(mine[1][3], 0, "started replica");
            assert!(mine[1][4].is_u64() && mine[1][4] != mine[0][4]);
        } else {
            assert_eq!(mine[1][3], 3, "unassigned replica");
            assert!(mine[1][4].is_null() && mine[1][5].is_null());
        }
    }

    // ---- shards of one index
    let s = h
        .get(&format!("/api/c/real/shards?index={a}"))
        .await
        .value();
    let shards = s["shards"].as_array().expect("shards");
    assert_eq!(shards.len(), 2);
    assert!(shards[0]["primary"] == true && shards[0]["node"].is_string());
    assert!(shards[1]["primary"] == false);
    if multi {
        assert!(shards[1]["node"].is_string() && shards[1]["node"] != shards[0]["node"]);
    } else {
        assert!(shards[1]["node"].is_null());
        assert!(shards[1]["unassigned_reason"].is_string());
    }
    let primary_node = shards[0]["node"].as_str().expect("node").to_owned();

    // ---- bulk operations by name
    for (action, params) in [
        ("refresh", json!({})),
        ("flush", json!({})),
        (
            "forcemerge",
            json!({"max_num_segments": 1, "only_expunge_deletes": false}),
        ),
        ("clear_cache", json!({})),
    ] {
        let r = run_ops(&h, action, json!({"names": [a, b, c, hidden]}), params).await;
        assert_eq!(r["done"], 4, "{action}: {r}");
        assert_eq!(r["failed"], json!([]), "{action}");
    }
    // close and open
    let r = run_ops(&h, "close", json!({"names": [a]}), json!({})).await;
    assert_eq!(
        (r["done"].as_u64(), r["failed"].as_array().map(Vec::len)),
        (Some(1), Some(0)),
        "{r}"
    );
    let status = h
        .get(&format!("/api/c/real/indices?q={a}&limit=1"))
        .await
        .value();
    assert_eq!(
        status["rows"][0]["status"], "close",
        "snapshot refreshed right after the op"
    );
    let r = run_ops(&h, "open", json!({"names": [a]}), json!({})).await;
    assert_eq!(r["done"], 1, "{r}");

    // a closed index fails a refresh; the others succeed (bisection); a missing one is a 404
    run_ops(&h, "close", json!({"names": [b]}), json!({})).await;
    let r = run_ops(
        &h,
        "refresh",
        json!({"names": [a, b, c, format!("{prefix}-missing")]}),
        json!({}),
    )
    .await;
    assert_eq!(r["done"], 2, "{r}");
    let failed = r["failed"].as_array().expect("failed");
    assert_eq!(failed.len(), 2, "{r}");
    let by_name = |n: &str| failed.iter().find(|f| f["index"] == n).cloned().expect(n);
    assert_eq!(by_name(&b)["status"], 400, "closed index: {r}");
    assert_eq!(by_name(&format!("{prefix}-missing"))["status"], 404);
    run_ops(&h, "open", json!({"names": [b]}), json!({})).await;

    // ---- relocation to the node the shard is already on: ES refuses (also on a multi-node
    // cluster); the refusal arrives as an ES error
    let r = h
        .post(
            "/api/c/real/shards/relocate",
            &json!({"index": a, "shard": 0, "from_node": primary_node, "to_node": primary_node}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    let r = h
        .post(
            "/api/c/real/shards/relocate",
            &json!({"index": a, "shard": 0, "from_node": primary_node, "to_node": "no-such-node"}),
        )
        .await;
    assert!(
        r.status.is_client_error(),
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.error_kind(), "es_error");
    assert!(r.value()["error"]["es"]["type"].is_string());

    // ---- allocation: set, read back, restore the previous value
    let before = h.get("/api/c/real/allocation").await.value();
    assert!(before["effective"].is_string());
    let previous = before["persistent"].clone();
    let put = |value: Value| {
        let h = &h;
        async move {
            h.raw(
                axum::http::Method::PUT,
                "/api/c/real/allocation",
                Some(serde_json::to_vec(&json!({"enable": value})).expect("json")),
                &[
                    ("x-requested-with", "aperio"),
                    ("content-type", "application/json"),
                    (
                        "cookie",
                        &format!("ap_session={}", h.cookie.clone().expect("cookie")),
                    ),
                ],
            )
            .await
        }
    };
    let r = put(json!("primaries")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    let after = h.get("/api/c/real/allocation").await.value();
    let restore = put(previous.clone()).await;
    assert_eq!(after["persistent"], "primaries");
    assert_eq!(after["effective"], "primaries");
    assert_eq!(restore.status, StatusCode::OK);
    assert_eq!(
        h.get("/api/c/real/allocation").await.value()["persistent"],
        previous
    );

    // ---- events on a real cluster: a new index is announced within a refresh interval
    let mut stream = Stream::open_cluster(&h, "real", None, &[]).await;
    assert_eq!(stream.status, StatusCode::OK);
    assert_eq!(
        stream
            .next(Duration::from_secs(3))
            .await
            .expect("hello")
            .event,
        "hello"
    );
    let d = format!("{prefix}-d");
    create(&client, &auth, &d).await;
    let mut seen = false;
    for _ in 0..4 {
        let frames = stream.until("change", Duration::from_secs(6)).await;
        let change = frames.last().expect("change");
        if change.data["events"]
            .as_array()
            .expect("events")
            .iter()
            .any(|e| e["kind"] == "index_added" && e["name"] == d.as_str())
        {
            seen = true;
            break;
        }
    }
    assert!(seen, "index_added for the new index");

    // ---- delete by filter with the expected count (the hidden one is part of it)
    let count = matched(&h, &prefix).await;
    assert_eq!(count, 5);
    let r = h
        .post(
            "/api/c/real/indices/ops",
            &json!({"action": "delete", "target": {"filter": {"q": prefix}, "expected_count": count + 1}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = run_ops(
        &h,
        "delete",
        json!({"filter": {"q": prefix}, "expected_count": count}),
        json!({}),
    )
    .await;
    assert_eq!(r["done"], 5, "{r}");
    assert_eq!(r["failed"], json!([]));
    assert_eq!(matched(&h, &prefix).await, 0);
    let mut deleted_seen = false;
    for _ in 0..4 {
        let Some(f) = stream.next_event(Duration::from_secs(6)).await else {
            break;
        };
        if f.event == "change"
            && f.data["events"]
                .as_array()
                .expect("events")
                .iter()
                .any(|e| e["kind"] == "index_deleted")
        {
            deleted_seen = true;
            break;
        }
    }
    assert!(deleted_seen, "index_deleted events after the bulk delete");
    drop(stream);
    remove_all(&client, &auth).await;
}

#[tokio::test]
async fn es8_stage3_and_events() {
    check(9201).await;
}

#[tokio::test]
async fn es9_stage3_and_events() {
    check(9202).await;
}
