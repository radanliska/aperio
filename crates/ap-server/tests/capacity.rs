//! The Capacity planner endpoints (ARCHITECTURE 5.29) against the mock ES: the move estimate with
//! its filters and errors, the ILM what-if with its validation, and restricted accounts (a clear
//! refusal, not a crash).

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::StatusCode;
use common::{Harness, start_mock_state};
use serde_json::{Value, json};

async fn setup() -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(600, 12, None).await;
    mock.ilm().set_by_age(true);
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    (h, mock)
}

async fn mv(h: &Harness, body: Value) -> Value {
    let r = h.post("/api/c/mock/capacity/move", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    r.value()
}

async fn ilm(h: &Harness, body: Value) -> Value {
    let r = h.post("/api/c/mock/capacity/ilm", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    r.value()
}

fn regex_all(to: &str) -> Value {
    json!({"names": {"kind": "regex", "value": ".*"}, "to_tier": to})
}

#[tokio::test]
async fn a_broad_move_adds_up() {
    let (h, _) = setup().await;
    let r = mv(&h, regex_all("warm")).await;
    assert!(r["matched_indices"].as_u64().unwrap() > 0);
    let moving = &r["moving"];
    assert_eq!(
        moving["total"].as_u64().unwrap(),
        moving["primary"].as_u64().unwrap() + moving["replica"].as_u64().unwrap()
    );
    assert_eq!(
        moving["total_bytes"].as_u64().unwrap(),
        moving["primary_bytes"].as_u64().unwrap() + moving["replica_bytes"].as_u64().unwrap()
    );
    let from_sources: u64 = r["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["shards"].as_u64().unwrap())
        .sum();
    assert_eq!(from_sources, moving["total"].as_u64().unwrap());
    assert!(r["already_on_target"]["total"].as_u64().unwrap() > 0);
    assert!(
        r["tiers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["tier"] == "warm")
    );
    assert!(r["top"].as_array().unwrap().len() <= 25);
    assert!(!r["warnings"].as_array().unwrap().is_empty());
    let d = &r["duration"];
    assert!(["observed", "settings", "manual", "unknown"].contains(&d["basis"].as_str().unwrap()));
    if !d["seconds"].is_null() {
        assert!(d["seconds_low"].as_u64() <= d["seconds"].as_u64());
        assert!(d["seconds"].as_u64() <= d["seconds_high"].as_u64());
    }
}

#[tokio::test]
async fn a_manual_speed_wins_and_is_used() {
    let (h, _) = setup().await;
    let mut body = regex_all("warm");
    body["params"] = json!({"recovery_bytes_per_sec": 1_000_000, "concurrent_per_node": 3, "forcemerge_factor": 0.5});
    let r = mv(&h, body).await;
    assert_eq!(r["duration"]["basis"], "manual");
    assert_eq!(r["duration"]["per_recovery_bytes_per_sec"], 1_000_000);
    assert!(r["duration"]["seconds"].as_u64().unwrap() > 0);
    assert!(
        r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("force merge"))
    );
}

#[tokio::test]
async fn filters_narrow_the_selection() {
    let (h, _) = setup().await;
    let all = mv(&h, regex_all("cold")).await;
    let some = mv(
        &h,
        json!({"names": {"kind": "prefix", "value": "logs-"}, "to_tier": "cold", "min_age_days": 20}),
    )
    .await;
    assert!(some["matched_indices"].as_u64() < all["matched_indices"].as_u64());
    let none = mv(
        &h,
        json!({"names": {"kind": "exact", "value": "no-such-index"}, "to_tier": "cold"}),
    )
    .await;
    assert_eq!(none["matched_indices"], 0);
    let policy = mv(
        &h,
        json!({"ilm_policy": {"kind": "exact", "value": "ap-hot-warm-delete"}, "to_tier": "cold"}),
    )
    .await;
    assert!(policy["matched_indices"].as_u64().unwrap() > 0);
    assert!(policy["matched_indices"].as_u64() < all["matched_indices"].as_u64());
    let streams = mv(
        &h,
        json!({"data_stream": {"kind": "glob", "value": "*"}, "to_tier": "cold"}),
    )
    .await;
    assert!(streams["matched_indices"].as_u64().unwrap() > 0);
    // Backing indices (.ds-) are not "hidden" for the planner.
    assert!(streams["matched_indices"].as_u64() < all["matched_indices"].as_u64());
}

#[tokio::test]
async fn bad_requests_are_400_with_a_message() {
    let (h, _) = setup().await;
    for body in [
        json!({"names": {"kind": "regex", "value": "("}, "to_tier": "warm"}),
        json!({"names": {"kind": "glob", "value": ""}, "to_tier": "warm"}),
        json!({"names": {"kind": "fuzzy", "value": "x"}, "to_tier": "warm"}),
        json!({"names": {"kind": "regex", "value": "a".repeat(600)}, "to_tier": "warm"}),
        json!({"to_tier": "lukewarm"}),
        json!({"to_tier": "warm", "from_tier": "other"}),
        json!({"to_tier": "warm", "min_age_days": -1}),
        json!({"to_tier": "warm", "params": {"forcemerge_factor": 0.01}}),
        json!({"to_tier": "warm", "params": {"concurrent_per_node": 0}}),
    ] {
        let r = h.post("/api/c/mock/capacity/move", &body).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            r.body_text()
        );
        assert_eq!(r.error_kind(), "bad_request");
        assert!(!r.value()["error"]["message"].as_str().unwrap().is_empty());
    }
    let r = h
        .post("/api/c/mock/capacity/move", &json!({"nonsense": 1}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_ilm_what_if_models_the_edit() {
    let (h, _) = setup().await;
    let base = json!({"policy": {"kind": "exact", "value": "ap-hot-warm-delete"}});
    let same = ilm(&h, base.clone()).await;
    assert_eq!(same["policies"], json!(["ap-hot-warm-delete"]));
    assert!(same["indices"].as_u64().unwrap() > 0);
    let tiers = same["tiers"].as_array().unwrap();
    let names: Vec<&str> = tiers.iter().map(|t| t["tier"].as_str().unwrap()).collect();
    assert_eq!(names, ["hot", "warm", "cold", "frozen", "delete"]);
    // No edit: nothing changes.
    for t in tiers {
        assert_eq!(t["delta"], 0, "{t}");
    }
    assert_eq!(tiers[1]["days_before"], 23.0);
    assert!(tiers[4]["days_before"].is_null());

    let mut edit = base.clone();
    edit["warm"] = json!({"min_age_days": 2});
    edit["delete"] = json!({"remove": true});
    edit["forcemerge_factor"] = json!(0.5);
    let r = ilm(&h, edit).await;
    let t = r["tiers"].as_array().unwrap();
    // Warm has no end any more (the delete phase is gone).
    assert!(t[1]["days_after"].is_null());
    assert_eq!(t[0]["days_after"], 2.0);
    let sum_before: u64 = t
        .iter()
        .map(|x| x["indices_before"].as_u64().unwrap())
        .sum();
    let sum_after: u64 = t.iter().map(|x| x["indices_after"].as_u64().unwrap()).sum();
    assert_eq!(sum_before, r["indices"].as_u64().unwrap());
    assert_eq!(sum_after, sum_before);
    // No delete phase after the edit: nothing is deleted.
    assert_eq!(t[4]["indices_after"], 0);
    assert!(r["warnings"].as_array().unwrap().len() >= 3);
}

#[tokio::test]
async fn the_ilm_what_if_validates() {
    let (h, _) = setup().await;
    let policy = json!({"kind": "exact", "value": "ap-hot-warm-delete"});
    let r = h
        .post(
            "/api/c/mock/capacity/ilm",
            &json!({"policy": {"kind": "exact", "value": "no-such-policy"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body_text());
    for body in [
        // cold before warm (stored warm: 7 days)
        json!({"policy": policy, "cold": {"min_age_days": 3}}),
        json!({"policy": policy, "warm": {"min_age_days": -2}}),
        json!({"policy": policy, "forcemerge_factor": 1.5}),
        json!({"policy": {"kind": "regex", "value": "("}}),
    ] {
        let r = h.post("/api/c/mock/capacity/ilm", &body).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            r.body_text()
        );
        assert!(!r.value()["error"]["message"].as_str().unwrap().is_empty());
    }
}

#[tokio::test]
async fn the_policy_switch_estimates_and_validates() {
    let (h, _) = setup().await;
    let all = json!({"kind": "regex", "value": ".*"});
    let r = h
        .post(
            "/api/c/mock/capacity/switch",
            &json!({"names": all, "adhoc": {"base": "ap-hot-warm-delete", "warm": {"min_age_days": 1}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let v = r.value();
    assert_eq!(v["new_policy"], "(ad hoc)");
    let tiers = v["tiers"].as_array().unwrap();
    assert_eq!(tiers.len(), 5);
    let sum = |key: &str| -> u64 { tiers.iter().map(|t| t[key].as_u64().unwrap()).sum() };
    assert_eq!(sum("indices_before"), v["selected"].as_u64().unwrap());
    assert_eq!(sum("indices_after"), v["selected"].as_u64().unwrap());
    assert!(!v["by_policy"].as_array().unwrap().is_empty());
    assert!(!v["warnings"].as_array().unwrap().is_empty());
    let stored = h
        .post(
            "/api/c/mock/capacity/switch",
            &json!({"current_policy": {"kind": "exact", "value": "ap-hot-warm-delete"},
                "policy": {"kind": "exact", "value": "ap-hot-warm-delete"}}),
        )
        .await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.body_text());
    assert_eq!(stored.value()["new_policy"], "ap-hot-warm-delete");
    for t in stored.value()["tiers"].as_array().unwrap() {
        assert_eq!(t["delta"], 0, "{t}");
    }

    let policy = json!({"kind": "exact", "value": "ap-hot-warm-delete"});
    let r = h
        .post(
            "/api/c/mock/capacity/switch",
            &json!({"names": all, "policy": {"kind": "exact", "value": "no-such-policy"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body_text());
    for body in [
        json!({"policy": policy}),
        json!({"names": all}),
        json!({"names": all, "policy": policy, "adhoc": {}}),
        json!({"names": all, "adhoc": {"warm": {"min_age_days": 9}, "cold": {"min_age_days": 3}}}),
        json!({"names": all, "adhoc": {}, "forcemerge_factor": 2.0}),
        json!({"names": {"kind": "regex", "value": "("}, "policy": policy}),
    ] {
        let r = h.post("/api/c/mock/capacity/switch", &body).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            r.body_text()
        );
    }
}

#[tokio::test]
async fn a_restricted_account_is_refused_clearly() {
    let (h, mock) = setup().await;
    mock.restrict().set_cluster_privileges(Some(&["monitor"]));
    // Without read_ilm the ILM filter and the what-if are refused and say why.
    let r = h
        .post(
            "/api/c/mock/capacity/move",
            &json!({"ilm_policy": {"kind": "glob", "value": "*"}, "to_tier": "warm"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
    assert!(r.body_text().contains("_ilm"), "{}", r.body_text());
    let r = h
        .post(
            "/api/c/mock/capacity/ilm",
            &json!({"policy": {"kind": "exact", "value": "ap-hot-warm-delete"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
    let r = h
        .post(
            "/api/c/mock/capacity/switch",
            &json!({"names": {"kind": "glob", "value": "*"}, "adhoc": {}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
    // The plain move needs only what the snapshot needs.
    let r = h
        .post("/api/c/mock/capacity/move", &regex_all("warm"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
}

#[tokio::test]
async fn an_account_without_cluster_privileges_is_refused() {
    let (h, mock) = setup().await;
    mock.restrict().restrict_all_cluster();
    let r = h
        .post("/api/c/mock/capacity/move", &regex_all("warm"))
        .await;
    // The snapshot degrades to what is visible; the answer says what was refused.
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let v = r.value();
    assert!(
        v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("may not read")),
        "{v}"
    );
}

#[tokio::test]
async fn the_move_uses_the_watermarks_of_the_cluster_and_says_where_they_come_from() {
    let (h, _) = setup().await;
    let r = mv(&h, regex_all("warm")).await;
    assert_eq!(r["watermarks"]["source"], "cluster");
    assert_eq!(r["watermarks"]["low"]["raw"], "85%");
    assert!(
        r["warnings"].as_array().unwrap().iter().any(|w| w
            .as_str()
            .unwrap()
            .contains("read from the cluster settings")),
        "{r}"
    );
    // A write through the settings API shows up at once (the cached read is dropped).
    let put = h
        .put(
            "/api/c/mock/settings",
            &json!({"persistent": {"cluster.routing.allocation.disk.watermark.low": "40%"}}),
        )
        .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.body_text());
    let r = mv(&h, regex_all("warm")).await;
    assert_eq!(r["watermarks"]["low"]["raw"], "40%");
    // An account that may not read the cluster settings gets the defaults, labeled (a new
    // session, the cached read of the first one is still valid for a minute).
    let (h, mock) = setup().await;
    mock.restrict().restrict_all_cluster();
    let r = mv(&h, regex_all("warm")).await;
    assert_eq!(r["watermarks"]["source"], "default");
    assert!(
        r["watermarks"]["note"]
            .as_str()
            .unwrap()
            .contains("may not read")
    );
}
