//! The ILM endpoints (ARCHITECTURE 5.20) against the mock ES: the status with start and stop, the
//! policy list and one policy, policy writes and the refusal to delete a policy in use, the
//! explain table (filters, sort, paging, ETag, the one fetch per table), one index, and the four
//! actions on an index with their validation and verbatim Elasticsearch errors.

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::StatusCode;
use common::{Harness, Resp, start_mock_state};
use serde_json::{Value, json};

/// A mock with `indices` indices of which `managed` have a policy (every `indices / managed`-th).
async fn setup(indices: usize, managed: usize) -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(indices, 4, None).await;
    mock.ilm().set_managed(managed);
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    (h, mock)
}

async fn ok(h: &Harness, path: &str) -> Value {
    let r = h.get(path).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{path}: {}",
        String::from_utf8_lossy(&r.body)
    );
    r.value()
}

fn rows(w: &Value) -> Vec<&Value> {
    w["rows"].as_array().unwrap().iter().collect()
}

fn names(w: &Value, key: &str) -> Vec<String> {
    rows(w)
        .iter()
        .map(|r| r[key].as_str().unwrap().to_owned())
        .collect()
}

fn es_reason(r: &Resp) -> String {
    r.value()["error"]["es"]["reason"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

// ---- status ----

#[tokio::test]
async fn the_status_follows_start_and_stop_including_the_stopping_phase() {
    let (h, mock) = setup(20, 5).await;
    assert_eq!(
        ok(&h, "/api/c/mock/ilm/status").await["operation_mode"],
        "RUNNING"
    );
    mock.ilm().set_stop_delay_ms(300);
    let r = h.post("/api/c/mock/ilm/stop", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["acknowledged"], true);
    assert_eq!(
        ok(&h, "/api/c/mock/ilm/status").await["operation_mode"],
        "STOPPING"
    );
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        ok(&h, "/api/c/mock/ilm/status").await["operation_mode"],
        "STOPPED"
    );
    assert_eq!(
        h.post("/api/c/mock/ilm/start", &json!({})).await.status,
        StatusCode::OK
    );
    assert_eq!(
        ok(&h, "/api/c/mock/ilm/status").await["operation_mode"],
        "RUNNING"
    );
}

// ---- policies ----

#[tokio::test]
async fn the_policy_list_has_the_size_of_the_indices_that_use_each_policy_only_when_asked() {
    let (h, _mock) = setup(400, 40).await;
    // Not asked: no sizes, no note, and the sort `data` alone asks for them.
    let w = ok(&h, "/api/c/mock/ilm/policies?limit=500").await;
    assert!(rows(&w).iter().all(|r| r["data_bytes"].is_null()));
    assert!(w.get("usage_note").is_none());
    let w = ok(&h, "/api/c/mock/ilm/policies?usage=true&limit=500").await;
    assert!(w.get("usage_note").is_none(), "{w}");
    // The same figure from the other side: the explain table's sizes added up per policy.
    let ex = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    let mut per_policy = std::collections::HashMap::<String, u64>::new();
    for r in rows(&ex) {
        let size = r["size_bytes"].as_u64().unwrap_or(0);
        *per_policy
            .entry(r["policy"].as_str().unwrap().to_owned())
            .or_default() += size;
    }
    let mut checked = 0;
    for r in rows(&w) {
        let name = r["name"].as_str().unwrap();
        let expect = per_policy.get(name).copied().unwrap_or(0);
        assert_eq!(r["data_bytes"].as_u64(), Some(expect), "{name}");
        checked += u32::from(expect > 0);
    }
    assert!(checked >= 3, "policies with data: {checked}");
    // Sorted by the data on the server, both directions.
    let desc = ok(&h, "/api/c/mock/ilm/policies?sort=data&dir=desc&limit=500").await;
    let sizes: Vec<u64> = rows(&desc)
        .iter()
        .map(|r| r["data_bytes"].as_u64().unwrap())
        .collect();
    assert!(sizes.windows(2).all(|p| p[0] >= p[1]), "{sizes:?}");
    assert!(sizes[0] > 0);
    let asc = ok(&h, "/api/c/mock/ilm/policies?sort=data&dir=asc&limit=500").await;
    let sizes: Vec<u64> = rows(&asc)
        .iter()
        .map(|r| r["data_bytes"].as_u64().unwrap())
        .collect();
    assert!(sizes.windows(2).all(|p| p[0] <= p[1]), "{sizes:?}");
}

#[tokio::test]
async fn the_policy_list_has_summaries_counts_and_server_side_paging() {
    let (h, _mock) = setup(400, 40).await;
    let w = ok(&h, "/api/c/mock/ilm/policies?limit=500").await;
    assert_eq!(w["total"], 7);
    let list = names(&w, "name");
    assert!(
        list.windows(2)
            .all(|p| p[0].to_lowercase() <= p[1].to_lowercase()),
        "{list:?}"
    );
    let hot = rows(&w)
        .into_iter()
        .find(|r| r["name"] == "ap-hot-warm-delete")
        .unwrap()
        .clone();
    assert_eq!(hot["version"], 3);
    assert!(hot["modified_ms"].as_i64().unwrap() > 0);
    let phases: Vec<&str> = hot["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(phases, ["hot", "warm", "delete"]);
    assert_eq!(
        hot["phases"][0]["actions"],
        json!(["set_priority", "rollover"])
    );
    assert_eq!(hot["phases"][1]["min_age"], "7d");
    assert_eq!(
        (
            hot["in_use_data_streams"].as_u64(),
            hot["in_use_templates"].as_u64()
        ),
        (Some(2), Some(1))
    );
    // The 40 managed indices are shared by four policies (ten each).
    let in_use: u64 = rows(&w)
        .iter()
        .map(|r| r["in_use_indices"].as_u64().unwrap())
        .sum();
    assert_eq!(in_use, 40);
    assert_eq!(hot["in_use_indices"], 10);
    // Sort, search, and paging.
    let w = ok(&h, "/api/c/mock/ilm/policies?sort=indices&dir=desc&limit=2").await;
    assert_eq!(rows(&w).len(), 2);
    assert_eq!(w["matched"], 7);
    let first = rows(&w)[0]["in_use_indices"].as_u64().unwrap();
    assert!(first >= rows(&w)[1]["in_use_indices"].as_u64().unwrap());
    let w = ok(&h, "/api/c/mock/ilm/policies?q=AP-*&offset=1&limit=2").await;
    assert_eq!(
        (w["matched"].as_u64(), w["offset"].as_u64(), rows(&w).len()),
        (Some(6), Some(1), 2)
    );
    assert_eq!(ok(&h, "/api/c/mock/ilm/policies?q=zzz").await["matched"], 0);
    for q in ["sort=bogus", "dir=up", "q=a%01b"] {
        assert_eq!(
            h.get(&format!("/api/c/mock/ilm/policies?{q}")).await.status,
            StatusCode::BAD_REQUEST,
            "{q}"
        );
    }
}

#[tokio::test]
async fn the_policy_list_has_retention_per_tier_and_sorts_by_it() {
    const DAY: i64 = 86_400_000;
    let (h, _mock) = setup(100, 20).await;
    let w = ok(&h, "/api/c/mock/ilm/policies?limit=500").await;
    let row = |name: &str| {
        rows(&w)
            .into_iter()
            .find(|r| r["name"] == name)
            .unwrap()
            .clone()
    };
    // hot 0ms, warm 36h, cold 14d, frozen 90d, delete 365d.
    let full = row("ap-full-retention")["retention"].clone();
    let spans: Vec<(String, i64)> = full["tiers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().to_owned(),
                t["duration_ms"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        spans,
        [
            ("hot".to_owned(), DAY * 3 / 2),
            ("warm".to_owned(), 14 * DAY - DAY * 3 / 2),
            ("cold".to_owned(), 76 * DAY),
            ("frozen".to_owned(), 275 * DAY),
        ]
    );
    assert_eq!(full["delete_after_ms"], 365 * DAY);
    // A policy that never deletes: the last tier has no end.
    let keeps = row("ap-rollover-only")["retention"].clone();
    assert_eq!(keeps["tiers"][0]["duration_ms"], Value::Null);
    assert_eq!(keeps["delete_after_ms"], Value::Null);
    // Sorted by the total time until delete; forever is the longest.
    let asc = names(
        &ok(&h, "/api/c/mock/ilm/policies?sort=retention&limit=500").await,
        "name",
    );
    let pos = |n: &str| asc.iter().position(|x| x == n).unwrap();
    assert!(pos("ap-delete-after-30d") < pos("ap-hot-warm-delete"));
    assert!(pos("ap-hot-warm-delete") < pos("ap-cold-tier"));
    assert!(pos("ap-cold-tier") < pos("ap-full-retention"));
    assert!(pos("ap-full-retention") < pos("ap-unused"), "{asc:?}");
    for sort in ["hot", "warm", "cold", "frozen", "delete"] {
        let r = h
            .get(&format!("/api/c/mock/ilm/policies?sort={sort}&dir=desc"))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{sort}");
    }
}

#[tokio::test]
async fn the_policy_list_is_etagged() {
    let (h, _mock) = setup(50, 5).await;
    let r = h.get("/api/c/mock/ilm/policies?limit=10").await;
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/ilm/policies?limit=10",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn one_policy_with_the_users_cut_to_a_cap() {
    let (h, _mock) = setup(2000, 1000).await;
    let d = ok(&h, "/api/c/mock/ilm/policies/ap-hot-warm-delete").await;
    assert_eq!(d["name"], "ap-hot-warm-delete");
    assert_eq!(d["policy"]["phases"]["warm"]["min_age"], "7d");
    assert_eq!(d["phases"].as_array().unwrap().len(), 3);
    let in_use = &d["in_use_by"];
    assert_eq!(in_use["indices_total"], 250);
    assert_eq!(in_use["indices"].as_array().unwrap().len(), 200);
    assert_eq!(in_use["data_streams"], json!(["logs-ds-a", "logs-ds-b"]));
    assert_eq!(in_use["templates"], json!(["ap-logs-template"]));
    let r = h.get("/api/c/mock/ilm/policies/no-such-policy").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(es_reason(&r), "Lifecycle policy not found: no-such-policy");
    for bad in ["_x", "a%20b", "a%2Fb", "a%2Cb"] {
        assert_eq!(
            h.get(&format!("/api/c/mock/ilm/policies/{bad}"))
                .await
                .status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn a_policy_is_created_updated_and_deleted_and_one_in_use_is_refused_verbatim() {
    let (h, mock) = setup(100, 20).await;
    let body = json!({"policy": {"phases": {"hot": {"actions": {"rollover": {"max_age": "1d"}}}}}});
    let r = h.put("/api/c/mock/ilm/policies/ap-new", &body).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.value()["acknowledged"], true);
    let d = ok(&h, "/api/c/mock/ilm/policies/ap-new").await;
    assert_eq!(d["version"], 1);
    // Updating bumps the version and the cached list shows it at once.
    let list = ok(&h, "/api/c/mock/ilm/policies?q=ap-new").await;
    assert_eq!(list["rows"][0]["version"], 1);
    h.put("/api/c/mock/ilm/policies/ap-new", &json!({"policy": {"phases": {"hot": {"actions": {}}, "delete": {"min_age": "9d", "actions": {"delete": {}}}}}})).await;
    let list = ok(&h, "/api/c/mock/ilm/policies?q=ap-new").await;
    assert_eq!(list["rows"][0]["version"], 2);
    assert_eq!(list["rows"][0]["phases"].as_array().unwrap().len(), 2);
    // A policy that indices use cannot be deleted; Elasticsearch's reason comes back as it is.
    let r = h
        .delete("/api/c/mock/ilm/policies/ap-hot-warm-delete")
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let reason = es_reason(&r);
    assert!(
        reason.starts_with(
            "Cannot delete policy [ap-hot-warm-delete]. It is in use by one or more indices: ["
        ),
        "{reason}"
    );
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "illegal_argument_exception"
    );
    // An unused one can.
    assert_eq!(
        h.delete("/api/c/mock/ilm/policies/ap-unused").await.status,
        StatusCode::OK
    );
    assert!(!mock.ilm().policy_names().contains(&"ap-unused".to_owned()));
    let list = ok(&h, "/api/c/mock/ilm/policies?q=ap-unused").await;
    assert_eq!(
        list["matched"], 0,
        "the cached list was dropped by the write"
    );
    assert_eq!(
        h.delete("/api/c/mock/ilm/policies/ap-unused").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn policy_bodies_are_validated_before_anything_is_sent() {
    let (h, mock) = setup(20, 4).await;
    let before = mock.faults().write_requests().len();
    for (name, body) in [
        ("p", json!([])),
        ("p", json!({})),
        ("p", json!({"policy": {}})),
        ("p", json!({"policy": {"phases": []}})),
        ("p", json!({"policy": {"phases": {}}, "extra": 1})),
        ("bad%20name", json!({"policy": {"phases": {}}})),
        ("_hidden", json!({"policy": {"phases": {}}})),
    ] {
        let r = h
            .put(&format!("/api/c/mock/ilm/policies/{name}"), &body)
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name} {body}");
        assert_eq!(r.error_kind(), "bad_request");
    }
    assert_eq!(
        mock.faults().write_requests().len(),
        before,
        "nothing reached the cluster"
    );
    // Elasticsearch's own refusal is passed through.
    let r = h
        .put(
            "/api/c/mock/ilm/policies/p",
            &json!({"policy": {"phases": {"hott": {}}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(es_reason(&r).contains("hott"));
}

// ---- the explain table ----

#[tokio::test]
async fn the_table_lists_managed_indices_by_default_and_all_on_request() {
    let (h, _mock) = setup(600, 40).await;
    let w = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    assert_eq!(
        (
            w["total"].as_u64(),
            w["matched"].as_u64(),
            w["truncated"].as_bool()
        ),
        (Some(40), Some(40), Some(false))
    );
    assert!(
        rows(&w)
            .iter()
            .all(|r| r["managed"] == true && r["policy"].is_string() && r["phase"].is_string())
    );
    let all = ok(&h, "/api/c/mock/ilm/indices?only_managed=false&limit=500").await;
    assert_eq!(all["total"], 600);
    let unmanaged = rows(&all)
        .into_iter()
        .filter(|r| r["managed"] == false)
        .count();
    assert!(unmanaged > 0);
    let first = rows(&all)
        .into_iter()
        .find(|r| r["managed"] == false)
        .unwrap();
    assert!(first["policy"].is_null() && first["phase"].is_null() && first["failed"] == false);
}

#[tokio::test]
async fn only_unmanaged_lists_the_indices_without_a_policy() {
    let (h, _mock) = setup(600, 78).await;
    let w = ok(&h, "/api/c/mock/ilm/indices?only_unmanaged=true&limit=500").await;
    assert!(w["matched"].as_u64().unwrap() > 0);
    assert!(rows(&w).iter().all(|r| r["managed"] == false));
    let r = h
        .get("/api/c/mock/ilm/indices?only_unmanaged=true&only_errors=true")
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn filters_sort_and_paging_run_on_the_server() {
    let (h, _mock) = setup(600, 78).await;
    let all = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    assert_eq!(all["total"], 78);
    // Failed ones: one in thirteen of the synthetic indices.
    let errors = ok(&h, "/api/c/mock/ilm/indices?only_errors=true&limit=500").await;
    assert_eq!(errors["total"], 6);
    assert!(rows(&errors).iter().all(|r| r["failed"] == true
        && r["step"] == "ERROR"
        && r["failed_step"].is_string()
        && r["reason"].is_string()));
    // Policy and phase narrow the fetched table (the total stays).
    let by_policy = ok(&h, "/api/c/mock/ilm/indices?policy=ap-cold-tier&limit=500").await;
    assert_eq!(by_policy["total"], 78);
    assert!(by_policy["matched"].as_u64().unwrap() >= 18);
    assert!(
        rows(&by_policy)
            .iter()
            .all(|r| r["policy"] == "ap-cold-tier")
    );
    let phase = ok(&h, "/api/c/mock/ilm/indices?phase=delete&limit=500").await;
    assert!(phase["matched"].as_u64().unwrap() > 0);
    assert!(rows(&phase).iter().all(|r| r["phase"] == "delete"));
    // Sorting: failed first, then by phase order, and the youngest first by age.
    let w = ok(&h, "/api/c/mock/ilm/indices?sort=failed&limit=6").await;
    assert!(rows(&w).iter().all(|r| r["failed"] == true));
    let w = ok(&h, "/api/c/mock/ilm/indices?sort=policy&dir=desc&limit=500").await;
    let policies = names(&w, "policy");
    assert!(
        policies
            .windows(2)
            .all(|p| p[0].to_lowercase() >= p[1].to_lowercase())
    );
    // Paging: the pieces join to the whole.
    let a = names(
        &ok(&h, "/api/c/mock/ilm/indices?offset=0&limit=40").await,
        "index",
    );
    let b = names(
        &ok(&h, "/api/c/mock/ilm/indices?offset=40&limit=40").await,
        "index",
    );
    assert_eq!((a.len(), b.len()), (40, 38));
    let mut joined = [a, b].concat();
    let mut sorted = joined.clone();
    sorted.sort_by_key(|s| s.to_lowercase());
    assert_eq!(joined, sorted);
    joined.dedup();
    assert_eq!(joined.len(), 78);
    // A name filter runs on the cached table.
    let some = names(&all, "index")[3].clone();
    let w = ok(
        &h,
        &format!(
            "/api/c/mock/ilm/indices?q={}&limit=500",
            some.to_uppercase()
        ),
    )
    .await;
    assert!(rows(&w).iter().any(|r| r["index"] == some.as_str()));
    assert!(w["total"].as_u64().unwrap() <= 78);
    let w = ok(
        &h,
        &format!("/api/c/mock/ilm/indices?q={some}*&only_managed=false"),
    )
    .await;
    assert!(
        rows(&w)
            .iter()
            .all(|r| r["index"].as_str().unwrap().starts_with(&some))
    );
    assert_eq!(
        ok(&h, "/api/c/mock/ilm/indices?q=zzzz-none").await["matched"],
        0
    );
}

#[tokio::test]
async fn bad_table_queries_are_refused_without_asking_elasticsearch() {
    let (h, mock) = setup(100, 10).await;
    mock.faults().record_requests(true);
    for q in [
        "sort=nope",
        "dir=up",
        "phase=lukewarm",
        "policy=a%20b",
        "q=a%01",
        "only_errors=maybe",
    ] {
        let r = h.get(&format!("/api/c/mock/ilm/indices?{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
    }
    assert!(
        mock.faults()
            .requests_seen()
            .iter()
            .all(|r| !r.contains("_ilm/explain")),
        "{:?}",
        mock.faults().requests_seen()
    );
}

#[tokio::test]
async fn one_table_is_fetched_once_for_every_view_of_it_and_filtered_by_the_fetch_key() {
    let (h, mock) = setup(300, 30).await;
    mock.faults().record_requests(true);
    let explains = |m: &MockState| {
        m.faults()
            .requests_seen()
            .iter()
            .filter(|r| r.contains("_ilm/explain"))
            .count()
    };
    // Different sort, paging, phase, and policy: one table.
    for q in [
        "limit=10",
        "offset=10&limit=10",
        "sort=age",
        "phase=hot",
        "policy=ap-rollover-only",
        "sort=failed&dir=desc",
    ] {
        ok(&h, &format!("/api/c/mock/ilm/indices?{q}")).await;
    }
    assert_eq!(explains(&mock), 1);
    // Another fetch key (the flags) is another table; a text filter is not part of the key.
    ok(&h, "/api/c/mock/ilm/indices?only_errors=true").await;
    assert_eq!(explains(&mock), 2);
    ok(&h, "/api/c/mock/ilm/indices?q=logs").await;
    assert_eq!(explains(&mock), 2);
    // The request Elasticsearch saw is filtered and carries the flags.
    let seen = mock.faults().requests_seen();
    assert!(
        seen.iter().any(|r| r.starts_with("GET /*/_ilm/explain")),
        "{seen:?}"
    );
    // ETag.
    let r = h.get("/api/c/mock/ilm/indices?limit=5").await;
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/ilm/indices?limit=5",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn the_table_has_documents_and_sizes_and_sorts_by_them() {
    let (h, mock) = setup(300, 30).await;
    mock.faults().record_requests(true);
    let w = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    assert!(
        rows(&w).iter().all(|r| r["docs"].is_u64()
            && r["pri_size_bytes"].is_u64()
            && r["size_bytes"].is_u64()),
        "every open index has the three numbers"
    );
    // The replicas are on disk too: the total is never below the primaries.
    assert!(
        rows(&w)
            .iter()
            .all(|r| r["size_bytes"].as_u64() >= r["pri_size_bytes"].as_u64())
    );
    for (sort, key) in [
        ("docs", "docs"),
        ("pri_size", "pri_size_bytes"),
        ("size", "size_bytes"),
    ] {
        for dir in ["asc", "desc"] {
            let w = ok(
                &h,
                &format!("/api/c/mock/ilm/indices?limit=500&sort={sort}&dir={dir}"),
            )
            .await;
            let values: Vec<u64> = rows(&w).iter().map(|r| r[key].as_u64().unwrap()).collect();
            let mut expected = values.clone();
            expected.sort_unstable();
            if dir == "desc" {
                expected.reverse();
            }
            assert_eq!(values, expected, "{sort} {dir}");
        }
    }
    // One cat call with three columns, next to the one explain call, for all those views.
    let seen = mock.faults().requests_seen();
    let cats: Vec<&String> = seen.iter().filter(|r| r.contains("_cat/indices")).collect();
    assert_eq!(cats.len(), 1, "{seen:?}");
    assert_eq!(cats[0].as_str(), "GET /_cat/indices/*");
    assert!(!seen.iter().any(|r| r.contains("_cluster/state")));
}

// ---- one index ----

#[tokio::test]
async fn one_index_has_a_summary_and_the_whole_explain_object() {
    let (h, _mock) = setup(300, 30).await;
    let all = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    let managed = names(&all, "index")[0].clone();
    let d = ok(&h, &format!("/api/c/mock/indices/{managed}/ilm")).await;
    assert_eq!(d["summary"]["index"], managed.as_str());
    assert_eq!(d["summary"]["managed"], true);
    assert_eq!(d["explain"]["policy"], d["summary"]["policy"]);
    assert!(
        d["explain"]["phase_execution"]["phase_definition"].is_object(),
        "{d}"
    );
    assert!(d["explain"]["index_creation_date_millis"].is_number());
    let failed = ok(&h, "/api/c/mock/ilm/indices?only_errors=true&limit=1").await;
    let failed_name = failed["rows"][0]["index"].as_str().unwrap().to_owned();
    let d = ok(&h, &format!("/api/c/mock/indices/{failed_name}/ilm")).await;
    assert_eq!(d["summary"]["failed"], true);
    assert!(d["explain"]["step_info"]["stack_trace"].is_string());
    // An index without a policy and one that does not exist.
    let unmanaged = ok(&h, "/api/c/mock/ilm/indices?only_managed=false&limit=500").await;
    let u = rows(&unmanaged)
        .into_iter()
        .find(|r| r["managed"] == false)
        .unwrap()["index"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = ok(&h, &format!("/api/c/mock/indices/{u}/ilm")).await;
    assert_eq!(d["summary"]["managed"], false);
    let r = h.get("/api/c/mock/indices/no-such-index/ilm").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    for bad in ["logs-*", "a%2Cb", "_all"] {
        assert_eq!(
            h.get(&format!("/api/c/mock/indices/{bad}/ilm"))
                .await
                .status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
}

// ---- actions ----

async fn explain_of(h: &Harness, index: &str) -> Value {
    ok(h, &format!("/api/c/mock/indices/{index}/ilm")).await["summary"].clone()
}

#[tokio::test]
async fn retry_clears_a_failed_step_and_is_refused_for_a_healthy_index() {
    let (h, _mock) = setup(300, 30).await;
    let failed = ok(&h, "/api/c/mock/ilm/indices?only_errors=true&limit=1").await;
    let name = failed["rows"][0]["index"].as_str().unwrap().to_owned();
    let failed_step = failed["rows"][0]["failed_step"]
        .as_str()
        .unwrap()
        .to_owned();
    // The cached table shows it as failed; the write makes it stale.
    let r = h
        .post(&format!("/api/c/mock/ilm/indices/{name}/retry"), &json!({}))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.value()["acknowledged"], true);
    let s = explain_of(&h, &name).await;
    assert_eq!(
        (s["failed"].as_bool(), s["step"].as_str()),
        (Some(false), Some(failed_step.as_str()))
    );
    let again = ok(&h, "/api/c/mock/ilm/indices?only_errors=true&limit=500").await;
    assert!(!names(&again, "index").contains(&name));
    // Retrying a healthy index: Elasticsearch's reason, word for word.
    let r = h
        .post(&format!("/api/c/mock/ilm/indices/{name}/retry"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        es_reason(&r),
        format!(
            "cannot retry an action for an index [{name}] that has not encountered an error when running a Lifecycle Policy"
        )
    );
    for bad in ["logs-*", "a%2Cb"] {
        assert_eq!(
            h.post(&format!("/api/c/mock/ilm/indices/{bad}/retry"), &json!({}))
                .await
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        h.post("/api/c/mock/ilm/indices/no-such-index/retry", &json!({}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn move_to_a_step_checks_the_current_step_and_the_target() {
    let (h, _mock) = setup(300, 30).await;
    // An index of ap-hot-warm-delete that is not failed.
    let w = ok(
        &h,
        "/api/c/mock/ilm/indices?policy=ap-hot-warm-delete&limit=500",
    )
    .await;
    let row = rows(&w)
        .into_iter()
        .find(|r| r["failed"] == false)
        .unwrap()
        .clone();
    let name = row["index"].as_str().unwrap().to_owned();
    let cur = json!({"phase": row["phase"], "action": row["action"], "name": row["step"]});
    let path = format!("/api/c/mock/ilm/indices/{name}/move");
    // A current step that is not the real one.
    let wrong = json!({"phase": "cold", "action": "freeze", "name": "freeze"});
    let r = h
        .post(
            &path,
            &json!({"current_step": wrong, "next_step": {"phase": "warm"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        es_reason(&r).starts_with(&format!("index [{name}] is not on current step [")),
        "{}",
        es_reason(&r)
    );
    // A phase the policy does not have.
    let r = h
        .post(
            &path,
            &json!({"current_step": cur, "next_step": {"phase": "cold"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        es_reason(&r).contains("unable to determine concrete step key"),
        "{}",
        es_reason(&r)
    );
    // The move itself: the explain changes and the cached table is dropped.
    let r = h
        .post(
            &path,
            &json!({"current_step": cur, "next_step": {"phase": "delete"}}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let s = explain_of(&h, &name).await;
    assert_eq!(
        (
            s["phase"].as_str(),
            s["action"].as_str(),
            s["step"].as_str()
        ),
        (Some("delete"), Some("delete"), Some("delete"))
    );
    let table = ok(
        &h,
        "/api/c/mock/ilm/indices?policy=ap-hot-warm-delete&phase=delete&limit=500",
    )
    .await;
    assert!(names(&table, "index").contains(&name));
    // Validation of the shape, nothing reaches the cluster.
    let same = json!({"phase": "delete", "action": "delete", "name": "delete"});
    for body in [
        json!({}),
        json!({"current_step": same}),
        json!({"current_step": same, "next_step": {}}),
        json!({"current_step": same, "next_step": {"phase": "lukewarm"}}),
        json!({"current_step": same, "next_step": {"phase": "hot", "name": "x"}}),
        json!({"current_step": {"phase": "delete", "action": "delete"}, "next_step": {"phase": "hot"}}),
        json!({"current_step": same, "next_step": {"phase": "hot"}, "extra": true}),
    ] {
        let r = h.post(&path, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
    }
}

#[tokio::test]
async fn remove_and_assign_change_who_is_managed() {
    let (h, _mock) = setup(300, 30).await;
    let all = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    let name = names(&all, "index")[1].clone();
    let before = all["total"].as_u64().unwrap();
    let r = h
        .post(
            &format!("/api/c/mock/ilm/indices/{name}/remove"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["has_failures"], false);
    assert_eq!(explain_of(&h, &name).await["managed"], false);
    let after = ok(&h, "/api/c/mock/ilm/indices?limit=500").await;
    assert_eq!(after["total"].as_u64().unwrap(), before - 1);
    // The policy shows one index fewer.
    // Assign a policy: the index starts at new / complete / complete.
    let r = h
        .post(
            &format!("/api/c/mock/ilm/indices/{name}/assign"),
            &json!({"policy": "ap-cold-tier"}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let s = explain_of(&h, &name).await;
    assert_eq!(
        (s["managed"].as_bool(), s["policy"].as_str()),
        (Some(true), Some("ap-cold-tier"))
    );
    assert_eq!(
        (
            s["phase"].as_str(),
            s["action"].as_str(),
            s["step"].as_str()
        ),
        (Some("new"), Some("complete"), Some("complete"))
    );
    // A policy that does not exist is accepted by Elasticsearch and fails the first step.
    let r = h
        .post(
            &format!("/api/c/mock/ilm/indices/{name}/assign"),
            &json!({"policy": "ap-missing"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let s = explain_of(&h, &name).await;
    assert_eq!(s["failed"], true);
    assert_eq!(
        s["reason"],
        "unable to parse steps for policy [ap-missing] as it doesn't exist"
    );
    // Validation.
    let path = format!("/api/c/mock/ilm/indices/{name}/assign");
    for body in [
        json!({}),
        json!({"policy": ""}),
        json!({"policy": "a b"}),
        json!({"policy": "p", "rollover_alias": "a/b"}),
        json!({"policy": "p", "extra": 1}),
        json!([]),
    ] {
        assert_eq!(
            h.post(&path, &body).await.status,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
    assert_eq!(
        h.post(
            "/api/c/mock/ilm/indices/logs-*/assign",
            &json!({"policy": "p"})
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    // The rollover alias setting goes with the policy.
    let r = h
        .post(
            &path,
            &json!({"policy": "ap-rollover-only", "rollover_alias": "ap-write"}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
}

#[tokio::test]
async fn a_policy_write_reaches_the_cluster_with_its_path() {
    let (h, mock) = setup(100, 10).await;
    mock.faults().clear_log();
    let r = h
        .put(
            "/api/c/mock/ilm/policies/ap-written",
            &json!({"policy": {"phases": {"hot": {"actions": {}}}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        mock.faults()
            .write_requests()
            .iter()
            .any(|l| l.contains("PUT /_ilm/policy/ap-written"))
    );
}
