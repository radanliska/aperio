//! The sources of the operations and health screens: tasks, pending tasks, node stats sections,
//! hot threads, index blocks, SLM, license, segments, and the `--broken` cluster.

use std::sync::Arc;

use ap_mockes::generator::{Cluster, GenOptions, generate};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

fn cluster() -> Cluster {
    generate(&GenOptions {
        indices: 400,
        nodes: 12,
        seed: 11,
        es_version: "8.15.0".to_owned(),
    })
}

fn router() -> (Router, Arc<AppState>) {
    let state = AppState::new(cluster(), None);
    (app(Arc::clone(&state)), state)
}

async fn call(app: &Router, method: &str, uri: &str) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    (
        parts.status,
        body.collect().await.unwrap().to_bytes().to_vec(),
    )
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let (s, b) = call(app, "GET", uri).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

const TASKS: &str = "/_tasks?detailed=true&group_by=none";

fn tasks_of(v: &Value) -> &Vec<Value> {
    v["tasks"].as_array().expect("tasks array")
}

fn find<'a>(tasks: &'a [Value], action: &str) -> Vec<&'a Value> {
    tasks.iter().filter(|t| t["action"] == action).collect()
}

#[tokio::test]
async fn tasks_have_the_shapes_the_screens_parse() {
    let (app, _) = router();
    let (s, v) = get(&app, TASKS).await;
    assert_eq!(s, StatusCode::OK);
    let tasks = tasks_of(&v);

    let bulks = find(tasks, "indices:data/write/bulk");
    assert!(bulks.len() >= 6);
    let long = |t: &&&Value| t["running_time_in_nanos"].as_u64().unwrap() > 60_000_000_000;
    assert!(
        bulks.iter().filter(long).count() >= 2,
        "bulks over a minute"
    );
    assert!(
        bulks[0]["description"]
            .as_str()
            .unwrap()
            .starts_with("requests[")
    );

    let searches = find(tasks, "indices:data/read/search");
    assert!(searches.len() >= 5);
    for t in &searches {
        let d = t["description"].as_str().unwrap();
        assert!(d.starts_with("indices["), "{d}");
        assert!(
            d.contains("], search_type[QUERY_THEN_FETCH], source[{"),
            "{d}"
        );
        assert!(d.ends_with("}]"), "{d}");
        assert_eq!(t["cancellable"], true);
    }
    let all = searches
        .iter()
        .map(|t| t["description"].as_str().unwrap())
        .collect::<String>();
    assert!(all.contains("script_score") && all.contains(r#""value":"*timeout""#));
    assert!(
        searches
            .iter()
            .any(|t| t["headers"]["X-Opaque-Id"].is_string())
    );

    let shard_tasks = find(tasks, "indices:data/read/search[phase/query]");
    assert!(!shard_tasks.is_empty());
    assert!(shard_tasks.iter().all(|t| t["parent_task_id"].is_string()));

    let reindex = find(tasks, "indices:data/write/reindex");
    assert_eq!(reindex.len(), 1);
    assert_eq!(reindex[0]["cancellable"], true);
    assert!(!find(tasks, "indices:admin/forcemerge").is_empty());
    assert!(!find(tasks, "cluster:admin/snapshot/create").is_empty());

    // The default grouping, the actions filter, and no description without `detailed`.
    let (_, nodes) = get(&app, "/_tasks?actions=indices:data/write/*").await;
    assert!(nodes["nodes"].is_object());
    let (_, plain) = get(&app, "/_tasks?group_by=none&actions=*reindex").await;
    assert_eq!(tasks_of(&plain).len(), 1);
    assert!(tasks_of(&plain)[0].get("description").is_none());
    let (s, _) = get(&app, "/_tasks?group_by=bogus").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn tasks_age_with_the_clock() {
    let (app, _) = router();
    let running = |v: &Value| {
        find(tasks_of(v), "indices:data/write/reindex")[0]["running_time_in_nanos"]
            .as_u64()
            .unwrap()
    };
    let (_, a) = get(&app, TASKS).await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    let (_, b) = get(&app, TASKS).await;
    assert!(running(&b) > running(&a));
}

#[tokio::test]
async fn get_and_cancel_a_task() {
    let (app, st) = router();
    let (_, v) = get(&app, TASKS).await;
    let reindex = find(tasks_of(&v), "indices:data/write/reindex")[0].clone();
    let id = format!(
        "{}:{}",
        reindex["node"].as_str().unwrap(),
        reindex["id"].as_u64().unwrap()
    );
    let (s, one) = get(&app, &format!("/_tasks/{id}")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(one["completed"], false);
    assert_eq!(one["task"]["cancelled"], false);

    let (s, body) = call(&app, "POST", &format!("/_tasks/{id}/_cancel")).await;
    assert_eq!(s, StatusCode::OK);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["node_failures"].as_array().unwrap().len(), 0);
    let node = reindex["node"].as_str().unwrap();
    assert_eq!(body["nodes"][node]["tasks"][&id]["cancelled"], true);

    // Right after the cancel it still shows, flagged.
    let (_, after) = get(&app, &format!("/_tasks/{id}")).await;
    assert_eq!(after["task"]["cancelled"], true);

    // A task that cannot be cancelled and one that does not exist.
    let bulk = find(tasks_of(&v), "indices:data/write/bulk")[0];
    let bulk_id = format!("{}:{}", bulk["node"].as_str().unwrap(), bulk["id"]);
    let (s, _) = call(&app, "POST", &format!("/_tasks/{bulk_id}/_cancel")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&app, "POST", "/_tasks/nobody:1/_cancel").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = get(&app, "/_tasks/nobody:1").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    st.insight().reset_cancelled();
}

#[tokio::test]
async fn pending_tasks_have_priorities_and_an_executing_head() {
    let (app, _) = router();
    let (s, v) = get(&app, "/_cluster/pending_tasks").await;
    assert_eq!(s, StatusCode::OK);
    let tasks = v["tasks"].as_array().unwrap();
    assert!(tasks.len() >= 5);
    assert!(tasks.iter().all(|t| {
        t["insert_order"].is_u64()
            && t["source"].is_string()
            && t["time_in_queue_millis"].is_u64()
            && ["URGENT", "HIGH", "NORMAL"].contains(&t["priority"].as_str().unwrap())
    }));
    assert_eq!(tasks[0]["executing"], true);
    let (_, health) = get(&app, "/_cluster/health").await;
    assert!(health["number_of_pending_tasks"].as_u64().unwrap() >= 5);
}

#[tokio::test]
async fn node_stats_sections_for_the_screens() {
    let (app, _) = router();
    for uri in [
        "/_nodes/stats/indexing_pressure",
        "/_nodes/stats/process,breaker",
        "/_nodes/stats/thread_pool",
        "/_nodes/stats/indices/merge",
        "/_nodes/stats/indices/search,query_cache,request_cache,fielddata",
        "/_nodes/stats/os,jvm,indexing_pressure,breaker",
    ] {
        let (s, v) = get(&app, uri).await;
        assert_eq!(s, StatusCode::OK, "{uri}: {v}");
    }
    let (s, v) = get(&app, "/_nodes/stats/nonsense").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("unrecognized metric")
    );
    let (s, _) = get(&app, "/_nodes/stats/indices/nonsense").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (_, v) = get(&app, "/_nodes/stats/indexing_pressure").await;
    let n = v["nodes"].as_object().unwrap().values().next().unwrap();
    assert!(n.get("jvm").is_none() && n.get("indexing_pressure").is_some());
    let mem = &n["indexing_pressure"]["memory"];
    for key in [
        "combined_coordinating_and_primary_in_bytes",
        "coordinating_in_bytes",
        "primary_in_bytes",
        "replica_in_bytes",
        "all_in_bytes",
    ] {
        assert!(mem["current"][key].is_u64(), "current.{key}");
        assert!(mem["total"][key].is_u64(), "total.{key}");
    }
    assert!(mem["limit_in_bytes"].as_u64().unwrap() > 0);
    assert!(mem["total"]["coordinating_rejections"].is_u64());

    let (_, v) = get(&app, "/_nodes/stats/process,breaker").await;
    let n = v["nodes"].as_object().unwrap().values().next().unwrap();
    assert!(n["process"]["max_file_descriptors"].as_u64().unwrap() > 0);
    assert!(n["process"]["cpu"]["percent"].is_u64());
    assert!(n["breakers"]["parent"]["limit_size_in_bytes"].is_u64());
    assert!(n["breakers"]["parent"]["tripped"].is_u64());
    assert!(n.get("indices").is_none());

    let (_, v) = get(&app, "/_nodes/stats/indices/merge").await;
    let indices = v["nodes"].as_object().unwrap().values().next().unwrap()["indices"]
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(indices.keys().collect::<Vec<_>>(), ["merges"]);
    let busy = v["nodes"]
        .as_object()
        .unwrap()
        .values()
        .filter(|n| n["indices"]["merges"]["current"].as_u64().unwrap() >= 4)
        .count();
    assert!(busy >= 2, "nodes with several merges");
}

#[tokio::test]
async fn one_node_has_a_growing_write_queue() {
    let (app, _) = router();
    let write_of = |v: &Value| -> Vec<(u64, u64)> {
        v["nodes"]
            .as_object()
            .unwrap()
            .values()
            .map(|n| {
                let w = &n["thread_pool"]["write"];
                (
                    w["queue"].as_u64().unwrap(),
                    w["rejected"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let (_, a) = get(&app, "/_nodes/stats/thread_pool").await;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (_, b) = get(&app, "/_nodes/stats/thread_pool").await;
    let (a, b) = (write_of(&a), write_of(&b));
    assert_eq!(a.iter().filter(|(q, _)| *q > 0).count(), 1, "one busy node");
    assert!(b.iter().map(|x| x.0).max() > a.iter().map(|x| x.0).max());
    assert!(b.iter().map(|x| x.1).max() > a.iter().map(|x| x.1).max());
}

#[tokio::test]
async fn node_info_lists_thread_pool_sizes_and_hot_threads_is_not_a_metric() {
    let (app, st) = router();
    let (s, v) = get(&app, "/_nodes/_all/thread_pool").await;
    assert_eq!(s, StatusCode::OK);
    let n = v["nodes"].as_object().unwrap().values().next().unwrap();
    assert_eq!(n["thread_pool"]["write"]["queue_size"], 10_000);
    assert_eq!(n["thread_pool"]["write"]["type"], "fixed");
    assert!(n["thread_pool"]["write"]["size"].as_u64().unwrap() > 0);
    assert_eq!(n["thread_pool"]["management"]["queue_size"], -1);

    let node = st.snapshot_full().nodes[3].name.clone();
    let (s, body) = call(
        &app,
        "GET",
        &format!("/_nodes/{node}/hot_threads?threads=3&ignore_idle_threads=true"),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8(body).unwrap();
    assert!(text.starts_with(&format!("::: {{{node}}}{{")), "{text}");
    assert!(text.contains("% ("));
    assert!(text.contains("ms out of 500ms) cpu usage by thread 'elasticsearch["));
    assert!(!text.contains("unrecognized metric"));
    let threads = text.matches("cpu usage by thread").count();
    assert!((1..=3).contains(&threads));
    let (s, all) = call(&app, "GET", "/_nodes/hot_threads").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(String::from_utf8(all).unwrap().matches("::: {").count(), 12);
}

#[tokio::test]
async fn index_blocks_by_setting_name() {
    let (app, _) = router();
    let uri = "/_all/_settings/index.blocks.read_only_allow_delete,index.blocks.read_only?expand_wildcards=all&filter_path=*.settings.index.blocks.read_only_allow_delete,*.settings.index.blocks.read_only";
    let (s, v) = get(&app, uri).await;
    assert_eq!(s, StatusCode::OK);
    let map = v.as_object().unwrap();
    assert!(!map.is_empty() && map.len() < 10, "{map:?}");
    for entry in map.values() {
        assert_eq!(
            entry["settings"]["index"]["blocks"]["read_only_allow_delete"],
            "true"
        );
    }
    // The plain settings of such an index agree.
    let name = map.keys().next().unwrap();
    let (_, full) = get(&app, &format!("/{name}/_settings?flat_settings=true")).await;
    assert_eq!(
        full[name]["settings"]["index.blocks.read_only_allow_delete"],
        "true"
    );
}

#[tokio::test]
async fn license_and_slm_by_default() {
    let (app, _) = router();
    let (s, v) = get(&app, "/_license").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["license"]["type"], "basic");
    assert_eq!(v["license"]["status"], "active");
    assert!(v["license"].get("expiry_date_in_millis").is_none());
    let (_, st) = get(&app, "/_slm/status").await;
    assert_eq!(st["operation_mode"], "RUNNING");
    let (_, p) = get(&app, "/_slm/policy").await;
    let policy = p.as_object().unwrap().values().next().unwrap();
    let t = |k: &str| policy[k]["time"].as_i64().unwrap();
    assert!(t("last_success") > t("last_failure"));
    let (s, _) = get(&app, "/_snapshot").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn segments_of_listed_indices() {
    let (app, st) = router();
    let c = st.snapshot_full();
    let frag: Vec<String> = (11..=13)
        .map(|i| &c.indices[i])
        .filter(|i| !i.closed)
        .map(|i| i.name.clone())
        .collect();
    let plain = c
        .indices
        .iter()
        .enumerate()
        .find(|(p, i)| !i.closed && !(11..=13).contains(p) && *p > 20)
        .map(|(_, i)| i.name.clone())
        .unwrap();
    let cols = "index,shard,prirep,segment,docs.count,docs.deleted,size,committed,searchable";
    let uri = |names: &str| format!("/_cat/segments/{names}?h={cols}&bytes=b&format=json");
    let (s, rows) = get(&app, &uri(&frag.join(","))).await;
    assert_eq!(s, StatusCode::OK);
    let rows = rows.as_array().unwrap();
    let names: std::collections::BTreeSet<&str> =
        rows.iter().map(|r| r["index"].as_str().unwrap()).collect();
    assert_eq!(names.len(), frag.len());
    let primaries = rows.iter().filter(|r| r["prirep"] == "p").count();
    assert!(primaries >= 14, "many segments per shard: {primaries}");
    assert!(
        rows.iter()
            .all(|r| r["docs.deleted"].is_string() && r["size"].is_string())
    );

    let (_, both) = get(&app, &uri(&format!("{},{plain}", frag[0]))).await;
    let both = both.as_array().unwrap();
    assert!(both.iter().any(|r| r["index"] == plain.as_str()));
    assert!(both.iter().any(|r| r["index"] == frag[0].as_str()));
    assert!(
        !both
            .iter()
            .any(|r| frag.len() > 1 && r["index"] == frag[1].as_str())
    );
    let (s, _) = get(&app, &uri("no-such-index")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn allocation_explain_is_400_without_unassigned_shards() {
    let state = AppState::new(
        {
            let mut c = cluster();
            for s in &mut c.shards {
                s.state = ap_mockes::generator::ShardState::Started;
                if s.node == ap_mockes::generator::NO_NODE {
                    s.node = 0;
                }
            }
            c
        },
        None,
    );
    let app = app(state);
    let (s, v) = get(&app, "/_cluster/allocation/explain").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("unable to find any unassigned shards")
    );
}

#[tokio::test]
async fn broken_cluster_is_unhealthy_everywhere_the_health_check_looks() {
    let (app, st) = router();
    st.set_broken();
    let (_, h) = get(&app, "/_cluster/health").await;
    assert_eq!(h["status"], "red");
    assert!(h["unassigned_shards"].as_u64().unwrap() >= 200);
    assert!(h["number_of_pending_tasks"].as_u64().unwrap() >= 100);

    let (_, s) = get(
        &app,
        "/_cluster/settings?filter_path=persistent.cluster.routing.*",
    )
    .await;
    assert_eq!(
        s["persistent"]["cluster"]["routing"]["allocation"]["enable"],
        "none"
    );

    let (_, l) = get(&app, "/_license").await;
    assert_eq!(l["license"]["type"], "trial");
    let expiry = l["license"]["expiry_date_in_millis"].as_i64().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let days = (expiry - now) / 86_400_000;
    assert!((4..=5).contains(&days), "{days}");

    let (_, p) = get(&app, "/_slm/policy").await;
    let policy = p.as_object().unwrap().values().next().unwrap();
    let t = |k: &str| policy[k]["time"].as_i64().unwrap();
    assert!(t("last_failure") > t("last_success"));

    let c = st.snapshot_full();
    assert!(c.nodes.iter().any(|n| n.disk_used_pct_x100 >= 9_500));
    assert!(c.nodes.iter().filter(|n| n.heap_percent > 90).count() >= 3);
    assert_eq!(
        c.nodes.iter().filter(|n| n.master_eligible()).count() % 2,
        0
    );

    let (_, e) = get(&app, "/_cluster/allocation/explain").await;
    assert_eq!(e["current_state"], "unassigned");

    let (_, pool) = get(&app, "/_nodes/stats/thread_pool").await;
    let rejected: u64 = pool["nodes"]
        .as_object()
        .unwrap()
        .values()
        .map(|n| n["thread_pool"]["write"]["rejected"].as_u64().unwrap())
        .sum();
    assert!(rejected >= 1000);
}
