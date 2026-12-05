//! Endpoints the REST console needs on top of the cluster API: a few generic search and bulk
//! answers, and the `/_ap_mock/...` helpers that echo a request, answer with a chosen size,
//! status, or delay, redirect, or carry warnings. They exist only in the mock.

use std::time::Duration;

use axum::routing::{any, get, post};

use super::*;
use crate::filter::resolve_indices;
use crate::generator::NO_NODE;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_search", get(search_all).post(search_all))
        .route("/{index}/_search", get(search_index).post(search_index))
        .route("/{index}/_delete_by_query", post(delete_by_query))
        .route("/_bulk", post(bulk).put(bulk))
        .route("/{index}/_bulk", post(bulk).put(bulk))
        .route("/_msearch", get(msearch).post(msearch))
        .route("/{index}/_msearch", get(msearch).post(msearch))
        .route("/_ap_mock/echo", any(echo))
        .route("/_ap_mock/echo/{*rest}", any(echo))
        .route("/_ap_mock/size/{bytes}", get(size))
        .route("/_ap_mock/slow/{ms}", get(slow))
        .route("/_ap_mock/status/{code}", any(status))
        .route("/_ap_mock/redirect", any(redirect))
        .route("/_ap_mock/warn", any(warn))
        .route("/_ap_mock/binary", get(binary))
        .route("/_ap_mock/stats", get(stats))
}

async fn search_all(State(st): Shared, q: Params, body: Bytes) -> Response {
    search(&st, "_all", &q, &body)
}

async fn search_index(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    if super::docs::is_explorer(&expr) {
        return super::docs::search(&st, &expr, &q, &body);
    }
    Ok(search(&st, &expr, &q, &body))
}

/// No hits. With `"profile": true` in the body, a profile for the first shards of the searched
/// indices (the query inspector reads it): a boolean query with two term clauses and a top-hits
/// collector per shard, the first shard slowest.
fn search(st: &AppState, expr: &str, q: &HashMap<String, String>, body: &[u8]) -> Response {
    let wants_profile = serde_json::from_slice::<Value>(body)
        .ok()
        .is_some_and(|v| v.get("profile").and_then(Value::as_bool) == Some(true));
    let mut shards = Vec::new();
    if wants_profile {
        let c = st.snapshot();
        if let Ok(mask) = resolve_indices(&c, expr) {
            let live = c.shards.iter().filter(|s| {
                s.primary && s.node != NO_NODE && mask[s.index as usize] && s.state.is_live()
            });
            for (seen, s) in live.take(4).enumerate() {
                let node = &c.nodes[s.node as usize].id;
                let index = &c.indices[s.index as usize].name;
                let t = 4_000_000 - seen as u64 * 900_000;
                shards.push(json!({
                    "id": format!("[{node}][{index}][{}]", s.shard),
                    "node_id": node,
                    "shard_id": s.shard,
                    "index": index,
                    "searches": [{
                        "query": [{
                            "type": "BooleanQuery",
                            "description": "+title:error #title:warn",
                            "time_in_nanos": t,
                            "breakdown": {"score": t / 3, "next_doc": t / 4, "advance": t / 8,
                                          "score_count": 120, "next_doc_count": 300},
                            "children": [
                                {"type": "TermQuery", "description": "title:error",
                                 "time_in_nanos": t / 2,
                                 "breakdown": {"score": t / 6, "next_doc": t / 5}},
                                {"type": "TermQuery", "description": "title:warn",
                                 "time_in_nanos": t / 3,
                                 "breakdown": {"score": t / 9, "next_doc": t / 7}},
                            ],
                        }],
                        "rewrite_time": 21_000,
                        "collector": [{"name": "SimpleTopScoreDocCollector",
                                       "reason": "search_top_hits", "time_in_nanos": t / 10}],
                    }],
                    "aggregations": [],
                    "fetch": {"type": "fetch", "description": "", "time_in_nanos": t / 20,
                              "breakdown": {"next_reader": t / 40, "next_reader_count": 1}},
                }));
            }
        }
    }
    let total = shards.len().max(1);
    let mut body = json!({
        "took": 1,
        "timed_out": false,
        "_shards": {"total": total, "successful": total, "skipped": 0, "failed": 0},
        "hits": {"total": {"value": 0, "relation": "eq"}, "max_score": null, "hits": []},
    });
    if wants_profile {
        body["profile"] = json!({"shards": shards});
    }
    ok_json(body, q)
}

async fn delete_by_query(q: Params) -> Response {
    ok_json(
        json!({
            "took": 1, "timed_out": false, "total": 0, "deleted": 0, "batches": 0,
            "version_conflicts": 0, "noops": 0, "retries": {"bulk": 0, "search": 0},
            "throttled_millis": 0, "requests_per_second": -1.0, "throttled_until_millis": 0,
            "failures": [],
        }),
        &q,
    )
}

/// Counts the action lines of a bulk body (every other non-empty line is a source).
async fn bulk(q: Params, body: Bytes) -> Response {
    let text = String::from_utf8_lossy(&body);
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    let items: Vec<Value> = (0..lines.div_ceil(2))
        .map(|i| json!({"index": {"_index": "mock", "_id": i.to_string(), "status": 201}}))
        .collect();
    ok_json(json!({"took": 1, "errors": false, "items": items}), &q)
}

async fn msearch(q: Params, body: Bytes) -> Response {
    let text = String::from_utf8_lossy(&body);
    let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    let responses: Vec<Value> = (0..lines / 2)
        .map(|_| json!({"took": 1, "timed_out": false, "hits": {"hits": []}, "status": 200}))
        .collect();
    ok_json(json!({"took": 1, "responses": responses}), &q)
}

/// Echoes what arrived: method, path as received (not decoded), query, content type, and body.
/// The `Authorization` header is only reported as present or not.
async fn echo(req: Request) -> Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or("").to_owned();
    let content_type = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let has_auth = req.headers().contains_key(AUTHORIZATION);
    let body = axum::body::to_bytes(req.into_body(), 64 << 20)
        .await
        .unwrap_or_default();
    json_response(
        StatusCode::OK,
        json!({
            "method": method,
            "path": path,
            "query": query,
            "content_type": content_type,
            "authorization_present": has_auth,
            "body": String::from_utf8_lossy(&body),
            "body_len": body.len(),
        }),
        &HashMap::new(),
    )
}

/// `GET /_ap_mock/size/{bytes}`: that many bytes of plain text in lines of 100 bytes (the last
/// one shorter), at most 512 MiB.
async fn size(Path(bytes): Path<u64>) -> Response {
    let n = usize::try_from(bytes.min(512 << 20)).unwrap_or(0);
    let mut text = vec![b'x'; n];
    for end in (99..n).step_by(100) {
        text[end] = b'\n';
    }
    let mut resp = Response::new(Body::from(text));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    resp
}

/// `GET /_ap_mock/slow/{ms}`: answers after that many milliseconds.
async fn slow(Path(ms): Path<u64>, q: Params) -> Response {
    tokio::time::sleep(Duration::from_millis(ms.min(120_000))).await;
    ok_json(json!({"slept_ms": ms}), &q)
}

/// `/_ap_mock/status/{code}`: an Elasticsearch-shaped error with that status.
async fn status(Path(code): Path<u16>) -> Response {
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
    ApiError::new(status, "mock_exception", format!("the mock answers {code}")).into_response()
}

async fn redirect() -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    resp.headers_mut().insert(
        "location",
        HeaderValue::from_static("http://127.0.0.1:1/never-followed"),
    );
    resp
}

/// 200 with two deprecation `Warning` headers, as ES sends for a deprecated feature.
async fn warn(q: Params) -> Response {
    let mut resp = ok_json(json!({"acknowledged": true}), &q);
    let headers = resp.headers_mut();
    headers.append(
        "warning",
        HeaderValue::from_static(
            "299 Elasticsearch-8.15.0-aaa \"this feature is deprecated\" \"Tue, 01 Jan 2026 00:00:00 GMT\"",
        ),
    );
    headers.append(
        "warning",
        HeaderValue::from_static("299 Elasticsearch-8.15.0-aaa \"second warning\""),
    );
    resp
}

/// `GET /_ap_mock/stats`: how many requests reached the mock so far (this one included), how
/// many of them were writes, and the largest number handled at the same time, so a load test can
/// compare them with the requests its clients made. `?reset=true` restarts the maximum after
/// reading it.
async fn stats(State(st): Shared, q: Params) -> Response {
    let faults = st.faults();
    let body = json!({
        "requests": faults.request_count(),
        "writes": faults.write_request_count(),
        "max_in_flight": faults.max_in_flight(),
    });
    if q.get("reset").map(String::as_str) == Some("true") {
        faults.reset_max_in_flight();
    }
    ok_json(body, &q)
}

/// Bytes that are not UTF-8.
async fn binary() -> Response {
    let mut resp = Response::new(Body::from(vec![b'o', b'k', 0xff, 0xfe, b'!']));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp
}
