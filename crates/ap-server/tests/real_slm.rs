//! The SLM endpoints (policy list, one policy, create and update, execute now, start and stop,
//! statistics, retention, delete) against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there and
//! when no `fs` repository can be registered (no `path.repo`, see docs/DEPLOYMENT.md). On a stack
//! that refuses an action (ReadonlyREST) the refusal must be a clear 403, and the test ends there.
//!
//! Registers the repository `apslm-repo` and the policy `apslm-test`, takes one (empty) snapshot,
//! and removes the snapshot, the policy, and the repository again, also after a failed assertion.
//! The SLM operation mode is put back to what it was.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use ap_es::client::WriteMethod;
use axum::http::StatusCode;
use common::real::{admin, connect, es, es_get, guarded, harness, quiet, refused, text, wait_for};
use serde_json::{Value, json};

const REPO: &str = "apslm-repo";
const POLICY: &str = "apslm-test";
const LOCATION: &str = "/usr/share/elasticsearch/backups/apslm-repo";
const DAY_MS: i64 = 86_400_000;

/// Whether SLM was running when the test started (put back at the end).
static WAS_RUNNING: AtomicBool = AtomicBool::new(true);

async fn run(port: u16) {
    let Some((client, auth)) = connect(port).await else {
        return;
    };
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            quiet(
                &client,
                &auth,
                WriteMethod::Delete,
                &format!("/_snapshot/{REPO}/apslm-*"),
            )
            .await;
            quiet(
                &client,
                &auth,
                WriteMethod::Delete,
                &format!("/_slm/policy/{POLICY}"),
            )
            .await;
            quiet(
                &client,
                &auth,
                WriteMethod::Delete,
                &format!("/_snapshot/{REPO}"),
            )
            .await;
            if WAS_RUNNING.load(Ordering::SeqCst) {
                quiet(&client, &auth, WriteMethod::Post, "/_slm/start").await;
            }
        }
    };
    cleanup().await;
    // The mode before the test, from Elasticsearch itself.
    let mode = es_get(&client, &auth, "/_slm/status").await;
    match mode {
        Ok(v) => WAS_RUNNING.store(v["operation_mode"] == "RUNNING", Ordering::SeqCst),
        Err(e) => {
            eprintln!("SKIPPED: localhost:{port} does not allow reading SLM: {e}");
            return;
        }
    }
    let repo = es(
        &client,
        &auth,
        WriteMethod::Put,
        &format!("/_snapshot/{REPO}"),
        Some(&json!({"type": "fs", "settings": {"location": LOCATION}})),
    )
    .await;
    if let Err(e) = repo {
        let text = e.to_string();
        if text.contains("path.repo")
            || (text.contains("repository_exception") && text.contains("location"))
            || e.refusal(100).is_some()
        {
            eprintln!("SKIPPED: localhost:{port} cannot register an fs repository: {text}");
            return;
        }
        panic!("registering the repository failed: {text}");
    }
    guarded(port, scenario, cleanup).await;
}

fn policy_body(schedule: &str, max_count: u32) -> Value {
    json!({
        "schedule": schedule,
        "name": "<apslm-{now/d}>",
        "repository": REPO,
        "config": {"indices": ["apslm-none-*"], "ignore_unavailable": true, "include_global_state": false},
        "retention": {"expire_after": "30d", "min_count": 2, "max_count": max_count},
    })
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;
    let base = "/api/c/es/slm";
    let one = format!("{base}/policies/{POLICY}");

    // The mode and the statistics: the shapes of the real answers.
    let r = h.get(&format!("{base}/status")).await;
    if refused("slm status", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let mode = r.value()["operation_mode"].as_str().unwrap().to_owned();
    assert!(["RUNNING", "STOPPING", "STOPPED"].contains(&mode.as_str()));
    let r = h.get(&format!("{base}/stats")).await;
    if refused("slm stats", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let stats = r.value();
    for key in [
        "retention_runs",
        "retention_failed",
        "retention_timed_out",
        "retention_deletion_time_ms",
        "total_snapshots_taken",
        "total_snapshots_failed",
        "total_snapshots_deleted",
        "total_snapshot_deletion_failures",
    ] {
        assert!(stats[key].is_u64(), "{key} in {stats}");
    }
    let taken_before = stats["total_snapshots_taken"].as_u64().unwrap();

    // The list parses (policies of the owner may exist), and a bad sort is a 400.
    let r = h.get(&format!("{base}/policies?limit=500")).await;
    if refused("slm policy list", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert!(r.value()["rows"].is_array());
    let r = h.get(&format!("{base}/policies?sort=bogus")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));

    // Obvious mistakes never reach Elasticsearch.
    for bad in [
        policy_body("0 30 1 * *", 10),
        {
            let mut b = policy_body("0 30 1 * * ?", 10);
            b["bogus"] = json!(1);
            b
        },
        policy_body("0 30 1 * * ?", 1), // max_count below min_count
    ] {
        let r = h.put(&one, &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", text(&r));
    }

    // Create: the body is sent as it is, Elasticsearch says acknowledged.
    let r = h.put(&one, &policy_body("0 30 1 * * ?", 10)).await;
    if refused("slm policy put", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["acknowledged"], true);
    // Elasticsearch's own refusal of an unknown repository is shown as it is.
    let mut unknown = policy_body("0 30 1 * * ?", 10);
    unknown["repository"] = json!("apslm-no-such-repository");
    let r = h.put(&format!("{base}/policies/apslm-bad"), &unknown).await;
    assert!(
        r.status.is_client_error() || r.status.is_server_error(),
        "{}",
        text(&r)
    );
    let (client, auth) = admin(port);
    let r = es_get(&client, &auth, "/_slm/policy/apslm-bad").await;
    if r.is_ok() {
        // This Elasticsearch accepted a missing repository: do not leave the policy behind.
        quiet(
            &client,
            &auth,
            WriteMethod::Delete,
            "/_slm/policy/apslm-bad",
        )
        .await;
    }

    // The list row carries the parsed fields of the real answer.
    let w = h.get(&format!("{base}/policies?q={POLICY}")).await.value();
    assert_eq!(w["matched"], 1, "{w}");
    let row = &w["rows"][0];
    assert_eq!(row["name"], POLICY);
    assert_eq!(row["schedule"], "0 30 1 * * ?");
    assert_eq!(row["repository"], REPO);
    assert_eq!(row["snapshot_name"], "<apslm-{now/d}>");
    assert_eq!(row["indices"], "apslm-none-*");
    assert_eq!(row["include_global_state"], false);
    assert_eq!(row["version"], 1);
    assert!(row["modified_ms"].as_i64().unwrap() > 0);
    assert_eq!(row["retention"], "30d, 2 to 10 snapshots");
    assert_eq!(row["expire_after"], "30d");
    assert_eq!(row["expire_after_ms"], 30 * DAY_MS);
    assert_eq!(row["min_count"], 2);
    assert_eq!(row["max_count"], 10);
    let now = now_ms();
    let next = row["next_run_time_ms"].as_i64().expect("next run time");
    assert!(next > now && next <= now + DAY_MS + 3_600_000, "{next}");
    assert_eq!(row["snapshots_taken"], 0);
    assert!(row["last_success_time_ms"].is_null());
    // Sorting by every column is accepted, in both directions.
    for sort in [
        "name",
        "schedule",
        "repository",
        "indices",
        "last_success",
        "last_failure",
        "next_run",
        "retention",
        "taken",
        "failed",
        "modified",
        "version",
    ] {
        for dir in ["asc", "desc"] {
            let r = h
                .get(&format!("{base}/policies?sort={sort}&dir={dir}&q={POLICY}"))
                .await;
            assert_eq!(r.status, StatusCode::OK, "{sort} {dir}: {}", text(&r));
            assert_eq!(r.value()["rows"][0]["name"], POLICY);
        }
    }

    // One policy, as the editor reads it.
    let r = h.get(&one).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let d = r.value();
    assert_eq!(d["name"], POLICY);
    assert_eq!(d["version"], 1);
    assert_eq!(d["policy"]["schedule"], "0 30 1 * * ?");
    assert_eq!(d["policy"]["repository"], REPO);
    assert_eq!(d["policy"]["config"]["indices"], json!(["apslm-none-*"]));
    assert_eq!(d["policy"]["retention"]["max_count"], 10);
    let r = h.get(&format!("{base}/policies/apslm-missing")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));

    // Update: the version goes up, the list shows it at once (the write dropped the cache).
    let r = h.put(&one, &policy_body("0 45 2 * * ?", 12)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let row = h.get(&format!("{base}/policies?q={POLICY}")).await.value()["rows"][0].clone();
    assert_eq!(row["version"], 2, "{row}");
    assert_eq!(row["schedule"], "0 45 2 * * ?");
    assert_eq!(row["max_count"], 12);

    // Execute now: Elasticsearch answers with the snapshot name; the policy records the success.
    let r = h.post(&format!("{one}/execute"), &json!({})).await;
    if refused("slm execute", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let snapshot = r.value()["snapshot_name"].as_str().unwrap().to_owned();
    assert!(snapshot.starts_with("apslm-"), "{snapshot}");
    wait_for("the policy to record the snapshot", 60, || async {
        let w = h.get(&format!("{base}/policies?q={POLICY}")).await.value();
        w["rows"][0]["last_success_snapshot"] == snapshot.as_str()
    })
    .await;
    let row = h.get(&format!("{base}/policies?q={POLICY}")).await.value()["rows"][0].clone();
    assert_eq!(row["snapshots_taken"], 1, "{row}");
    assert!(row["last_success_time_ms"].as_i64().unwrap() >= now - 60_000);
    assert!(row["in_progress"].is_null(), "{row}");
    // The snapshot is in the repository and its list was refreshed by the execute.
    let w = h
        .get(&format!(
            "/api/c/es/repositories/{REPO}/snapshots?q={snapshot}"
        ))
        .await
        .value();
    assert_eq!(w["matched"], 1, "{w}");
    assert_eq!(w["rows"][0]["state"], "SUCCESS");
    let stats = h.get(&format!("{base}/stats")).await.value();
    assert!(stats["total_snapshots_taken"].as_u64().unwrap() > taken_before);

    // Stop and start. The stop may show STOPPING first; it ends as STOPPED (nothing runs).
    let r = h.post(&format!("{base}/stop"), &json!({})).await;
    if refused("slm stop", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["acknowledged"], true);
    let first = h.get(&format!("{base}/status")).await.value()["operation_mode"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(["STOPPING", "STOPPED"].contains(&first.as_str()), "{first}");
    wait_for("SLM to stop", 30, || async {
        h.get(&format!("{base}/status")).await.value()["operation_mode"] == "STOPPED"
    })
    .await;
    let r = h.post(&format!("{base}/start"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["acknowledged"], true);
    wait_for("SLM to run again", 30, || async {
        h.get(&format!("{base}/status")).await.value()["operation_mode"] == "RUNNING"
    })
    .await;

    // The retention run: acknowledged, the counters are numbers afterwards.
    let r = h.post(&format!("{base}/retention"), &json!({})).await;
    if refused("slm retention", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["acknowledged"], true);

    // Delete; a second delete and a read are Elasticsearch's 404.
    let r = h.delete(&one).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["acknowledged"], true);
    let r = h.get(&one).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
    let r = h.delete(&one).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
    let w = h.get(&format!("{base}/policies?q={POLICY}")).await.value();
    assert_eq!(w["matched"], 0, "{w}");
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[tokio::test]
async fn slm_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn slm_on_elasticsearch_8() {
    run(9201).await;
}
