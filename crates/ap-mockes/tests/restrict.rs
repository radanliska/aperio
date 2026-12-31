//! Restricted accounts: cluster privileges, visible index prefixes, refusal styles, and the
//! privilege pre-check that follows them.

use std::sync::Arc;

use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState, Credentials, Privileges, Style, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const INDICES: usize = 300;

/// A mock whose first three open indices are `apda-a-1`, `apda-a-2`, and `apda-b-1`.
fn router_with(credentials: Option<Credentials>) -> (Router, Arc<AppState>) {
    let mut c = generate(&GenOptions {
        indices: INDICES,
        nodes: 12,
        seed: 11,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    let names = ["apda-a-1", "apda-a-2", "apda-b-1"];
    let open: Vec<usize> = (0..c.indices.len())
        .filter(|&i| !c.indices[i].closed)
        .take(names.len())
        .collect();
    for (i, name) in open.into_iter().zip(names) {
        c.indices[i].name = name.to_owned();
    }
    let state = AppState::new(c, credentials);
    (app(Arc::clone(&state)), state)
}

fn router() -> (Router, Arc<AppState>) {
    router_with(None)
}

async fn call(app: &Router, method: &str, uri: &str, body: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    call(app, "GET", uri, "").await
}

async fn status(app: &Router, method: &str, uri: &str, body: &str) -> StatusCode {
    call(app, method, uri, body).await.0
}

fn names_of(rows: &Value, key: &str) -> Vec<String> {
    let mut v: Vec<String> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[key].as_str().unwrap().to_owned())
        .collect();
    v.sort();
    v.dedup();
    v
}

const CLUSTER_READS: &[&str] = &[
    "/",
    "/_cluster/health",
    "/_cluster/settings",
    "/_nodes/stats",
    "/_cat/nodes?format=json",
    "/_cat/indices?format=json",
    "/_cat/shards?format=json",
    "/_cat/recovery?format=json",
    "/_cluster/allocation/explain",
    "/_internal/desired_balance",
    "/_ilm/policy",
    "/_ilm/status",
    "/_snapshot",
    "/_snapshot/_status",
    "/_index_template",
    "/_component_template",
    "/_template",
];

#[tokio::test]
async fn unrestricted_by_default() {
    let (app, state) = router();
    assert!(!state.restrict().is_active());
    for uri in CLUSTER_READS {
        let s = status(&app, "GET", uri, "").await;
        // The explain of an allocation without unassigned shards may be 400, never a refusal.
        assert!(
            s == StatusCode::OK || s == StatusCode::BAD_REQUEST,
            "{uri}: {s}"
        );
    }
    let (_, v) = get(&app, "/_cat/indices?format=json&h=index").await;
    assert_eq!(v.as_array().unwrap().len(), INDICES);
    assert_eq!(
        status(&app, "GET", "/apda-a-1/_mapping", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "PUT", "/_cluster/settings", "{}").await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn restrict_cluster_refuses_every_cluster_api_natively() {
    let (app, state) = router();
    state.restrict().restrict_all_cluster();
    assert!(state.restrict().is_active());
    for uri in CLUSTER_READS {
        let (s, v) = get(&app, uri).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(v["error"]["type"], "security_exception", "{uri}");
        let reason = v["error"]["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("action [cluster:")
                && reason.contains("is unauthorized for user [mock] with effective roles ["),
            "{uri}: {reason}"
        );
    }
    let (_, v) = get(&app, "/_cluster/health").await;
    assert!(
        v["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("granted by the cluster privileges [monitor,manage,all]")
    );
    assert_eq!(
        status(&app, "PUT", "/_cluster/settings", "{}").await,
        StatusCode::FORBIDDEN
    );
    // The account checks stay available.
    let (s, v) = get(&app, "/_security/_authenticate").await;
    assert_eq!(
        (s, v["username"].as_str()),
        (StatusCode::OK, Some("anonymous"))
    );
    let (s, _) = call(
        &app,
        "POST",
        "/_security/user/_has_privileges",
        r#"{"cluster":["monitor"]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Index APIs are not cluster privileges.
    assert_eq!(
        status(&app, "GET", "/apda-a-1/_mapping", "").await,
        StatusCode::OK
    );
    // The restriction can be lifted again.
    state.restrict().set_cluster_privileges(None);
    assert!(!state.restrict().is_active());
    assert_eq!(status(&app, "GET", "/", "").await, StatusCode::OK);
}

#[tokio::test]
async fn readonlyrest_styles_answer_forbidden_response() {
    let (app, state) = router();
    state.restrict().restrict_all_cluster();
    state.restrict().set_style(Style::Ror159);
    for uri in [
        "/_cluster/health",
        "/_cat/indices",
        "/_ilm/policy",
        "/_snapshot",
    ] {
        let (s, v) = get(&app, uri).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(v["error"]["type"], "forbidden_response", "{uri}");
        assert_eq!(v["error"]["due_to"], "OPERATION_NOT_ALLOWED");
    }
    // The root stays answered, like for any ReadonlyREST account.
    assert_eq!(status(&app, "GET", "/", "").await, StatusCode::OK);
    assert_eq!(
        status(&app, "GET", "/_security/_authenticate", "").await,
        StatusCode::OK
    );
    state.restrict().set_style(Style::Ror172);
    let (s, v) = get(&app, "/_cluster/health").await;
    assert_eq!(
        (s, &v["error"]["type"]),
        (StatusCode::FORBIDDEN, &json!("forbidden_response"))
    );
    assert_eq!(status(&app, "GET", "/", "").await, StatusCode::OK);
}

#[tokio::test]
async fn ror172_answers_unknown_credentials_with_403() {
    let (app, state) = router_with(Some(Credentials {
        user: "mock".to_owned(),
        password: "pw".to_owned(),
    }));
    assert_eq!(status(&app, "GET", "/", "").await, StatusCode::UNAUTHORIZED);
    state.restrict().set_style(Style::Ror172);
    let (s, v) = get(&app, "/").await;
    assert_eq!(
        (s, &v["error"]["type"]),
        (StatusCode::FORBIDDEN, &json!("forbidden_response"))
    );
}

#[tokio::test]
async fn granted_privileges_open_their_apis_only() {
    let (app, state) = router();
    let r = state.restrict();
    r.set_cluster_privileges(Some(&["monitor"]));
    for uri in [
        "/",
        "/_cluster/health",
        "/_cluster/settings",
        "/_nodes/stats",
        "/_cat/nodes?format=json",
        "/_cat/indices?format=json",
        "/_cat/shards?format=json",
        "/_index_template",
        "/_component_template",
        "/_internal/desired_balance",
    ] {
        assert_eq!(status(&app, "GET", uri, "").await, StatusCode::OK, "{uri}");
    }
    for (method, uri) in [
        ("PUT", "/_cluster/settings"),
        ("POST", "/_cluster/reroute"),
        ("PUT", "/_index_template/t1"),
        ("DELETE", "/_index_template/t1"),
        ("PUT", "/_component_template/c1"),
        ("GET", "/_ilm/policy"),
        ("PUT", "/_ilm/policy/p1"),
        ("POST", "/_ilm/stop"),
        ("GET", "/_snapshot"),
        ("PUT", "/_snapshot/ap-fs/s1"),
        ("DELETE", "/_snapshot/ap-fs/s1"),
        ("POST", "/_snapshot/ap-fs/s1/_restore"),
        ("POST", "/_snapshot/ap-fs/_verify"),
    ] {
        assert_eq!(
            status(&app, method, uri, "{}").await,
            StatusCode::FORBIDDEN,
            "{method} {uri}"
        );
    }

    r.set_cluster_privileges(Some(&["manage_index_templates"]));
    // Writes are allowed (whatever the handler says), reads of templates too, cluster reads not.
    assert_ne!(
        status(&app, "PUT", "/_index_template/t1", "{}").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&app, "GET", "/_index_template", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "GET", "/_cluster/health", "").await,
        StatusCode::FORBIDDEN
    );

    r.set_cluster_privileges(Some(&["manage_ilm"]));
    assert_eq!(
        status(&app, "GET", "/_ilm/policy", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "GET", "/_ilm/status", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "POST", "/_ilm/start", "").await,
        StatusCode::OK
    );
    r.set_cluster_privileges(Some(&["read_ilm"]));
    assert_eq!(
        status(&app, "GET", "/_ilm/policy", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "POST", "/_ilm/stop", "").await,
        StatusCode::FORBIDDEN
    );

    r.set_cluster_privileges(Some(&["monitor_snapshot"]));
    assert_eq!(status(&app, "GET", "/_snapshot", "").await, StatusCode::OK);
    assert_eq!(
        status(&app, "GET", "/_snapshot/_status", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "DELETE", "/_snapshot/ap-fs/s1", "").await,
        StatusCode::FORBIDDEN
    );
    r.set_cluster_privileges(Some(&["create_snapshot"]));
    assert_eq!(status(&app, "GET", "/_snapshot", "").await, StatusCode::OK);
    assert_ne!(
        status(&app, "PUT", "/_snapshot/ap-fs/s1", "{}").await,
        StatusCode::FORBIDDEN
    );

    r.set_cluster_privileges(Some(&["manage"]));
    for uri in CLUSTER_READS {
        let s = status(&app, "GET", uri, "").await;
        assert_ne!(s, StatusCode::FORBIDDEN, "{uri}");
    }
    assert_eq!(
        status(&app, "PUT", "/_cluster/settings", "{}").await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn visible_prefixes_filter_lists_and_refuse_other_names() {
    let (app, state) = router();
    state
        .restrict()
        .set_visible_prefixes(Some(&["apda-a-", "apda-b-"]));
    let visible = vec!["apda-a-1", "apda-a-2", "apda-b-1"];

    let (s, v) = get(&app, "/_cat/indices?format=json&h=index").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(names_of(&v, "index"), visible);
    let (_, v) = get(&app, "/_cat/shards?format=json&h=index,shard").await;
    assert_eq!(names_of(&v, "index"), visible);
    let (_, v) = get(&app, "/_cat/indices/*?format=json&h=index").await;
    assert_eq!(names_of(&v, "index"), visible);
    let (_, v) = get(&app, "/_cat/indices/apda-a-*?format=json&h=index").await;
    assert_eq!(names_of(&v, "index"), ["apda-a-1", "apda-a-2"]);
    let (_, v) = get(&app, "/_cat/indices/logs-*?format=json&h=index").await;
    assert!(v.as_array().unwrap().is_empty());
    let (_, v) = get(&app, "/_cat/recovery?format=json&h=index").await;
    assert!(
        names_of(&v, "index")
            .iter()
            .all(|n| visible.contains(&n.as_str()))
    );
    let (_, v) = get(&app, "/_cat/aliases?format=json&h=alias,index").await;
    assert!(
        names_of(&v, "index")
            .iter()
            .all(|n| visible.contains(&n.as_str()))
    );
    // Cluster-wide APIs are not filtered.
    let (_, v) = get(&app, "/_cat/nodes?format=json&h=name").await;
    assert_eq!(v.as_array().unwrap().len(), 12);
    let (_, v) = get(&app, "/_cluster/health").await;
    assert!(v["active_shards"].as_u64().unwrap() > 100);

    // Wildcards and _all only cover the visible indices.
    for uri in ["/*/_settings", "/_all/_settings", "/apda-*/_settings"] {
        let (s, v) = get(&app, uri).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, visible, "{uri}");
    }
    let (_, v) = get(&app, "/_resolve/index/*").await;
    assert_eq!(names_of(&v["indices"], "name"), visible);
    let (_, v) = get(&app, "/_resolve/index/apda-b-*").await;
    assert_eq!(names_of(&v["indices"], "name"), ["apda-b-1"]);
    let (s, v) = get(&app, "/_alias").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        v.as_object()
            .unwrap()
            .keys()
            .all(|k| visible.contains(&k.as_str()))
    );
    let shards = state
        .snapshot_full()
        .shards
        .iter()
        .filter(|s| {
            visible.contains(
                &state.snapshot_full().indices[s.index as usize]
                    .name
                    .as_str(),
            )
        })
        .count();
    let (s, v) = call(&app, "POST", "/*/_flush", "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["_shards"]["total"], shards);

    // Reads of a visible index work, any other explicit name is refused.
    assert_eq!(
        status(&app, "GET", "/apda-a-1/_mapping", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "GET", "/apda-a-1,apda-b-1/_settings", "").await,
        StatusCode::OK
    );
    let other = state.snapshot_full().indices[10].name.clone();
    let (s, v) = get(&app, &format!("/{other}/_mapping")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(v["error"]["type"], "security_exception");
    let reason = v["error"]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("action [indices:admin/get] is unauthorized for user [mock]")
            && reason.contains(&format!("on indices [{other}]")),
        "{reason}"
    );
    assert_eq!(
        status(&app, "GET", &format!("/apda-a-1,{other}/_settings"), "").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&app, "GET", &format!("/_cat/indices/{other}"), "").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&app, "GET", &format!("/_resolve/index/{other}"), "").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&app, "GET", &format!("/{other}/_ilm/explain"), "").await,
        StatusCode::FORBIDDEN
    );
    // Writes: refused on the other index, allowed on the visible ones.
    for (method, uri, body) in [
        ("PUT", format!("/{other}-new"), "{}"),
        ("DELETE", format!("/{other}"), ""),
        ("POST", format!("/{other}/_close"), ""),
        ("POST", format!("/{other}/_open"), ""),
        (
            "PUT",
            format!("/{other}/_settings"),
            r#"{"index":{"refresh_interval":"5s"}}"#,
        ),
        ("POST", format!("/{other}/_refresh"), ""),
    ] {
        assert_eq!(
            status(&app, method, &uri, body).await,
            StatusCode::FORBIDDEN,
            "{method} {uri}"
        );
    }
    let add =
        |index: &str| json!({"actions": [{"add": {"index": index, "alias": "mine"}}]}).to_string();
    assert_eq!(
        status(&app, "POST", "/_aliases", &add(&other)).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&app, "POST", "/_aliases", &add("apda-a-1")).await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "PUT", "/apda-a-new", "{}").await,
        StatusCode::OK
    );
    assert_eq!(
        status(
            &app,
            "PUT",
            "/apda-a-2/_settings",
            r#"{"index":{"refresh_interval":"5s"}}"#
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "POST", "/apda-a-2/_close", "").await,
        StatusCode::OK
    );
    assert_eq!(
        status(&app, "DELETE", "/apda-a-new", "").await,
        StatusCode::OK
    );
    // The new index is gone, the others are untouched, and the lists reflect the changes.
    let (_, v) = get(&app, "/_cat/indices?format=json&h=index").await;
    assert_eq!(names_of(&v, "index"), visible);
    assert!(state.snapshot_full().find_index(&other).is_some());

    state.restrict().set_visible_prefixes(None);
    let (_, v) = get(&app, "/_cat/indices?format=json&h=index").await;
    assert!(v.as_array().unwrap().len() >= INDICES);
}

#[tokio::test]
async fn cluster_rules_win_over_index_visibility() {
    let (app, state) = router();
    state.restrict().restrict_all_cluster();
    state.restrict().set_visible_prefixes(Some(&["apda-a-"]));
    // Real Elasticsearch needs cluster:monitor/state for _cat/indices, even for allowed indices.
    assert_eq!(
        status(&app, "GET", "/_cat/indices?format=json", "").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(&app, "GET", "/_cat/indices/apda-a-1", "").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(status(&app, "GET", "/", "").await, StatusCode::FORBIDDEN);
    state.restrict().set_cluster_privileges(Some(&["monitor"]));
    let (s, v) = get(&app, "/_cat/indices?format=json&h=index").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(names_of(&v, "index"), ["apda-a-1", "apda-a-2"]);
}

#[tokio::test]
async fn readonlyrest_style_refuses_hidden_indices_with_forbidden_response() {
    let (app, state) = router();
    state.restrict().set_visible_prefixes(Some(&["apda-a-"]));
    state.restrict().set_style(Style::Ror159);
    let (s, v) = get(&app, "/apda-b-1/_mapping").await;
    assert_eq!(
        (s, &v["error"]["type"]),
        (StatusCode::UNAUTHORIZED, &json!("forbidden_response"))
    );
    state.restrict().set_style(Style::Ror172);
    let (s, v) = get(&app, "/apda-b-1/_mapping").await;
    assert_eq!(
        (s, &v["error"]["type"]),
        (StatusCode::FORBIDDEN, &json!("forbidden_response"))
    );
    assert_eq!(
        status(&app, "GET", "/apda-a-1/_mapping", "").await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn has_privileges_follows_the_rights() {
    let (app, state) = router();
    let body = json!({
        "cluster": ["monitor", "manage", "manage_ilm", "read_ilm", "manage_security"],
        "index": [{
            "names": ["apda-a-1", "other-1", "apda-a-*", "*"],
            "privileges": ["read", "view_index_metadata"],
        }],
    })
    .to_string();
    let check = |app: Router, body: String| async move {
        call(&app, "POST", "/_security/user/_has_privileges", &body).await
    };

    // Unrestricted: everything is true, the legacy body still answers `manage`.
    let (s, v) = check(app.clone(), body.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["username"], "mock");
    assert_eq!(v["has_all_requested"], true);
    assert_eq!(v["cluster"]["manage_security"], true);
    assert_eq!(v["index"]["other-1"]["read"], true);
    let (_, v) = check(app.clone(), String::new()).await;
    assert_eq!(v["cluster"], json!({"manage": true}));
    assert_eq!(v["has_all_requested"], true);

    state
        .restrict()
        .set_cluster_privileges(Some(&["monitor", "manage_ilm"]));
    state.restrict().set_visible_prefixes(Some(&["apda-a-"]));
    let (s, v) = check(app.clone(), body.clone()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["has_all_requested"], false);
    assert_eq!(
        v["cluster"],
        json!({
            "monitor": true,
            "manage": false,
            "manage_ilm": true,
            "read_ilm": true,
            "manage_security": false,
        })
    );
    assert_eq!(
        v["index"],
        json!({
            "apda-a-1": {"read": true, "view_index_metadata": true},
            "other-1": {"read": false, "view_index_metadata": false},
            "apda-a-*": {"read": true, "view_index_metadata": true},
            "*": {"read": false, "view_index_metadata": false},
        })
    );
    let (_, v) = check(app.clone(), String::new()).await;
    assert_eq!(v["cluster"], json!({"manage": false}));

    // Everything requested is held.
    state.restrict().set_cluster_privileges(Some(&["manage"]));
    let ok = json!({"cluster": ["monitor", "create_snapshot", "manage_ilm"],
        "index": [{"names": ["apda-a-1"], "privileges": ["read"]}]})
    .to_string();
    let (_, v) = check(app.clone(), ok.clone()).await;
    assert_eq!(v["has_all_requested"], true);
    // `manage` does not include the security privileges.
    let (_, v) = check(
        app.clone(),
        json!({"cluster": ["manage_security"]}).to_string(),
    )
    .await;
    assert_eq!(v["has_all_requested"], false);
    state.restrict().set_cluster_privileges(Some(&["all"]));
    let (_, v) = check(
        app.clone(),
        json!({"cluster": ["manage_security"]}).to_string(),
    )
    .await;
    assert_eq!(v["has_all_requested"], true);

    // The mode still wins: a denied account holds no cluster privilege.
    state.security().set_privileges(Privileges::Denied);
    let (_, v) = check(app.clone(), ok.clone()).await;
    assert_eq!(v["has_all_requested"], false);
    assert_eq!(
        v["cluster"],
        json!({"monitor": false, "create_snapshot": false, "manage_ilm": false})
    );
    state.security().set_privileges(Privileges::Granted);
    assert_eq!(state.security().privilege_checks(), 8);

    // A ReadonlyREST account has no _security API at all.
    state.restrict().set_style(Style::Ror159);
    let (s, v) = check(app.clone(), ok.clone()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("no handler found")
    );
    state.restrict().set_style(Style::Ror172);
    assert_eq!(
        check(app.clone(), ok.clone()).await.0,
        StatusCode::BAD_REQUEST
    );

    // So does a mock started with --no-security-api, once it restricts anything.
    state.restrict().set_style(Style::Native);
    state.faults().set_security_disabled(true);
    assert_eq!(
        check(app.clone(), ok.clone()).await.0,
        StatusCode::BAD_REQUEST
    );
    state.restrict().set_cluster_privileges(None);
    state.restrict().set_visible_prefixes(None);
    assert_eq!(check(app.clone(), ok).await.0, StatusCode::OK);
}
