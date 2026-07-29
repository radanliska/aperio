//! Aliases of the mock: `_cat/aliases`, `GET _alias` (with `filter_path`), `GET {index}/_alias`,
//! `GET _alias/{name}`, and `POST _aliases` with the atomic semantics of Elasticsearch (all
//! actions apply or none, at most one write index per alias after the last action, a concrete
//! alias that does not exist is a 404). `remove_index` is not implemented (answers 400).
//! The store starts with an alias on every 50th index (the old fake table) and can be filled
//! with a synthetic set (`--aliases N`).

use std::collections::BTreeMap;

use axum::routing::{get, post};

use super::*;
use crate::filter::glob_match;

type Key = (String, String); // (alias, index)

#[derive(Clone, Default, Debug)]
pub struct Def {
    pub filter: Option<Value>,
    pub index_routing: Option<String>,
    pub search_routing: Option<String>,
    pub is_write_index: Option<bool>,
    pub is_hidden: bool,
}

#[derive(Default)]
pub struct Aliases {
    pub(super) map: Mutex<BTreeMap<Key, Def>>,
}

impl Aliases {
    /// The default content: an alias on every 50th index.
    pub fn seed_default(&self, c: &Cluster) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.clear();
        for (i, idx) in c.indices.iter().enumerate() {
            if i % 50 == 0 {
                map.insert(
                    (format!("{}-alias", idx.name), idx.name.clone()),
                    Def::default(),
                );
            }
        }
    }

    /// Replaces the content with about `n` synthetic aliases: names `a-00000`, ..., each on two
    /// indices (the first is the write index), some with filters, routing, or hidden.
    pub fn seed_synthetic(&self, c: &Cluster, n: usize) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.clear();
        if c.indices.is_empty() {
            return;
        }
        for k in 0..n {
            let name = format!("a-{:05}", k / 2);
            let idx = &c.indices[(k.wrapping_mul(7919) + 13) % c.indices.len()];
            let def = Def {
                filter: (k % 7 == 0).then(|| json!({"term": {"tenant": format!("t{}", k % 50)}})),
                index_routing: (k % 11 == 0).then(|| format!("r{}", k % 5)),
                search_routing: (k % 13 == 0).then(|| format!("r{},r{}", k % 5, (k + 1) % 5)),
                is_write_index: Some(k % 2 == 0),
                is_hidden: k % 97 == 0,
            };
            map.insert((name, idx.name.clone()), def);
        }
    }

    pub fn len(&self) -> usize {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rows of `_cat/aliases`, ordered like the store.
    pub(super) fn cat_rows(&self) -> Vec<[String; 6]> {
        let dash = || "-".to_owned();
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|((alias, index), d)| {
                [
                    alias.clone(),
                    index.clone(),
                    if d.filter.is_some() {
                        "*".to_owned()
                    } else {
                        dash()
                    },
                    d.index_routing.clone().unwrap_or_else(dash),
                    d.search_routing.clone().unwrap_or_else(dash),
                    d.is_write_index.map_or_else(dash, |w| w.to_string()),
                ]
            })
            .collect()
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_alias", get(get_all))
        .route("/_alias/{name}", get(get_named))
        .route("/{index}/_alias", get(get_of_index))
        .route("/{index}/_alias/{name}", get(get_of_index_named))
        .route("/_aliases", post(post_actions))
}

fn def_json(d: &Def) -> Value {
    let mut o = serde_json::Map::new();
    if let Some(f) = &d.filter {
        o.insert("filter".into(), f.clone());
    }
    if let Some(r) = &d.index_routing {
        o.insert("index_routing".into(), json!(r));
    }
    if let Some(r) = &d.search_routing {
        o.insert("search_routing".into(), json!(r));
    }
    if let Some(w) = d.is_write_index {
        o.insert("is_write_index".into(), json!(w));
    }
    if d.is_hidden {
        o.insert("is_hidden".into(), json!(true));
    }
    Value::Object(o)
}

fn alias_matches(token: &str, alias: &str) -> bool {
    token == "_all" || token == "*" || glob_match(token, alias)
}

fn missing(name: &str) -> ApiError {
    let mut e = ApiError::new(
        StatusCode::NOT_FOUND,
        "aliases_not_found_exception",
        format!("aliases [{name}] missing"),
    );
    e.extra = vec![
        ("resource.type", json!("aliases")),
        ("resource.id", json!(name)),
    ];
    e
}

/// `{index: {"aliases": {name: def}}}` for the selected indices; `all` adds the indices that
/// have no alias (Elasticsearch lists them with an empty object).
fn tree(map: &BTreeMap<Key, Def>, c: &Cluster, mask: &[bool], names: &str, all: bool) -> Value {
    let mut out: BTreeMap<&str, serde_json::Map<String, Value>> = BTreeMap::new();
    if all {
        for (i, idx) in c.indices.iter().enumerate() {
            if mask[i] {
                out.entry(idx.name.as_str()).or_default();
            }
        }
    }
    let selected: std::collections::HashSet<&str> = c
        .indices
        .iter()
        .zip(mask)
        .filter(|(_, m)| **m)
        .map(|(i, _)| i.name.as_str())
        .collect();
    for ((alias, index), d) in map {
        if selected.contains(index.as_str()) && alias_matches(names, alias) {
            out.entry(index.as_str())
                .or_default()
                .insert(alias.clone(), def_json(d));
        }
    }
    Value::Object(
        out.into_iter()
            .map(|(k, v)| (k.to_owned(), json!({ "aliases": Value::Object(v) })))
            .collect(),
    )
}

async fn read(
    st: Arc<AppState>,
    index: Option<String>,
    name: Option<String>,
    q: HashMap<String, String>,
) -> Result<Response, ApiError> {
    let all = !q.contains_key("filter_path");
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot();
        let mask = match &index {
            Some(expr) => resolve_indices(&c, expr).map_err(|m| ApiError::index_not_found(&m))?,
            None => vec![true; c.indices.len()],
        };
        let map = st.aliases.map.lock().unwrap_or_else(|e| e.into_inner());
        let names = name.as_deref().unwrap_or("*");
        let value = tree(&map, &c, &mask, names, all);
        if let Some(n) = &name
            && !n.contains('*')
            && n != "_all"
            && value.as_object().is_none_or(|o| {
                o.values()
                    .all(|v| v["aliases"].as_object().is_none_or(|a| a.is_empty()))
            })
        {
            return Err(missing(n));
        }
        Ok(value)
    })
    .await??;
    Ok(ok_json(value, &q))
}

async fn get_all(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    read(st, None, None, q.0).await
}

async fn get_named(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    read(st, None, Some(name), q.0).await
}

async fn get_of_index(
    State(st): Shared,
    Path(index): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    read(st, Some(index), None, q.0).await
}

async fn get_of_index_named(
    State(st): Shared,
    Path((index, name)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    read(st, Some(index), Some(name), q.0).await
}

fn names_of(o: &Value, one: &str, many: &str) -> Vec<String> {
    match (
        o.get(one).and_then(Value::as_str),
        o.get(many).and_then(Value::as_array),
    ) {
        (Some(s), _) => vec![s.to_owned()],
        (None, Some(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Applies the actions to a copy of the store; the caller publishes it only on success.
pub(super) fn apply(
    c: &Cluster,
    map: &mut BTreeMap<Key, Def>,
    actions: &[Value],
) -> Result<(), ApiError> {
    let mut touched: std::collections::BTreeSet<String> = Default::default();
    for action in actions {
        let Some(obj) = action.as_object().filter(|o| o.len() == 1) else {
            return Err(ApiError::bad_request(
                "each action must have exactly one key",
            ));
        };
        let (kind, body) = obj.iter().next().expect("one key");
        let indices = names_of(body, "index", "indices");
        let aliases = names_of(body, "alias", "aliases");
        if indices.is_empty() || aliases.is_empty() {
            return Err(ApiError::bad_request(
                "[index] and [alias] are required for an alias action",
            ));
        }
        let mut targets: Vec<String> = Vec::new();
        for expr in &indices {
            let mask = resolve_indices(c, expr).map_err(|m| ApiError::index_not_found(&m))?;
            targets.extend(
                c.indices
                    .iter()
                    .zip(mask)
                    .filter(|(_, m)| *m)
                    .map(|(i, _)| i.name.clone()),
            );
        }
        match kind.as_str() {
            "add" => {
                let must_exist = body.get("must_exist").and_then(Value::as_bool) == Some(true);
                let routing = body
                    .get("routing")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                for alias in &aliases {
                    if c.indices.iter().any(|i| i.name == *alias) {
                        return Err(ApiError::bad_request(format!(
                            "an index or data stream exists with the same name as the alias [{alias}]"
                        )));
                    }
                    for index in &targets {
                        let key = (alias.clone(), index.clone());
                        if must_exist && !map.contains_key(&key) {
                            return Err(missing(alias));
                        }
                        let mut d = map.get(&key).cloned().unwrap_or_default();
                        if let Some(f) = body.get("filter") {
                            d.filter = Some(f.clone());
                        }
                        let s = |k: &str| body.get(k).and_then(Value::as_str).map(str::to_owned);
                        if routing.is_some() {
                            d.index_routing = routing.clone();
                            d.search_routing = routing.clone();
                        }
                        if let Some(r) = s("index_routing") {
                            d.index_routing = Some(r);
                        }
                        if let Some(r) = s("search_routing") {
                            d.search_routing = Some(r);
                        }
                        if let Some(w) = body.get("is_write_index").and_then(Value::as_bool) {
                            d.is_write_index = Some(w);
                        }
                        if let Some(h) = body.get("is_hidden").and_then(Value::as_bool) {
                            d.is_hidden = h;
                        }
                        map.insert(key, d);
                    }
                    touched.insert(alias.clone());
                }
            }
            "remove" => {
                let must_exist = body.get("must_exist").and_then(Value::as_bool) == Some(true);
                for token in &aliases {
                    let doomed: Vec<Key> = map
                        .keys()
                        .filter(|(a, i)| alias_matches(token, a) && targets.contains(i))
                        .cloned()
                        .collect();
                    if doomed.is_empty() && (must_exist || !token.contains('*') && token != "_all")
                    {
                        return Err(missing(token));
                    }
                    for k in doomed {
                        map.remove(&k);
                    }
                }
            }
            "remove_index" => {
                return Err(ApiError::bad_request(
                    "the mock does not implement remove_index",
                ));
            }
            other => {
                return Err(ApiError::bad_request(format!(
                    "unknown alias action [{other}]"
                )));
            }
        }
    }
    for alias in touched {
        let writers: Vec<&str> = map
            .iter()
            .filter(|((a, _), d)| *a == alias && d.is_write_index == Some(true))
            .map(|((_, i), _)| i.as_str())
            .collect();
        if writers.len() > 1 {
            // Elasticsearch answers this with a 500.
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "illegal_state_exception",
                format!(
                    "alias [{alias}] has more than one write index [{}]",
                    writers.join(",")
                ),
            ));
        }
    }
    Ok(())
}

async fn post_actions(State(st): Shared, q: Params, body: Bytes) -> Result<Response, ApiError> {
    let value = blocking(move || -> Result<Value, ApiError> {
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("failed to parse the body: {e}")))?;
        let actions = parsed
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| ApiError::bad_request("[actions] is required"))?;
        let c = st.snapshot();
        let mut guard = st.aliases.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut copy = guard.clone();
        apply(&c, &mut copy, actions)?;
        *guard = copy;
        Ok(json!({"acknowledged": true, "errors": false}))
    })
    .await??;
    Ok(ok_json(value, &q))
}
