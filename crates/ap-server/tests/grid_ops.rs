//! Stage 3 end to end against an in-process mock: grid, shards, bulk operations, relocation,
//! allocation.

mod common;

use ap_mockes::generator::{Cluster, NO_NODE};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Harness, start_mock_state};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn logged_in(
    indices: usize,
    nodes: usize,
) -> (Harness, std::sync::Arc<ap_mockes::server::AppState>) {
    let (url, mock) = start_mock_state(indices, nodes, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "x").await;
    (h, mock)
}

fn ndjson(body: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(body)
        .lines()
        .map(|l| serde_json::from_str(l).expect("ndjson line"))
        .collect()
}

fn result_of(lines: &[Value]) -> &Value {
    let last = lines.last().expect("lines");
    assert_eq!(last["type"], "result", "{lines:?}");
    last
}

async fn indices_count(h: &Harness) -> u64 {
    h.get("/api/c/mock/summary").await.value()["counts"]["indices"]
        .as_u64()
        .expect("count")
}

fn names_of(window: &Value) -> Vec<String> {
    window["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["name"].as_str().expect("name").to_owned())
        .collect()
}

// ---------------------------------------------------------------- grid

#[tokio::test]
async fn grid_slice_matches_the_index_list_and_the_mock() {
    let (h, mock) = logged_in(300, 12).await;
    let cluster = mock.snapshot();

    let list = h
        .get("/api/c/mock/indices?sort=store&dir=desc&limit=40&offset=10&health=green")
        .await
        .value();
    let grid = h
        .get("/api/c/mock/grid?sort=store&dir=desc&limit=40&offset=10&health=green")
        .await;
    assert_eq!(grid.status, StatusCode::OK);
    assert_eq!(grid.header("cache-control"), Some("private, no-cache"));
    let g = grid.value();
    assert_eq!(g["mode"], "slice");
    assert_eq!(g["matched"], list["matched"]);
    assert_eq!(g["total"], 300);
    let rows = names_of(&g);
    assert_eq!(rows, names_of(&list), "grid rows are the list rows");
    assert_eq!(g["cols"]["total"], 13, "12 nodes plus the pseudo column");
    let cols = g["cols"]["names"].as_array().expect("cols");
    assert_eq!(cols.len(), 13);
    assert!(cols[12].is_null());
    let mut sorted: Vec<String> = cols[..12]
        .iter()
        .map(|c| c.as_str().expect("node").to_lowercase())
        .collect();
    let copy = sorted.clone();
    sorted.sort();
    assert_eq!(sorted, copy, "node columns are sorted by name");

    // every cell agrees with the mock's shard table
    let cells = g["cells"].as_array().expect("cells");
    assert_eq!(cells.len() % 3, 0);
    let mut total = 0u64;
    for c in cells.chunks(3) {
        let (r, col, packed) = (
            c[0].as_u64().expect("r") as usize,
            c[1].as_u64().expect("c") as usize,
            c[2].as_u64().expect("v"),
        );
        let id = cluster.find_index(&rows[r]).expect("index");
        let count = packed >> 3;
        total += count;
        let expected = cluster
            .index_shards(id)
            .filter(|&p| {
                let node = cluster.shards[p].node;
                match cols[col].as_str() {
                    Some(name) => node != NO_NODE && cluster.nodes[node as usize].name == name,
                    None => node == NO_NODE,
                }
            })
            .count() as u64;
        assert_eq!(count, expected, "cell ({}, {col})", rows[r]);
    }
    let in_window: usize = rows
        .iter()
        .map(|n| {
            cluster
                .index_shards(cluster.find_index(n).expect("index"))
                .len()
        })
        .sum();
    assert_eq!(total as usize, in_window);

    // ETag: same request -> 304, new snapshot or other query -> new tag
    let tag = grid.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/grid?sort=store&dir=desc&limit=40&offset=10&health=green",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
}

#[tokio::test]
async fn grid_aggregate_adds_up() {
    let (h, mock) = logged_in(300, 12).await;
    let cluster = mock.snapshot();
    let g = h
        .get("/api/c/mock/grid?bucket=40&node_bucket=5")
        .await
        .value();
    assert_eq!(g["mode"], "aggregate");
    assert_eq!(g["bucket"], 40);
    assert_eq!(
        g["cols"]["total"], 4,
        "3 node groups plus the pseudo column"
    );
    assert_eq!(g["cols"]["node_bucket"], 5);
    let buckets = g["buckets"].as_array().expect("buckets");
    assert_eq!(buckets.len(), 8);
    assert_eq!(
        buckets
            .iter()
            .map(|b| b["count"].as_u64().expect("c"))
            .sum::<u64>(),
        300
    );
    let tiles = g["tiles"].as_array().expect("tiles");
    assert_eq!(tiles.len() % 7, 0);
    let total: u64 = tiles.chunks(7).map(|t| t[2].as_u64().expect("total")).sum();
    assert_eq!(total as usize, cluster.shards.len());
    let unassigned: u64 = tiles.chunks(7).map(|t| t[5].as_u64().expect("u")).sum();
    assert_eq!(unassigned, cluster.counts().unassigned);
    let relocating: u64 = tiles.chunks(7).map(|t| t[3].as_u64().expect("r")).sum();
    assert_eq!(relocating, cluster.counts().relocating);
    // the pseudo column holds exactly the unassigned shards
    let in_pseudo: u64 = tiles
        .chunks(7)
        .filter(|t| t[1] == 3)
        .map(|t| t[2].as_u64().expect("t"))
        .sum();
    assert_eq!(in_pseudo, cluster.counts().unassigned);

    // a window of buckets
    let w = h
        .get("/api/c/mock/grid?bucket=40&offset=6&limit=5")
        .await
        .value();
    assert_eq!(w["buckets"].as_array().expect("b").len(), 2);
    assert_eq!(w["offset"], 6);
}

#[tokio::test]
async fn grid_and_shards_validate_input() {
    let (h, _) = logged_in(50, 4).await;
    for q in [
        "bucket=0",
        "bucket=100001",
        "node_bucket=0",
        "node_bucket=1001",
        "sort=nope",
        "health=blue",
        "offset=abc",
    ] {
        let r = h.get(&format!("/api/c/mock/grid?{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(r.error_kind(), "bad_request");
    }
    assert_eq!(
        h.get("/api/c/mock/shards").await.status,
        StatusCode::BAD_REQUEST
    );
    let r = h.get("/api/c/mock/shards?index=does-not-exist").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // sessions are required
    let anon = Harness::dev(&h.state.config.clusters[0].url, "");
    assert_eq!(
        anon.get("/api/c/mock/grid").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        anon.get("/api/c/mock/shards?index=x").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn shards_of_an_index() {
    let (h, mock) = logged_in(100, 8).await;
    let cluster = mock.snapshot();
    let id = (0..cluster.indices.len() as u32)
        .find(|&i| cluster.index_shards(i).len() >= 4)
        .expect("index with shards");
    let name = cluster.indices[id as usize].name.clone();
    let r = h.get(&format!("/api/c/mock/shards?index={name}")).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    assert_eq!(v["index"], name.as_str());
    let shards = v["shards"].as_array().expect("shards");
    assert_eq!(shards.len(), cluster.index_shards(id).len());
    for (row, p) in shards.iter().zip(cluster.index_shards(id)) {
        let s = &cluster.shards[p];
        assert_eq!(row["shard"], u64::from(s.shard));
        assert_eq!(row["primary"], s.primary);
        assert_eq!(row["state"], s.state.as_str());
        match s.node {
            NO_NODE => assert!(row["node"].is_null()),
            n => assert_eq!(row["node"], cluster.nodes[n as usize].name.as_str()),
        }
    }
    assert!(r.header("etag").is_some());
}

#[tokio::test]
async fn overview_page_matches_the_index_list_and_the_mock() {
    let (h, mock) = logged_in(300, 12).await;
    let cluster = mock.snapshot();
    let query = "sort=store&dir=desc&limit=25&offset=10&health=green";

    let list = h.get(&format!("/api/c/mock/indices?{query}")).await.value();
    let r = h.get(&format!("/api/c/mock/overview?{query}")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("cache-control"), Some("private, no-cache"));
    let o = r.value();
    assert_eq!(o["total"], 300);
    assert_eq!(o["matched"], list["matched"]);
    assert_eq!(o["offset"], 10);
    let names: Vec<String> = o["indices"]
        .as_array()
        .expect("indices")
        .iter()
        .map(|i| i["name"].as_str().expect("name").to_owned())
        .collect();
    assert_eq!(names, names_of(&list), "the page is the list window");
    assert_eq!(names.len(), 25);

    // every node, sorted by name (case-insensitive)
    let nodes = o["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 12);
    let lc: Vec<String> = nodes
        .iter()
        .map(|n| n["name"].as_str().expect("n").to_lowercase())
        .collect();
    let mut sorted = lc.clone();
    sorted.sort();
    assert_eq!(lc, sorted);
    assert!(nodes.iter().any(|n| n["master"] == true));

    // every shard agrees with the mock's shard table
    let shards = o["shards"].as_array().expect("shards");
    let mut expected_total = 0usize;
    for n in &names {
        expected_total += cluster
            .index_shards(cluster.find_index(n).expect("index"))
            .len();
    }
    assert_eq!(shards.len(), expected_total);
    for sh in shards {
        let sh = sh.as_array().expect("compact entry");
        assert_eq!(sh.len(), 8);
        let name = &names[sh[0].as_u64().expect("index pos") as usize];
        let id = cluster.find_index(name).expect("index");
        let number = sh[1].as_u64().expect("shard") as u16;
        let primary = sh[2].as_bool().expect("primary");
        let node_pos = sh[4].as_u64();
        let found = cluster.index_shards(id).any(|p| {
            let s = &cluster.shards[p];
            let same_node = match node_pos {
                Some(pos) => {
                    s.node != NO_NODE
                        && cluster.nodes[s.node as usize].name
                            == nodes[pos as usize]["name"].as_str().expect("node")
                }
                None => s.node == NO_NODE,
            };
            s.shard == number && s.primary == primary && same_node
        });
        assert!(
            found,
            "{name} shard {number} (primary {primary}) on {node_pos:?}"
        );
        let state = sh[3].as_u64().expect("state");
        assert!(state <= 3);
        assert!(
            state != 3 || node_pos.is_none(),
            "an unassigned shard has no node"
        );
    }

    // ETag: same request -> 304, other query -> another tag
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            &format!("/api/c/mock/overview?{query}"),
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
    let other = h.get("/api/c/mock/overview?limit=25&offset=0").await;
    assert_ne!(other.header("etag"), Some(tag.as_str()));
}

#[tokio::test]
async fn overview_defaults_caps_and_validation() {
    let (h, _) = logged_in(150, 6).await;
    let o = h.get("/api/c/mock/overview").await.value();
    assert_eq!(
        o["indices"].as_array().expect("i").len(),
        20,
        "default limit"
    );
    let o = h.get("/api/c/mock/overview?limit=500").await.value();
    assert_eq!(
        o["indices"].as_array().expect("i").len(),
        60,
        "capped at 60"
    );
    let o = h
        .get("/api/c/mock/overview?offset=149&limit=60")
        .await
        .value();
    assert_eq!(o["indices"].as_array().expect("i").len(), 1);
    let o = h.get("/api/c/mock/overview?offset=9999").await.value();
    assert!(o["indices"].as_array().expect("i").is_empty());
    assert!(o["shards"].as_array().expect("s").is_empty());
    assert_eq!(o["matched"], 150);
    // the same filter semantics as the list: a glob over the whole name
    let list = h.get("/api/c/mock/indices?q=*a*&limit=500").await.value();
    let o = h.get("/api/c/mock/overview?q=*a*&limit=60").await.value();
    assert_eq!(o["matched"], list["matched"]);

    for q in [
        "sort=nope",
        "dir=up",
        "health=blue",
        "status=ajar",
        "offset=abc",
        "limit=-1",
    ] {
        let r = h.get(&format!("/api/c/mock/overview?{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(r.error_kind(), "bad_request", "{q}");
    }
    let anon = Harness::dev(&h.state.config.clusters[0].url, "");
    assert_eq!(
        anon.get("/api/c/mock/overview").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.get("/api/c/unknown/overview").await.status,
        StatusCode::NOT_FOUND
    );
}

// ---------------------------------------------------------------- bulk operations

#[tokio::test]
async fn ops_on_names_stream_ndjson_and_refresh_the_snapshot() {
    let (h, _mock) = logged_in(120, 6).await;
    let before = indices_count(&h).await;
    let list = h.get("/api/c/mock/indices?limit=3").await.value();
    let names = names_of(&list);
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "delete", "target": {"names": names}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-type"), Some("application/x-ndjson"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert_eq!(r.header("x-accel-buffering"), Some("no"));
    let lines = ndjson(&r.body);
    assert_eq!(lines[0]["type"], "progress");
    assert_eq!(lines[0]["total"], 3);
    let result = result_of(&lines);
    assert_eq!(result["done"], 3);
    assert_eq!(result["failed"], json!([]));
    // no waiting for the refresh interval: the snapshot was invalidated
    assert_eq!(indices_count(&h).await, before - 3);
}

#[tokio::test]
async fn ops_with_a_filter_need_the_exact_count() {
    let (h, mock) = logged_in(200, 6).await;
    let q = "logs";
    let matched = h
        .get(&format!("/api/c/mock/indices?q={q}&limit=1"))
        .await
        .value()["matched"]
        .as_u64()
        .expect("matched");
    assert!(matched > 3, "the mock has logs indices");
    mock.faults().clear_log();

    // wrong count: 409, nothing sent to ES
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "close", "target": {"filter": {"q": q}, "expected_count": matched + 1}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.error_kind(), "conflict");
    assert!(mock.faults().write_requests().is_empty());

    // missing expected_count is a malformed body
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "close", "target": {"filter": {"q": q}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(mock.faults().write_requests().is_empty());

    // the right count closes exactly those
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "close", "target": {"filter": {"q": q}, "expected_count": matched}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let lines = ndjson(&r.body);
    let result = result_of(&lines);
    assert_eq!(result["done"], matched);
    assert_eq!(result["failed"], json!([]));
    let closed = h
        .get(&format!("/api/c/mock/indices?q={q}&status=close&limit=1"))
        .await
        .value()["matched"]
        .as_u64()
        .expect("matched");
    assert_eq!(closed, matched);
    // every write was a concrete, comma-joined list: no wildcard ever left the server
    for w in mock.faults().write_requests() {
        assert!(!w.contains('*') && !w.contains("_all"), "{w}");
    }

    // an empty filter result is not an operation
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "delete", "target": {"filter": {"q": "no-such-index-xyz"}, "expected_count": 0}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn ops_refuse_anything_that_could_be_a_wildcard() {
    let (h, mock) = logged_in(60, 4).await;
    mock.faults().clear_log();
    for bad in [
        json!(["*"]),
        json!(["logs-*"]),
        json!(["a,b"]),
        json!(["_all"]),
        json!(["-logs"]),
        json!(["fine", "bad name"]),
        json!(["?"]),
        json!([""]),
        json!(["."]),
        json!([]),
    ] {
        for action in ["delete", "close", "open", "refresh"] {
            let r = h
                .post(
                    "/api/c/mock/indices/ops",
                    &json!({"action": action, "target": {"names": bad}}),
                )
                .await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{action} {bad}");
            assert_eq!(r.error_kind(), "bad_request");
        }
    }
    // too many names
    let many: Vec<String> = (0..1001).map(|i| format!("idx-{i}")).collect();
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "delete", "target": {"names": many}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // bad params
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "delete", "target": {"names": ["a"]}, "params": {"max_num_segments": 1}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": {"max_num_segments": 0}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "explode", "target": {"names": ["a"]}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        mock.faults().write_requests().is_empty(),
        "nothing reached Elasticsearch: {:?}",
        mock.faults().write_requests()
    );
}

#[tokio::test]
async fn ops_need_csrf_and_a_session() {
    let (h, mock) = logged_in(30, 3).await;
    mock.faults().clear_log();
    let body =
        serde_json::to_vec(&json!({"action": "delete", "target": {"names": ["a"]}})).expect("json");
    let cookie = format!("ap_session={}", h.cookie.clone().expect("cookie"));
    for (path, method) in [
        ("/api/c/mock/indices/ops", Method::POST),
        ("/api/c/mock/shards/relocate", Method::POST),
        ("/api/c/mock/allocation", Method::PUT),
    ] {
        let r = h
            .raw(
                method.clone(),
                path,
                Some(body.clone()),
                &[("cookie", &cookie), ("content-type", "application/json")],
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::FORBIDDEN,
            "{path} without CSRF header"
        );
        let r = h
            .raw(
                method,
                path,
                Some(body.clone()),
                &[
                    ("x-requested-with", "aperio"),
                    ("content-type", "application/json"),
                ],
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path} without session");
    }
    assert!(mock.faults().write_requests().is_empty());
}

#[tokio::test]
async fn ops_isolate_failing_indices_by_bisection() {
    let (h, mock) = logged_in(80, 6).await;
    let names: Vec<String> = ["a", "b", "c", "d", "e", "f", "g", "h"]
        .iter()
        .map(|s| format!("probe-{s}"))
        .collect();
    mock.mutate(|c| {
        for n in &names {
            c.add_index(n, 1, 0);
        }
        c.add_index("probe-secret-x", 1, 0);
    });
    mock.faults().forbid_indices_containing(Some("secret"));
    mock.faults().clear_log();
    let mut all = names.clone();
    all.insert(3, "probe-secret-x".to_owned());
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "refresh", "target": {"names": all}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let lines = ndjson(&r.body);
    let result = result_of(&lines);
    assert_eq!(result["done"], 8);
    let failed = result["failed"].as_array().expect("failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["index"], "probe-secret-x");
    assert_eq!(failed[0]["status"], 403);
    assert!(
        failed[0]["reason"]
            .as_str()
            .expect("reason")
            .contains("Insufficient permissions")
    );
    // a handful of requests, not one per index
    let writes = mock.faults().write_requests().len();
    assert!((2..=12).contains(&writes), "{writes} requests");
    // progress lines count both outcomes
    let last_progress = lines
        .iter()
        .rev()
        .find(|l| l["type"] == "progress")
        .expect("progress");
    assert_eq!(last_progress["done"], 8);
    assert_eq!(last_progress["failed"], 1);
    assert_eq!(last_progress["total"], 9);
}

#[tokio::test]
async fn ops_report_unknown_indices_per_index() {
    let (h, _mock) = logged_in(60, 4).await;
    let list = h.get("/api/c/mock/indices?limit=2").await.value();
    let mut names = names_of(&list);
    names.push("not-an-index".to_owned());
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "flush", "target": {"names": names}}),
        )
        .await;
    let lines = ndjson(&r.body);
    let result = result_of(&lines);
    assert_eq!(result["done"], 2);
    assert_eq!(result["failed"].as_array().expect("failed").len(), 1);
    assert_eq!(result["failed"][0]["index"], "not-an-index");
    assert_eq!(result["failed"][0]["status"], 404);
}

#[tokio::test]
async fn ops_abort_when_the_cluster_is_down() {
    let (h, mock) = logged_in(60, 4).await;
    mock.mutate(|c| {
        for i in 0..40 {
            c.add_index(&format!("{}-{i:03}", "n".repeat(200)), 1, 0);
        }
    });
    let list = mock.snapshot();
    let names: Vec<String> = list
        .indices
        .iter()
        .filter(|i| i.name.starts_with("nnnn"))
        .map(|i| i.name.clone())
        .collect();
    mock.faults().set_unavailable(true);
    mock.faults().clear_log();
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "refresh", "target": {"names": names}}),
        )
        .await;
    let lines = ndjson(&r.body);
    let result = result_of(&lines);
    assert_eq!(result["done"], 0);
    // every index is accounted for, and ES was not hammered with all the batches
    assert_eq!(result["failed"].as_array().expect("failed").len(), 40);
    assert!(
        mock.faults().write_requests().len() < 40 / 4,
        "stopped early: {} requests",
        mock.faults().write_requests().len()
    );
}

#[tokio::test]
async fn no_new_batches_start_after_the_client_disconnects() {
    let (h, mock) = logged_in(60, 4).await;
    mock.mutate(|c| {
        for i in 0..120 {
            c.add_index(&format!("{}-{i:03}", "q".repeat(180)), 1, 0);
        }
    });
    let names: Vec<String> = mock
        .snapshot()
        .indices
        .iter()
        .filter(|i| i.name.starts_with("qqqq"))
        .map(|i| i.name.clone())
        .collect();
    // ~190 bytes each, 3.5 KB per batch: about 6 names per batch, 20 batches
    mock.faults()
        .set_delay(std::time::Duration::from_millis(300));
    mock.faults().clear_log();
    let body = serde_json::to_vec(&json!({"action": "refresh", "target": {"names": names}}))
        .expect("json");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/c/mock/indices/ops")
        .header("x-requested-with", "aperio")
        .header("content-type", "application/json")
        .header(
            "cookie",
            format!("ap_session={}", h.cookie.clone().expect("cookie")),
        )
        .body(Body::from(body))
        .expect("request");
    let response = h.app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let first = body.frame().await.expect("frame").expect("ok");
    assert!(
        first
            .data_ref()
            .expect("data")
            .starts_with(b"{\"type\":\"progress\"")
    );
    drop(body); // the client goes away
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let writes = mock.faults().write_requests().len();
    assert!(
        (1..=6).contains(&writes),
        "only the batches already in flight finished, got {writes} of ~20"
    );
}

#[tokio::test]
async fn forcemerge_and_clear_cache_reach_the_right_endpoints() {
    let (h, mock) = logged_in(40, 4).await;
    let names = names_of(&h.get("/api/c/mock/indices?limit=2").await.value());
    mock.faults().clear_log();
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "forcemerge", "target": {"names": names},
                    "params": {"max_num_segments": 1, "only_expunge_deletes": true}}),
        )
        .await;
    assert_eq!(result_of(&ndjson(&r.body))["done"], 2);
    let r = h
        .post(
            "/api/c/mock/indices/ops",
            &json!({"action": "clear_cache", "target": {"names": names}}),
        )
        .await;
    assert_eq!(result_of(&ndjson(&r.body))["done"], 2);
    let writes = mock.faults().write_requests();
    assert!(writes[0].ends_with("/_forcemerge"), "{writes:?}");
    assert!(writes[1].ends_with("/_cache/clear"), "{writes:?}");
}

// ---------------------------------------------------------------- relocation and allocation

#[tokio::test]
async fn relocate_moves_a_shard_and_the_grid_follows() {
    let (h, mock) = logged_in(60, 8).await;
    let cluster = mock.snapshot();
    let id = (0..cluster.indices.len() as u32)
        .find(|&i| {
            let r = cluster.index_shards(i);
            !r.is_empty()
                && cluster.shards[r.start].node != NO_NODE
                && cluster.shards[r.start].state == ap_mockes::generator::ShardState::Started
        })
        .expect("index");
    let s = cluster.shards[cluster.index_shards(id).start];
    let index = cluster.indices[id as usize].name.clone();
    let from = cluster.nodes[s.node as usize].name.clone();
    let to = (0..cluster.nodes.len() as u32)
        .find(|&n| {
            cluster.nodes[n as usize].is_data()
                && cluster
                    .index_shards(id)
                    .all(|p| cluster.shards[p].node != n)
        })
        .map(|n| cluster.nodes[n as usize].name.clone())
        .expect("free data node");
    let r = h
        .post(
            "/api/c/mock/shards/relocate",
            &json!({"index": index, "shard": s.shard, "from_node": from, "to_node": to}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value(), json!({"acknowledged": true}));
    // invalidated: the shards listing shows the new node right away
    let shards = h
        .get(&format!("/api/c/mock/shards?index={index}"))
        .await
        .value();
    let moved = shards["shards"]
        .as_array()
        .expect("shards")
        .iter()
        .find(|x| x["shard"] == u64::from(s.shard) && x["primary"] == s.primary)
        .expect("shard");
    assert_eq!(moved["node"], to.as_str());

    // ES refusal passes through with its status and the error envelope
    let r = h
        .post(
            "/api/c/mock/shards/relocate",
            &json!({"index": index, "shard": s.shard, "from_node": to, "to_node": to}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post(
            "/api/c/mock/shards/relocate",
            &json!({"index": index, "shard": s.shard, "from_node": from, "to_node": "no-such-node"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "es_error");
    assert!(r.value()["error"]["es"]["reason"].as_str().is_some());
    // local validation
    for bad in [
        json!({"index": "*", "shard": 0, "from_node": "a", "to_node": "b"}),
        json!({"index": "x", "shard": 0, "from_node": "a", "to_node": "a"}),
        json!({"index": "x", "shard": 0, "from_node": "", "to_node": "b"}),
        json!({"index": "x", "from_node": "a", "to_node": "b"}),
    ] {
        assert_eq!(
            h.post("/api/c/mock/shards/relocate", &bad).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
}

async fn put(h: &Harness, path: &str, body: &Value) -> common::Resp {
    h.raw(
        Method::PUT,
        &format!("{}{path}", h.prefix),
        Some(serde_json::to_vec(body).expect("json")),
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

#[tokio::test]
async fn allocation_can_be_read_set_and_reset() {
    let (h, _mock) = logged_in(30, 3).await;
    let v = h.get("/api/c/mock/allocation").await.value();
    assert_eq!(v["effective"], "all");
    assert_eq!(v["persistent"], Value::Null);
    assert_eq!(v["default"], "all");

    let v = put(&h, "/api/c/mock/allocation", &json!({"enable": "none"}))
        .await
        .value();
    assert_eq!(v["effective"], "none");
    assert_eq!(v["persistent"], "none");
    assert_eq!(
        h.get("/api/c/mock/allocation").await.value()["effective"],
        "none"
    );

    let v = put(
        &h,
        "/api/c/mock/allocation",
        &json!({"enable": "primaries"}),
    )
    .await
    .value();
    assert_eq!(v["persistent"], "primaries");

    let v = put(&h, "/api/c/mock/allocation", &json!({"enable": null}))
        .await
        .value();
    assert_eq!(v["persistent"], Value::Null);
    assert_eq!(v["effective"], "all");

    for bad in [
        json!({}),
        json!({"enable": "everything"}),
        json!({"enable": 1}),
        json!({"enable": "all", "extra": 1}),
        json!([]),
    ] {
        let r = put(&h, "/api/c/mock/allocation", &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(
        h.get("/api/c/mock/allocation").await.value()["effective"],
        "all"
    );
}

#[tokio::test]
async fn an_index_called_ops_is_still_readable() {
    let (h, mock) = logged_in(30, 3).await;
    mock.mutate(|c| {
        c.add_index("ops", 1, 0);
    });
    h.get("/api/c/mock/summary").await; // make sure a session cache exists
    let r = h.get("/api/c/mock/indices/ops").await;
    // the detail endpoint answers for the index named "ops" (not a 405 from the bulk route)
    assert_ne!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_ne!(
        r.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
}

// ---------------------------------------------------------------- shard-state and node filters

#[tokio::test]
async fn shard_state_and_node_filters_agree_across_list_grid_and_overview() {
    let (h, mock) = logged_in(200, 8).await;
    // One unassigned primary and one relocation that stays RELOCATING.
    let (unassigned, relocating) = mock.mutate(|c| {
        fn pick(c: &Cluster, skip: &str) -> (String, u16, String, String) {
            let i = (0..c.indices.len() as u32)
                .find(|&i| {
                    let x = &c.indices[i as usize];
                    x.name != skip
                        && !x.closed
                        && c.index_shards(i).all(|p| c.shards[p].node != NO_NODE)
                        && !c.index_shards(i).is_empty()
                })
                .expect("index");
            let r = c.index_shards(i);
            let s = c.shards[r.start];
            let from = c.nodes[s.node as usize].name.clone();
            let to = (0..c.nodes.len() as u32)
                .find(|&n| {
                    c.nodes[n as usize].is_data()
                        && c.index_shards(i).all(|p| c.shards[p].node != n)
                })
                .map(|n| c.nodes[n as usize].name.clone())
                .expect("free node");
            (c.indices[i as usize].name.clone(), s.shard, from, to)
        }
        let (u, us, _, _) = pick(c, "");
        c.unassign_shard(&u, us, true).expect("unassign");
        let (r, rs, from, to) = pick(c, &u);
        c.start_relocation(&r, rs, &from, &to).expect("relocate");
        (u, r)
    });

    for (states, expect) in [("unassigned", &unassigned), ("relocating", &relocating)] {
        let list = h
            .get(&format!(
                "/api/c/mock/indices?shard_state={states}&limit=500"
            ))
            .await
            .value();
        let o = h
            .get(&format!(
                "/api/c/mock/overview?shard_state={states}&limit=60"
            ))
            .await
            .value();
        let g = h
            .get(&format!("/api/c/mock/grid?shard_state={states}&limit=100"))
            .await
            .value();
        assert_eq!(o["matched"], list["matched"], "{states}");
        assert_eq!(g["matched"], list["matched"], "{states}");
        assert_eq!(o["total"], 200);
        assert!(
            names_of(&list).contains(expect),
            "{states}: {:?}",
            names_of(&list)
        );
        // the matching indices keep all their shards: the overview carries more than the
        // shards in the filtered state
        let n = o["indices"].as_array().expect("i").len();
        assert!(o["shards"].as_array().expect("s").len() > n, "{states}");
    }
    // OR, and a union is at least as big as each part
    let one = |q: &str| {
        let h = &h;
        let q = q.to_owned();
        async move {
            h.get(&format!("/api/c/mock/indices?shard_state={q}&limit=1"))
                .await
                .value()["matched"]
                .as_u64()
                .expect("matched")
        }
    };
    let (a, b, ab) = (
        one("unassigned").await,
        one("relocating").await,
        one("unassigned,relocating").await,
    );
    assert!(ab >= a.max(b) && ab <= a + b, "{a} {b} {ab}");
    // everything started or not: started matches almost all
    assert!(one("started").await > 150);

    // unknown state: standard 400 envelope on all three endpoints
    for p in ["indices", "overview", "grid"] {
        let r = h.get(&format!("/api/c/mock/{p}?shard_state=lost")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{p}");
        assert_eq!(r.error_kind(), "bad_request", "{p}");
    }
    // the whole query string is in the ETag
    let r1 = h.get("/api/c/mock/overview?shard_state=unassigned").await;
    let r2 = h.get("/api/c/mock/overview?shard_state=relocating").await;
    assert_ne!(r1.header("etag"), r2.header("etag"));

    // node filter: rows only; the shards of hidden nodes are counted, not shown as unassigned
    let all = h.get("/api/c/mock/overview?limit=60").await.value();
    let first = all["nodes"][0]["name"].as_str().expect("node").to_owned();
    let o = h
        .get(&format!("/api/c/mock/overview?limit=60&node={first}"))
        .await
        .value();
    let rows = o["nodes"].as_array().expect("nodes");
    assert!(!rows.is_empty() && rows.len() < 8);
    assert!(rows.iter().all(|n| {
        n["name"]
            .as_str()
            .expect("n")
            .to_lowercase()
            .contains(&first.to_lowercase())
    }));
    assert_eq!(
        o["matched"], all["matched"],
        "the node filter keeps the indices"
    );
    let count = |v: &Value, state: u64| {
        v["shards"]
            .as_array()
            .expect("s")
            .iter()
            .filter(|s| s[3] == state)
            .count()
    };
    assert_eq!(count(&o, 3), count(&all, 3), "unassigned shards stay");
    let hidden = o["hidden_node_shards"].as_u64().expect("hidden");
    assert!(hidden > 0);
    assert_eq!(
        o["shards"].as_array().expect("s").len() as u64 + hidden,
        all["shards"].as_array().expect("s").len() as u64
    );
    assert_eq!(all["hidden_node_shards"], 0);
    // role filter narrows the rows like on /nodes
    let r = h.get("/api/c/mock/overview?role=nonsense").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let by_role = h
        .get("/api/c/mock/overview?role=master&role_mode=and")
        .await
        .value();
    let nodes_tab = h
        .get("/api/c/mock/nodes?role=master&role_mode=and&limit=500")
        .await
        .value();
    assert_eq!(
        by_role["nodes"].as_array().expect("n").len() as u64,
        nodes_tab["matched"]
    );
    // the node filter does not apply to the density map
    let g1 = h.get("/api/c/mock/grid?limit=10").await.value();
    let g2 = h
        .get(&format!("/api/c/mock/grid?limit=10&node={first}"))
        .await
        .value();
    assert_eq!(g1["cols"], g2["cols"]);
}

#[tokio::test]
async fn grid_role_filter_narrows_columns_and_hides_empty_rows() {
    let (h, mock) = logged_in(2000, 20).await;
    let warm = mock
        .snapshot()
        .nodes
        .iter()
        .filter(|n| n.roles.contains('w'))
        .count();
    assert!(warm >= 2, "the mock has warm nodes");
    // Slice: only the warm columns plus the unassigned one.
    let slice = h.get("/api/c/mock/grid?role=warm&limit=200").await.value();
    assert_eq!(slice["cols"]["total"], warm + 1);
    let names: Vec<_> = slice["cols"]["names"]
        .as_array()
        .expect("names")
        .iter()
        .map(|n| n.as_str().map(str::to_owned))
        .collect();
    assert_eq!(names.len(), warm + 1);
    assert!(names[..warm].iter().all(|n| n.is_some()) && names[warm].is_none());
    let matched = slice["matched"].as_u64().expect("matched");
    assert!(
        matched < 2000,
        "rows without warm shards are hidden: {matched}"
    );
    assert_eq!(slice["total"], 2000);
    // Every returned row has at least one cell (a shard on a warm node, or an unassigned one).
    let rows = slice["rows"].as_array().expect("rows").len();
    let mut seen = vec![false; rows];
    for c in slice["cells"].as_array().expect("cells").chunks(3) {
        seen[c[0].as_u64().expect("row") as usize] = true;
    }
    assert!(seen.iter().all(|s| *s));

    // show_empty_rows=true keeps every row, the columns stay narrowed.
    let full = h
        .get("/api/c/mock/grid?role=warm&limit=200&show_empty_rows=true")
        .await
        .value();
    assert_eq!(full["matched"], 2000);
    assert_eq!(full["cols"]["names"], slice["cols"]["names"]);

    // Aggregate mode: the totals agree and the node bucket applies to the narrowed list.
    let agg = h.get("/api/c/mock/grid?role=warm&bucket=100").await.value();
    let agg_full = h
        .get("/api/c/mock/grid?role=warm&bucket=100&show_empty_rows=true")
        .await
        .value();
    let total = |v: &Value| -> u64 {
        v["tiles"]
            .as_array()
            .expect("tiles")
            .chunks(7)
            .map(|t| t[2].as_u64().expect("count"))
            .sum()
    };
    assert_eq!(total(&agg), total(&agg_full));
    assert_eq!(agg["matched"], matched);
    let bucketed = h
        .get("/api/c/mock/grid?role=warm&bucket=100&node_bucket=2")
        .await
        .value();
    assert_eq!(bucketed["cols"]["total"], warm.div_ceil(2) + 1);
    assert_eq!(total(&bucketed), total(&agg));

    // The role is part of the ETag; bad values use the error envelope.
    let a = h.get("/api/c/mock/grid?role=warm").await;
    let b = h.get("/api/c/mock/grid?role=hot").await;
    assert_ne!(a.header("etag"), b.header("etag"));
    for q in [
        "role=bogus",
        "role=hot&role_mode=xor",
        "show_empty_rows=maybe",
    ] {
        let r = h.get(&format!("/api/c/mock/grid?{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(r.error_kind(), "bad_request", "{q}");
    }
}
