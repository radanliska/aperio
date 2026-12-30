//! The ILM "only unmanaged" filter and the bulk ILM policy change (impact preview, streamed
//! apply, move every index of one policy, removal) against real Elasticsearch 8
//! (https://localhost:9201) and 9 (https://localhost:9202), user `elastic` / `changeme`. Skipped
//! when nothing listens there. On a stack that refuses an action (ReadonlyREST) the refusal must
//! be a clear 403, and the test ends there.
//!
//! Creates the policies `apilmb-pol-a` and `apilmb-pol-b` and the indices `apilmb-idx-1` to
//! `apilmb-idx-4` (the fourth starts under policy A) and removes them again, also after a failed
//! assertion. The result of every write is checked against `GET {index}/_ilm/explain` and the
//! settings of Elasticsearch itself.

mod common;

use ap_es::client::WriteMethod;
use axum::http::StatusCode;
use common::real::{connect, es, es_get, guarded, harness, quiet, refused, text, wait_for};
use common::{Harness, Resp};
use serde_json::{Value, json};

const POL_A: &str = "apilmb-pol-a";
const POL_B: &str = "apilmb-pol-b";
const INDICES: [&str; 4] = [
    "apilmb-idx-1",
    "apilmb-idx-2",
    "apilmb-idx-3",
    "apilmb-idx-4",
];

async fn run(port: u16) {
    let Some((client, auth)) = connect(port).await else {
        return;
    };
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            for index in INDICES {
                quiet(&client, &auth, WriteMethod::Delete, &format!("/{index}")).await;
            }
            for policy in [POL_A, POL_B] {
                quiet(
                    &client,
                    &auth,
                    WriteMethod::Delete,
                    &format!("/_ilm/policy/{policy}"),
                )
                .await;
            }
        }
    };
    cleanup().await;
    let setup = async {
        let policy = json!({"policy": {"phases": {
            "hot": {"actions": {"set_priority": {"priority": 100}}},
            "warm": {"min_age": "30d", "actions": {"set_priority": {"priority": 50}}},
            "delete": {"min_age": "90d", "actions": {"delete": {}}},
        }}});
        for name in [POL_A, POL_B] {
            es(
                &client,
                &auth,
                WriteMethod::Put,
                &format!("/_ilm/policy/{name}"),
                Some(&policy),
            )
            .await?;
        }
        for (i, index) in INDICES.iter().enumerate() {
            let mut settings = json!({"number_of_shards": 1, "number_of_replicas": 0});
            if i == 3 {
                settings["index.lifecycle.name"] = json!(POL_A);
            }
            es(
                &client,
                &auth,
                WriteMethod::Put,
                &format!("/{index}"),
                Some(&json!({"settings": settings})),
            )
            .await?;
        }
        Ok::<(), ap_es::EsError>(())
    };
    if let Err(e) = setup.await {
        cleanup().await;
        if e.refusal(100).is_some() {
            eprintln!(
                "SKIPPED: localhost:{port} does not allow the setup (policies, indices): {e}"
            );
            return;
        }
        panic!("setup failed: {e}");
    }
    guarded(port, scenario, cleanup).await;
}

/// The policy an index has now, read from Elasticsearch itself (`_ilm/explain`); `None` when the
/// index is not managed.
async fn policy_of(port: u16, index: &str) -> Option<String> {
    let (client, auth) = common::real::admin(port);
    let v = es_get(&client, &auth, &format!("/{index}/_ilm/explain"))
        .await
        .unwrap();
    let e = &v["indices"][index];
    if e["managed"] == true {
        Some(e["policy"].as_str().unwrap().to_owned())
    } else {
        None
    }
}

async fn preview(h: &Harness, body: &Value) -> Resp {
    h.post("/api/c/es/ilm/bulk/preview", body).await
}

fn events(r: &Resp) -> Vec<Value> {
    String::from_utf8_lossy(&r.body)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("an NDJSON line"))
        .collect()
}

/// Applies a change the way the screen does: preview, then apply with the previewed count.
/// Returns the final `result` event.
async fn apply(h: &Harness, mut body: Value, expected: u64) -> Value {
    body["expected_count"] = json!(expected);
    let r = h.post("/api/c/es/ilm/bulk/apply", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.header("content-type"), Some("application/x-ndjson"));
    let all = events(&r);
    let last = all.last().expect("events").clone();
    assert_eq!(last["type"], "result", "{all:?}");
    last
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;
    let names: Vec<&str> = INDICES[..3].to_vec();

    // The only-unmanaged filter: the three indices without a policy, not the managed one.
    let r = h
        .get("/api/c/es/ilm/indices?only_unmanaged=true&q=apilmb-idx-&limit=500&sort=index")
        .await;
    if refused("the ILM index table", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let w = r.value();
    assert_eq!(w["matched"], 3, "{w}");
    let rows = w["rows"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["index"].as_str().unwrap())
            .collect::<Vec<_>>(),
        names
    );
    for row in rows {
        assert_eq!(row["managed"], false, "{row}");
        assert!(row["policy"].is_null() && row["phase"].is_null(), "{row}");
        assert_eq!(row["failed"], false);
    }
    // The managed view (the default) shows the other one only, and the unmanaged ones add up.
    let w = h
        .get("/api/c/es/ilm/indices?q=apilmb-idx-&limit=500")
        .await
        .value();
    assert_eq!(w["matched"], 1, "{w}");
    assert_eq!(w["rows"][0]["index"], INDICES[3]);
    assert_eq!(w["rows"][0]["policy"], POL_A);
    assert_eq!(w["rows"][0]["managed"], true);
    let w = h
        .get("/api/c/es/ilm/indices?only_managed=false&q=apilmb-idx-&limit=500")
        .await
        .value();
    assert_eq!(w["matched"], 4, "{w}");
    // The conflicts are refused before anything is asked of Elasticsearch.
    for bad in [
        "only_unmanaged=true&only_managed=true",
        "only_unmanaged=true&only_errors=true",
    ] {
        let r = h.get(&format!("/api/c/es/ilm/indices?{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", text(&r));
    }

    // The preview of "assign policy B to the unmanaged ones", by names and by the table filter.
    let by_names = json!({"target": {"names": names}, "change": {"mode": "set", "policy": POL_B}});
    let r = preview(&h, &by_names).await;
    if refused("the bulk ILM preview", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let p = r.value();
    assert_eq!(p["mode"], "set");
    assert_eq!(p["new_policy"], POL_B);
    assert_eq!(p["matched"], 3, "{p}");
    assert_eq!(p["to_change"], 3, "{p}");
    assert_eq!(p["wide"], false);
    assert!(p["skipped"].as_array().unwrap().is_empty(), "{p}");
    let by_policy = p["by_policy"].as_array().unwrap();
    assert_eq!(by_policy.len(), 1, "{p}");
    assert_eq!(by_policy[0]["policy"], "(none)");
    assert_eq!(by_policy[0]["indices"], 3);
    assert_eq!(p["sample"].as_array().unwrap().len(), 3);
    assert!(p["sample"][0]["policy"].is_null());
    assert!(
        !p["new_policy_phases"].as_array().unwrap().is_empty(),
        "{p}"
    );
    assert!(p["max_indices"].as_u64().unwrap() >= 1000);
    let by_filter = json!({
        "target": {"ilm_filter": {"only_unmanaged": true, "q": "apilmb-idx-"}},
        "change": {"mode": "set", "policy": POL_B},
    });
    let p2 = preview(&h, &by_filter).await.value();
    assert_eq!(p2["to_change"], 3, "{p2}");
    assert_eq!(p2["matched"], 3, "{p2}");
    // Nothing was written by the previews.
    for index in &names {
        assert_eq!(policy_of(port, index).await, None, "{index}");
    }
    // The policy that does not exist is a clear refusal, not a write.
    let r = preview(
        &h,
        &json!({"target": {"names": names}, "change": {"mode": "set", "policy": "apilmb-no-such"}}),
    )
    .await;
    assert!(r.status.is_client_error(), "{}", text(&r));
    // The count guards: missing, and a wrong one (409), nothing written either way.
    let r = h.post("/api/c/es/ilm/bulk/apply", &by_names).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    let mut wrong = by_names.clone();
    wrong["expected_count"] = json!(2);
    let r = h.post("/api/c/es/ilm/bulk/apply", &wrong).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(policy_of(port, names[0]).await, None);

    // Apply: three indices get policy B, the stream says so, Elasticsearch agrees.
    let result = apply(&h, by_filter.clone(), 3).await;
    if result["failed"].as_array().is_some_and(|f| !f.is_empty())
        && result.to_string().contains("security_exception")
    {
        eprintln!("NOTE: the bulk ILM apply was refused by the stack: {result}");
        return;
    }
    assert_eq!(result["done"], 3, "{result}");
    assert!(result["failed"].as_array().unwrap().is_empty(), "{result}");
    for index in &names {
        assert_eq!(
            policy_of(port, index).await.as_deref(),
            Some(POL_B),
            "{index}"
        );
    }
    assert_eq!(policy_of(port, INDICES[3]).await.as_deref(), Some(POL_A));
    // The tables were dropped by the write: the unmanaged view is empty and policy B has three.
    wait_for("the ILM tables to refresh", 20, || async {
        let w = h
            .get("/api/c/es/ilm/indices?only_unmanaged=true&q=apilmb-idx-&limit=500")
            .await
            .value();
        w["matched"] == 0
    })
    .await;
    let w = h
        .get(&format!("/api/c/es/ilm/indices?policy={POL_B}&limit=500"))
        .await
        .value();
    assert_eq!(w["matched"], 3, "{w}");
    // The same change again has nothing to do; Elasticsearch is not asked.
    let again = preview(&h, &by_names).await.value();
    assert_eq!(again["to_change"], 0, "{again}");
    assert_eq!(
        again["skipped"][0]["reason"],
        format!("already uses the policy {POL_B}")
    );
    let mut nothing = by_names.clone();
    nothing["expected_count"] = json!(0);
    let r = h.post("/api/c/es/ilm/bulk/apply", &nothing).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));

    // "Move everything from policy B to policy A".
    let move_all = json!({"target": {"policy": POL_B}, "change": {"mode": "set", "policy": POL_A}});
    let p = preview(&h, &move_all).await.value();
    assert_eq!(p["to_change"], 3, "{p}");
    assert_eq!(p["by_policy"][0]["policy"], POL_B);
    let result = apply(&h, move_all, 3).await;
    assert_eq!(result["done"], 3, "{result}");
    for index in INDICES {
        assert_eq!(
            policy_of(port, index).await.as_deref(),
            Some(POL_A),
            "{index}"
        );
    }

    // Removal: two indices lose the policy for good (the settings key is gone, not just ignored).
    let remove =
        json!({"target": {"names": [INDICES[0], INDICES[1]]}, "change": {"mode": "remove"}});
    let p = preview(&h, &remove).await.value();
    assert_eq!(p["mode"], "remove");
    assert_eq!(p["to_change"], 2, "{p}");
    assert!(p["new_policy"].is_null());
    let result = apply(&h, remove.clone(), 2).await;
    assert_eq!(result["done"], 2, "{result}");
    assert!(result["failed"].as_array().unwrap().is_empty(), "{result}");
    assert_eq!(policy_of(port, INDICES[0]).await, None);
    assert_eq!(policy_of(port, INDICES[1]).await, None);
    assert_eq!(policy_of(port, INDICES[2]).await.as_deref(), Some(POL_A));
    let (client, auth) = common::real::admin(port);
    let settings = es_get(
        &client,
        &auth,
        &format!(
            "/{}/_settings?filter_path=*.settings.index.lifecycle.name",
            INDICES[0]
        ),
    )
    .await
    .unwrap();
    assert!(
        settings[INDICES[0]]["settings"]["index"]["lifecycle"]["name"].is_null(),
        "{settings}"
    );
    wait_for("the unmanaged view to show the two", 20, || async {
        h.get("/api/c/es/ilm/indices?only_unmanaged=true&q=apilmb-idx-&limit=500")
            .await
            .value()["matched"]
            == 2
    })
    .await;
    let again = preview(&h, &remove).await.value();
    assert_eq!(again["to_change"], 0, "{again}");
}

#[tokio::test]
async fn ilm_bulk_change_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn ilm_bulk_change_on_elasticsearch_8() {
    run(9201).await;
}
