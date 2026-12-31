//! Data explorer document writes on the ReadonlyREST stacks (`scripts/stack.sh ror8` and `ror9`,
//! accounts of `docker/ror/readonlyrest.yml`): `reader` (read only), `limited` (reads on
//! `aplimited-*` only) and `dataadmin` (`indices:data/write/*` on `apda-a-*` and `apda-b-*`).
//! A write that ReadonlyREST refuses must reach the caller as a 403 `forbidden` with a message;
//! the permission guidance of `web/src/lib/access.ts` must name the action the cluster reports
//! (the real answer is printed with `--nocapture`). Skipped when the stack is not a ReadonlyREST
//! stack or is not running. Indices `aplimited-wt`, `apda-a-wt`, `apda-secret-wt`, removed again.

mod common;

use std::sync::Arc;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_server::devauth::DevAuthProvider;
use axum::http::{Method, StatusCode};
use common::real::{es, guarded, quiet, reachable, text};
use common::{DEFAULT_TAB, Harness, Resp, has_xpack_security, real_stack, state_with};
use serde_json::{Value, json};

const ACCESS_TS: &str = include_str!("../../../web/src/lib/access.ts");
const LIMITED: &str = "aplimited-wt";
const OWN: &str = "apda-a-wt";
const SECRET: &str = "apda-secret-wt";
const INDICES: [&str; 3] = [LIMITED, OWN, SECRET];

async fn login(port: u16, user: &str) -> Option<Harness> {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    let mut h = Harness::new(state_with(config, Arc::new(DevAuthProvider)));
    if h.try_login(user, "secret").await.status != 200 {
        return None;
    }
    h.login(user, "secret").await;
    Some(h)
}

fn body(index: &str, extra: Value) -> Value {
    let mut b = json!({"index": index, "confirmed": true});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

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

/// The `ror` text of an `ACTIONS` entry of access.ts.
fn guidance_ror(action: &str) -> String {
    let line = ACCESS_TS
        .lines()
        .find(|l| l.trim_start().starts_with(&format!("'{action}':")))
        .unwrap_or_else(|| panic!("no ACTIONS entry {action}"));
    line.split("ror: '")
        .nth(1)
        .and_then(|s| s.split("', ").next())
        .unwrap_or_default()
        .to_owned()
}

/// A refused write: 403 `forbidden` with a message. When ReadonlyREST names the action in its
/// answer, the guidance of `guidance_action` must cover it; the answer is printed either way.
fn assert_refused(label: &str, r: &Resp, guidance_action: &str) {
    let v = r.value();
    // ReadonlyREST hides indices the account may not see: an edit or delete by id on such an index
    // is answered like a missing index (404, with a mangled index name) and never reaches the document.
    let hidden = r.status == StatusCode::NOT_FOUND
        && v["error"]["kind"] == "not_found"
        && text(r).contains("_ROR_");
    if hidden {
        eprintln!("404 (hidden by ReadonlyREST) {label} [{}]", real_stack());
        return;
    }
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "{label}: {} {}",
        r.status,
        text(r)
    );
    assert_eq!(v["error"]["kind"], "forbidden", "{label}: {}", text(r));
    assert!(
        v["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.trim().is_empty()),
        "{label}: no message: {}",
        text(r)
    );
    eprintln!("403 {label} [{}]: {}", real_stack(), text(r));
    let reason = v["error"]["es"]["reason"].as_str().unwrap_or_default();
    if let Some(action) = reason
        .split("action [")
        .nth(1)
        .and_then(|s| s.split(']').next())
        && action.starts_with("indices:data/write/")
    {
        let ror = guidance_ror(guidance_action);
        assert!(
            ror.split(", ").any(|g| action.starts_with(g.trim())),
            "{label}: guidance {guidance_action} says {ror:?}, the cluster reports {action}"
        );
    }
}

/// Every write route with one account, all refused.
async fn all_refused(h: &Harness, who: &str, index: &str, id: &str, tokens: &Value) {
    let base = format!("/api/c/es/indices/{index}/docs");
    let r = h
        .post(
            &base,
            &body(index, json!({"id": "w-new", "source": {"n": 1}})),
        )
        .await;
    assert_refused(&format!("{who} insert into {index}"), &r, "docs.insert");
    let mut put = body(index, json!({"source": {"n": 2}}));
    let mut del = body(index, json!({"confirm_id": id}));
    for (k, v) in tokens.as_object().unwrap() {
        put[k] = v.clone();
        del[k] = v.clone();
    }
    let r = h.put(&format!("{base}/{id}"), &put).await;
    assert_refused(&format!("{who} edit in {index}"), &r, "docs.edit");
    let r = delete_with(h, &format!("{base}/{id}"), &del).await;
    assert_refused(&format!("{who} delete in {index}"), &r, "docs.delete");
}

async fn scenario(port: u16) {
    let (client, auth) = common::real::admin(port);
    let Some(reader) = login(port, "reader").await else {
        panic!("no account reader on localhost:{port}");
    };
    let limited = login(port, "limited").await.expect("account limited");
    let dataadmin = login(port, "dataadmin").await.expect("account dataadmin");
    let one_shard = json!({"settings": {"number_of_shards": 1, "number_of_replicas": 0}});
    for name in INDICES {
        es(
            &client,
            &auth,
            WriteMethod::Put,
            &format!("/{name}"),
            Some(&one_shard),
        )
        .await
        .unwrap();
        es(
            &client,
            &auth,
            WriteMethod::Put,
            &format!("/{name}/_doc/d1?refresh=true"),
            Some(&json!({"n": 0})),
        )
        .await
        .unwrap();
    }
    let tokens = |index: &'static str| {
        let (client, auth) = common::real::admin(port);
        async move {
            let v: Value = client
                .get_json(&auth, &format!("/{index}/_doc/d1"))
                .await
                .unwrap();
            json!({"if_seq_no": v["_seq_no"], "if_primary_term": v["_primary_term"]})
        }
    };
    let count = |index: &'static str| {
        let (client, auth) = common::real::admin(port);
        async move {
            let v: Value = client
                .get_json(&auth, &format!("/{index}/_doc/d1"))
                .await
                .unwrap();
            v["_source"]["n"].as_i64().unwrap()
        }
    };

    // The guidance names the actions the stack's rules are written against.
    assert!(guidance_ror("docs.insert").contains("indices:data/write/index"));
    assert!(guidance_ror("docs.edit").contains("indices:data/write/index"));
    assert!(guidance_ror("docs.delete").contains("indices:data/write/delete"));

    // reader: reads everything, writes nothing.
    for index in [LIMITED, OWN] {
        let t = match index {
            LIMITED => tokens(LIMITED).await,
            _ => tokens(OWN).await,
        };
        all_refused(&reader, "reader", index, "d1", &t).await;
    }
    // limited: no write action at all, inside or outside its pattern.
    all_refused(&limited, "limited", LIMITED, "d1", &tokens(LIMITED).await).await;
    all_refused(&limited, "limited", OWN, "d1", &tokens(OWN).await).await;
    // dataadmin: refused outside its prefixes.
    all_refused(&dataadmin, "dataadmin", SECRET, "d1", &tokens(SECRET).await).await;
    all_refused(
        &dataadmin,
        "dataadmin",
        LIMITED,
        "d1",
        &tokens(LIMITED).await,
    )
    .await;
    for (index, name) in [(LIMITED, "aplimited"), (OWN, "own"), (SECRET, "secret")] {
        let _ = name;
        let v: Value = client
            .get_json(&auth, &format!("/{index}/_doc/d1"))
            .await
            .unwrap();
        assert_eq!(v["_source"]["n"], 0, "{index} untouched by refused writes");
        let missing = client
            .get_json::<Value>(&auth, &format!("/{index}/_doc/w-new"))
            .await;
        assert!(
            missing.is_err(),
            "{index}: a refused insert created a document"
        );
    }
    assert_eq!(count(SECRET).await, 0);

    // dataadmin inside its prefix: insert, edit, delete work.
    let base = format!("/api/c/es/indices/{OWN}/docs");
    let r = dataadmin
        .post(&base, &body(OWN, json!({"id": "w1", "source": {"n": 1}})))
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", text(&r));
    let v = r.value();
    let (seq, term) = (v["seq_no"].clone(), v["primary_term"].clone());
    let r = dataadmin
        .put(
            &format!("{base}/w1"),
            &body(
                OWN,
                json!({"source": {"n": 2}, "if_seq_no": seq, "if_primary_term": term}),
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    let (seq, term) = (v["seq_no"].clone(), v["primary_term"].clone());
    let r = delete_with(
        &dataadmin,
        &format!("{base}/w1"),
        &body(
            OWN,
            json!({"confirm_id": "w1", "if_seq_no": seq, "if_primary_term": term}),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["result"], "deleted", "{}", text(&r));
}

async fn run(port: u16) {
    if !reachable(port).await {
        eprintln!("SKIPPED: nothing listens on localhost:{port}");
        return;
    }
    if has_xpack_security(port).await {
        eprintln!(
            "SKIPPED: localhost:{port} (stack {}) is not a ReadonlyREST stack",
            real_stack()
        );
        return;
    }
    if login(port, "reader").await.is_none() {
        eprintln!("SKIPPED: no account reader on localhost:{port}");
        return;
    }
    guarded(port, scenario, move || async move {
        let (client, auth) = common::real::admin(port);
        for name in INDICES {
            quiet(&client, &auth, WriteMethod::Delete, &format!("/{name}")).await;
        }
    })
    .await;
}

#[tokio::test]
async fn real_es8_readonlyrest_document_writes_refused() {
    run(9201).await;
}

#[tokio::test]
async fn real_es9_readonlyrest_document_writes_refused() {
    run(9202).await;
}
