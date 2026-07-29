//! Templates of the mock: composable (`/_index_template`), component (`/_component_template`),
//! and legacy (`/_template`, read-only) templates kept in memory, `POST _index_template/_simulate`
//! (a body, or a stored name), and `_simulate_index/{name}`.
//!
//! The store starts with a few plausible templates: a template with inline settings and
//! mappings (`mock-logs`), two that compose component templates (`mock-app`, and the data stream
//! template `mock-ds`), and component templates, one of them unused. Elasticsearch's rules that
//! the app shows are implemented: `create=true` refuses an existing name, a missing component in
//! `composed_of` is refused, two templates of the same priority may not have overlapping
//! patterns, a component template that is in use cannot be deleted (the reason names the
//! templates that use it), and a missing template is a 404.

use std::collections::BTreeMap;

use axum::routing::{get, post};

use super::*;
use crate::filter::glob_match;

#[derive(Default)]
pub struct Templates {
    composable: Mutex<BTreeMap<String, Value>>,
    component: Mutex<BTreeMap<String, Value>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Templates {
    /// The default content.
    pub fn seeded() -> Self {
        let t = Templates::default();
        {
            let mut c = lock(&t.composable);
            c.insert(
                "mock-logs".to_owned(),
                json!({"index_patterns": ["logs-*"], "priority": 200, "composed_of": [],
                "template": {
                    "settings": {"index": {"number_of_shards": "2", "number_of_replicas": "1",
                                            "refresh_interval": "5s"}},
                    "mappings": {"properties": {"@timestamp": {"type": "date"},
                                                 "message": {"type": "text"}}},
                    "aliases": {"logs-all": {}},
                }}),
            );
            c.insert(
                "mock-metrics".to_owned(),
                json!({"index_patterns": ["metrics-*"], "priority": 100, "composed_of": [],
                "template": {
                    "settings": {"index": {"number_of_shards": "1"}},
                    "mappings": {"properties": {"value": {"type": "double"}}},
                }}),
            );
            c.insert(
                "mock-catchall-low".to_owned(),
                json!({"index_patterns": ["log*", "metrics-*"], "priority": 50, "composed_of": [],
                    "template": {"settings": {"index": {"codec": "best_compression"}}}}),
            );
            c.insert(
                "mock-app".to_owned(),
                json!({"index_patterns": ["app-*"], "priority": 150,
                    "composed_of": ["mock-base-settings", "mock-app-mappings"],
                    "version": 4, "_meta": {"owner": "platform", "description": "application indices"},
                    "template": {"aliases": {"app-all": {}}}}),
            );
            c.insert(
                "mock-ds".to_owned(),
                json!({"index_patterns": ["ds-*"], "priority": 120,
                    "composed_of": ["mock-base-settings"],
                    "data_stream": {"hidden": false, "allow_custom_routing": false},
                    "allow_auto_create": true,
                    "template": {"mappings": {"properties": {"@timestamp": {"type": "date"}}}}}),
            );
        }
        {
            let mut c = lock(&t.component);
            c.insert(
                "mock-base-settings".to_owned(),
                json!({"version": 2, "_meta": {"description": "shared shard settings"},
                    "template": {"settings": {"index": {"number_of_shards": "1",
                                                          "number_of_replicas": "1"}}}}),
            );
            c.insert(
                "mock-app-mappings".to_owned(),
                json!({"template": {"mappings": {"properties": {
                    "@timestamp": {"type": "date"}, "level": {"type": "keyword"},
                    "message": {"type": "text"}}}}}),
            );
            c.insert(
                "mock-unused".to_owned(),
                json!({"version": 1, "template": {"settings": {"index": {"codec": "best_compression"}}}}),
            );
        }
        t
    }
}

/// Legacy templates (read-only).
fn legacy() -> Value {
    json!({
        "legacy-logs": {"order": 0, "index_patterns": ["legacy-logs-*"], "version": 1,
            "settings": {"index": {"number_of_shards": "1"}},
            "mappings": {"properties": {"message": {"type": "text"}}}, "aliases": {}},
        "legacy-old": {"order": 5, "index_patterns": ["old-*", "older-*"],
            "settings": {"index": {"number_of_replicas": "0"}}, "mappings": {}, "aliases": {}},
    })
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_index_template", get(list_composable))
        .route(
            "/_index_template/{name}",
            get(get_composable)
                .put(put_composable)
                .delete(delete_composable),
        )
        .route("/_index_template/_simulate", post(simulate_body))
        .route("/_index_template/_simulate/{name}", post(simulate_named))
        .route(
            "/_index_template/_simulate_index/{name}",
            post(simulate_index),
        )
        .route("/_component_template", get(list_component))
        .route(
            "/_component_template/{name}",
            get(get_component)
                .put(put_component)
                .delete(delete_component),
        )
        .route("/_template", get(list_legacy))
        .route("/_template/{name}", get(get_legacy))
}

// ---- helpers ----

fn not_found(kind: &str, name: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "resource_not_found_exception",
        format!("{kind} matching [{name}] not found"),
    )
}

fn invalid_template(name: &str, cause: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_index_template_exception",
        format!("index_template [{name}] invalid, cause [{cause}]"),
    )
}

fn parse_body(body: &Bytes) -> Result<Value, ApiError> {
    let v: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "x_content_parse_exception",
                format!("[1:1] failed to parse: {e}"),
            )
        })?
    };
    if v.is_object() {
        Ok(v)
    } else {
        Err(ApiError::bad_request("request body must be an object"))
    }
}

fn check_name(name: &str) -> Result<(), ApiError> {
    if name.starts_with(['_', '-', '+']) {
        return Err(invalid_template(
            name,
            "name must not start with '_', '-', or '+'",
        ));
    }
    if name.chars().any(|c| " /\\*?\"<>|,#".contains(c)) {
        return Err(invalid_template(
            name,
            "name must not contain invalid characters",
        ));
    }
    Ok(())
}

fn patterns_of(v: &Value) -> Vec<String> {
    v.get("index_patterns")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn priority_of(v: &Value) -> i64 {
    v.get("priority").and_then(Value::as_i64).unwrap_or(0)
}

fn composed_of(v: &Value) -> Vec<String> {
    v.get("composed_of")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn overlap(a: &[String], b: &[String]) -> bool {
    a.iter()
        .any(|p| b.iter().any(|q| glob_match(p, q) || glob_match(q, p)))
}

/// Deep merge: objects merge key by key, anything else is replaced.
fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(existing) => merge(existing, v),
                    None => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (slot, v) => *slot = v.clone(),
    }
}

/// The settings, mappings, and aliases a template yields: its components in order, then its own
/// `template`.
fn effective(body: &Value, components: &BTreeMap<String, Value>) -> Result<Value, Vec<String>> {
    let mut out = json!({"settings": {}, "mappings": {}, "aliases": {}});
    let mut missing = Vec::new();
    for name in composed_of(body) {
        match components.get(&name) {
            Some(c) => {
                if let Some(t) = c.get("template") {
                    merge(&mut out, t);
                }
            }
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        return Err(missing);
    }
    if let Some(t) = body.get("template") {
        merge(&mut out, t);
    }
    Ok(out)
}

fn missing_components(name: &str, missing: &[String]) -> ApiError {
    invalid_template(
        name,
        &format!(
            "index template [{name}] specifies component templates {missing:?} that do not exist"
        ),
    )
}

// ---- composable ----

/// Elasticsearch 9.4 and later refuse the dates it reports for a stored template in a request.
fn refuse_system_fields(name: &str, body: &Value) -> Result<(), ApiError> {
    for key in [
        "created_date",
        "created_date_millis",
        "modified_date",
        "modified_date_millis",
    ] {
        if body.get(key).is_some() {
            return Err(invalid_template(
                name,
                &format!("provided a template property which is managed by the system: {key}"),
            ));
        }
    }
    Ok(())
}

/// The body of a stored template as a single GET reports it (9.4 and later add the dates).
fn reported(body: &Value) -> Value {
    let mut out = body.clone();
    if let Some(map) = out.as_object_mut() {
        map.insert(
            "created_date_millis".to_owned(),
            json!(1_793_968_186_027_u64),
        );
        map.insert(
            "modified_date_millis".to_owned(),
            json!(1_793_968_186_027_u64),
        );
    }
    out
}

async fn list_composable(State(st): Shared, q: Params) -> Response {
    let items: Vec<Value> = lock(&st.templates.composable)
        .iter()
        .map(|(n, b)| json!({"name": n, "index_template": b}))
        .collect();
    ok_json(json!({"index_templates": items}), &q)
}

async fn get_composable(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let items: Vec<Value> = lock(&st.templates.composable)
        .iter()
        .filter(|(n, _)| glob_match(&name, n))
        .map(|(n, b)| json!({"name": n, "index_template": reported(b)}))
        .collect();
    if items.is_empty() && !name.contains('*') {
        return Err(not_found("index template", &name));
    }
    Ok(ok_json(json!({"index_templates": items}), &q))
}

async fn put_composable(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    check_name(&name)?;
    let body = parse_body(&body)?;
    refuse_system_fields(&name, &body)?;
    let patterns = patterns_of(&body);
    if patterns.is_empty() {
        return Err(invalid_template(&name, "index patterns are missing"));
    }
    let priority = priority_of(&body);
    let components = lock(&st.templates.component).clone();
    if let Err(missing) = effective(&body, &components) {
        return Err(missing_components(&name, &missing));
    }
    let mut store = lock(&st.templates.composable);
    if flag(&q, "create") && store.contains_key(&name) {
        return Err(ApiError::bad_request(format!(
            "index template [{name}] already exists"
        )));
    }
    for (other, ob) in store.iter().filter(|(n, _)| **n != name) {
        if priority_of(ob) == priority && overlap(&patterns, &patterns_of(ob)) {
            return Err(ApiError::bad_request(format!(
                "index template [{name}] has index patterns {patterns:?} matching patterns from existing templates [{other}] with patterns ({other} => {:?}) that have the same priority [{priority}], multiple index templates may not match during index creation, please use a different priority",
                patterns_of(ob)
            )));
        }
    }
    store.insert(name, body);
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn delete_composable(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    if lock(&st.templates.composable).remove(&name).is_none() {
        return Err(not_found("index_template", &name));
    }
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

// ---- component ----

async fn list_component(State(st): Shared, q: Params) -> Response {
    let items: Vec<Value> = lock(&st.templates.component)
        .iter()
        .map(|(n, b)| json!({"name": n, "component_template": b}))
        .collect();
    ok_json(json!({"component_templates": items}), &q)
}

async fn get_component(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let items: Vec<Value> = lock(&st.templates.component)
        .iter()
        .filter(|(n, _)| glob_match(&name, n))
        .map(|(n, b)| json!({"name": n, "component_template": reported(b)}))
        .collect();
    if items.is_empty() && !name.contains('*') {
        return Err(not_found("component template", &name));
    }
    Ok(ok_json(json!({"component_templates": items}), &q))
}

async fn put_component(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    if name.starts_with(['_', '-', '+']) || name.chars().any(|c| " /\\*?\"<>|,#".contains(c)) {
        return Err(ApiError::bad_request(format!(
            "invalid component template name [{name}]"
        )));
    }
    let body = parse_body(&body)?;
    refuse_system_fields(&name, &body)?;
    if !body.get("template").is_some_and(Value::is_object) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            "[1:2] [component_template] failed to parse field [template]: template is required",
        ));
    }
    let mut store = lock(&st.templates.component);
    if flag(&q, "create") && store.contains_key(&name) {
        return Err(ApiError::bad_request(format!(
            "component template [{name}] already exists"
        )));
    }
    store.insert(name, body);
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn delete_component(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let users: Vec<String> = lock(&st.templates.composable)
        .iter()
        .filter(|(_, b)| composed_of(b).contains(&name))
        .map(|(n, _)| n.clone())
        .collect();
    let mut store = lock(&st.templates.component);
    if !store.contains_key(&name) {
        return Err(not_found("component_template", &name));
    }
    if !users.is_empty() {
        return Err(ApiError::bad_request(format!(
            "component templates [{name}] cannot be removed as they are still in use by index templates [{}]",
            users.join(", ")
        )));
    }
    store.remove(&name);
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

// ---- legacy ----

async fn list_legacy(q: Params) -> Response {
    ok_json(legacy(), &q)
}

async fn get_legacy(Path(name): Path<String>, q: Params) -> Result<Response, ApiError> {
    let all = legacy();
    let found: serde_json::Map<String, Value> = all
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(n, _)| glob_match(&name, n))
        .map(|(n, v)| (n.clone(), v.clone()))
        .collect();
    if found.is_empty() {
        return Err(not_found("template", &name));
    }
    Ok(ok_json(Value::Object(found), &q))
}

// ---- simulation ----

fn simulated(st: &AppState, own_name: Option<&str>, body: &Value) -> Result<Response, ApiError> {
    refuse_system_fields(own_name.unwrap_or("simulated"), body)?;
    let components = lock(&st.templates.component).clone();
    let name = own_name.unwrap_or("simulated");
    let template = effective(body, &components).map_err(|m| missing_components(name, &m))?;
    let patterns = patterns_of(body);
    let priority = priority_of(body);
    let overlapping: Vec<Value> = lock(&st.templates.composable)
        .iter()
        .filter(|(n, ob)| {
            Some(n.as_str()) != own_name
                && priority_of(ob) <= priority
                && overlap(&patterns, &patterns_of(ob))
        })
        .map(|(n, ob)| json!({"name": n, "index_patterns": patterns_of(ob)}))
        .collect();
    let mut out = json!({"template": template});
    if !overlapping.is_empty() {
        out["overlapping"] = Value::Array(overlapping);
    }
    Ok(ok_json(out, &HashMap::new()))
}

async fn simulate_body(State(st): Shared, body: Bytes) -> Result<Response, ApiError> {
    let body = parse_body(&body)?;
    if patterns_of(&body).is_empty() {
        return Err(invalid_template("simulated", "index patterns are missing"));
    }
    simulated(&st, None, &body)
}

/// `_simulate/{name}` without a body simulates the stored template; with a body, the body
/// replaces it for the simulation (so an edited template does not clash with itself).
async fn simulate_named(
    State(st): Shared,
    Path(name): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let stored = lock(&st.templates.composable).get(&name).cloned();
    let body = if body.is_empty() {
        stored.ok_or_else(|| not_found("index template", &name))?
    } else {
        parse_body(&body)?
    };
    simulated(&st, Some(&name), &body)
}

async fn simulate_index(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let components = lock(&st.templates.component).clone();
    let store = lock(&st.templates.composable).clone();
    let mut hits: Vec<(&String, &Value)> = store
        .iter()
        .filter(|(_, b)| patterns_of(b).iter().any(|p| glob_match(p, &name)))
        .collect();
    hits.sort_by_key(|(_, b)| std::cmp::Reverse(priority_of(b)));
    let Some(((winner, body), rest)) = hits.split_first() else {
        return Ok(ok_json(
            json!({"template": {"settings": {}, "mappings": {}, "aliases": {}}}),
            &q,
        ));
    };
    let template = effective(body, &components).map_err(|m| missing_components(winner, &m))?;
    let mut out = json!({"template": template});
    if !rest.is_empty() {
        out["overlapping"] = Value::Array(
            rest.iter()
                .map(|(n, b)| json!({"name": n, "index_patterns": patterns_of(b)}))
                .collect(),
        );
    }
    Ok(ok_json(out, &q))
}
