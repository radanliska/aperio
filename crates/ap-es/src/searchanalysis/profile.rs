//! The query inspector: runs a pasted search with `profile: true` against chosen indices and
//! flattens the profile (query tree, rewrite, collectors, aggregations, fetch per shard). The
//! request is read-only by construction: only a short allowlist of search keys is accepted, a
//! script that writes is refused, `size` is forced to at most 10 so no bulk of documents comes
//! back, and the request carries a timeout. The answer is trimmed (description length, tree
//! depth, nodes per shard, shards returned) so it stays small on a cluster with many shards.

use std::collections::HashMap;
use std::time::Duration;

use ap_api::{
    ProfileCollector, ProfileNode, ProfileRequest, ProfileResponse, ProfileShard, ProfileTiming,
    QueryFinding, SlowNode, SlowShard,
};
use bytes::Bytes;
use serde_json::{Map, Value};

use super::antipattern::analyze;
use crate::error::EsError;
use crate::opsinsight::{bad, truncate_chars};
use crate::query::QueryError;

/// Largest pasted search body, in bytes.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_INDICES_BYTES: usize = 1_024;
const MAX_INDEX_TOKENS: usize = 50;
const MAX_TOKEN_BYTES: usize = 255;
/// Documents returned at most (none are shown; this only bounds the work of the fetch phase).
const MAX_SIZE: u64 = 10;
/// Timeout sent to Elasticsearch, and the client-side limit above it.
pub const SEARCH_TIMEOUT: &str = "30s";
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(40);
const MAX_DESCRIPTION_CHARS: usize = 200;
const MAX_DEPTH: usize = 8;
const NODES_PER_SHARD: usize = 200;
const SHARDS_RETURNED: usize = 25;
const SLOWEST: usize = 10;
const BREAKDOWN_ITEMS: usize = 5;

/// The keys of a read-only search body.
const ALLOWED_KEYS: &[&str] = &[
    "query",
    "aggs",
    "aggregations",
    "sort",
    "size",
    "from",
    "_source",
    "track_total_hits",
    "highlight",
    "post_filter",
    "collapse",
    "fields",
    "runtime_mappings",
    "min_score",
    "search_after",
    "stored_fields",
    "docvalue_fields",
];

/// Index names and patterns, comma separated: letters, digits, `.`, `_`, `-`, and `*`.
pub fn validate_indices(text: &str) -> Result<Vec<String>, QueryError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(bad("indices must not be empty"));
    }
    if text.len() > MAX_INDICES_BYTES {
        return Err(bad("indices is too long"));
    }
    let tokens: Vec<String> = text.split(',').map(|t| t.trim().to_owned()).collect();
    if tokens.len() > MAX_INDEX_TOKENS {
        return Err(bad(format!(
            "at most {MAX_INDEX_TOKENS} indices or patterns"
        )));
    }
    for t in &tokens {
        let ok = !t.is_empty()
            && t.len() <= MAX_TOKEN_BYTES
            && t != "."
            && t != ".."
            && !t.starts_with(['_', '-', '+'])
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '*'));
        if !ok {
            return Err(bad(
                "indices: use names and patterns made of letters, digits, . _ - and *, separated by commas",
            ));
        }
    }
    Ok(tokens)
}

fn script_writes(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("ctx.") || t.contains("ctx[")
}

/// Refuses a script whose source reads like an update script (`ctx._source`, `ctx.op`).
fn check_scripts(v: &Value, depth: usize) -> Result<(), QueryError> {
    if depth > 60 {
        return Err(bad("the query is nested too deeply"));
    }
    match v {
        Value::Object(m) => {
            for (k, val) in m {
                if matches!(k.as_str(), "source" | "inline" | "script")
                    && let Some(s) = val.as_str()
                    && script_writes(s)
                {
                    return Err(bad(
                        "scripts that write (ctx._source, ctx.op) are not allowed",
                    ));
                }
                check_scripts(val, depth + 1)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                check_scripts(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Checks the pasted body and returns the body to send: `profile` on, `size` at most 10, a
/// timeout. Everything else stays as pasted.
pub fn prepare_body(query: &Value) -> Result<(Value, Bytes), QueryError> {
    let Some(map) = query.as_object() else {
        return Err(bad("query must be a JSON object"));
    };
    let pasted = serde_json::to_vec(query).map_err(|_| bad("query is not valid JSON"))?;
    if pasted.len() > MAX_BODY_BYTES {
        return Err(bad(format!(
            "the query is larger than {} KB",
            MAX_BODY_BYTES / 1024
        )));
    }
    for key in map.keys() {
        if !ALLOWED_KEYS.contains(&key.as_str()) {
            return Err(bad(format!(
                "the key {key:?} is not allowed in the inspector (allowed: {})",
                ALLOWED_KEYS.join(", ")
            )));
        }
    }
    check_scripts(query, 0)?;
    let mut out: Map<String, Value> = map.clone();
    let size = out
        .get("size")
        .and_then(Value::as_u64)
        .map_or(MAX_SIZE, |s| s.min(MAX_SIZE));
    out.insert("size".to_owned(), Value::from(size));
    out.insert("profile".to_owned(), Value::Bool(true));
    out.insert(
        "timeout".to_owned(),
        Value::String(SEARCH_TIMEOUT.to_owned()),
    );
    let body = Value::Object(out);
    let bytes = Bytes::from(serde_json::to_vec(&body).map_err(|_| bad("query is not valid JSON"))?);
    Ok((body, bytes))
}

/// The path of the profiled search; `indices` passed [`validate_indices`].
pub fn search_path(indices: &str) -> String {
    format!(
        "/{}/_search?allow_partial_search_results=true&filter_path=took,timed_out,_shards.total,_shards.failed,hits.total,profile",
        indices.trim()
    )
}

/// A validated inspector request, ready to send.
pub struct Prepared {
    pub path: String,
    pub body: Bytes,
    pub findings: Vec<QueryFinding>,
}

/// Validates the whole request (indices, body, scripts) and runs the static check on it.
pub fn prepare(request: &ProfileRequest) -> Result<Prepared, QueryError> {
    let indices = validate_indices(&request.indices)?;
    let (original, body) = prepare_body(&request.query)?;
    Ok(Prepared {
        path: search_path(&request.indices),
        body,
        findings: analyze(&original, &indices),
    })
}

// ---------------------------------------------------------------- flatten

struct Budget {
    left: usize,
    trimmed: bool,
}

fn u64_of(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_u64).unwrap_or(0)
}

fn node_of(v: &Value, depth: usize, budget: &mut Budget) -> Option<ProfileNode> {
    let m = v.as_object()?;
    if depth >= MAX_DEPTH || budget.left == 0 {
        budget.trimmed = true;
        return None;
    }
    budget.left -= 1;
    let mut breakdown: Vec<ProfileTiming> = m
        .get("breakdown")
        .and_then(Value::as_object)
        .map(|b| {
            b.iter()
                .filter(|(k, _)| !k.ends_with("_count"))
                .filter_map(|(k, v)| v.as_u64().map(|ns| (k, ns)))
                .filter(|(_, ns)| *ns > 0)
                .map(|(k, ns)| ProfileTiming {
                    name: k.clone(),
                    ns,
                })
                .collect()
        })
        .unwrap_or_default();
    breakdown.sort_by(|a, b| b.ns.cmp(&a.ns).then_with(|| a.name.cmp(&b.name)));
    breakdown.truncate(BREAKDOWN_ITEMS);
    let children = m
        .get("children")
        .and_then(Value::as_array)
        .map(|c| {
            c.iter()
                .filter_map(|n| node_of(n, depth + 1, budget))
                .collect()
        })
        .unwrap_or_default();
    Some(ProfileNode {
        kind: m
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        description: truncate_chars(
            m.get("description")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            MAX_DESCRIPTION_CHARS,
        ),
        time_ns: u64_of(m.get("time_in_nanos")),
        breakdown,
        children,
    })
}

fn nodes_of(v: Option<&Value>, budget: &mut Budget) -> Vec<ProfileNode> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|n| node_of(n, 0, budget)).collect())
        .unwrap_or_default()
}

fn collectors_of(v: Option<&Value>, out: &mut Vec<ProfileCollector>, left: &mut usize) {
    let Some(list) = v.and_then(Value::as_array) else {
        return;
    };
    for c in list {
        if *left == 0 {
            return;
        }
        *left -= 1;
        out.push(ProfileCollector {
            name: c
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            reason: c
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            time_ns: u64_of(c.get("time_in_nanos")),
        });
        collectors_of(c.get("children"), out, left);
    }
}

fn root_sum(nodes: &[ProfileNode]) -> u64 {
    nodes.iter().fold(0_u64, |a, n| a.saturating_add(n.time_ns))
}

fn shard_of(v: &Value, names: &HashMap<String, String>) -> Option<ProfileShard> {
    let id = v.get("id").and_then(Value::as_str)?;
    // "[nodeId][index][shard]"
    let parts: Vec<&str> = id
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split("][")
        .collect();
    let (node_id, index, shard) = match parts.as_slice() {
        [n, i, s] => (*n, (*i).to_owned(), s.parse::<u32>().ok()),
        _ => ("", id.to_owned(), None),
    };
    let node = names
        .get(node_id)
        .cloned()
        .unwrap_or_else(|| node_id.to_owned());
    let mut budget = Budget {
        left: NODES_PER_SHARD,
        trimmed: false,
    };
    let mut query = Vec::new();
    let mut rewrite_ns = 0_u64;
    let mut collectors = Vec::new();
    let mut collectors_left = 50;
    if let Some(searches) = v.get("searches").and_then(Value::as_array) {
        for s in searches {
            query.extend(nodes_of(s.get("query"), &mut budget));
            rewrite_ns = rewrite_ns.saturating_add(u64_of(s.get("rewrite_time")));
            collectors_of(s.get("collector"), &mut collectors, &mut collectors_left);
        }
    }
    let aggregations = nodes_of(v.get("aggregations"), &mut budget);
    let fetch = v.get("fetch").and_then(|f| node_of(f, 0, &mut budget));
    let time_ns = root_sum(&query)
        .saturating_add(rewrite_ns)
        .saturating_add(root_sum(&aggregations))
        .saturating_add(fetch.as_ref().map_or(0, |f| f.time_ns));
    Some(ProfileShard {
        index,
        shard,
        node,
        time_ns,
        rewrite_ns,
        query,
        collectors,
        aggregations,
        fetch,
        trimmed: budget.trimmed,
    })
}

/// Turns the (filtered) `_search` answer into the inspector's response.
pub fn build_profile(
    body: &[u8],
    names: &HashMap<String, String>,
    findings: Vec<QueryFinding>,
) -> Result<ProfileResponse, EsError> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| EsError::Invalid(format!("cannot parse the profile: {e}")))?;
    let (total_hits, total_relation) = match v.pointer("/hits/total") {
        Some(Value::Object(t)) => (
            t.get("value").and_then(Value::as_u64),
            t.get("relation").and_then(Value::as_str).map(str::to_owned),
        ),
        Some(n) => (n.as_u64(), None),
        None => (None, None),
    };
    let mut shards: Vec<ProfileShard> = v
        .pointer("/profile/shards")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| shard_of(s, names)).collect())
        .unwrap_or_default();
    shards.sort_by(|a, b| {
        b.time_ns
            .cmp(&a.time_ns)
            .then_with(|| a.index.cmp(&b.index))
            .then(a.shard.cmp(&b.shard))
    });
    let profiled = shards.len();
    let slowest_shards = shards
        .iter()
        .take(SLOWEST)
        .map(|s| SlowShard {
            index: s.index.clone(),
            shard: s.shard,
            node: s.node.clone(),
            time_ns: s.time_ns,
        })
        .collect();
    let mut per_node: HashMap<&str, (u64, u32)> = HashMap::new();
    for s in &shards {
        let e = per_node.entry(s.node.as_str()).or_default();
        e.0 = e.0.saturating_add(s.time_ns);
        e.1 += 1;
    }
    let mut slowest_nodes: Vec<SlowNode> = per_node
        .into_iter()
        .map(|(node, (time_ns, n))| SlowNode {
            node: node.to_owned(),
            time_ns,
            shards: n,
        })
        .collect();
    slowest_nodes.sort_by(|a, b| b.time_ns.cmp(&a.time_ns).then_with(|| a.node.cmp(&b.node)));
    slowest_nodes.truncate(SLOWEST);
    shards.truncate(SHARDS_RETURNED);
    let count = |p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
    Ok(ProfileResponse {
        took_ms: u64_of(v.get("took")),
        timed_out: v.get("timed_out").and_then(Value::as_bool).unwrap_or(false),
        total_hits,
        total_relation,
        shards_total: u32::try_from(count("/_shards/total")).unwrap_or(u32::MAX),
        shards_failed: u32::try_from(count("/_shards/failed")).unwrap_or(u32::MAX),
        slowest_shards,
        slowest_nodes,
        shards,
        profiled_shards: u32::try_from(profiled).unwrap_or(u32::MAX),
        findings,
    })
}
