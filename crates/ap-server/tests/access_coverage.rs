//! Coverage of the missing-permission guidance (ARCHITECTURE 5.25): every route of
//! `src/api/mod.rs` must be listed in `web/src/lib/accessRoutes.json`, either with the catalog
//! action(s) of `web/src/lib/access.ts` that say which privilege it needs (and which ReadonlyREST
//! action), or with the reason it needs no extra privilege. A new route without an entry fails
//! here. `web/src/lib/accessRoutes.test.ts` checks the other half: that every listed action is in
//! the catalog with a privilege and an action, and that `classifyRequest` maps the route to it.

#[path = "support/routes.rs"]
mod routes;

use std::collections::BTreeSet;

use serde_json::Value;

const TABLE: &str = include_str!("../../../web/src/lib/accessRoutes.json");

/// `METHOD path` of every entry of the table.
fn table_entries() -> Vec<(String, Vec<String>, Option<String>)> {
    let v: Value = serde_json::from_str(TABLE).expect("accessRoutes.json is valid JSON");
    v["routes"]
        .as_array()
        .expect("routes array")
        .iter()
        .map(|r| {
            let key = format!(
                "{} {}",
                r["method"].as_str().expect("method"),
                r["path"].as_str().expect("path")
            );
            let access = r["access"]
                .as_array()
                .expect("access array")
                .iter()
                .map(|a| a.as_str().expect("action id").to_owned())
                .collect();
            let none = r.get("none").and_then(Value::as_str).map(str::to_owned);
            (key, access, none)
        })
        .collect()
}

#[test]
fn every_route_has_its_privilege_in_the_access_table() {
    let mut in_source = BTreeSet::new();
    for (path, methods) in routes::routes_in_source() {
        for m in methods {
            in_source.insert(format!("{m} {path}"));
        }
    }
    let entries = table_entries();
    let in_table: BTreeSet<String> = entries.iter().map(|(k, _, _)| k.clone()).collect();
    assert_eq!(
        in_table.len(),
        entries.len(),
        "a route is listed twice in web/src/lib/accessRoutes.json"
    );
    let missing: Vec<&String> = in_source.difference(&in_table).collect();
    assert!(
        missing.is_empty(),
        "routes without an entry in web/src/lib/accessRoutes.json: {missing:?}. Add the catalog \
         action(s) (ACTIONS in web/src/lib/access.ts, with `need` and `ror`) and classify the \
         request in classifyRequest, or give the reason it needs no extra privilege (`none`)."
    );
    let stale: Vec<&String> = in_table.difference(&in_source).collect();
    assert!(
        stale.is_empty(),
        "entries of web/src/lib/accessRoutes.json for routes that no longer exist: {stale:?}"
    );
}

#[test]
fn every_entry_names_an_action_or_a_reason() {
    for (key, access, none) in table_entries() {
        match (access.is_empty(), none) {
            (true, Some(why)) => assert!(why.len() > 10, "{key}: say why it needs nothing"),
            (false, None) => {}
            (true, None) => panic!("{key}: neither an action nor a reason"),
            (false, Some(_)) => panic!("{key}: both an action and a reason"),
        }
    }
}
