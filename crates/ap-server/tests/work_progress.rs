//! The NDJSON progress of the slow reads (`Accept: application/x-ndjson`) against the mock ES:
//! progress lines that only grow, a final result identical to the plain answer, errors inside the
//! stream, and the plain answer unchanged when streaming is not asked for.

mod common;

use axum::http::StatusCode;
use common::Harness;
use serde_json::Value;

const NDJSON: &[(&str, &str)] = &[("accept", "application/x-ndjson")];

async fn harness(indices: usize) -> Harness {
    let url = common::start_mock(indices, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    h
}

fn lines(body: &str) -> Vec<Value> {
    body.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("every line is JSON"))
        .collect()
}

/// Checks the invariants of a stream and returns (progress lines, result).
fn split(ls: &[Value]) -> (Vec<&Value>, &Value) {
    let (last, rest) = ls.split_last().expect("at least a result line");
    assert_eq!(
        last["type"], "result",
        "the last line is the result: {last}"
    );
    assert!(rest.iter().all(|l| l["type"] == "progress"));
    // Inside one phase `done` never decreases and never exceeds `total`.
    let mut phase = String::new();
    let mut done = 0u64;
    for l in rest {
        let p = l["phase"].as_str().unwrap().to_owned();
        let d = l["done"].as_u64().unwrap();
        if let Some(t) = l["total"].as_u64() {
            assert!(d <= t, "done {d} above total {t} in {p}");
        }
        if p == phase {
            assert!(d >= done, "done went backwards in {p}: {done} -> {d}");
        }
        phase = p;
        done = d;
    }
    (rest.iter().collect(), &last["result"])
}

#[tokio::test]
async fn health_check_streams_its_checks_then_the_same_result() {
    let h = harness(300).await;
    let r = h.get_with("/api/c/mock/healthcheck", NDJSON).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("content-type"), Some("application/x-ndjson"));
    let ls = lines(&r.body_text());
    let (progress, result) = split(&ls);
    assert!(!progress.is_empty(), "the checks report progress");
    let checks: Vec<&&Value> = progress
        .iter()
        .filter(|l| l["phase"] == "Running the checks")
        .collect();
    assert!(!checks.is_empty());
    for l in &checks {
        assert!(
            l["total"].as_u64().unwrap() >= 20,
            "26 checks minus disabled"
        );
    }
    // The plain answer carries the same checks.
    let plain = h.get("/api/c/mock/healthcheck").await;
    assert_eq!(plain.status, StatusCode::OK);
    assert_eq!(plain.header("content-type"), Some("application/json"));
    let plain = plain.value();
    let ids = |v: &Value| -> Vec<String> {
        v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids(result), ids(&plain));
}

#[tokio::test]
async fn force_merge_advice_streams_segment_chunks_with_a_known_total() {
    let h = harness(400).await;
    let q = "/api/c/mock/forcemerge/advice?limit=50";
    let r = h.get_with(q, NDJSON).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let ls = lines(&r.body_text());
    let (progress, result) = split(&ls);
    assert!(result["rows"].is_array());
    // The cluster lists are counted but never given a percentage; segments, when any index is a
    // candidate, have a total.
    for l in progress
        .iter()
        .filter(|l| l["phase"] == "Reading the cluster lists")
    {
        assert!(l["total"].is_null());
    }
    if let Some(seg) = progress.iter().rfind(|l| l["phase"] == "Reading segments") {
        assert!(seg["total"].as_u64().unwrap() > 0);
    }
    // Identical to the plain answer apart from the time it was taken.
    let mut plain = h.get(q).await.value();
    let mut streamed = result.clone();
    plain["taken_at"] = Value::Null;
    streamed["taken_at"] = Value::Null;
    assert_eq!(streamed, plain);
}

#[tokio::test]
async fn a_bad_query_is_a_plain_400_before_the_stream_starts() {
    let h = harness(50).await;
    let r = h
        .get_with("/api/c/mock/forcemerge/advice?verdict=nonsense", NDJSON)
        .await;
    // Validation happens before the stream starts: a normal 400 envelope.
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "bad_request");
}

#[tokio::test]
async fn hot_spots_shards_and_search_statistics_stream_too() {
    let h = harness(200).await;
    for path in [
        "/api/c/mock/hotspots/shards",
        "/api/c/mock/searchanalysis/indices",
    ] {
        let r = h.get_with(path, NDJSON).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.body_text());
        let ls = lines(&r.body_text());
        let (progress, result) = split(&ls);
        assert!(!result.is_null(), "{path}");
        assert!(
            progress.iter().all(|l| l["phase"].is_string()),
            "{path}: every progress line names its phase"
        );
        let plain = h.get(path).await;
        assert_eq!(plain.status, StatusCode::OK);
        assert_eq!(plain.header("content-type"), Some("application/json"));
    }
}

#[tokio::test]
async fn streaming_needs_a_session_like_the_plain_answer() {
    let url = common::start_mock(50, 3, None).await;
    let h = Harness::dev(&url, "[ui]\npublic_cluster_list = false");
    let r = h.get_with("/api/c/mock/healthcheck", NDJSON).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
