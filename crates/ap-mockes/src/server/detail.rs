//! Stage 4 endpoints of the mock: index settings, mappings and stats, node info and per-node
//! stats. Index settings changes are kept in memory (`Extra`); `number_of_replicas` also
//! rebuilds the shard table of the index, like Elasticsearch would allocate or drop copies.

use std::collections::HashMap;

use axum::routing::get;

use super::*;
use crate::generator::{
    Candidates, Fault, Index, Placer, Rng, TIER_COLD, TIER_HOT, TIER_WARM, build_shards,
    uuid_string,
};

/// Mutable state of this module, owned by `AppState`.
#[derive(Default)]
pub struct Extra {
    /// Explicit index settings changes, flat keys, by index name.
    overrides: Mutex<HashMap<String, BTreeMap<String, Value>>>,
}

impl Extra {
    /// The `index.lifecycle.name` of every index that has one set (the ILM module reads it).
    pub(super) fn lifecycle_overrides(&self) -> HashMap<String, String> {
        let guard = self.overrides.lock().expect("overrides lock");
        guard
            .iter()
            .filter_map(|(name, settings)| {
                settings
                    .get("index.lifecycle.name")
                    .and_then(Value::as_str)
                    .map(|policy| (name.clone(), policy.to_owned()))
            })
            .collect()
    }

    /// Drops one explicit setting of an index (`_ilm/remove` takes the policy away).
    pub(super) fn remove_override(&self, name: &str, key: &str) {
        let mut guard = self.overrides.lock().expect("overrides lock");
        if let Some(settings) = guard.get_mut(name) {
            settings.remove(key);
            if settings.is_empty() {
                guard.remove(name);
            }
        }
    }

    /// Replaces the explicit settings of an index (used when an index is created).
    pub(super) fn set_overrides(&self, name: &str, settings: BTreeMap<String, Value>) {
        let mut guard = self.overrides.lock().expect("overrides lock");
        if settings.is_empty() {
            guard.remove(name);
        } else {
            guard.insert(name.to_owned(), settings);
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/{index}/_settings",
            get(get_index_settings).put(put_index_settings),
        )
        .route("/{index}/_mapping", get(get_mapping))
        .route("/{index}/_stats", get(get_stats))
        .route("/{index}/_stats/{metrics}", get(get_stats_metrics))
        .route("/_nodes/{node}", get(node_info))
        .route("/_nodes/{node}/{what}", get(node_what))
        .route("/_cat/{api}", get(super::cat_more::cat_other))
        .route("/_cat/segments/{index}", get(super::cat_more::cat_segments))
}

// ---- index settings -------------------------------------------------------------------

fn tier_preference(tier: u8) -> &'static str {
    match tier {
        TIER_HOT => "data_hot",
        TIER_WARM => "data_warm,data_hot",
        TIER_COLD => "data_cold,data_warm,data_hot",
        _ => "data_content",
    }
}

fn base_settings(idx: &Index) -> BTreeMap<String, Value> {
    let s = |v: String| Value::String(v);
    BTreeMap::from([
        (
            "index.creation_date".to_owned(),
            s(idx.created_ms.to_string()),
        ),
        (
            "index.number_of_replicas".to_owned(),
            s(idx.rep.to_string()),
        ),
        ("index.number_of_shards".to_owned(), s(idx.pri.to_string())),
        ("index.provided_name".to_owned(), s(idx.name.clone())),
        (
            "index.routing.allocation.include._tier_preference".to_owned(),
            s(tier_preference(idx.tier).to_owned()),
        ),
        ("index.uuid".to_owned(), s(uuid_string(idx.uuid))),
        ("index.version.created".to_owned(), s("8537000".to_owned())),
    ])
}

const INDEX_DEFAULTS: &[(&str, &str)] = &[
    ("index.auto_expand_replicas", "false"),
    ("index.blocks.metadata", "false"),
    ("index.blocks.read", "false"),
    ("index.blocks.read_only", "false"),
    ("index.blocks.read_only_allow_delete", "false"),
    ("index.blocks.write", "false"),
    ("index.codec", "default"),
    ("index.hidden", "false"),
    ("index.max_inner_result_window", "100"),
    ("index.max_result_window", "10000"),
    ("index.priority", "1"),
    ("index.refresh_interval", "1s"),
    ("index.search.slowlog.threshold.query.warn", "-1"),
];

fn effective_settings(
    idx: &Index,
    overrides: Option<&BTreeMap<String, Value>>,
) -> BTreeMap<String, Value> {
    let mut map = base_settings(idx);
    for (k, v) in overrides.into_iter().flatten() {
        map.insert(k.clone(), v.clone());
    }
    map
}

pub(super) fn resolve(c: &Cluster, expr: &str) -> Result<Vec<usize>, ApiError> {
    let mask = resolve_indices(c, expr).map_err(|n| ApiError::index_not_found(&n))?;
    Ok(mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m)
        .map(|(i, _)| i)
        .collect())
}

/// The settings an index is shown with: generated ones, explicit changes, and the read-only
/// block that a few indices carry (see `health::read_only_blocked`).
fn with_blocks(i: usize, mut settings: BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    if super::health::read_only_blocked(i) {
        settings
            .entry("index.blocks.read_only_allow_delete".to_owned())
            .or_insert_with(|| Value::String("true".to_owned()));
    }
    settings
}

pub(super) fn base_settings_for(st: &AppState, i: usize, idx: &Index) -> BTreeMap<String, Value> {
    let overrides = st.extra.overrides.lock().expect("overrides lock");
    with_blocks(i, effective_settings(idx, overrides.get(&idx.name)))
}

async fn get_index_settings(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let flat = flag(&q, "flat_settings");
    let defaults = flag(&q, "include_defaults");
    let want_analysis = !flat
        && q.get("filter_path")
            .is_some_and(|f| f.contains("index.analysis"));
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot();
        let ids = resolve(&c, &expr)?;
        let overrides = st.extra.overrides.lock().expect("overrides lock");
        let largest = largest_positions(&c);
        let mut out = serde_json::Map::new();
        for i in ids {
            let idx = &c.indices[i];
            let mut settings = with_blocks(i, effective_settings(idx, overrides.get(&idx.name)));
            if let Some((_, Some(limit))) = near_limit(&largest, i) {
                settings
                    .entry("index.mapping.total_fields.limit".to_owned())
                    .or_insert_with(|| Value::String(limit.to_string()));
            }
            let mut entry = json!({"settings": render_settings(&settings, flat)});
            if want_analysis && let Some(analysis) = super::analysis::definitions(&idx.name) {
                entry["settings"]["index"]["analysis"] = analysis;
            }
            if defaults {
                let d: BTreeMap<String, Value> = INDEX_DEFAULTS
                    .iter()
                    .filter(|(k, _)| !settings.contains_key(*k))
                    .map(|(k, v)| ((*k).to_owned(), Value::String((*v).to_owned())))
                    .collect();
                entry["defaults"] = render_settings(&d, flat);
            }
            out.insert(idx.name.clone(), entry);
        }
        Ok(Value::Object(out))
    })
    .await??;
    Ok(ok_json(value, &q))
}

enum Kind {
    Dynamic,
    Final,
    NonDynamic,
    Unknown,
}

fn classify(key: &str) -> Kind {
    const DYNAMIC: &[&str] = &[
        "index.number_of_replicas",
        "index.auto_expand_replicas",
        "index.refresh_interval",
        "index.max_result_window",
        "index.max_inner_result_window",
        "index.priority",
        "index.hidden",
    ];
    const DYNAMIC_PREFIX: &[&str] = &[
        "index.blocks.",
        "index.routing.allocation.",
        "index.search.slowlog.",
        "index.lifecycle.",
        "index.indexing.slowlog.",
    ];
    const FINAL: &[&str] = &[
        "index.number_of_shards",
        "index.uuid",
        "index.creation_date",
        "index.version.created",
        "index.provided_name",
    ];
    const NON_DYNAMIC: &[&str] = &["index.codec", "index.store.type", "index.sort.field"];
    if FINAL.contains(&key) {
        Kind::Final
    } else if DYNAMIC.contains(&key) || DYNAMIC_PREFIX.iter().any(|p| key.starts_with(p)) {
        Kind::Dynamic
    } else if NON_DYNAMIC.contains(&key) {
        Kind::NonDynamic
    } else {
        Kind::Unknown
    }
}

fn parse_error(msg: String) -> ApiError {
    ApiError::bad_request(msg)
}

impl Cluster {
    /// Rebuilds the copies of one index for a new replica count.
    fn set_replicas(&mut self, id: u32, rep: u8) {
        let cand = Candidates::new(&self.nodes);
        let mut placer = Placer::new(&cand, self.nodes.len());
        for s in &self.shards {
            for n in [s.node, s.target] {
                if n != NO_NODE {
                    placer.loads[n as usize] += 1;
                }
            }
        }
        let range = self.index_shards(id);
        // The old copies of this index stop counting toward the load.
        for s in &self.shards[range.clone()] {
            for n in [s.node, s.target] {
                if n != NO_NODE {
                    placer.loads[n as usize] = placer.loads[n as usize].saturating_sub(1);
                }
            }
        }
        self.indices[id as usize].rep = rep;
        let idx = self.indices[id as usize].clone();
        let mut rng = Rng::new(mix(self.seed ^ idx.uuid as u64 ^ u64::from(rep)));
        let mut fresh = Vec::new();
        if !idx.closed {
            build_shards(&idx, id, &Fault::None, &mut placer, &mut rng, &mut fresh);
        }
        self.shards.splice(range, fresh);
        self.refresh_index(id);
    }
}

async fn put_index_settings(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed: Value = serde_json::from_slice(&body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            format!("[1:1] failed to parse: {e}"),
        )
    })?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| ApiError::bad_request("request body must be an object"))?;
    let source = match obj.get("settings") {
        Some(inner) if inner.is_object() => inner,
        _ => &parsed,
    };
    let mut flat = BTreeMap::new();
    flatten("", source, &mut flat);
    if flat.is_empty() {
        return Err(ApiError::bad_request("no settings to update"));
    }
    blocking(move || -> Result<(), ApiError> {
        let ids = st.update(|c| -> Result<Vec<usize>, ApiError> {
            let mut ids = resolve(c, &expr)?;
            st.restrict.retain_visible(c, &mut ids);
            let mut replicas: Option<u8> = None;
            let mut next: Vec<(usize, Vec<(String, Value)>)> = Vec::new();
            for &i in &ids {
                let idx = &c.indices[i];
                let mut changes = Vec::new();
                for (raw, value) in &flat {
                    let key = if raw.starts_with("index.") {
                        raw.clone()
                    } else {
                        format!("index.{raw}")
                    };
                    match classify(&key) {
                        Kind::Final => {
                            return Err(ApiError::bad_request(format!(
                                "final index setting [{key}], not updateable"
                            )));
                        }
                        Kind::NonDynamic if !idx.closed => {
                            return Err(ApiError::bad_request(format!(
                                "Can't update non dynamic settings [[{key}]] for open indices [[{}/{}]] unless the `reopen` query parameter is set to true. Alternatively, close the indices, apply the settings changes, and reopen the indices",
                                idx.name,
                                uuid_string(idx.uuid)
                            )));
                        }
                        Kind::Unknown => {
                            return Err(ApiError::bad_request(format!(
                                "unknown setting [{key}] please check that any required plugins are installed, or check the breaking changes documentation for removed settings"
                            )));
                        }
                        _ => {}
                    }
                    if key == "index.number_of_replicas" {
                        let text = match value {
                            Value::Null => "1".to_owned(),
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        let n: u8 = text.parse().map_err(|_| {
                            parse_error(format!(
                                "Failed to parse value [{text}] for setting [index.number_of_replicas] must be >= 0"
                            ))
                        })?;
                        replicas = Some(n);
                        // Lives in the index itself, not in the overrides.
                        continue;
                    }
                    if key == "index.max_result_window"
                        && let Value::String(s) = value
                        && s.parse::<u32>().is_err()
                    {
                        return Err(parse_error(format!(
                            "failed to parse value [{s}] for setting [index.max_result_window]"
                        )));
                    }
                    changes.push((key, value.clone()));
                }
                next.push((i, changes));
            }
            // Validation passed: apply.
            {
                let mut overrides = st.extra.overrides.lock().expect("overrides lock");
                for (i, changes) in next {
                    let entry = overrides.entry(c.indices[i].name.clone()).or_default();
                    for (key, value) in changes {
                        if value.is_null() {
                            entry.remove(&key);
                        } else {
                            entry.insert(key, value);
                        }
                    }
                }
            }
            if let Some(rep) = replicas {
                for &i in &ids {
                    c.set_replicas(i as u32, rep);
                }
            }
            Ok(ids)
        })?;
        let _ = ids;
        Ok(())
    })
    .await??;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

// ---- mapping --------------------------------------------------------------------------

fn field_type(i: usize) -> &'static str {
    ["keyword", "long", "date", "text", "double", "boolean", "ip"][i % 7]
}

/// Total fields counted against `index.mapping.total_fields.limit` in the generated mapping
/// without the `field_N` extras (`@timestamp`, `message` and its keyword, `host` and its two
/// children).
const BASE_FIELDS: usize = 6;

/// The three open indices with the most documents carry a mapping near the field limit, so the
/// Health check (which examines only the largest indices) has something to find: 970 fields
/// (97 % of the default limit), 850 (85 %), and 1,700 under a raised limit of 2,000 (85 %).
const NEAR_LIMIT_TARGETS: [(usize, Option<u64>); 3] =
    [(970, None), (850, None), (1_700, Some(2_000))];

/// The positions of the largest open indices, largest first (one pass; compute it once per request).
fn largest_positions(c: &Cluster) -> Vec<usize> {
    let mut top: Vec<(u64, usize)> = c
        .indices
        .iter()
        .enumerate()
        .filter(|(_, x)| !x.closed)
        .map(|(i, x)| (x.docs, i))
        .collect();
    let by = |a: &(u64, usize), b: &(u64, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
    let n = NEAR_LIMIT_TARGETS.len().min(top.len());
    if n > 0 && top.len() > n {
        top.select_nth_unstable_by(n, by);
        top.truncate(n);
    }
    top.sort_by(by);
    top.into_iter().map(|t| t.1).collect()
}

/// `(total fields, explicit limit)` for the index at `position` when it is one of `largest`.
fn near_limit(largest: &[usize], position: usize) -> Option<(usize, Option<u64>)> {
    let rank = largest.iter().position(|&p| p == position)?;
    NEAR_LIMIT_TARGETS.get(rank).copied()
}

fn mapping_with(idx: &Index, total_fields: Option<usize>) -> Value {
    let h = mix(idx.uuid as u64 ^ (idx.uuid >> 64) as u64);
    // `huge` exceeds the 8 MB cap of the API, `wide` is big but below it.
    let fields = if let Some(total) = total_fields {
        total.saturating_sub(BASE_FIELDS)
    } else if idx.name.contains("huge") {
        300_000
    } else if idx.name.contains("wide") {
        5_000
    } else {
        8 + (h % 24) as usize
    };
    let mut props = serde_json::Map::new();
    props.insert(
        "@timestamp".to_owned(),
        json!({"type": "date", "format": "strict_date_optional_time"}),
    );
    props.insert(
        "message".to_owned(),
        if idx.name.starts_with("logs-") {
            json!({"type": "text", "analyzer": "ap_text",
                   "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}})
        } else {
            json!({"type": "text", "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}})
        },
    );
    props.insert(
        "host".to_owned(),
        json!({"properties": {"name": {"type": "keyword"}, "ip": {"type": "ip"}}}),
    );
    for i in 0..fields {
        props.insert(
            format!("field_{i}"),
            json!({"type": field_type(i + (h % 7) as usize)}),
        );
    }
    json!({"properties": props})
}

async fn get_mapping(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let gzip = accepts_gzip(&headers);
    let bytes = blocking(move || -> Result<Vec<u8>, ApiError> {
        if super::docs::is_explorer(&expr) {
            let mut value = st.docs.mapping_response(&expr);
            if let Some(fp) = q.get("filter_path") {
                value = crate::filter::filter_path(value, fp);
            }
            return Ok(serde_json::to_vec(&value).unwrap_or_default());
        }
        let c = st.snapshot();
        let ids = resolve(&c, &expr)?;
        let largest = largest_positions(&c);
        let mut out = serde_json::Map::new();
        for i in ids {
            let mappings = st
                .created
                .mappings_of(&c.indices[i].name)
                .unwrap_or_else(|| {
                    mapping_with(&c.indices[i], near_limit(&largest, i).map(|n| n.0))
                });
            out.insert(c.indices[i].name.clone(), json!({"mappings": mappings}));
        }
        let mut value = Value::Object(out);
        if let Some(expr) = q.get("filter_path") {
            value = crate::filter::filter_path(value, expr);
        }
        Ok(serde_json::to_vec(&value).unwrap_or_default())
    })
    .await??;
    let (bytes, gz) = maybe_gzip(bytes, gzip);
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if gz {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    Ok(resp)
}

// ---- stats ----------------------------------------------------------------------------

const STAT_METRICS: &[&str] = &[
    "docs",
    "store",
    "indexing",
    "search",
    "get",
    "merge",
    "refresh",
    "flush",
    "segments",
    "completion",
    "fielddata",
    "query_cache",
    "request_cache",
    "translog",
    "warmer",
    "bulk",
    "dense_vector",
    "sparse_vector",
];

struct Group {
    docs: u64,
    store: u64,
    shards: u64,
    salt: u64,
}

fn group_stats(g: &Group, metrics: Option<&[String]>) -> Value {
    let want = |m: &str| metrics.is_none_or(|l| l.iter().any(|x| x == m || x == "_all"));
    let h = g.salt;
    let mut v = serde_json::Map::new();
    if want("docs") {
        v.insert(
            "docs".into(),
            json!({"count": g.docs, "deleted": g.docs / 50, "total_size_in_bytes": g.store}),
        );
    }
    if want("store") {
        v.insert(
            "store".into(),
            json!({"size_in_bytes": g.store, "total_data_set_size_in_bytes": g.store, "reserved_in_bytes": 0}),
        );
    }
    if want("indexing") {
        v.insert(
            "indexing".into(),
            json!({
                "index_total": g.docs + h % 1000, "index_time_in_millis": g.docs / 20,
                "index_current": 0, "index_failed": h % 3,
                "delete_total": g.docs / 50, "delete_time_in_millis": g.docs / 400, "delete_current": 0,
                "is_throttled": false, "throttle_time_in_millis": 0,
                "write_load": 0.0123_f64
            }),
        );
    }
    if want("search") {
        v.insert(
            "search".into(),
            json!({
                "open_contexts": 0, "query_total": h % 90_000, "query_time_in_millis": h % 40_000,
                "query_current": 0, "fetch_total": h % 80_000, "fetch_time_in_millis": h % 9_000,
                "fetch_current": 0, "scroll_total": h % 100, "scroll_time_in_millis": h % 5_000,
                "scroll_current": 0
            }),
        );
    }
    if want("get") {
        v.insert(
            "get".into(),
            json!({"total": h % 5000, "time_in_millis": h % 900, "exists_total": h % 4000,
                   "exists_time_in_millis": h % 800, "missing_total": h % 1000,
                   "missing_time_in_millis": h % 100, "current": 0}),
        );
    }
    if want("merge") {
        v.insert(
            "merges".into(),
            json!({"current": 0, "current_docs": 0, "current_size_in_bytes": 0,
                   "total": g.shards * 3, "total_time_in_millis": h % 90_000,
                   "total_docs": g.docs / 2, "total_size_in_bytes": g.store / 2}),
        );
    }
    if want("refresh") {
        v.insert(
            "refresh".into(),
            json!({"total": g.shards * 40 + h % 50, "total_time_in_millis": h % 30_000,
                   "external_total": g.shards * 30, "external_total_time_in_millis": h % 20_000,
                   "listeners": 0}),
        );
    }
    if want("flush") {
        v.insert(
            "flush".into(),
            json!({"total": g.shards * 2, "periodic": g.shards, "total_time_in_millis": h % 9_000}),
        );
    }
    if want("segments") {
        // memory_in_bytes is always 0 on ES 8 (and gone in ES 9): report 0.
        v.insert(
            "segments".into(),
            json!({"count": g.shards * 3, "memory_in_bytes": 0}),
        );
    }
    Value::Object(v)
}

fn closed_error(idx: &Index) -> ApiError {
    let mut e = ApiError::new(StatusCode::BAD_REQUEST, "index_closed_exception", "closed");
    e.extra = vec![
        ("index_uuid", json!(uuid_string(idx.uuid))),
        ("index", json!(idx.name)),
    ];
    e
}

async fn stats_common(
    st: Arc<AppState>,
    expr: String,
    metric: Option<String>,
    q: HashMap<String, String>,
) -> Result<Response, ApiError> {
    let metrics: Option<Vec<String>> = match metric.as_deref() {
        None | Some("_all") => None,
        Some(m) => {
            let list: Vec<String> = m.split(',').map(str::to_owned).collect();
            if let Some(bad) = list.iter().find(|x| !STAT_METRICS.contains(&x.as_str())) {
                return Err(ApiError::bad_request(format!(
                    "request [/{expr}/_stats/{m}] contains unrecognized metric: [{bad}]"
                )));
            }
            Some(list)
        }
    };
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot();
        let ids = resolve(&c, &expr)?;
        let mut indices = serde_json::Map::new();
        let (mut all_p, mut all_t) = (
            Group {
                docs: 0,
                store: 0,
                shards: 0,
                salt: 0,
            },
            Group {
                docs: 0,
                store: 0,
                shards: 0,
                salt: 0,
            },
        );
        for i in ids {
            let idx = &c.indices[i];
            if idx.closed {
                return Err(closed_error(idx));
            }
            let salt = mix(idx.uuid as u64 ^ (idx.uuid >> 64) as u64);
            let (mut p, mut t) = (
                Group {
                    docs: 0,
                    store: 0,
                    shards: 0,
                    salt,
                },
                Group {
                    docs: 0,
                    store: 0,
                    shards: 0,
                    salt,
                },
            );
            for s in &c.shards[c.index_shards(i as u32)] {
                if s.state.is_live() {
                    t.docs += s.docs;
                    t.store += s.store;
                    t.shards += 1;
                    if s.primary {
                        p.docs += s.docs;
                        p.store += s.store;
                        p.shards += 1;
                    }
                }
            }
            for (acc, g) in [(&mut all_p, &p), (&mut all_t, &t)] {
                acc.docs += g.docs;
                acc.store += g.store;
                acc.shards += g.shards;
                acc.salt ^= g.salt;
            }
            let (mut primaries, mut total) = (
                group_stats(&p, metrics.as_deref()),
                group_stats(&t, metrics.as_deref()),
            );
            if insight::forcemerge_target(&c) == Some(idx.name.as_str()) {
                // The index with a running force merge: figures that move with the clock.
                insight::apply_forcemerge(&mut primaries, p.docs, p.store);
                insight::apply_forcemerge(&mut total, t.docs, t.store);
            }
            indices.insert(
                idx.name.clone(),
                json!({
                    "uuid": uuid_string(idx.uuid),
                    "primaries": primaries,
                    "total": total,
                }),
            );
        }
        let n = (all_t.shards).max(1);
        Ok(json!({
            "_shards": {"total": n, "successful": n, "failed": 0},
            "_all": {
                "primaries": group_stats(&all_p, metrics.as_deref()),
                "total": group_stats(&all_t, metrics.as_deref()),
            },
            "indices": indices,
        }))
    })
    .await??;
    Ok(ok_json(value, &q))
}

async fn get_stats(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    stats_common(st, expr, None, q.0).await
}

async fn get_stats_metrics(
    State(st): Shared,
    Path((expr, metrics)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    stats_common(st, expr, Some(metrics), q.0).await
}

// ---- nodes ----------------------------------------------------------------------------

/// Node selector of `_nodes/{selector}`: `_all`, `_local`, `_master`, names, ids, addresses.
/// Unknown entries match nothing (as in Elasticsearch).
pub(super) fn select_nodes(c: &Cluster, selector: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for token in selector.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        match token {
            "_all" | "*" => out.extend(0..c.nodes.len()),
            "_local" | "_master" => {
                if let Some(i) = c.nodes.iter().position(|n| n.elected_master) {
                    out.push(i);
                }
            }
            other => {
                if let Some(i) = c.find_node(other) {
                    out.push(i as usize);
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Processors of a node (varies a little so the Nodes tab has something to show; node 4 has 8).
pub fn cores_of(i: usize) -> u32 {
    match (i % 5, i % 7) {
        (1, _) => 4,
        (_, 3) => 16,
        _ => 8,
    }
}

/// The `zone` allocation attribute of node `i`: three zones in turn.
pub fn zone_of(i: usize) -> &'static str {
    ["dc1", "dc2", "dc3"][i % 3]
}

fn node_info_value(c: &Cluster, i: usize) -> Value {
    let node = &c.nodes[i];
    let cores = cores_of(i);
    let h = mix(c.seed ^ ((i as u64 + 1) * 0x51ED));
    json!({
        "name": node.name,
        "transport_address": format!("{}:9300", node.ip),
        "host": node.ip,
        "ip": node.ip,
        "version": node.version,
        "transport_version": 8_772_001,
        "build_flavor": "default",
        "build_type": "docker",
        "build_hash": "1a77947f34deddb41af25e6f0ddb8e830159c179",
        "roles": node.role_names(),
        "attributes": {
            "ml.machine_memory": node.ram_total.to_string(),
            "xpack.installed": "true",
            "ml.allocated_processors": "8",
            "zone": zone_of(i),
        },
        "os": {
            "refresh_interval_in_millis": 1000,
            "name": "Linux",
            "pretty_name": "Ubuntu 22.04.4 LTS",
            "arch": "amd64",
            "version": "5.15.0-117-generic",
            "available_processors": cores,
            "allocated_processors": cores,
        },
        "jvm": {
            "pid": 100 + h % 900,
            "version": "22.0.1",
            "vm_name": "OpenJDK 64-Bit Server VM",
            "vm_version": "22.0.1+8-16",
            "vm_vendor": "Oracle Corporation",
            "using_bundled_jdk": true,
            "start_time_in_millis": NOW_MS - 86_400_000 * (3 + (h % 90) as i64),
            "mem": {
                "heap_init_in_bytes": node.heap_max,
                "heap_max_in_bytes": node.heap_max,
                "non_heap_init_in_bytes": 7_667_712,
                "non_heap_max_in_bytes": 0,
                "direct_max_in_bytes": node.heap_max / 2,
            },
            "gc_collectors": ["G1 Young Generation", "G1 Concurrent GC", "G1 Old Generation"],
            "input_arguments": ["-Xms1g", "-Xmx1g", "-XX:+UseG1GC", "-Des.path.home=/usr/share/elasticsearch"],
        },
        "thread_pool": super::insight::thread_pool_info(i),
    })
}

fn nodes_envelope(c: &Cluster, ids: &[usize], nodes: serde_json::Map<String, Value>) -> Value {
    json!({
        "_nodes": {"total": ids.len(), "successful": ids.len(), "failed": 0},
        "cluster_name": c.name,
        "nodes": nodes,
    })
}

async fn node_info_common(
    st: Arc<AppState>,
    selector: String,
    q: HashMap<String, String>,
) -> Result<Response, ApiError> {
    let value = blocking(move || {
        let c = st.snapshot();
        let ids = select_nodes(&c, &selector);
        let nodes = ids
            .iter()
            .map(|&i| (c.nodes[i].id.clone(), node_info_value(&c, i)))
            .collect();
        nodes_envelope(&c, &ids, nodes)
    })
    .await?;
    Ok(ok_json(value, &q))
}

/// Info metrics: `GET _nodes/os` is "all nodes, only the os section", not a node called `os`.
const INFO_METRICS: &[&str] = &[
    "settings",
    "os",
    "process",
    "jvm",
    "thread_pool",
    "transport",
    "http",
    "plugins",
    "ingest",
    "aggregations",
    "indices",
];

async fn node_info(
    State(st): Shared,
    Path(selector): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let all_nodes = selector
        .split(',')
        .all(|m| INFO_METRICS.contains(&m) && st.snapshot().find_node(m).is_none());
    let selector = if all_nodes {
        "_all".to_owned()
    } else {
        selector
    };
    node_info_common(st, selector, q.0).await
}

/// `/_nodes/{node}/stats` (per-node stats) or `/_nodes/{node}/{metrics}` (info).
async fn node_what(
    State(st): Shared,
    Path((selector, what)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    if what != "stats" {
        if let Some(bad) = what.split(',').find(|m| !INFO_METRICS.contains(m)) {
            return Err(ApiError::bad_request(format!(
                "request [/_nodes/{selector}/{what}] contains unrecognized metric: [{bad}]"
            )));
        }
        return node_info_common(st, selector, q.0).await;
    }
    let value = blocking(move || {
        let c = st.snapshot();
        let ids = select_nodes(&c, &selector);
        let mut all = nodes_stats_value(&c, None, st.insight.broken());
        let keep: Vec<&str> = ids.iter().map(|&i| c.nodes[i].id.as_str()).collect();
        if let Some(nodes) = all["nodes"].as_object_mut() {
            nodes.retain(|id, _| keep.contains(&id.as_str()));
            for (n, stats) in nodes.iter_mut() {
                // ES 9 lists every client connection under http; the API must filter it out.
                stats["http"]["clients"] = json!([
                    {"id": 1, "agent": "curl/8.0", "last_uri": "/_cluster/health", "request_count": 1},
                    {"id": 2, "agent": "aperio", "last_uri": "/_cat/shards", "request_count": 9},
                ]);
                stats["jvm"]["mem"]["pools"] = json!({"old": {"used_in_bytes": 1, "max_in_bytes": 2}});
                let _ = n;
            }
        }
        all["_nodes"] = json!({"total": ids.len(), "successful": ids.len(), "failed": 0});
        all
    })
    .await?;
    Ok(ok_json(value, &q))
}
