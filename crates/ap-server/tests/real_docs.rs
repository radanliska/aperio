//! The Data explorer (ARCHITECTURE 5.38) against REAL Elasticsearch 9 (https://localhost:9202) and
//! 8 (https://localhost:9201), user `elastic` / `changeme`. Skipped when nothing listens there.
//!
//! * `round_trip`: columns, insert, windows, sort, the three search modes, detail, replace with
//!   fresh and stale tokens, delete, deep paging, and the fail-closed edit guard. Index
//!   `apdx-rt*`, removed again (also after a failed assertion).
//! * `permissions` (native X-Pack security only, skipped on ReadonlyREST): the roles `apdx-r`,
//!   `apdx-rv`, `apdx-rc`, `apdx-ri`, `apdx-rd`, `apdx-nr` and the users of the same names on the
//!   index `apdx-perm`. Each route is tried with each account, the real 403 of Elasticsearch is
//!   printed (`--nocapture`) and the names of the permission guidance (`web/src/lib/access.ts`)
//!   are checked against it. Everything is removed again.
//! * `safeguard`: `[features] data_explorer_write = false` against a real cluster: the writes
//!   answer 403 before Elasticsearch and nothing is written. Index `apdx-guard`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::body::Bytes;
use axum::http::{Method, StatusCode};
use common::{DEFAULT_TAB, Harness, Resp, real_stack, state_with};
use serde_json::{Value, json};

const ACCESS_TS: &str = include_str!("../../../web/src/lib/access.ts");
const PASSWORD: &str = "apdx-test-pw-1";

async fn reachable(port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await,
        Ok(Ok(_))
    )
}

struct Admin {
    client: EsClient,
    auth: BasicAuth,
}

impl Admin {
    fn new(port: u16) -> Self {
        Self {
            client: EsClient::new(
                &EsTarget {
                    base_url: format!("https://localhost:{port}"),
                    insecure: true,
                    ca_pem: None,
                    client_identity: None,
                },
                ClientOptions::default(),
            )
            .unwrap(),
            auth: BasicAuth::new("elastic", "changeme"),
        }
    }

    /// A write as `elastic`; false on any failure (a clean-up must not stop at the first).
    async fn send(&self, method: WriteMethod, path: &str, body: Option<Value>) -> bool {
        self.client
            .send_write(
                &self.auth,
                method,
                path,
                body.map(|b| Bytes::from(serde_json::to_vec(&b).unwrap())),
                Duration::from_secs(60),
            )
            .await
            .is_ok()
    }

    async fn put(&self, path: &str, body: Value) {
        assert!(
            self.send(WriteMethod::Put, path, Some(body)).await,
            "PUT {path} as elastic failed"
        );
    }

    async fn delete(&self, path: &str) {
        self.send(WriteMethod::Delete, path, None).await;
    }

    /// The `_source` of a document read directly from Elasticsearch, `None` when it is missing.
    async fn source(&self, index: &str, id: &str) -> Option<Value> {
        let v: Value = self
            .client
            .get_json(&self.auth, &format!("/{index}/_doc/{id}"))
            .await
            .ok()?;
        Some(v["_source"].clone())
    }

    /// Number of documents of `index`, read directly (`_count`).
    async fn count(&self, index: &str) -> u64 {
        let v: Value = self
            .client
            .get_json(&self.auth, &format!("/{index}/_count"))
            .await
            .expect("_count");
        v["count"].as_u64().unwrap()
    }
}

fn harness(port: u16, extra: &str) -> Harness {
    let config = Config::from_toml(&format!(
        "{extra}\n[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    Harness::new(state_with(config, Arc::new(DevAuthProvider)))
}

async fn login(port: u16, extra: &str, user: &str, pass: &str) -> Harness {
    let mut h = harness(port, extra);
    h.login(user, pass).await;
    h
}

fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn ok(r: &Resp) -> Value {
    assert!(r.status.is_success(), "{}: {}", r.status, text(r));
    r.value()
}

fn kind(r: &Resp) -> String {
    r.value()["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// A write body: the concrete index, the confirmation, and `extra` keys.
fn body(index: &str, extra: Value) -> Value {
    let mut b = json!({"index": index, "confirmed": true});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

/// DELETE with a JSON body, the CSRF header, and the session cookies.
async fn delete_with(h: &Harness, path: &str, b: &Value) -> Resp {
    let full = format!("{}{path}", h.prefix);
    let cookie = h.cookie_header_for(&full).unwrap_or_default();
    h.raw(
        Method::DELETE,
        &full,
        Some(serde_json::to_vec(b).unwrap()),
        &[
            ("x-requested-with", "aperio"),
            ("x-aperio-tab", DEFAULT_TAB),
            ("content-type", "application/json"),
            ("cookie", &cookie),
        ],
    )
    .await
}

fn ids(w: &Value) -> Vec<String> {
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Skips (None) unless Elasticsearch listens on `port` and accepts `elastic` / `changeme`.
async fn admin_for(port: u16) -> Option<Admin> {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return None;
    }
    let admin = Admin::new(port);
    if admin.client.info(&admin.auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return None;
    }
    Some(admin)
}

/// Runs `scenario` in a spawned task so that `cleanup` runs when an assertion fails.
async fn guarded<F, Fut, C, CFut>(cleanup: C, scenario: F)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
    C: Fn() -> CFut,
    CFut: std::future::Future<Output = ()>,
{
    cleanup().await;
    let result = tokio::spawn(scenario()).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

// ---- round trip --------------------------------------------------------------------------------

const RT: &str = "apdx-rt";
const RT_EXCL: &str = "apdx-rt-excl";
const RT_BIG: &str = "apdx-rt-big";
const RT_SMALL: &str = "apdx-rt-small";

async fn rt_cleanup(port: u16) {
    let admin = Admin::new(port);
    for i in [RT, RT_EXCL, RT_BIG, RT_SMALL] {
        admin.delete(&format!("/{i}")).await;
    }
}

async fn round_trip(port: u16) {
    if admin_for(port).await.is_none() {
        return;
    }
    guarded(
        || rt_cleanup(port),
        move || async move { round_trip_scenario(port).await },
    )
    .await;
}

async fn round_trip_scenario(port: u16) {
    let admin = Admin::new(port);
    let one_shard = json!({"number_of_shards": 1, "number_of_replicas": 0});
    admin
        .put(
            &format!("/{RT}"),
            json!({"settings": one_shard, "mappings": {"properties": {
                "name": {"type": "keyword"}, "count": {"type": "long"},
                "when": {"type": "date"}, "blob": {"type": "text"}}}}),
        )
        .await;
    admin
        .put(
            &format!("/{RT_EXCL}"),
            json!({"settings": one_shard, "mappings": {"_source": {"excludes": ["secret"]},
                "properties": {"name": {"type": "keyword"}, "secret": {"type": "keyword"}}}}),
        )
        .await;
    admin
        .put(
            &format!("/{RT_EXCL}/_doc/ex?refresh=true"),
            json!({"name": "x", "secret": "s"}),
        )
        .await;
    admin
        .put(&format!("/{RT_BIG}"), json!({"settings": one_shard}))
        .await;
    // 2^53 + 1 cannot round-trip through a double: sent as raw text, not through serde_json.
    assert!(
        admin
            .client
            .send_write(
                &admin.auth,
                WriteMethod::Put,
                &format!("/{RT_BIG}/_doc/big?refresh=true"),
                Some(Bytes::from_static(br#"{"n": 9007199254740993}"#)),
                Duration::from_secs(60),
            )
            .await
            .is_ok()
    );
    admin
        .put(
            &format!("/{RT_SMALL}"),
            json!({"settings": {"number_of_shards": 1, "number_of_replicas": 0,
                                "index.max_result_window": 5}}),
        )
        .await;
    for i in 0..8 {
        admin
            .put(
                &format!("/{RT_SMALL}/_doc/s{i}?refresh=wait_for"),
                json!({"i": i}),
            )
            .await;
    }

    let h = login(port, "", "elastic", "changeme").await;
    let base = format!("/api/c/es/indices/{RT}/docs");

    // Columns: mapping fields in mapping order after `_id`, the write policy.
    let c = ok(&h.get(&format!("{base}/columns")).await);
    assert_eq!(c["indices"], json!([RT]), "{c}");
    assert_eq!(c["write"]["allowed"], true);
    assert_eq!(c["write"]["insert_target"], RT);
    let names: Vec<&str> = c["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    // Elasticsearch returns the properties of `_mapping` sorted by name, not in creation order.
    assert_eq!(names, ["_id", "blob", "count", "name", "when"], "{c}");
    assert_eq!(c["columns"][0]["unsortable"], "id");
    assert_eq!(c["columns"][1]["unsortable"], "text");
    assert_eq!(c["columns"][2]["sortable"], true);

    // Insert with explicit ids and without; an existing id is a 409, never an overwrite.
    for (id, name, count, when) in [
        ("a1", "alpha", 3, "2024-01-03T00:00:00Z"),
        ("a2", "bravo", 1, "2024-01-01T00:00:00Z"),
        ("a3", "charlie", 2, "2024-01-02T00:00:00Z"),
    ] {
        let r = h
            .post(
                &base,
                &body(
                    RT,
                    json!({"id": id, "source": {"name": name, "count": count,
                                 "when": when, "blob": format!("hello world {name}")}}),
                ),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", text(&r));
        let w = r.value();
        assert_eq!(
            (w["op"].as_str(), w["result"].as_str()),
            (Some("create"), Some("created"))
        );
        assert_eq!(w["id"], id);
        assert_eq!(w["refreshed"], true);
    }
    let r = h
        .post(
            &base,
            &body(
                RT,
                json!({"source": {"name": "delta", "count": 4,
                                      "when": "2024-01-04T00:00:00Z", "blob": "no id here"}}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", text(&r));
    let generated = r.value()["id"].as_str().unwrap().to_owned();
    assert!(
        generated.len() >= 10,
        "an id generated by Elasticsearch: {generated}"
    );
    let r = h
        .post(
            &base,
            &body(RT, json!({"id": "a1", "source": {"name": "overwritten"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "conflict");
    assert_eq!(admin.source(RT, "a1").await.unwrap()["name"], "alpha");

    // Windows: total, paging, sort on keyword, long, and date (both directions).
    let w = ok(&h.get(&format!("{base}?cols=name,count,when")).await);
    assert_eq!(
        (w["total"].as_u64(), w["total_relation"].as_str()),
        (Some(4), Some("eq"))
    );
    assert_eq!(w["reachable"], 4);
    assert_eq!(ids(&w).len(), 4);
    for (sort, dir, first, last) in [
        ("name", "asc", "a1", "delta"),
        ("name", "desc", "delta", "a1"),
        ("count", "desc", "delta", "a2"),
        ("count", "asc", "a2", "delta"),
        ("when", "asc", "a2", "delta"),
        ("when", "desc", "delta", "a2"),
    ] {
        let w = ok(&h
            .get(&format!(
                "{base}?sort={sort}&dir={dir}&cols=name,count,when"
            ))
            .await);
        let got = ids(&w);
        let key = |id: &str| {
            if id == generated {
                "delta".to_owned()
            } else {
                id.to_owned()
            }
        };
        assert_eq!(
            (key(&got[0]), key(got.last().unwrap())),
            (first.to_owned(), last.to_owned()),
            "{sort} {dir}: {got:?}"
        );
    }
    let page = ok(&h
        .get(&format!(
            "{base}?sort=count&dir=desc&offset=1&limit=2&cols=count"
        ))
        .await);
    let counts: Vec<i64> = page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["fields"]["count"].as_i64().unwrap())
        .collect();
    assert_eq!(
        counts,
        [3, 2],
        "descending first sort of a number column: {page}"
    );
    let r = h.get(&format!("{base}?sort=blob")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));

    // The three search modes.
    let w = ok(&h.get(&format!("{base}?q=hello")).await);
    assert_eq!(w["total"], 3, "{w}");
    let w = ok(&h
        .get(&format!(
            "{base}?q=count:%5B2%20TO%203%5D&mode=query_string"
        ))
        .await);
    assert_eq!(w["total"], 2, "{w}");
    let r = h.get(&format!("{base}?q=name:(&mode=query_string")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert!(r.value()["error"]["es"]["type"].is_string(), "{}", text(&r));
    let w = ok(&h.get(&format!("{base}?q=a1%20a3&mode=id")).await);
    let mut got = ids(&w);
    got.sort();
    assert_eq!(got, ["a1", "a3"]);

    // Detail with the concurrency tokens, and a replace with them.
    let d = ok(&h.get(&format!("{base}/a1?index={RT}")).await);
    assert_eq!(d["source"]["name"], "alpha");
    assert!(
        d["seq_no"].is_number() && d["primary_term"].as_i64().unwrap() >= 1,
        "{d}"
    );
    assert!(
        d["edit_blocked"].is_null() && d["lossy_numbers"] == false,
        "{d}"
    );
    let (seq, term) = (d["seq_no"].clone(), d["primary_term"].clone());
    let r = h
        .put(
            &format!("{base}/a1"),
            &body(
                RT,
                json!({"source": {"name": "alpha2", "count": 3,
                  "when": "2024-01-03T00:00:00Z", "blob": "edited"},
                  "if_seq_no": seq, "if_primary_term": term}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["result"], "updated");
    assert_eq!(admin.source(RT, "a1").await.unwrap()["name"], "alpha2");
    // The same (now stale) tokens: Elasticsearch's 409, the document is untouched.
    let r = h
        .put(
            &format!("{base}/a1"),
            &body(
                RT,
                json!({"source": {"name": "stale"}, "if_seq_no": seq, "if_primary_term": term}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "conflict");
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "version_conflict_engine_exception"
    );
    assert!(text(&r).contains("changed by someone else"), "{}", text(&r));
    assert_eq!(admin.source(RT, "a1").await.unwrap()["name"], "alpha2");
    // A replace of a missing document with made-up tokens is a conflict or a 404, never a write.
    let r = h
        .put(
            &format!("{base}/ghost"),
            &body(
                RT,
                json!({"source": {"a": 1}, "if_seq_no": 0, "if_primary_term": 1}),
            ),
        )
        .await;
    assert!(
        r.status == StatusCode::NOT_FOUND || r.status == StatusCode::CONFLICT,
        "{}",
        text(&r)
    );
    assert!(admin.source(RT, "ghost").await.is_none());

    // Delete: the typed id is enforced, stale tokens conflict, current tokens delete.
    let d = ok(&h.get(&format!("{base}/a2?index={RT}")).await);
    let del = body(
        RT,
        json!({"if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"], "confirm_id": "a2"}),
    );
    let mut wrong = del.clone();
    wrong["confirm_id"] = json!("A2");
    let r = delete_with(&h, &format!("{base}/a2"), &wrong).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert_eq!(kind(&r), "confirmation_required");
    let mut stale = del.clone();
    stale["if_seq_no"] = json!(d["seq_no"].as_i64().unwrap() + 100);
    let r = delete_with(&h, &format!("{base}/a2"), &stale).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert!(admin.source(RT, "a2").await.is_some());
    let r = delete_with(&h, &format!("{base}/a2"), &del).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["result"], "deleted");
    assert!(admin.source(RT, "a2").await.is_none());
    assert_eq!(
        h.get(&format!("{base}/a2?index={RT}")).await.status,
        StatusCode::NOT_FOUND
    );
    // A document that is already gone: 409 (the tokens match nothing), not 404.
    let r = delete_with(&h, &format!("{base}/a2"), &del).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "conflict");
    assert!(text(&r).contains("no longer exists"), "{}", text(&r));
    let r = delete_with(&h, &format!("{base}/never-existed"), &{
        let mut b = del.clone();
        b["confirm_id"] = json!("never-existed");
        b
    })
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));

    // Deep paging: the server refuses from + size over 10,000 with the documented message ...
    let r = h.get(&format!("{base}?offset=9990&limit=50")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert!(
        text(&r).contains("Only the first 10,000 documents of a search can be paged"),
        "{}",
        text(&r)
    );
    // ... and a smaller `index.max_result_window` is Elasticsearch's own error, passed through.
    let small = format!("/api/c/es/indices/{RT_SMALL}/docs");
    let w = ok(&h.get(&format!("{small}?limit=5")).await);
    assert_eq!(w["total"], 8);
    let r = h.get(&format!("{small}?offset=4&limit=5")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert!(
        text(&r).to_lowercase().contains("result window"),
        "Elasticsearch's reason: {}",
        text(&r)
    );

    // Fail closed: a `_source` excludes index, and a big integer, cannot be edited.
    let excl = format!("/api/c/es/indices/{RT_EXCL}/docs");
    let d = ok(&h.get(&format!("{excl}/ex?index={RT_EXCL}")).await);
    assert!(
        d["edit_blocked"].as_str().unwrap().contains("excludes"),
        "{d}"
    );
    let r = h
        .put(
            &format!("{excl}/ex"),
            &body(
                RT_EXCL,
                json!({"source": {"name": "changed"},
                  "if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "edit_blocked");
    assert_eq!(admin.source(RT_EXCL, "ex").await.unwrap()["name"], "x");
    let big = format!("/api/c/es/indices/{RT_BIG}/docs");
    let d = ok(&h.get(&format!("{big}/big?index={RT_BIG}")).await);
    assert_eq!(d["lossy_numbers"], true, "{d}");
    let r = h
        .put(
            &format!("{big}/big"),
            &body(
                RT_BIG,
                json!({"source": {"n": 1},
                  "if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "edit_blocked");
    assert_eq!(admin.count(RT_BIG).await, 1);
}

// ---- permission names --------------------------------------------------------------------------

const PERM: &str = "apdx-perm";
/// (account, index privileges). `apdx-r` has neither `view_index_metadata` nor `monitor`.
const ROLES: [(&str, &[&str]); 6] = [
    ("apdx-r", &["read"]),
    ("apdx-rv", &["read", "view_index_metadata"]),
    ("apdx-rc", &["read", "view_index_metadata", "create_doc"]),
    ("apdx-ri", &["read", "view_index_metadata", "index"]),
    ("apdx-rd", &["read", "view_index_metadata", "delete"]),
    ("apdx-nr", &["view_index_metadata"]),
];

async fn perm_cleanup(port: u16) {
    let admin = Admin::new(port);
    admin.delete(&format!("/{PERM}")).await;
    for (name, _) in ROLES {
        admin.delete(&format!("/_security/user/{name}")).await;
        admin.delete(&format!("/_security/role/{name}")).await;
    }
}

async fn permissions(port: u16) {
    if admin_for(port).await.is_none() {
        return;
    }
    if common::skip_without_xpack_security(port, "the Data explorer permission roles").await {
        return;
    }
    guarded(
        || perm_cleanup(port),
        move || async move { permissions_scenario(port).await },
    )
    .await;
}

/// The privileges ES lists as granting the action: the last `[...]` of its 403 reason.
fn granted_by(reason: &str) -> Vec<String> {
    let tail = reason.rsplit("privileges [").next().unwrap_or_default();
    tail.split(']')
        .next()
        .unwrap_or_default()
        .split(',')
        .map(str::to_owned)
        .collect()
}

/// The quoted names (`"read"`, ...) of one field of an `ACTIONS` entry of access.ts.
fn guidance(action: &str, field: &str) -> Vec<String> {
    let line = ACCESS_TS
        .lines()
        .find(|l| l.trim_start().starts_with(&format!("'{action}':")))
        .unwrap_or_else(|| panic!("no ACTIONS entry {action}"));
    let rest = line
        .split(&format!("{field}: '"))
        .nth(1)
        .unwrap_or_default();
    let value = rest.split("', ").next().unwrap_or_default();
    if field == "ror" {
        return value
            .split(" and ")
            .flat_map(|p| p.split(", "))
            .map(|s| s.trim().to_owned())
            .collect();
    }
    value
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// A 403 of Elasticsearch through the app: returns `(action, privileges that grant it)` and
/// prints the row of the table.
fn forbidden(label: &str, r: &Resp) -> (String, Vec<String>) {
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "{label}: {} {}",
        r.status,
        text(r)
    );
    assert_eq!(kind(r), "forbidden", "{label}: {}", text(r));
    let es = &r.value()["error"]["es"];
    assert_eq!(es["status"], 403, "{label}: {}", text(r));
    assert_eq!(es["type"], "security_exception", "{label}: {}", text(r));
    let reason = es["reason"].as_str().unwrap_or_default();
    let action = reason
        .split("action [")
        .nth(1)
        .and_then(|s| s.split(']').next())
        .unwrap_or_default()
        .to_owned();
    let privileges = granted_by(reason);
    eprintln!("403 {label}: action={action} granted by {privileges:?}");
    (action, privileges)
}

/// The guidance of `action` (an `ACTIONS` key) names only privileges that grant what ES refused
/// (`need`), and its ReadonlyREST action is the one ES reported (or its prefix: ES reports the
/// op type of a replace as `indices:data/write/index:op_type/index`).
fn matches_guidance(action: &str, es_action: &str, privileges: &[String], ror_expected: bool) {
    let need = guidance(action, "need");
    assert!(!need.is_empty(), "{action}: no names in `need`");
    // `need` may list names for other refusals of the same action (docs.read names `read` and
    // `view_index_metadata`, ES reports one per refusal); at least one must grant the action.
    assert!(
        need.iter().any(|n| privileges.contains(n)),
        "{action}: guidance says {need:?}, ES says {privileges:?}"
    );
    if ror_expected {
        let ror = guidance(action, "ror");
        assert!(
            ror.iter().any(|r| es_action.starts_with(r.as_str())),
            "{action}: ror guidance {ror:?} does not cover ES action {es_action}"
        );
    }
}

async fn permissions_scenario(port: u16) {
    let admin = Admin::new(port);
    for (name, privileges) in ROLES {
        admin
            .put(
                &format!("/_security/role/{name}"),
                json!({"indices": [{"names": [PERM], "privileges": privileges}]}),
            )
            .await;
        admin
            .put(
                &format!("/_security/user/{name}"),
                json!({"password": PASSWORD, "roles": [name]}),
            )
            .await;
    }
    admin
        .put(
            &format!("/{PERM}"),
            json!({"settings": {"number_of_shards": 1, "number_of_replicas": 0},
                   "mappings": {"properties": {"name": {"type": "keyword"}}}}),
        )
        .await;
    for id in ["p1", "p2", "p3", "p4"] {
        admin
            .put(
                &format!("/{PERM}/_doc/{id}?refresh=true"),
                json!({"name": id}),
            )
            .await;
    }
    let base = format!("/api/c/es/indices/{PERM}/docs");
    // Fresh tokens for the document `id`, read as elastic.
    let tokens = |id: &'static str| {
        let admin = Admin::new(port);
        async move {
            let v: Value = admin
                .client
                .get_json(&admin.auth, &format!("/{PERM}/_doc/{id}"))
                .await
                .unwrap();
            json!({"if_seq_no": v["_seq_no"], "if_primary_term": v["_primary_term"]})
        }
    };
    let h = |user: &'static str| async move { login(port, "", user, PASSWORD).await };

    // -- apdx-nr: no `read`: the three reads, and the guidance names `read`.
    let nr = h("apdx-nr").await;
    let (a, p) = forbidden("apdx-nr GET docs (search)", &nr.get(&base).await);
    assert_eq!(a, "indices:data/read/search");
    matches_guidance("docs.read", &a, &p, true);
    let (a, p) = forbidden(
        "apdx-nr GET docs/{id} (get)",
        &nr.get(&format!("{base}/p1?index={PERM}")).await,
    );
    assert_eq!(a, "indices:data/read/get");
    matches_guidance("docs.read", &a, &p, true);
    // `columns` needs only `view_index_metadata` (granted here), never `read`.
    ok(&nr.get(&format!("{base}/columns")).await);

    // -- apdx-r: `read` alone. The mapping is refused (view_index_metadata); the explorer still
    // lists documents, and the columns route says what is missing.
    let r = h("apdx-r").await;
    let (a, p) = forbidden(
        "apdx-r GET docs/columns (mapping)",
        &r.get(&format!("{base}/columns")).await,
    );
    assert_eq!(a, "indices:admin/mappings/get");
    assert!(p.contains(&"view_index_metadata".to_owned()), "{p:?}");
    matches_guidance("docs.read", &a, &p, true);
    // The window validates `cols` and `sort` against the mapping, so it needs it too.
    let (a, _) = forbidden(
        "apdx-r GET docs (window, mapping)",
        &r.get(&format!("{base}?cols=name")).await,
    );
    assert_eq!(a, "indices:admin/mappings/get");
    let d = ok(&r.get(&format!("{base}/p1?index={PERM}")).await);
    assert_eq!(d["source"]["name"], "p1");
    assert!(
        d["edit_blocked"]
            .as_str()
            .unwrap()
            .contains("could not check the mapping"),
        "fail closed without the mapping: {d}"
    );
    let (a, p) = forbidden(
        "apdx-r POST docs (insert, _create)",
        &r.post(
            &base,
            &body(PERM, json!({"id": "x1", "source": {"name": "x"}})),
        )
        .await,
    );
    assert_eq!(a, "indices:data/write/index");
    matches_guidance("docs.insert", &a, &p, true);
    assert!(p.contains(&"create_doc".to_owned()), "{p:?}");
    let (a, p) = forbidden(
        "apdx-r POST docs (insert, no id)",
        &r.post(&base, &body(PERM, json!({"source": {"name": "x"}})))
            .await,
    );
    assert_eq!(a, "indices:data/write/index");
    matches_guidance("docs.insert", &a, &p, true);
    // The edit guard reads the mapping first: without `view_index_metadata` the replace never
    // reaches Elasticsearch's write check; it is refused by the app (409 edit_blocked).
    let mut put = body(PERM, json!({"source": {"name": "z"}}));
    for (k, v) in tokens("p1").await.as_object().unwrap() {
        put[k] = v.clone();
    }
    let rr = r.put(&format!("{base}/p1"), &put).await;
    assert_eq!(rr.status, StatusCode::CONFLICT, "{}", text(&rr));
    assert_eq!(kind(&rr), "edit_blocked");
    eprintln!(
        "409 apdx-r PUT docs/{{id}}: edit_blocked (mapping unreadable): {}",
        text(&rr)
    );
    let mut del = body(PERM, json!({"confirm_id": "p1"}));
    for (k, v) in tokens("p1").await.as_object().unwrap() {
        del[k] = v.clone();
    }
    let (a, p) = forbidden(
        "apdx-r DELETE docs/{id}",
        &delete_with(&r, &format!("{base}/p1"), &del).await,
    );
    assert_eq!(a, "indices:data/write/delete");
    matches_guidance("docs.delete", &a, &p, true);

    // -- apdx-rv: read + view_index_metadata: the edit now reaches ES and is refused there.
    let rv = h("apdx-rv").await;
    let c = ok(&rv.get(&format!("{base}/columns")).await);
    assert_eq!(c["columns"][1]["name"], "name");
    let mut put = body(PERM, json!({"source": {"name": "z"}}));
    for (k, v) in tokens("p1").await.as_object().unwrap() {
        put[k] = v.clone();
    }
    let (a, _) = forbidden(
        "apdx-rv PUT docs/{id} (replace)",
        &rv.put(&format!("{base}/p1"), &put).await,
    );
    // An account with no write privilege at all is told the generic action, which `create_doc`
    // would satisfy; only an account that has `create_doc` learns that a replace needs more.
    assert_eq!(a, "indices:data/write/index");
    assert_eq!(admin.source(PERM, "p1").await.unwrap()["name"], "p1");

    // -- apdx-rc: `create_doc` inserts (with and without an id) but cannot replace, and a
    // replace is NOT allowed by `create_doc`: the guidance for edit must not name it.
    let rc = h("apdx-rc").await;
    let r1 = rc
        .post(
            &base,
            &body(PERM, json!({"id": "c1", "source": {"name": "c1"}})),
        )
        .await;
    assert_eq!(r1.status, StatusCode::CREATED, "{}", text(&r1));
    let r2 = rc
        .post(&base, &body(PERM, json!({"source": {"name": "c2"}})))
        .await;
    assert_eq!(r2.status, StatusCode::CREATED, "{}", text(&r2));
    let (a, p) = forbidden(
        "apdx-rc PUT docs/{id} (replace)",
        &rc.put(&format!("{base}/p1"), &put).await,
    );
    assert_eq!(a, "indices:data/write/index:op_type/index");
    assert!(
        !p.contains(&"create_doc".to_owned()),
        "create_doc does not allow a replace: {p:?}"
    );
    matches_guidance("docs.edit", &a, &p, true);
    assert!(!guidance("docs.edit", "need").contains(&"create_doc".to_owned()));
    let (a, _) = forbidden(
        "apdx-rc DELETE docs/{id}",
        &delete_with(&rc, &format!("{base}/p1"), &del).await,
    );
    assert_eq!(a, "indices:data/write/delete");

    // -- apdx-ri: `index` inserts and replaces, cannot delete.
    let ri = h("apdx-ri").await;
    let r1 = ri
        .post(
            &base,
            &body(PERM, json!({"id": "i1", "source": {"name": "i1"}})),
        )
        .await;
    assert_eq!(r1.status, StatusCode::CREATED, "{}", text(&r1));
    let d = ok(&ri.get(&format!("{base}/p2?index={PERM}")).await);
    let rr = ri
        .put(
            &format!("{base}/p2"),
            &body(
                PERM,
                json!({"source": {"name": "p2-edited"},
                  "if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]}),
            ),
        )
        .await;
    assert_eq!(rr.status, StatusCode::OK, "{}", text(&rr));
    assert_eq!(admin.source(PERM, "p2").await.unwrap()["name"], "p2-edited");
    let (a, p) = forbidden(
        "apdx-ri DELETE docs/{id}",
        &delete_with(&ri, &format!("{base}/p3"), &{
            let mut b = body(PERM, json!({"confirm_id": "p3"}));
            for (k, v) in tokens("p3").await.as_object().unwrap() {
                b[k] = v.clone();
            }
            b
        })
        .await,
    );
    assert_eq!(a, "indices:data/write/delete");
    matches_guidance("docs.delete", &a, &p, true);
    assert!(admin.source(PERM, "p3").await.is_some());

    // -- apdx-rd: `delete` deletes, cannot insert or replace.
    let rd = h("apdx-rd").await;
    let (a, _) = forbidden(
        "apdx-rd POST docs (insert)",
        &rd.post(
            &base,
            &body(PERM, json!({"id": "d1", "source": {"name": "d"}})),
        )
        .await,
    );
    assert_eq!(a, "indices:data/write/index");
    let (a, _) = forbidden(
        "apdx-rd PUT docs/{id} (replace)",
        &rd.put(&format!("{base}/p4"), &{
            let mut b = body(PERM, json!({"source": {"name": "z"}}));
            for (k, v) in tokens("p4").await.as_object().unwrap() {
                b[k] = v.clone();
            }
            b
        })
        .await,
    );
    assert_eq!(a, "indices:data/write/index");
    let mut b = body(PERM, json!({"confirm_id": "p4"}));
    for (k, v) in tokens("p4").await.as_object().unwrap() {
        b[k] = v.clone();
    }
    let rr = delete_with(&rd, &format!("{base}/p4"), &b).await;
    assert_eq!(rr.status, StatusCode::OK, "{}", text(&rr));
    assert!(admin.source(PERM, "p4").await.is_none());
    assert!(admin.source(PERM, "d1").await.is_none());
}

// ---- the safeguard -----------------------------------------------------------------------------

const GUARD: &str = "apdx-guard";

async fn guard_cleanup(port: u16) {
    Admin::new(port).delete(&format!("/{GUARD}")).await;
}

async fn safeguard(port: u16) {
    if admin_for(port).await.is_none() {
        return;
    }
    guarded(
        || guard_cleanup(port),
        move || async move { safeguard_scenario(port).await },
    )
    .await;
}

async fn safeguard_scenario(port: u16) {
    let admin = Admin::new(port);
    admin
        .put(
            &format!("/{GUARD}"),
            json!({"settings": {"number_of_shards": 1, "number_of_replicas": 0}}),
        )
        .await;
    admin
        .put(&format!("/{GUARD}/_doc/g1?refresh=true"), json!({"v": 1}))
        .await;
    let h = login(
        port,
        "[features]\ndata_explorer_write = false\n",
        "elastic",
        "changeme",
    )
    .await;
    let base = format!("/api/c/es/indices/{GUARD}/docs");
    let c = ok(&h.get(&format!("{base}/columns")).await);
    assert_eq!(c["write"]["allowed"], false);
    assert_eq!(c["write"]["reason_code"], "safeguard");
    // Reads stay available.
    let d = ok(&h.get(&format!("{base}/g1?index={GUARD}")).await);
    assert_eq!(ok(&h.get(&base).await)["total"], 1);
    let tokens = json!({"if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]});
    let with_tokens = |mut b: Value| {
        for (k, v) in tokens.as_object().unwrap() {
            b[k] = v.clone();
        }
        b
    };
    for r in [
        h.post(&base, &body(GUARD, json!({"id": "g2", "source": {"v": 2}})))
            .await,
        h.post(&base, &body(GUARD, json!({"source": {"v": 3}})))
            .await,
        h.put(
            &format!("{base}/g1"),
            &with_tokens(body(GUARD, json!({"source": {"v": 9}}))),
        )
        .await,
        delete_with(
            &h,
            &format!("{base}/g1"),
            &with_tokens(body(GUARD, json!({"confirm_id": "g1"}))),
        )
        .await,
    ] {
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", text(&r));
        assert_eq!(kind(&r), "forbidden");
        assert!(
            text(&r).contains("disabled by the administrator"),
            "{}",
            text(&r)
        );
        assert!(
            r.value()["error"].get("es").is_none_or(Value::is_null),
            "no ES call: {}",
            text(&r)
        );
    }
    // Nothing was written: checked straight against Elasticsearch.
    assert_eq!(admin.source(GUARD, "g1").await.unwrap(), json!({"v": 1}));
    assert!(admin.source(GUARD, "g2").await.is_none());
    assert_eq!(admin.count(GUARD).await, 1);
    eprintln!(
        "stack {}: safeguard checked on localhost:{port}",
        real_stack()
    );
}

// ---- the tests ---------------------------------------------------------------------------------

#[tokio::test]
async fn round_trip_on_elasticsearch_9() {
    round_trip(9202).await;
}

#[tokio::test]
async fn round_trip_on_elasticsearch_8() {
    round_trip(9201).await;
}

#[tokio::test]
async fn permissions_on_elasticsearch_9() {
    permissions(9202).await;
}

#[tokio::test]
async fn permissions_on_elasticsearch_8() {
    permissions(9201).await;
}

#[tokio::test]
async fn safeguard_on_elasticsearch_9() {
    safeguard(9202).await;
}

#[tokio::test]
async fn safeguard_on_elasticsearch_8() {
    safeguard(9201).await;
}
