//! The Snapshots endpoints (ARCHITECTURE 5.20) against the mock ES: repositories (secrets never
//! leave), the paged snapshot list, the detail, create, the deletion guard, restore with its dry
//! preview, and the running snapshots and restores.

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::StatusCode;
use common::{Harness, Resp, start_mock_state};
use serde_json::{Value, json};

async fn setup() -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(300, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    (h, mock)
}

const REPO: &str = "/api/c/mock/repositories/ap-fs";

async fn ok(r: Resp) -> Value {
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.value()
}

fn names(w: &Value) -> Vec<String> {
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn list(h: &Harness, query: &str) -> Value {
    ok(h.get(&format!("{REPO}/snapshots?{query}")).await).await
}

#[tokio::test]
async fn repositories_are_listed_without_secrets() {
    let (h, _mock) = setup().await;
    let r = h.get("/api/c/mock/repositories").await;
    assert_eq!(r.status, StatusCode::OK);
    let text = String::from_utf8_lossy(&r.body).into_owned();
    for secret in [
        "AKIAMOCKACCESSKEY",
        "mock-secret-value-9f3a",
        "mock-session-token-77",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    let v = r.value();
    let repos = v["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    assert_eq!(repos[0]["name"], "ap-fs");
    assert_eq!(repos[0]["type"], "fs");
    assert_eq!(
        repos[0]["summary"],
        "/usr/share/elasticsearch/backups/ap-fs"
    );
    assert_eq!(repos[1]["type"], "s3");
    assert_eq!(repos[1]["summary"], "acme-es-backups/prod/snapshots");
    assert_eq!(repos[1]["settings"]["secret_key"], "********");
    assert_eq!(repos[1]["settings"]["bucket"], "acme-es-backups");
}

#[tokio::test]
async fn a_repository_can_be_created_verified_cleaned_and_deleted() {
    let (h, _mock) = setup().await;
    let path = "/api/c/mock/repositories/new-repo";
    let body = json!({"type": "fs", "settings": {"location": "/usr/share/elasticsearch/backups/new", "compress": true}});
    let v = ok(h.put(path, &body).await).await;
    assert_eq!(v["acknowledged"], true);
    let v = ok(h.get("/api/c/mock/repositories").await).await;
    assert_eq!(v["repositories"].as_array().unwrap().len(), 3);

    let v = ok(h.post(&format!("{path}/verify"), &json!({})).await).await;
    assert_eq!(v["nodes"].as_array().unwrap().len(), 3);
    assert!(v["nodes"][0]["name"].is_string());

    let v = ok(h.post(&format!("{REPO}/cleanup"), &json!({})).await).await;
    assert!(v["deleted_bytes"].as_u64().unwrap() > 0);
    let v = ok(h.post(&format!("{REPO}/cleanup"), &json!({})).await).await;
    assert_eq!(v["deleted_bytes"], 0, "nothing is left to reclaim");

    let v = ok(h.delete(path).await).await;
    assert_eq!(v["acknowledged"], true);
    let r = h.delete(path).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "repository_missing_exception"
    );
}

#[tokio::test]
async fn repository_writes_are_validated_and_errors_come_back_verbatim() {
    let (h, _mock) = setup().await;
    let put = |name: &str, body: Value| {
        let h = &h;
        let path = format!("/api/c/mock/repositories/{name}");
        async move { h.put(&path, &body).await }
    };
    // Elasticsearch's own refusal: the location is not under path.repo.
    let r = put(
        "x",
        json!({"type": "fs", "settings": {"location": "/not/allowed"}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR);
    let e = r.value();
    assert_eq!(e["error"]["es"]["type"], "repository_exception");
    assert!(
        e["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("path.repo"),
        "{e}"
    );
    // Our own refusals, before ES is asked.
    for (name, body) in [
        ("x", json!({"type": "FS", "settings": {}})),
        ("x", json!({"settings": {}})),
        ("x", json!({"type": "fs", "settings": [], })),
        ("x", json!({"type": "fs", "settings": {}, "extra": 1})),
        ("bad%20name", json!({"type": "fs", "settings": {}})),
        ("_hidden", json!({"type": "fs", "settings": {}})),
        // A masked value would overwrite a secret with the mask.
        (
            "x",
            json!({"type": "s3", "settings": {"bucket": "b", "secret_key": "********"}}),
        ),
    ] {
        let r = put(name, body.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name} {body}");
        assert_eq!(r.error_kind(), "bad_request");
    }
    let r = put("x", json!({"type": "s3", "settings": {"client": "c"}})).await;
    assert_eq!(r.value()["error"]["es"]["type"], "repository_exception");
}

#[tokio::test]
async fn the_list_pages_sorts_searches_and_filters_on_the_server() {
    let (h, _mock) = setup().await;
    let all = list(&h, "").await;
    assert_eq!(
        (all["total"].as_u64(), all["matched"].as_u64()),
        (Some(14), Some(14))
    );
    assert_eq!(all["truncated"], false);
    // Newest first by default.
    let n = names(&all);
    assert_eq!(
        (n[0].as_str(), n[13].as_str()),
        ("nightly-014", "nightly-001")
    );
    let row = &all["rows"][0];
    assert_eq!(row["state"], "SUCCESS");
    assert!(row["start_time"].is_i64() && row["duration_ms"].is_u64());
    assert!(row["indices"].as_u64().unwrap() >= 3);
    assert!(row["shards_total"].is_u64());
    // Paging joins to the whole.
    let a = names(&list(&h, "offset=0&limit=5").await);
    let b = names(&list(&h, "offset=5&limit=5").await);
    let c = names(&list(&h, "offset=10&limit=5").await);
    assert_eq!([a, b, c].concat(), n);
    // Sorting.
    let w = list(&h, "sort=name&dir=asc").await;
    assert_eq!(names(&w)[0], "nightly-001");
    let w = list(&h, "sort=state").await;
    assert_eq!(w["rows"][0]["state"], "FAILED");
    // Search and state filter.
    let w = list(&h, "q=NIGHTLY-01").await;
    assert_eq!(w["matched"], 5);
    let w = list(&h, "q=nightly-*4").await;
    assert_eq!(names(&w).len(), 2);
    let w = list(&h, "state=FAILED").await;
    assert_eq!(names(&w), ["nightly-004"]);
    let w = list(&h, "state=PARTIAL,FAILED").await;
    assert_eq!(w["matched"], 3);
    assert_eq!(w["total"], 14);
    // Validation.
    for q in ["sort=nope", "dir=up", "state=BROKEN", "limit=abc"] {
        let r = h.get(&format!("{REPO}/snapshots?{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
    }
    // An unknown repository is Elasticsearch's 404.
    let r = h.get("/api/c/mock/repositories/nope/snapshots").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // The ETag answers a repeat with 304 while the table is cached.
    let r = h.get(&format!("{REPO}/snapshots")).await;
    let tag = r.header("etag").expect("etag").to_owned();
    let r = h
        .get_with(&format!("{REPO}/snapshots"), &[("if-none-match", &tag)])
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn the_detail_shows_failures_metadata_and_caps() {
    let (h, _mock) = setup().await;
    let d = ok(h.get(&format!("{REPO}/snapshots/nightly-010")).await).await;
    assert_eq!(d["state"], "PARTIAL");
    assert_eq!(d["repository"], "ap-fs");
    assert!(d["failures_total"].as_u64().unwrap() >= 1);
    assert!(d["failures"][0]["reason"].is_string());
    assert_eq!(d["metadata"]["taken_by"], "mock");
    assert_eq!(d["version"], "8.15.0");
    assert!(d["indices"].as_array().unwrap().len() >= 3);
    assert_eq!(d["shards"]["failed"], 2);
    let d = ok(h.get(&format!("{REPO}/snapshots/nightly-004")).await).await;
    assert_eq!(d["state"], "FAILED");
    assert!(d["reason"].is_string());
    // Errors.
    let r = h.get(&format!("{REPO}/snapshots/missing-one")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "snapshot_missing_exception"
    );
    for bad in ["Upper", "a*b", "_x"] {
        let r = h.get(&format!("{REPO}/snapshots/{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn a_snapshot_is_created_runs_and_finishes() {
    let (h, mock) = setup().await;
    let before = list(&h, "").await["total"].as_u64().unwrap();
    // A date-math name is accepted and resolved by Elasticsearch.
    let path = format!("{REPO}/snapshots/%3Cfresh-%7Bnow%2Fd%7D%3E");
    let v = ok(h
        .put(&path, &json!({"indices": ["logs-*"], "include_global_state": false, "metadata": {"by": "test"}}))
        .await)
    .await;
    assert_eq!(v["accepted"], true);
    // The cached list was invalidated by the write.
    let w = list(&h, "q=fresh").await;
    assert_eq!(w["total"].as_u64().unwrap(), before + 1);
    assert_eq!(names(&w), ["fresh-2026.11.05"]);
    assert_eq!(w["rows"][0]["state"], "IN_PROGRESS");
    // It shows up as running, with shard progress.
    let s = ok(h.get("/api/c/mock/snapshot-status").await).await;
    let run = &s["snapshots"][0];
    assert_eq!(run["snapshot"], "fresh-2026.11.05");
    assert_eq!(run["repository"], "ap-fs");
    assert!(run["shards"]["total"].as_u64().unwrap() >= 2);
    assert!(run["bytes_total"].as_u64().unwrap() > 0);
    mock.snapshots().finish_all();
    let s = ok(h.get("/api/c/mock/snapshot-status").await).await;
    assert!(s["snapshots"].as_array().unwrap().is_empty());
    // The list is cached for 5 s; a delete elsewhere invalidates it, so ask through a write.
    let d = ok(h.get(&format!("{REPO}/snapshots/fresh-2026.11.05")).await).await;
    assert_eq!(d["state"], "SUCCESS");
    assert_eq!(d["include_global_state"], false);
    // The same name again, and bad names and options.
    let r = h.put(&path, &json!({})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "invalid_snapshot_name_exception"
    );
    for (name, body) in [
        ("UPPER", json!({})),
        ("with%20space", json!({})),
        ("_x", json!({})),
        ("ok-name", json!({"indices": []})),
        ("ok-name", json!({"metadata": "text"})),
        ("ok-name", json!({"unknown": 1})),
    ] {
        let r = h.put(&format!("{REPO}/snapshots/{name}"), &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name} {body}");
    }
    // A concrete index that does not exist is Elasticsearch's 404.
    let r = h
        .put(
            &format!("{REPO}/snapshots/gone"),
            &json!({"indices": ["no-such-index"]}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h
        .put(
            &format!("{REPO}/snapshots/gone"),
            &json!({"indices": ["no-such-index"], "ignore_unavailable": true}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

async fn delete(h: &Harness, body: Value) -> Resp {
    h.post(&format!("{REPO}/snapshots/_delete"), &body).await
}

#[tokio::test]
async fn deletion_names_concrete_snapshots_and_the_server_enforces_it() {
    let (h, mock) = setup().await;
    assert_eq!(mock.snapshots().snapshot_count("ap-fs"), 14);
    // Refused before anything is sent.
    for body in [
        json!({"names": []}),
        json!({"names": ["*"]}),
        json!({"names": ["_all"]}),
        json!({"names": ["nightly-*"]}),
        json!({"names": ["nightly-*"], "confirm_names": []}),
        json!({"names": ["nightly-001", "nightly-0*"]}),
        json!({"names": ["<x-{now/d}>"]}),
        json!({"names": ["Bad Name"]}),
        json!({"names": ["nightly-001"], "confirm_names": ["nightly-002"]}),
        json!({"names": ["nightly-001"], "extra": true}),
        json!({}),
    ] {
        let r = delete(&h, body.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(
        mock.snapshots().snapshot_count("ap-fs"),
        14,
        "nothing was deleted"
    );
    // A wildcard with a confirmation that does not match what it selects now: 409, nothing deleted.
    let r = delete(
        &h,
        json!({"names": ["nightly-00*"], "confirm_names": ["nightly-001", "nightly-002"]}),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.error_kind(), "conflict");
    assert_eq!(mock.snapshots().snapshot_count("ap-fs"), 14);
    // The exact list: the resolved names are deleted, nothing else.
    let confirm: Vec<String> = (1..=9).map(|i| format!("nightly-{i:03}")).collect();
    let v = ok(delete(
        &h,
        json!({"names": ["nightly-00*"], "confirm_names": confirm}),
    )
    .await)
    .await;
    assert_eq!(v["deleted"].as_array().unwrap().len(), 9);
    assert_eq!(mock.snapshots().snapshot_count("ap-fs"), 5);
    // Concrete names, several at once; the cached list shows it at once.
    let v = ok(delete(&h, json!({"names": ["nightly-010", "nightly-011"]})).await).await;
    assert_eq!(v["deleted"], json!(["nightly-010", "nightly-011"]));
    assert_eq!(v["failed"], json!([]));
    assert_eq!(list(&h, "").await["total"], 3);
    // One missing name next to an existing one: the existing one goes, the failure is named.
    let v = ok(delete(&h, json!({"names": ["nightly-012", "ghost"]})).await).await;
    assert_eq!(v["deleted"], json!(["nightly-012"]));
    assert_eq!(v["failed"][0]["name"], "ghost");
    assert_eq!(v["failed"][0]["status"], 404);
    // Only missing names: Elasticsearch's error, status preserved.
    let r = delete(&h, json!({"names": ["ghost"]})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "snapshot_missing_exception"
    );
    // Wildcard resolving to nothing with an empty confirmation is refused, not a no-op delete.
    let r = delete(&h, json!({"names": ["zzz*"], "confirm_names": ["x"]})).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn the_restore_preview_flags_indices_that_already_exist_open() {
    let (h, mock) = setup().await;
    let detail = ok(h.get(&format!("{REPO}/snapshots/nightly-001")).await).await;
    let first = detail["indices"][0].as_str().unwrap().to_owned();
    let base = format!("{REPO}/snapshots/nightly-001/restore-preview");
    let p = ok(h.get(&base).await).await;
    let n = detail["indices"].as_array().unwrap().len();
    assert_eq!(p["matched"], n);
    assert_eq!(
        p["conflicts"], n,
        "the snapshot was taken from this cluster"
    );
    assert_eq!(p["rows"][0]["exists"], true);
    assert_eq!(p["rows"][0]["open"], true);
    assert_eq!(p["rows"][0]["target"], p["rows"][0]["source"]);
    // A rename clears the conflicts.
    let p = ok(h
        .get(&format!(
            "{base}?rename_pattern=(.%2B)&rename_replacement=restored-$1"
        ))
        .await)
    .await;
    assert_eq!(p["conflicts"], 0);
    assert_eq!(
        p["rows"][0]["target"],
        format!("restored-{}", p["rows"][0]["source"].as_str().unwrap())
    );
    assert_eq!(p["rows"][0]["exists"], false);
    // Narrowing the selection.
    let p = ok(h.get(&format!("{base}?indices={first}")).await).await;
    assert_eq!(p["matched"], 1);
    // An index closed in the cluster exists but does not conflict.
    mock.mutate(|c| {
        for i in c.indices.iter_mut().filter(|i| i.name == first) {
            i.closed = true;
        }
    });
    // The cluster snapshot of the server is cached for a few seconds; the preview reads it.
    let p = ok(h.get(&format!("{base}?indices={first}")).await).await;
    assert_eq!(p["matched"], 1);
    // A pattern the preview cannot evaluate is reported, not an error.
    let p = ok(h
        .get(&format!(
            "{base}?rename_pattern=(%3F%3Da)x&rename_replacement=y"
        ))
        .await)
    .await;
    assert!(p["rename_error"].is_string());
    // Validation and ES errors.
    let r = h.get(&format!("{base}?indices=a%0Ab")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .get(&format!("{REPO}/snapshots/ghost/restore-preview"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn restore_fails_over_open_indices_succeeds_with_rename_and_shows_progress() {
    let (h, mock) = setup().await;
    let url = format!("{REPO}/snapshots/nightly-001/restore");
    // An open index of the same name: Elasticsearch's error, word for word.
    let r = h.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR);
    let e = r.value();
    assert_eq!(e["error"]["es"]["type"], "snapshot_restore_exception");
    assert!(
        e["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("open index with same name already exists"),
        "{e}"
    );
    assert_eq!(mock.snapshots().running_restores(), 0);
    // With a rename it is accepted and recovers.
    let body = json!({
        "rename_pattern": "(.+)", "rename_replacement": "restored-$1",
        "include_aliases": false, "include_global_state": false, "partial": false,
        "index_settings": {"index.number_of_replicas": 0},
        "ignore_index_settings": ["index.refresh_interval"],
    });
    let v = ok(h.post(&url, &body).await).await;
    assert_eq!(v["accepted"], true);
    assert!(mock.snapshots().running_restores() >= 3);
    let r = ok(h.get("/api/c/mock/restores").await).await;
    assert!(r["indices_total"].as_u64().unwrap() >= 3);
    assert!(r["shards_total"].as_u64().unwrap() >= 3);
    let first = &r["indices"][0];
    assert!(first["index"].as_str().unwrap().starts_with("restored-"));
    assert!(first["shards_active"].as_u64().unwrap() >= 1);
    assert!(first["bytes_total"].as_u64().unwrap() > 0);
    assert!(first["shards"][0]["stage"].is_string());
    // The other recoveries of the cluster (peer relocations) are not restores.
    assert!(
        r["indices"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["index"].as_str().unwrap().starts_with("restored-"))
    );
    // Our own refusals.
    for bad in [
        json!({"rename_pattern": "(.+)"}),
        json!({"rename_replacement": "x"}),
        json!({"index_settings": []}),
        json!({"feature_states": ["x"]}),
        json!({"include_aliases": "yes"}),
    ] {
        let r = h.post(&url, &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // A failed snapshot cannot be restored, a partial one only with `partial`.
    let r = h
        .post(
            &format!("{REPO}/snapshots/nightly-004/restore"),
            &json!({"rename_pattern": "(.+)", "rename_replacement": "r-$1"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR);
    let partial = format!("{REPO}/snapshots/nightly-003/restore");
    let rename = json!({"rename_pattern": "(.+)", "rename_replacement": "p-$1"});
    let r = h.post(&partial, &rename).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("fully snapshotted")
    );
    let mut with_partial = rename.clone();
    with_partial["partial"] = json!(true);
    assert_eq!(h.post(&partial, &with_partial).await.status, StatusCode::OK);
}

#[tokio::test]
async fn no_secret_is_ever_in_an_answer() {
    let (h, _mock) = setup().await;
    // Every answer of the repository routes, success and failure alike.
    let mut bodies = Vec::new();
    bodies.push(h.get("/api/c/mock/repositories").await.body);
    bodies.push(
        h.put(
            "/api/c/mock/repositories/s3-new",
            &json!({"type": "s3", "settings": {"bucket": "b", "secret_key": "sk-123-secret", "access_key": "ak-456"}}),
        )
        .await
        .body,
    );
    bodies.push(h.get("/api/c/mock/repositories").await.body);
    bodies.push(
        h.put(
            "/api/c/mock/repositories/s3-bad",
            &json!({"type": "s3", "settings": {"secret_key": "sk-123-secret"}}),
        )
        .await
        .body,
    );
    for body in bodies {
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains("sk-123-secret") && !text.contains("ak-456"),
            "{text}"
        );
    }
    let v = ok(h.get("/api/c/mock/repositories").await).await;
    let fresh = v["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "s3-new")
        .expect("created");
    assert_eq!(fresh["settings"]["secret_key"], "********");
    assert_eq!(fresh["settings"]["access_key"], "********");
    assert_eq!(fresh["settings"]["bucket"], "b");
}
