//! The bulk ILM policy change (ARCHITECTURE 5.22) against the mock ES: the impact preview (what is
//! resolved, what is skipped and why, the tiers), the streamed write with its per-index results,
//! the guards of the write (expected count, wide change, unknown policy), data stream targets, and
//! the template plan.

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::StatusCode;
use common::{Harness, start_mock_state};
use serde_json::{Value, json};

async fn setup() -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(600, 4, None).await;
    mock.ilm().set_managed(120);
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    (h, mock)
}

fn ndjson(body: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(body)
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).expect("ndjson line"))
        .collect()
}

async fn preview(h: &Harness, body: &Value) -> Value {
    let r = h.post("/api/c/mock/ilm/bulk/preview", body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    r.value()
}

/// Names of the first `n` managed and unmanaged indices (non-hidden).
async fn some_indices(h: &Harness, only_unmanaged: bool, n: usize) -> Vec<String> {
    let q = if only_unmanaged {
        "only_unmanaged=true"
    } else {
        "only_managed=true"
    };
    let w = h
        .get(&format!("/api/c/mock/ilm/indices?{q}&limit=500"))
        .await
        .value();
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["index"].as_str().unwrap().to_owned())
        .filter(|n| !n.starts_with('.'))
        .take(n)
        .collect()
}

async fn policies(h: &Harness) -> Vec<String> {
    let w = h
        .get("/api/c/mock/ilm/policies?limit=500&sort=name")
        .await
        .value();
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_preview_lists_what_changes_what_is_skipped_and_the_tiers() {
    let (h, _) = setup().await;
    let managed = some_indices(&h, false, 3).await;
    let free = some_indices(&h, true, 2).await;
    let policy = policies(&h).await[0].clone();
    let mut names = managed.clone();
    names.extend(free.clone());
    names.push("no-such-index-anywhere".to_owned());
    let p = preview(
        &h,
        &json!({"target": {"names": names}, "change": {"mode": "set", "policy": policy}}),
    )
    .await;
    assert_eq!(p["matched"], 6);
    assert_eq!(p["mode"], "set");
    assert_eq!(p["new_policy"], policy.as_str());
    let skipped = p["skipped"].as_array().unwrap();
    assert!(
        skipped
            .iter()
            .any(|s| s["reason"].as_str().unwrap().starts_with("not found")),
        "{skipped:?}"
    );
    let to_change = p["to_change"].as_u64().unwrap();
    assert!((2..=5).contains(&to_change), "{p}");
    assert!(p["wide"] == false && p["wide_threshold"] == 100);
    assert!(!p["tiers"].as_array().unwrap().is_empty());
    assert!(!p["new_policy_phases"].as_array().unwrap().is_empty());
    assert!(!p["by_policy"].as_array().unwrap().is_empty());
    assert!(p["sample"].as_array().unwrap().len() as u64 <= to_change);
    assert!(
        p["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("restarts the lifecycle")),
        "{p}"
    );
}

#[tokio::test]
async fn the_preview_of_a_removal_says_where_the_data_stays_and_skips_unmanaged() {
    let (h, _) = setup().await;
    let managed = some_indices(&h, false, 3).await;
    let free = some_indices(&h, true, 1).await;
    let mut names = managed.clone();
    names.extend(free);
    let p = preview(
        &h,
        &json!({"target": {"names": names}, "change": {"mode": "remove"}}),
    )
    .await;
    assert_eq!(p["mode"], "remove");
    assert!(p["tiers"].as_array().unwrap().is_empty());
    assert!(!p["stays"].as_array().unwrap().is_empty());
    assert_eq!(p["to_change"], 3);
    assert!(
        p["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["reason"] == "has no policy")
    );
}

#[tokio::test]
async fn an_unknown_policy_or_an_empty_or_oversized_target_is_refused() {
    let (h, _) = setup().await;
    let some = some_indices(&h, false, 1).await;
    let r = h
        .post(
            "/api/c/mock/ilm/bulk/preview",
            &json!({"target": {"names": some}, "change": {"mode": "set", "policy": "nope"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let policy = policies(&h).await[0].clone();
    for (target, why) in [
        (json!({"names": []}), "empty"),
        (json!({"names": ["a*"]}), "wildcard"),
        (json!({"names": ["zzz-nothing-*"]}), "wildcard again"),
        (json!({"data_stream": "a,b"}), "list"),
        (json!({"policy": "no-such-policy-here"}), "matches nothing"),
    ] {
        let r = h
            .post(
                "/api/c/mock/ilm/bulk/preview",
                &json!({"target": target, "change": {"mode": "set", "policy": policy}}),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{why}: {}",
            r.body_text()
        );
    }
    let r = h
        .post(
            "/api/c/mock/ilm/bulk/preview",
            &json!({"target": {"data_stream": "no-such-stream"}, "change": {"mode": "remove"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // Unknown fields are refused.
    let r = h
        .post(
            "/api/c/mock/ilm/bulk/preview",
            &json!({"target": {"names": ["x"]}, "change": {"mode": "remove"}, "bogus": 1}),
        )
        .await;
    assert!(r.status.is_client_error());
}

#[tokio::test]
async fn apply_streams_progress_writes_the_policy_and_guards_the_count() {
    let (h, _) = setup().await;
    let free = some_indices(&h, true, 3).await;
    let policy = policies(&h).await[0].clone();
    let body = json!({"target": {"names": free}, "change": {"mode": "set", "policy": policy}});
    let p = preview(&h, &body).await;
    let n = p["to_change"].as_u64().unwrap();
    assert_eq!(n, 3);

    // Without expected_count, with a wrong one: refused, nothing written.
    let r = h.post("/api/c/mock/ilm/bulk/apply", &body).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let mut wrong = body.clone();
    wrong["expected_count"] = json!(n + 1);
    let r = h.post("/api/c/mock/ilm/bulk/apply", &wrong).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body_text());
    let still_free = some_indices(&h, true, 500).await;
    assert!(free.iter().all(|f| still_free.contains(f)));

    let mut good = body.clone();
    good["expected_count"] = json!(n);
    let r = h.post("/api/c/mock/ilm/bulk/apply", &good).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    assert_eq!(r.header("content-type"), Some("application/x-ndjson"));
    let events = ndjson(&r.body);
    let last = events.last().unwrap();
    assert_eq!(last["type"], "result");
    assert_eq!(last["done"], n);
    assert!(last["failed"].as_array().unwrap().is_empty());

    // The indices are managed by the policy now (the caches were dropped).
    let w = h
        .get(&format!(
            "/api/c/mock/ilm/indices?policy={policy}&limit=500"
        ))
        .await
        .value();
    let managed: Vec<&str> = w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["index"].as_str().unwrap())
        .collect();
    assert!(
        free.iter().all(|f| managed.contains(&f.as_str())),
        "{managed:?}"
    );

    // The same change again: everything already uses the policy.
    let again = preview(&h, &body).await;
    assert_eq!(again["to_change"], 0);
    let r = h
        .post("/api/c/mock/ilm/bulk/apply", &{
            let mut b = body.clone();
            b["expected_count"] = json!(0);
            b
        })
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_removal_takes_the_policy_away_and_a_wide_change_needs_its_confirmation() {
    let (h, _) = setup().await;
    // Every managed index of one policy: the "move all from A" target.
    let w = h
        .get("/api/c/mock/ilm/indices?only_managed=true&limit=500")
        .await
        .value();
    let victim = w["rows"][0]["policy"].as_str().unwrap().to_owned();
    let body = json!({"target": {"policy": victim}, "change": {"mode": "remove"}});
    let p = preview(&h, &body).await;
    let n = p["to_change"].as_u64().unwrap();
    assert!(n > 0);
    let mut apply = body.clone();
    apply["expected_count"] = json!(n);
    if p["wide"] == true {
        let r = h.post("/api/c/mock/ilm/bulk/apply", &apply).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body_text());
        assert!(r.body_text().contains("confirm"));
        apply["confirm_wide"] = json!(true);
    }
    let r = h.post("/api/c/mock/ilm/bulk/apply", &apply).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let events = ndjson(&r.body);
    let last = events.last().unwrap();
    assert_eq!(last["done"], n, "{last}");
    let after = h
        .get(&format!(
            "/api/c/mock/ilm/indices?policy={victim}&limit=500"
        ))
        .await
        .value();
    // What was skipped (system indices, for example) keeps its policy; everything else lost it.
    assert_eq!(
        after["matched"].as_u64().unwrap(),
        p["matched"].as_u64().unwrap() - n
    );
}

#[tokio::test]
async fn a_data_stream_target_covers_its_backing_indices_and_names_the_stream() {
    let (h, _) = setup().await;
    let streams = h.get("/api/c/mock/data-streams?limit=500").await.value();
    let stream = streams["rows"][0]["name"].as_str().unwrap().to_owned();
    let detail = h
        .get(&format!("/api/c/mock/data-streams/{stream}"))
        .await
        .value();
    let backing = detail["backing"].as_array().unwrap().len() as u64;
    let policy = policies(&h).await[0].clone();
    let p = preview(
        &h,
        &json!({"target": {"data_stream": stream}, "change": {"mode": "set", "policy": policy}}),
    )
    .await;
    assert_eq!(p["matched"].as_u64().unwrap(), backing);
    assert_eq!(p["streams_total"], 1);
    assert_eq!(p["streams"][0]["name"], stream.as_str());
    assert_eq!(
        p["streams"][0]["indices"].as_u64().unwrap(),
        p["to_change"].as_u64().unwrap()
    );
    assert!(
        p["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("index template"))
    );
}

#[tokio::test]
async fn the_template_plan_points_at_the_template_and_builds_the_edit() {
    let (h, _) = setup().await;
    let streams = h.get("/api/c/mock/data-streams?limit=500").await.value();
    // The mock knows one stream template (mock-ds); pick a stream that uses it.
    let stream = streams["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["template"] == "mock-ds")
        .expect("a stream with the template mock-ds")["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let policy = policies(&h).await[0].clone();
    let r = h
        .post(
            "/api/c/mock/ilm/bulk/template-plan",
            &json!({"data_stream": stream, "policy": policy}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let plan = r.value();
    assert_eq!(plan["template"], "mock-ds");
    assert_eq!(plan["source_kind"], "composable");
    assert_eq!(plan["source_name"], "mock-ds");
    assert_eq!(plan["adds_setting"], true);
    assert_eq!(
        plan["after"]["template"]["settings"]["index.lifecycle.name"],
        policy.as_str()
    );
    assert!(plan["before"]["template"]["settings"]["index.lifecycle.name"].is_null());
    assert!(
        plan["shared_with"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == stream.as_str())
    );
    assert!(plan["unsupported"].is_null());
    let r = h
        .post(
            "/api/c/mock/ilm/bulk/template-plan",
            &json!({"data_stream": "no-such-stream", "policy": policy}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
