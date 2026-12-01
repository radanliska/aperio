//! Live search shapes: running searches sampled from the cached `_tasks` listing, each request
//! source normalized into a SHAPE (keys, query types, field names, sort fields, aggregation
//! names and types kept; every literal value replaced by a placeholder; `size` and `from`
//! bucketed), and accumulated in a bounded in-memory store per (cluster, user).
//!
//! Like the sample rings the store is request-driven (no background task), holds nothing on disk,
//! logs nothing, and is dropped after [`crate::sampling::IDLE_DROP`] without requests. Only the
//! masked shape text is kept, never the raw query.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ap_api::{QueryFinding, SearchShape, SearchShapesResponse};
use serde_json::{Map, Value};

use super::antipattern::analyze;
use crate::opsinsight::{TaskRaw, TasksRaw, truncate_chars};
use crate::sampling::{IDLE_DROP, MAX_RINGS, MIN_SPACING_MS};

/// Shapes kept per (cluster, user).
pub const MAX_SHAPES: usize = 500;
/// Longest masked shape text kept, in characters.
const MAX_SHAPE_CHARS: usize = 4_000;
/// Distinct indices, nodes, and clients remembered per shape.
pub(super) const MAX_INDICES: usize = 20;
pub(super) const MAX_NODES: usize = 10;
const MAX_CLIENTS: usize = 10;
pub(super) const SHOW_INDICES: usize = 5;
pub(super) const SHOW_NODES: usize = 5;
const SHOW_CLIENTS: usize = 3;
/// Longest string kept as a name (field name, path).
const MAX_NAME_CHARS: usize = 80;
const MAX_ARRAY_ITEMS: usize = 20;
const MAX_NORM_DEPTH: usize = 30;
pub const DEFAULT_LIMIT: u32 = 25;
pub const MAX_LIMIT: u32 = 100;
const PLACEHOLDER: &str = "?";

// ---------------------------------------------------------------- normalizer

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Root,
    Query,
    Aggs,
    /// Sort and source filtering: strings are field names.
    Names,
    /// Scripts: everything masked.
    Masked,
}

/// The bucket a `size`, `from`, or `track_total_hits` count falls in.
pub fn bucket(n: u64) -> &'static str {
    match n {
        0 => "0",
        1..=10 => "<=10",
        11..=100 => "<=100",
        101..=1_000 => "<=1k",
        1_001..=10_000 => "<=10k",
        _ => ">10k",
    }
}

fn next_ctx(ctx: Ctx, key: &str) -> Ctx {
    match (ctx, key) {
        (Ctx::Masked, _) => Ctx::Masked,
        (_, "script" | "script_score" | "params" | "runtime_mappings") => Ctx::Masked,
        (Ctx::Root | Ctx::Aggs, "query" | "post_filter") => Ctx::Query,
        (Ctx::Aggs, "filter" | "filters") => Ctx::Query,
        (Ctx::Root | Ctx::Aggs, "aggs" | "aggregations") => Ctx::Aggs,
        (Ctx::Root, "sort" | "_source" | "fields" | "stored_fields" | "docvalue_fields") => {
            Ctx::Names
        }
        (c, _) => c,
    }
}

fn keep_string(ctx: Ctx, key: &str, parent: &str, s: &str) -> bool {
    if s == "asc" || s == "desc" {
        return true;
    }
    match ctx {
        Ctx::Names => true,
        Ctx::Aggs => matches!(key, "field" | "fields" | "path" | "order" | "mode" | "type"),
        Ctx::Query => {
            (key == "fields"
                && matches!(
                    parent,
                    "multi_match" | "query_string" | "simple_query_string"
                ))
                || (key == "type" && parent == "multi_match")
                || (key == "path" && parent == "nested")
        }
        Ctx::Root | Ctx::Masked => false,
    }
}

fn norm(v: &Value, ctx: Ctx, key: &str, parent: &str, depth: usize) -> Value {
    if depth > MAX_NORM_DEPTH {
        return Value::String("\u{2026}".to_owned());
    }
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                out.insert(k.clone(), norm(val, next_ctx(ctx, k), k, key, depth + 1));
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let mut kept: Vec<Value> = Vec::new();
            for item in items.iter().take(MAX_ARRAY_ITEMS) {
                let n = norm(item, ctx, key, parent, depth + 1);
                if !kept.contains(&n) {
                    kept.push(n);
                }
            }
            Value::Array(kept)
        }
        Value::String(s) => {
            if keep_string(ctx, key, parent, s) {
                Value::String(truncate_chars(s, MAX_NAME_CHARS))
            } else {
                Value::String(PLACEHOLDER.to_owned())
            }
        }
        Value::Number(n) => {
            let counted = (matches!(key, "size" | "from") && matches!(ctx, Ctx::Root | Ctx::Aggs))
                || (key == "track_total_hits" && ctx == Ctx::Root);
            match (
                counted,
                n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
            ) {
                (true, Some(c)) => Value::String(bucket(c).to_owned()),
                _ => Value::String(PLACEHOLDER.to_owned()),
            }
        }
        Value::Bool(b) => {
            if ctx == Ctx::Root {
                Value::Bool(*b)
            } else {
                Value::String(PLACEHOLDER.to_owned())
            }
        }
        Value::Null => Value::String(PLACEHOLDER.to_owned()),
    }
}

/// The shape of a search body: literal values stripped, structure kept.
pub fn normalize(body: &Value) -> Value {
    norm(body, Ctx::Root, "", "", 0)
}

/// Canonical text of a JSON value: keys sorted, no whitespace.
pub fn canonical(v: &Value) -> String {
    let mut out = String::new();
    write_canonical(v, &mut out);
    out
}

fn write_canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            out.push('{');
            let sorted: BTreeMap<&String, &Value> = m.iter().collect();
            for (i, (k, val)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                write_canonical(val, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, val) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(val, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// FNV-1a over the canonical text, as 12 hex digits.
pub fn shape_id(canonical_text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canonical_text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:012x}", h & 0xffff_ffff_ffff)
}

// ---------------------------------------------------------------- truncated sources

/// Tries to make a JSON document cut short parse: closes an open string and the open brackets,
/// first as is, then after dropping the dangling tail back to an earlier comma. None when nothing
/// parses.
pub fn repair_truncated(text: &str) -> Option<Value> {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escape = false;
    // (byte offset of a comma outside strings, the open brackets at that point)
    let mut cuts: Vec<(usize, Vec<char>)> = Vec::new();
    for (i, c) in text.char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                stack.pop();
            }
            ',' => cuts.push((i, stack.clone())),
            _ => {}
        }
    }
    let close = |head: &str, open: &[char], in_str: bool| -> Option<Value> {
        let mut s = head.to_owned();
        if in_str {
            s.push('"');
        }
        let trimmed = s.trim_end();
        if trimmed.ends_with(':') {
            s = format!("{trimmed}null");
        } else if trimmed.ends_with(',') {
            s = trimmed.trim_end_matches(',').to_owned();
        }
        for c in open.iter().rev() {
            s.push(*c);
        }
        serde_json::from_str(&s).ok()
    };
    if let Some(v) = close(text, &stack, in_string) {
        return Some(v);
    }
    for (at, open) in cuts.iter().rev().take(8) {
        if let Some(v) = close(&text[..*at], open, false) {
            return Some(v);
        }
    }
    None
}

// ---------------------------------------------------------------- task descriptions

/// What a search task description holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedDescription {
    pub indices: Vec<String>,
    /// The text inside `source[...]`, without the closing bracket.
    pub source: Option<String>,
    /// The description was cut short (by Aperio's cap or ellipsis).
    pub cut: bool,
}

/// Parses `indices[a,b], search_type[...], source[{...}]`.
pub fn parse_description(d: &str) -> ParsedDescription {
    let mut out = ParsedDescription::default();
    let mut text = d;
    if let Some(stripped) = text.strip_suffix('\u{2026}') {
        out.cut = true;
        text = stripped;
    }
    if let Some(rest) = text.strip_prefix("indices[")
        && let Some(end) = rest.find(']')
    {
        out.indices = rest[..end]
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let start = if text.starts_with("source[") {
        Some(7)
    } else {
        text.find(", source[").map(|i| i + 9)
    };
    if let Some(start) = start {
        let mut src = &text[start..];
        if !out.cut {
            src = src.strip_suffix(']').unwrap_or(src);
        }
        out.source = Some(src.to_owned());
    }
    out
}

/// True for the coordinating search task (not the shard-level `[phase/...]` tasks, whose
/// requests would count one search many times).
pub fn is_coordinating_search(action: &str) -> bool {
    action.starts_with("indices:data/read/search") && !action.contains('[')
}

/// A normalized search ready to be counted.
pub(super) struct Seen {
    pub(super) id: String,
    pub(super) example: String,
    pub(super) truncated: bool,
    pub(super) findings: Vec<QueryFinding>,
}

fn shape_of(parsed: &ParsedDescription) -> Option<Seen> {
    shape_of_source(parsed.source.as_deref()?, parsed.cut, &parsed.indices)
}

/// Normalizes a request body given as text: the shape id, the masked example, and the findings of
/// the static check. `cut` says the text may have been cut short; text that does not parse is
/// repaired when possible (and then marked truncated). None when it is not a JSON object.
pub(super) fn shape_of_source(src: &str, cut: bool, indices: &[String]) -> Option<Seen> {
    let (body, truncated) = if src.trim().is_empty() {
        (Value::Object(Map::new()), false)
    } else {
        match serde_json::from_str::<Value>(src) {
            Ok(v) => (v, cut),
            Err(_) => (repair_truncated(src)?, true),
        }
    };
    if !body.is_object() {
        return None;
    }
    let shape = normalize(&body);
    let text = canonical(&shape);
    let id = shape_id(&text);
    let findings = analyze(&body, indices);
    Some(Seen {
        id,
        example: truncate_chars(&text, MAX_SHAPE_CHARS),
        truncated,
        findings,
    })
}

// ---------------------------------------------------------------- store

#[derive(Default)]
pub(super) struct Counted(pub(super) HashMap<String, u32>);

impl Counted {
    pub(super) fn bump(&mut self, key: &str, cap: usize) {
        if let Some(n) = self.0.get_mut(key) {
            *n += 1;
        } else if self.0.len() < cap {
            self.0.insert(key.to_owned(), 1);
        }
    }

    pub(super) fn top(&self, n: usize) -> Vec<String> {
        let mut v: Vec<(&String, &u32)> = self.0.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        v.into_iter().take(n).map(|(k, _)| k.clone()).collect()
    }
}

struct ShapeEntry {
    count: u64,
    total_ms: u64,
    max_ms: u64,
    indices: Counted,
    nodes: Counted,
    clients: Counted,
    first_seen: i64,
    last_seen: i64,
    example: String,
    truncated: bool,
    findings: Vec<QueryFinding>,
}

#[derive(Default)]
struct ShapeSlot {
    shapes: HashMap<String, ShapeEntry>,
    /// Running searches of the latest sample: task id to (shape id, running ms).
    tracked: HashMap<String, (String, u64)>,
    last_taken_at: i64,
    first_at: i64,
    samples: u32,
    last_searches: u32,
    last_without_source: u32,
    any_truncated_task_list: bool,
}

struct Slot {
    inner: Mutex<ShapeSlot>,
    last_used_ms: AtomicU64,
}

/// (cluster, user key).
type Key = (String, String);

/// The shape stores of all users.
pub struct ShapeStore {
    epoch: Instant,
    slots: Mutex<HashMap<Key, Arc<Slot>>>,
}

impl Default for ShapeStore {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            slots: Mutex::new(HashMap::new()),
        }
    }
}

fn evict_shape(shapes: &mut HashMap<String, ShapeEntry>) {
    let Some(victim) = shapes
        .iter()
        .min_by_key(|(_, s)| (s.count, s.last_seen))
        .map(|(k, _)| k.clone())
    else {
        return;
    };
    shapes.remove(&victim);
}

impl ShapeSlot {
    /// Adds the searches of one `_tasks` sample.
    fn ingest(&mut self, raw: &TasksRaw, names: &HashMap<String, String>) {
        let now = raw.taken_at;
        if self.samples == 0 {
            self.first_at = now;
        }
        self.samples += 1;
        self.last_taken_at = now;
        self.any_truncated_task_list = raw.truncated;
        let mut still: HashMap<String, (String, u64)> = HashMap::new();
        let mut searches = 0_u32;
        let mut without = 0_u32;
        let mut seen_ids: HashSet<&str> = HashSet::new();
        for t in raw
            .rows
            .iter()
            .filter(|t| is_coordinating_search(&t.action))
        {
            searches += 1;
            if !seen_ids.insert(t.id.as_str()) {
                continue;
            }
            self.observe(t, names, now, &mut still, &mut without);
        }
        self.tracked = still;
        self.last_searches = searches;
        self.last_without_source = without;
    }

    fn observe(
        &mut self,
        t: &TaskRaw,
        names: &HashMap<String, String>,
        now: i64,
        still: &mut HashMap<String, (String, u64)>,
        without: &mut u32,
    ) {
        let parsed = t
            .search_description
            .as_deref()
            .map(parse_description)
            .unwrap_or_default();
        let previous = self.tracked.get(&t.id).cloned();
        // A task seen before keeps its shape: only the time since is added.
        let shape_id = match &previous {
            Some((id, _)) if self.shapes.contains_key(id) => id.clone(),
            _ => {
                let Some(seen) = shape_of(&parsed) else {
                    *without += 1;
                    return;
                };
                if !self.shapes.contains_key(&seen.id) {
                    if self.shapes.len() >= MAX_SHAPES {
                        evict_shape(&mut self.shapes);
                    }
                    self.shapes.insert(
                        seen.id.clone(),
                        ShapeEntry {
                            count: 0,
                            total_ms: 0,
                            max_ms: 0,
                            indices: Counted::default(),
                            nodes: Counted::default(),
                            clients: Counted::default(),
                            first_seen: now,
                            last_seen: now,
                            example: seen.example,
                            truncated: seen.truncated,
                            findings: seen.findings,
                        },
                    );
                }
                seen.id
            }
        };
        let Some(entry) = self.shapes.get_mut(&shape_id) else {
            return;
        };
        let before = match &previous {
            Some((_, ms)) => *ms,
            None => {
                entry.count += 1;
                for i in &parsed.indices {
                    entry.indices.bump(i, MAX_INDICES);
                }
                let node = names.get(&t.node_id).unwrap_or(&t.node_id);
                entry.nodes.bump(node, MAX_NODES);
                if let Some(c) = &t.opaque_id {
                    entry.clients.bump(&truncate_chars(c, 80), MAX_CLIENTS);
                }
                0
            }
        };
        entry.total_ms = entry
            .total_ms
            .saturating_add(t.running_ms.saturating_sub(before));
        entry.max_ms = entry.max_ms.max(t.running_ms);
        entry.last_seen = now;
        still.insert(t.id.clone(), (shape_id, t.running_ms));
    }
}

/// How the shapes are sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeSort {
    Count,
    TotalMs,
    MaxMs,
}

impl ShapeSort {
    pub fn parse(s: Option<&str>) -> Result<Self, crate::query::QueryError> {
        match s {
            None | Some("") | Some("count") => Ok(Self::Count),
            Some("total_ms") => Ok(Self::TotalMs),
            Some("max_ms") => Ok(Self::MaxMs),
            Some(other) => Err(crate::opsinsight::bad(format!(
                "unknown sort {other:?}: use count, total_ms, or max_ms"
            ))),
        }
    }
}

/// Validates `limit` of the list endpoints.
pub fn parse_limit(limit: Option<u32>) -> Result<usize, crate::query::QueryError> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    if limit == 0 {
        return Err(crate::opsinsight::bad("limit must be at least 1"));
    }
    Ok(limit as usize)
}

impl ShapeStore {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn slot(&self, cluster: &str, user_key: &str) -> Arc<Slot> {
        let now = self.now_ms();
        let idle = IDLE_DROP.as_millis() as u64;
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.saturating_sub(s.last_used_ms.load(Ordering::Relaxed)) < idle);
        let key = (cluster.to_owned(), user_key.to_owned());
        if !map.contains_key(&key) {
            while map.len() >= MAX_RINGS {
                let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, s)| s.last_used_ms.load(Ordering::Relaxed))
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                map.remove(&oldest);
            }
        }
        let slot = map.entry(key).or_insert_with(|| {
            Arc::new(Slot {
                inner: Mutex::new(ShapeSlot::default()),
                last_used_ms: AtomicU64::new(now),
            })
        });
        slot.last_used_ms.store(now, Ordering::Relaxed);
        Arc::clone(slot)
    }

    /// Drops idle stores; returns how many were dropped.
    pub fn sweep(&self) -> usize {
        let now = self.now_ms();
        let idle = IDLE_DROP.as_millis() as u64;
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, s| now.saturating_sub(s.last_used_ms.load(Ordering::Relaxed)) < idle);
        before - map.len()
    }

    /// Adds the sample (unless one was taken less than [`MIN_SPACING_MS`] ago) and builds the
    /// answer. CPU work: call it on the blocking pool.
    pub fn record_and_build(
        &self,
        cluster: &str,
        user_key: &str,
        raw: &TasksRaw,
        names: &HashMap<String, String>,
        sort: ShapeSort,
        limit: usize,
    ) -> SearchShapesResponse {
        let slot = self.slot(cluster, user_key);
        let mut s = slot.inner.lock().unwrap_or_else(|e| e.into_inner());
        if s.samples == 0 || raw.taken_at - s.last_taken_at >= MIN_SPACING_MS {
            s.ingest(raw, names);
        }
        build(&s, raw.taken_at, sort, limit)
    }
}

fn build(s: &ShapeSlot, taken_at: i64, sort: ShapeSort, limit: usize) -> SearchShapesResponse {
    let mut rows: Vec<(&String, &ShapeEntry)> = s.shapes.iter().collect();
    rows.sort_by(|a, b| {
        let key = |e: &ShapeEntry| match sort {
            ShapeSort::Count => e.count,
            ShapeSort::TotalMs => e.total_ms,
            ShapeSort::MaxMs => e.max_ms,
        };
        key(b.1)
            .cmp(&key(a.1))
            .then(b.1.last_seen.cmp(&a.1.last_seen))
            .then_with(|| a.0.cmp(b.0))
    });
    let mut caveats = vec!["only_running_searches".to_owned()];
    if s.shapes.values().any(|e| e.truncated) {
        caveats.push("truncated_sources".to_owned());
    }
    if s.last_without_source > 0 {
        caveats.push("no_source".to_owned());
    }
    if s.any_truncated_task_list {
        caveats.push("tasks_truncated".to_owned());
    }
    if s.samples < 3 {
        caveats.push("few_samples".to_owned());
    }
    let shapes = rows
        .into_iter()
        .take(limit)
        .map(|(id, e)| SearchShape {
            id: id.clone(),
            count: e.count,
            total_ms: e.total_ms,
            max_ms: e.max_ms,
            indices: e.indices.top(SHOW_INDICES),
            indices_total: e.indices.0.len() as u32,
            nodes: e.nodes.top(SHOW_NODES),
            clients: e.clients.top(SHOW_CLIENTS),
            first_seen: e.first_seen,
            last_seen: e.last_seen,
            example: e.example.clone(),
            truncated: e.truncated,
            findings: e.findings.clone(),
        })
        .collect();
    SearchShapesResponse {
        taken_at,
        sample_count: s.samples,
        span_s: (s.last_taken_at - s.first_at).max(0) as f64 / 1000.0,
        searches_in_last_sample: s.last_searches,
        without_source: s.last_without_source,
        total_shapes: s.shapes.len() as u32,
        caveats,
        shapes,
    }
}
