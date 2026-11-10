//! Stage 5 end to end: the SSE stream, driven by an in-process mock whose data is mutated
//! between refreshes. The snapshot interval is 1 s (the smallest the configuration allows).

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ap_mockes::server::AppState as MockState;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::sse::{Frame, Stream};
use common::{Harness, start_mock_state};
use http_body_util::BodyExt;
use tower::ServiceExt;

const INTERVAL: &str = "[cache]\nrefresh_interval = \"1s\"\n";

async fn setup(indices: usize, nodes: usize) -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(indices, nodes, None).await;
    let mut h = Harness::dev(&url, INTERVAL);
    h.login("alice", "x").await;
    // warm the cache like the UI does before it opens the stream
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);
    (h, mock)
}

fn kinds(change: &Frame) -> Vec<String> {
    change.data["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|e| e["kind"].as_str().expect("kind").to_owned())
        .collect()
}

#[tokio::test]
async fn headers_hello_keepalive_and_no_compression() {
    let (h, _mock) = setup(60, 4).await;
    h.state.sse_keepalive_ms.store(200, Ordering::Relaxed);
    let mut s = Stream::open_with(&h, None, &[("accept-encoding", "gzip, zstd, br")]).await;
    assert_eq!(s.status, StatusCode::OK);
    let hv = |name: &str| {
        s.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    assert_eq!(hv("content-type").as_deref(), Some("text/event-stream"));
    assert!(
        hv("cache-control")
            .expect("cache-control")
            .contains("no-cache")
    );
    assert_eq!(hv("x-accel-buffering").as_deref(), Some("no"));
    assert_eq!(hv("content-encoding"), None, "SSE must never be compressed");

    let hello = s.next(Duration::from_secs(2)).await.expect("hello");
    assert_eq!(hello.event, "hello");
    assert_eq!(hello.id, None);
    assert!(hello.data["version"].as_u64().is_some());
    assert_eq!(hello.data["refresh_interval_ms"], 1000);
    assert!(hello.data["epoch"].as_u64().is_some());

    // frames are delivered as they happen, not when a buffer fills: a keepalive comment shows up
    let comment = s.next(Duration::from_secs(2)).await.expect("keepalive");
    assert_eq!(comment.comment.as_deref(), Some("keepalive"));
}

#[tokio::test]
async fn changes_arrive_within_one_refresh_interval_without_any_polling() {
    let (h, mock) = setup(80, 6).await;
    let mut s = Stream::open(&h, None).await;
    assert_eq!(
        s.next(Duration::from_secs(2)).await.expect("hello").event,
        "hello"
    );

    let victim = {
        let c = mock.snapshot();
        c.nodes
            .iter()
            .find(|n| !n.elected_master && n.is_data())
            .expect("node")
            .name
            .clone()
    };
    let (deleted, healthy) = {
        let c = mock.snapshot();
        let deleted = c.indices[40].name.clone();
        let healthy = c
            .indices
            .iter()
            .enumerate()
            .find(|(i, x)| {
                *i != 40 && !x.closed && x.health.is_some() && c.index_shards(*i as u32).len() >= 2
            })
            .map(|(_, x)| x.name.clone())
            .expect("index");
        (deleted, healthy)
    };
    let started = Instant::now();
    mock.mutate(|c| {
        let mut mask = vec![false; c.indices.len()];
        mask[c.find_index(&deleted).expect("index") as usize] = true;
        c.delete_indices(&mask);
        c.add_index("fresh-index", 2, 1);
        c.unassign_shard(&healthy, 0, true).expect("unassign");
        c.remove_node(&victim).expect("remove node");
    });

    let frames = s.until("change", Duration::from_secs(6)).await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(3500), "took {elapsed:?}");
    let change = frames.last().expect("change");
    let version = change.data["version"].as_u64().expect("version");
    assert_eq!(change.id.as_deref(), Some(version.to_string().as_str()));
    let k = kinds(change);
    for expected in [
        "index_deleted",
        "index_added",
        "node_left",
        "index_health_changed",
        "shard_counts_changed",
    ] {
        assert!(k.iter().any(|x| x == expected), "{expected} in {k:?}");
    }
    let events = change.data["events"].as_array().expect("events");
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "index_deleted" && e["name"] == deleted.as_str())
    );
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "index_added" && e["name"] == "fresh-index")
    );
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "node_left" && e["name"] == victim.as_str())
    );
    assert!(events.iter().any(|e| {
        e["kind"] == "index_health_changed" && e["name"] == healthy.as_str() && e["to"] == "red"
    }));

    // the invalidate of that version came first and lists what to refetch
    let inv = frames
        .iter()
        .find(|f| f.event == "invalidate")
        .expect("invalidate");
    assert_eq!(inv.id.as_deref(), Some(version.to_string().as_str()));
    let changed: Vec<&str> = inv.data["changed"]
        .as_array()
        .expect("changed")
        .iter()
        .map(|v| v.as_str().expect("section"))
        .collect();
    for section in ["summary", "indices", "nodes", "grid"] {
        assert!(changed.contains(&section), "{section} in {changed:?}");
    }

    // and the REST view agrees with the version the event announced
    let summary = h.get("/api/c/mock/summary").await.value();
    assert_eq!(summary["version"].as_u64(), Some(version));

    // quiet refreshes still bump the version (empty `changed`), with no `change` message
    let quiet = s.until("invalidate", Duration::from_secs(5)).await;
    let inv = quiet.last().expect("invalidate");
    assert!(inv.data["version"].as_u64().expect("v") > version);
}

#[tokio::test]
async fn last_event_id_replays_exactly_what_was_missed() {
    let (h, mock) = setup(60, 4).await;
    let mut a = Stream::open(&h, None).await;
    assert_eq!(
        a.next(Duration::from_secs(2)).await.expect("hello").event,
        "hello"
    );

    mock.mutate(|c| {
        c.add_index("replay-one", 1, 0);
    });
    let one = a.until("change", Duration::from_secs(6)).await;
    let v1 = one.last().expect("c").id.clone().expect("id");
    mock.mutate(|c| {
        c.add_index("replay-two", 1, 0);
    });
    let two = a.until("change", Duration::from_secs(6)).await;
    let v2 = two.last().expect("c").id.clone().expect("id");
    assert!(v2.parse::<u64>().expect("v2") > v1.parse::<u64>().expect("v1"));
    drop(a);

    // a new subscriber sees the history of change events, oldest first, and no invalidate
    let mut fresh = Stream::open(&h, None).await;
    assert_eq!(
        fresh
            .next(Duration::from_secs(2))
            .await
            .expect("hello")
            .event,
        "hello"
    );
    let c1 = fresh
        .next_event(Duration::from_secs(2))
        .await
        .expect("change 1");
    let c2 = fresh
        .next_event(Duration::from_secs(2))
        .await
        .expect("change 2");
    assert_eq!(
        (c1.event.as_str(), c1.id.clone()),
        ("change", Some(v1.clone()))
    );
    assert_eq!(
        (c2.event.as_str(), c2.id.clone()),
        ("change", Some(v2.clone()))
    );
    drop(fresh);

    // reconnect after v1: the change of v2 and one merged invalidate, in that order
    let mut r = Stream::open(&h, Some(&v1)).await;
    assert_eq!(
        r.next(Duration::from_secs(2)).await.expect("hello").event,
        "hello"
    );
    let c = r
        .next_event(Duration::from_secs(2))
        .await
        .expect("replayed change");
    assert_eq!(
        (c.event.as_str(), c.id.clone()),
        ("change", Some(v2.clone()))
    );
    assert!(
        c.data["events"]
            .as_array()
            .expect("events")
            .iter()
            .any(|e| e["name"] == "replay-two")
    );
    let inv = r
        .next_event(Duration::from_secs(2))
        .await
        .expect("invalidate");
    assert_eq!(inv.event, "invalidate");
    assert!(
        inv.data["changed"]
            .as_array()
            .expect("c")
            .iter()
            .any(|s| s == "indices")
    );
    drop(r);

    // reconnect at the current version: only a hello (no replay, no reset)
    let latest = h.get("/api/c/mock/summary").await.value()["version"]
        .as_u64()
        .expect("version")
        .to_string();
    let mut up = Stream::open(&h, Some(&latest)).await;
    assert_eq!(
        up.next(Duration::from_secs(2)).await.expect("hello").event,
        "hello"
    );
    let next = up.next_event(Duration::from_millis(300)).await;
    assert!(
        next.as_ref().is_none_or(|f| f.event == "invalidate"),
        "no replay, no reset: {next:?}"
    );
}

#[tokio::test]
async fn unprovable_reconnects_get_a_reset() {
    let (h, _mock) = setup(40, 3).await;
    for id in ["999999", "not-a-number", "0"] {
        let mut s = Stream::open(&h, Some(id)).await;
        assert_eq!(
            s.next(Duration::from_secs(2)).await.expect("hello").event,
            "hello"
        );
        let reset = s.next_event(Duration::from_secs(2)).await.expect("reset");
        assert_eq!(reset.event, "reset", "Last-Event-ID {id}");
        assert!(reset.data["version"].as_u64().is_some());
        assert!(reset.data["reason"].as_str().is_some());
    }
}

#[tokio::test]
async fn the_stream_ends_when_the_session_does() {
    let (url, _mock) = start_mock_state(30, 3, None).await;
    let mut h = Harness::dev(&url, "[session]\nmax_age = \"2s\"\nidle_timeout = \"2s\"\n");
    h.login("alice", "x").await;
    h.state.sse_keepalive_ms.store(300, Ordering::Relaxed);
    let mut s = Stream::open(&h, None).await;
    assert_eq!(s.status, StatusCode::OK);
    let frames = s.until("error", Duration::from_secs(6)).await;
    let e = frames.last().expect("error");
    assert_eq!(e.data["kind"], "session_expired");
    // the stream is over
    assert!(s.next(Duration::from_secs(1)).await.is_none());
    // and its subscriber is gone
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.state.caches.subscriber_total(), 0);
}

#[tokio::test]
async fn wrong_credentials_are_an_ordinary_401_not_a_stream() {
    let (url, _mock) = start_mock_state(30, 3, Some(("elastic", "right"))).await;
    let mut h = Harness::dev(&url, INTERVAL);
    h.login("elastic", "wrong").await;
    let s = Stream::open(&h, None).await;
    assert_eq!(s.status, StatusCode::UNAUTHORIZED);
    assert_eq!(h.state.caches.subscriber_total(), 0);
    // no session at all
    let anon = Harness::dev(&url, INTERVAL);
    assert_eq!(
        Stream::open(&anon, None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn subscribers_are_capped_and_never_leak() {
    let (h, _mock) = setup(40, 3).await;

    // the cap: the 17th concurrent stream of one user on one cluster is refused
    let mut open = Vec::new();
    for _ in 0..ap_es::events::MAX_SUBSCRIBERS {
        let s = Stream::open(&h, None).await;
        assert_eq!(s.status, StatusCode::OK);
        open.push(s);
    }
    assert_eq!(
        h.state.caches.subscriber_total(),
        ap_es::events::MAX_SUBSCRIBERS
    );
    let refused = Stream::open(&h, None).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    drop(open);
    drop(refused);
    // dropping the bodies unregisters everybody
    for _ in 0..50 {
        if h.state.caches.subscriber_total() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.state.caches.subscriber_total(), 0);

    // 1000 connects and disconnects, the first frame read each time
    let alive_before = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    for i in 0..1000 {
        let mut s = Stream::open(&h, None).await;
        assert_eq!(s.status, StatusCode::OK, "connection {i}");
        let hello = s.next(Duration::from_secs(2)).await.expect("hello");
        assert_eq!(hello.event, "hello");
        drop(s);
    }
    for _ in 0..100 {
        if h.state.caches.subscriber_total() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.state.caches.subscriber_total(), 0, "subscribers leaked");
    // the refresh drivers wound down too (no task per connection is left behind)
    tokio::time::sleep(Duration::from_millis(300)).await;
    let alive_after = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    assert!(
        alive_after <= alive_before + 5,
        "tasks before {alive_before}, after {alive_after}"
    );
}

#[tokio::test]
async fn visitors_of_an_open_cluster_do_not_share_the_sixteen_streams_of_one_user() {
    // Mode `none` has one identity for every visitor: the per-user cap of 16 would leave the
    // 17th browser without live updates (found by the load test with 100 users).
    let (url, _mock) = start_mock_state(40, 3, None).await;
    let config = ap_config::Config::from_toml(&format!(
        "{INTERVAL}[[clusters]]\nid = \"mock\"\nname = \"mock\"\nurl = \"{url}\"\nauth = \"none\"\n"
    ))
    .expect("config");
    let h = Harness::open(config);
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);
    // Far more than one user may hold, up to the limit that guards the open files.
    let mut open = Vec::new();
    for i in 0..ap_server::state::MAX_ANONYMOUS_STREAMS {
        let s = Stream::open(&h, None).await;
        assert_eq!(s.status, StatusCode::OK, "stream {i}");
        open.push(s);
    }
    assert!(open.len() > 3 * ap_es::events::MAX_SUBSCRIBERS);
    assert_eq!(h.state.caches.subscriber_total(), open.len());
    let refused = Stream::open(&h, None).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn ndjson_is_not_compressed_either() {
    let (h, mock) = setup(40, 3).await;
    mock.faults().set_delay(Duration::from_millis(400));
    let names: Vec<String> = mock
        .snapshot()
        .indices
        .iter()
        .take(2)
        .map(|i| i.name.clone())
        .collect();
    let body = serde_json::to_vec(&serde_json::json!({
        "action": "refresh", "target": {"names": names}
    }))
    .expect("json");
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/c/mock/indices/ops")
        .header("x-requested-with", "aperio")
        .header("content-type", "application/json")
        .header("accept-encoding", "gzip, zstd")
        .header(
            "cookie",
            format!("ap_session={}", h.cookie.clone().expect("cookie")),
        )
        .body(Body::from(body))
        .expect("request");
    let resp = h.app.clone().oneshot(req).await.expect("response");
    assert_eq!(resp.headers().get("content-encoding"), None);
    // the first progress line arrives long before the (delayed) batch finishes
    let started = Instant::now();
    let mut body = resp.into_body();
    let first = body.frame().await.expect("frame").expect("ok");
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(
        first
            .data_ref()
            .expect("data")
            .starts_with(b"{\"type\":\"progress\"")
    );
}
