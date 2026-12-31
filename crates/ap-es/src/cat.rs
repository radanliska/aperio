//! The Cat browser: an allowlist of read-only `_cat` APIs, a compact in-memory table, a short TTL
//! cache with single-flight, and server-side search, sort, and paging (`docs/ARCHITECTURE.md` 5.10).
//!
//! A `_cat/shards` answer on a 50k-index cluster has hundreds of thousands of rows, so the table
//! is one byte arena plus a `u32` offset per cell (no per-cell allocation), rows are capped at
//! [`MAX_ROWS`], and parsing, searching, and sorting run on the blocking pool.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::{CatColumn, CatQuery, CatWindow};
use serde::de::{
    DeserializeSeed, Deserializer, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use tokio::time::Instant;

use crate::client::{BasicAuth, EsClient};
use crate::error::EsError;
use crate::parse::Val;
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::snapshot::now_ms;

/// Rows kept per table; more are dropped and the window says `truncated`.
pub const MAX_ROWS: usize = 1_000_000;

/// The row cap in force; unit tests use a small one so the cap tests stay fast in debug builds.
fn row_cap() -> usize {
    if cfg!(test) { 5_000 } else { MAX_ROWS }
}
/// Default lifetime of a fetched table.
pub const DEFAULT_TTL: Duration = Duration::from_secs(5);
/// Tables nobody asked for during this time are dropped.
const IDLE_AFTER: Duration = Duration::from_secs(30);
/// Cached tables at most (the least recently used one is evicted).
const MAX_ENTRIES: usize = 32;
/// Default cap on the estimated bytes of all cached tables (`cache.cat_max_bytes`).
pub const DEFAULT_MAX_BYTES: usize = 256 * 1024 * 1024;
/// Default cap on the entries one account holds (`cache.cat_max_entries_per_user`).
pub const DEFAULT_MAX_PER_USER: usize = 16;
/// A failed fetch is answered from memory for this long, so waiting callers share it.
const ERROR_TTL: Duration = Duration::from_secs(1);
/// Tables with fewer rows are searched and sorted inline.
const INLINE_ROWS: usize = 2_000;
/// Separates cells in the arena; never part of a cell (it is replaced by a space).
const SEP: u8 = 0x1f;

/// Read-only `_cat` APIs that exist, with the same columns semantics, on ES 8 and ES 9
/// (verified against 8.19 and 9.3). Anything else is a 400.
pub const CAT_APIS: &[&str] = &[
    "aliases",
    "allocation",
    "component_templates",
    "count",
    "fielddata",
    "health",
    "indices",
    "master",
    "nodeattrs",
    "nodes",
    "pending_tasks",
    "plugins",
    "recovery",
    "repositories",
    "segments",
    "shards",
    "snapshots",
    "tasks",
    "templates",
    "thread_pool",
    "transforms",
];

/// The request path (with query) for `api`, or a 400 for an API outside the allowlist or an
/// unsafe `h` value. `h` allows `[A-Za-z0-9_.*-]` and commas, at most 512 characters.
pub fn cat_path(api: &str, h: Option<&str>) -> Result<String, QueryError> {
    cat_path_with(api, h, None)
}

/// [`cat_path`] with the `active_only` flag of `_cat/recovery`. The flag is accepted for the
/// `recovery` API only (any value, `Some(false)` included, is a 400 for the others);
/// `Some(true)` is forwarded to ES, `Some(false)` and `None` are the same request.
pub fn cat_path_with(
    api: &str,
    h: Option<&str>,
    active_only: Option<bool>,
) -> Result<String, QueryError> {
    if active_only.is_some() && api != "recovery" {
        return Err(QueryError::BadRequest(
            "active_only is only supported for the recovery API".to_owned(),
        ));
    }
    if !CAT_APIS.contains(&api) {
        return Err(QueryError::BadRequest(format!(
            "unknown or disallowed cat API {api:?}"
        )));
    }
    let mut path = format!("/_cat/{api}?format=json&bytes=b");
    if active_only == Some(true) {
        path.push_str("&active_only=true");
    }
    // `_cat/indices` hides dot-prefixed indices unless asked.
    if api == "indices" {
        path.push_str("&expand_wildcards=all");
    }
    if let Some(h) = h.filter(|h| !h.is_empty()) {
        if h.len() > 512
            || !h
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'*' | b'-' | b','))
        {
            return Err(QueryError::BadRequest(
                "invalid h: use comma-separated column names ([A-Za-z0-9_.*-])".to_owned(),
            ));
        }
        path.push_str("&h=");
        path.push_str(h);
    }
    Ok(path)
}

// ---- table ----

/// An immutable `_cat` result.
pub struct CatTable {
    columns: Vec<String>,
    numeric: Vec<bool>,
    /// How each column compares when sorted (numbers, sizes and durations by value, IPs and
    /// versions part by part, anything else as text).
    kinds: Vec<ColKind>,
    rows: usize,
    /// Cell bytes, each followed by [`SEP`].
    data: Vec<u8>,
    /// End offset (exclusive, before the separator) of every cell, row-major.
    ends: Vec<u32>,
    pub truncated: bool,
    pub taken_at: i64,
    /// The permutation of the last sort/search, reused while a client pages through it.
    order: Mutex<Option<(OrderKey, Arc<Vec<u32>>)>>,
}

type OrderKey = (String, bool, String);

impl CatTable {
    /// Estimated heap bytes held by this table: the cell bytes, the offsets, the column names,
    /// and the cached sort permutation. Used to cap the cache by memory, so it counts capacity
    /// (what is really allocated), not length.
    pub fn byte_size(&self) -> usize {
        let order = self
            .order
            .try_lock()
            .ok()
            .and_then(|o| o.as_ref().map(|(_, perm)| perm.capacity() * 4))
            .unwrap_or(0);
        std::mem::size_of::<Self>()
            + self.data.capacity()
            + self.ends.capacity() * std::mem::size_of::<u32>()
            + self.numeric.capacity()
            + self.kinds.capacity()
            + self
                .columns
                .iter()
                .map(|c| c.capacity() + std::mem::size_of::<String>())
                .sum::<usize>()
            + order
    }
}

impl fmt::Debug for CatTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatTable")
            .field("columns", &self.columns)
            .field("rows", &self.rows)
            .field("truncated", &self.truncated)
            .finish()
    }
}

impl CatTable {
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    pub fn len(&self) -> usize {
        self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Approximate heap size in bytes.
    pub fn approx_bytes(&self) -> usize {
        self.data.len() + self.ends.len() * 4
    }

    fn cell(&self, row: usize, col: usize) -> &str {
        let n = self.columns.len();
        let i = row * n + col;
        let end = self.ends[i] as usize;
        let start = if i == 0 {
            0
        } else {
            self.ends[i - 1] as usize + 1
        };
        // Cells are written from `&str`s, so the slice is valid UTF-8.
        std::str::from_utf8(&self.data[start..end]).unwrap_or("")
    }

    /// Byte range of a row including its trailing separators.
    fn row_span(&self, row: usize) -> (usize, usize) {
        let n = self.columns.len();
        let start = if row == 0 {
            0
        } else {
            self.ends[row * n - 1] as usize + 1
        };
        (start, self.ends[row * n + n - 1] as usize + 1)
    }

    fn column_index(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name)
    }

    /// A search/sort over the table; see [`CatQuery`]. Pure CPU, run it on the blocking pool for
    /// big tables (see [`cat_window`]).
    pub fn window(&self, api: &str, query: &CatQuery) -> Result<CatWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let dir_desc = match query.dir.as_deref() {
            None | Some("") | Some("asc") => false,
            Some("desc") => true,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "invalid dir {other:?} (use asc or desc)"
                )));
            }
        };
        let sort_col = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(name) => match self.column_index(name) {
                Some(c) => Some(c),
                // An empty table has no columns to validate against.
                None if self.columns.is_empty() => None,
                None => {
                    return Err(QueryError::BadRequest(format!(
                        "unknown sort column {name:?}"
                    )));
                }
            },
        };
        let q = query.q.as_deref().unwrap_or("");
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(QueryError::BadRequest(
                "q must not contain control characters".to_owned(),
            ));
        }

        let all_rows = self.rows;
        // `None` means all rows in their natural order.
        let order: Option<Arc<Vec<u32>>> = if q.is_empty() && sort_col.is_none() {
            None
        } else {
            let key: OrderKey = (
                sort_col
                    .map(|c| self.columns[c].clone())
                    .unwrap_or_default(),
                dir_desc,
                q.to_owned(),
            );
            let cached = self.order.lock().ok().and_then(|g| {
                g.as_ref()
                    .filter(|(k, _)| *k == key)
                    .map(|(_, o)| Arc::clone(o))
            });
            Some(match cached {
                Some(order) => order,
                None => {
                    let mut ids = if q.is_empty() {
                        (0..all_rows as u32).collect()
                    } else {
                        self.search(q)
                    };
                    if let Some(c) = sort_col {
                        self.sort_ids(&mut ids, c, dir_desc);
                    }
                    let ids = Arc::new(ids);
                    if let Ok(mut g) = self.order.lock() {
                        *g = Some((key, Arc::clone(&ids)));
                    }
                    ids
                }
            })
        };
        let matched = order.as_ref().map_or(all_rows, |o| o.len());
        let end = matched.min(offset.saturating_add(limit));
        let rows: Vec<Vec<String>> = (offset.min(end)..end)
            .map(|pos| {
                let row = order.as_ref().map_or(pos, |o| o[pos] as usize);
                (0..self.columns.len())
                    .map(|c| self.cell(row, c).to_owned())
                    .collect()
            })
            .collect();
        Ok(CatWindow {
            api: api.to_owned(),
            version: u64::try_from(self.taken_at).unwrap_or(0),
            taken_at: self.taken_at,
            columns: self
                .columns
                .iter()
                .zip(&self.numeric)
                .map(|(name, numeric)| CatColumn {
                    name: name.clone(),
                    numeric: *numeric,
                })
                .collect(),
            total: all_rows as u32,
            matched: matched as u32,
            offset: offset.min(u32::MAX as usize) as u32,
            truncated: self.truncated,
            rows,
        })
    }

    /// Ids of the rows with a cell containing `needle` (case-insensitive), ascending.
    fn search(&self, needle: &str) -> Vec<u32> {
        if self.rows == 0 || self.columns.is_empty() {
            return Vec::new();
        }
        if !needle.is_ascii() {
            return self.search_unicode(needle);
        }
        let lower: Vec<u8> = needle.bytes().map(|b| b.to_ascii_lowercase()).collect();
        let upper: Vec<u8> = needle.bytes().map(|b| b.to_ascii_uppercase()).collect();
        let (lo0, up0) = (lower[0], upper[0]);
        let data = &self.data;
        let mut out: Vec<u32> = Vec::new();
        let mut row = 0usize;
        let mut row_end = self.row_span(0).1;
        let mut from = 0usize;
        while let Some(rel) = memchr::memchr2(lo0, up0, &data[from..]) {
            let at = from + rel;
            from = at + 1;
            let Some(window) = data.get(at..at + lower.len()) else {
                break;
            };
            if !window.eq_ignore_ascii_case(&lower) {
                continue;
            }
            // Advance to the row holding `at`. A needle has no control bytes, so a hit never
            // spans a separator and therefore stays inside one cell.
            while at >= row_end {
                row += 1;
                if row >= self.rows {
                    return out;
                }
                row_end = self.row_span(row).1;
            }
            if out.last() != Some(&(row as u32)) {
                out.push(row as u32);
            }
            // The rest of this row cannot add another hit.
            from = from.max(row_end);
        }
        out
    }

    fn search_unicode(&self, needle: &str) -> Vec<u32> {
        let needle = needle.to_lowercase();
        (0..self.rows as u32)
            .filter(|&r| {
                (0..self.columns.len())
                    .any(|c| self.cell(r as usize, c).to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Stable sort; missing values (empty or `-`) last in both directions; ties keep the
    /// original row order.
    fn sort_ids(&self, ids: &mut [u32], col: usize, desc: bool) {
        use std::cmp::Ordering as O;
        let kind = self.kinds[col];
        if kind != ColKind::Text {
            let keys: Vec<Option<[f64; 4]>> = (0..self.rows)
                .map(|r| sort_key(kind, self.cell(r, col)))
                .collect();
            ids.sort_by(|&a, &b| match (keys[a as usize], keys[b as usize]) {
                (None, None) => O::Equal,
                (None, Some(_)) => O::Greater,
                (Some(_), None) => O::Less,
                (Some(ka), Some(kb)) => {
                    let o = ka.partial_cmp(&kb).unwrap_or(O::Equal);
                    if desc { o.reverse() } else { o }
                }
            });
        } else {
            let missing = |s: &str| s.is_empty() || s == "-";
            ids.sort_by(|&a, &b| {
                let (ca, cb) = (self.cell(a as usize, col), self.cell(b as usize, col));
                match (missing(ca), missing(cb)) {
                    (true, true) => O::Equal,
                    (true, false) => O::Greater,
                    (false, true) => O::Less,
                    (false, false) => {
                        let o = cmp_ci(ca, cb);
                        if desc { o.reverse() } else { o }
                    }
                }
            });
        }
    }
}

fn cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    for (x, y) in a.iter().zip(b) {
        let o = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// A finite number written the way ES writes numbers (digits, optional sign and fraction).
fn parse_number(s: &str) -> Option<f64> {
    let first = *s.as_bytes().first()?;
    if !(first.is_ascii_digit() || first == b'-' || first == b'.') {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Runs [`CatTable::window`], on the blocking pool when the table is big.
pub async fn cat_window(
    table: Arc<CatTable>,
    api: String,
    query: CatQuery,
) -> Result<CatWindow, QueryError> {
    if table.len() <= INLINE_ROWS {
        return table.window(&api, &query);
    }
    tokio::task::spawn_blocking(move || table.window(&api, &query))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "cat window task failed");
            QueryError::BadRequest("internal error while reading the table".to_owned())
        })?
}

// ---- parsing ----

struct Builder {
    columns: Vec<String>,
    data: Vec<u8>,
    ends: Vec<u32>,
    rows: usize,
    capped: bool,
}

impl Builder {
    fn push_cell(&mut self, val: &Val<'_>) {
        let text = val.text();
        let text = text.as_deref().unwrap_or("");
        if text.as_bytes().contains(&SEP) {
            self.data
                .extend(text.bytes().map(|b| if b == SEP { b' ' } else { b }));
        } else {
            self.data.extend_from_slice(text.as_bytes());
        }
        self.ends.push(self.data.len() as u32);
        self.data.push(SEP);
    }
}

struct ArraySeed<'s>(&'s mut Builder);

impl<'de> DeserializeSeed<'de> for ArraySeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for ArraySeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of row objects")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(RowSeed(&mut *self.0))?.is_some() {}
        Ok(())
    }
}

struct RowSeed<'s>(&'s mut Builder);

impl<'de> DeserializeSeed<'de> for RowSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for RowSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a row object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let b = self.0;
        if b.rows >= row_cap() || b.data.len() > (u32::MAX as usize) - (16 << 20) {
            // Stops the whole parse; the caller treats it as a truncated table.
            b.capped = true;
            return Err(A::Error::custom("row cap reached"));
        }
        if b.columns.is_empty() {
            // The first row defines the columns, in the order ES sent them.
            let mut first: Vec<(String, Val<'de>)> = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                first.push((key, map.next_value::<Val<'de>>()?));
            }
            for (key, val) in first {
                b.columns.push(key);
                b.push_cell(&val);
            }
            b.rows += usize::from(!b.columns.is_empty());
            return Ok(());
        }
        let n = b.columns.len();
        let mut cells: Vec<Val<'de>> = (0..n).map(|_| Val::Null).collect();
        let mut expected = 0usize;
        loop {
            let key = map.next_key_seed(KeySeed {
                columns: &b.columns,
                expected,
            })?;
            let Some(slot) = key else { break };
            match slot {
                Some(i) => {
                    cells[i] = map.next_value::<Val<'de>>()?;
                    expected = i + 1;
                }
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        for val in &cells {
            b.push_cell(val);
        }
        b.rows += 1;
        Ok(())
    }
}

/// Maps a key to its column without allocating; `None` for keys outside the first row's.
struct KeySeed<'c> {
    columns: &'c [String],
    expected: usize,
}

impl<'de> DeserializeSeed<'de> for KeySeed<'_> {
    type Value = Option<usize>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Option<usize>, D::Error> {
        d.deserialize_str(self)
    }
}

impl Visitor<'_> for KeySeed<'_> {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string key")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        if self.columns.get(self.expected).is_some_and(|c| c == v) {
            return Ok(Some(self.expected));
        }
        Ok(self.columns.iter().position(|c| c == v))
    }
}

/// How the values of a column compare when it is sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColKind {
    Text,
    /// Plain numbers.
    Number,
    /// Numbers with a unit of one family: sizes (`1.2gb`), durations (`3.5m`), percents.
    Quantity,
    /// IPv4 addresses.
    Ip,
    /// Dotted versions (`8.13.4`), in a column named `version`.
    Version,
}

/// The factor to bytes or milliseconds of a unit, with its family (0 = sizes, 1 = durations).
fn unit_factor(unit: &str) -> Option<(f64, u8)> {
    let u = unit.to_ascii_lowercase();
    Some(match u.as_str() {
        "b" => (1.0, 0),
        "kb" => (1e3, 0),
        "mb" => (1e6, 0),
        "gb" => (1e9, 0),
        "tb" => (1e12, 0),
        "pb" => (1e15, 0),
        "nanos" => (1e-6, 1),
        "micros" => (1e-3, 1),
        "ms" => (1.0, 1),
        "s" => (1e3, 1),
        "m" => (6e4, 1),
        "h" => (3.6e6, 1),
        "d" => (8.64e7, 1),
        _ => return None,
    })
}

/// A number with a size or duration unit (`999mb`, `3.5m`) or a percent sign, as (value in the
/// base unit, family); a plain number has family 255 (fits any family).
fn parse_quantity(s: &str) -> Option<(f64, u8)> {
    if let Some(n) = parse_number(s) {
        return Some((n, 255));
    }
    let pos = s.find(|c: char| c.is_ascii_alphabetic() || c == '%')?;
    let (num, unit) = s.split_at(pos);
    let n = parse_number(num)?;
    if unit == "%" {
        return Some((n, 254));
    }
    let (factor, family) = unit_factor(unit)?;
    Some((n * factor, family))
}

fn parse_version(s: &str) -> Option<[f64; 4]> {
    let head = s.split(['-', '+']).next()?;
    let mut out = [0.0; 4];
    let mut n = 0;
    for (i, part) in head.split('.').enumerate() {
        let v: u32 = part.parse().ok()?;
        if let Some(slot) = out.get_mut(i) {
            *slot = f64::from(v);
        }
        n = i + 1;
    }
    (n >= 2).then_some(out)
}

/// The sort key of a cell, or `None` for a missing or unparsable one (sorted last).
fn sort_key(kind: ColKind, cell: &str) -> Option<[f64; 4]> {
    match kind {
        ColKind::Text => None,
        ColKind::Number => parse_number(cell).map(|v| [v, 0.0, 0.0, 0.0]),
        ColKind::Quantity => parse_quantity(cell).map(|(v, _)| [v, 0.0, 0.0, 0.0]),
        ColKind::Ip => cell
            .parse::<std::net::Ipv4Addr>()
            .ok()
            .map(|ip| ip.octets().map(f64::from)),
        ColKind::Version => parse_version(cell),
    }
}

fn detect_kinds(table: &CatTable) -> Vec<ColKind> {
    (0..table.columns.len())
        .map(|c| {
            let name = table.columns[c].to_ascii_lowercase();
            let (mut seen, mut number, mut quantity, mut ip, mut version) =
                (false, true, true, true, true);
            let mut family: Option<u8> = None;
            for r in 0..table.rows {
                let cell = table.cell(r, c);
                if cell.is_empty() || cell == "-" {
                    continue;
                }
                seen = true;
                number &= parse_number(cell).is_some();
                ip &= cell.parse::<std::net::Ipv4Addr>().is_ok();
                version &= parse_version(cell).is_some();
                match parse_quantity(cell) {
                    Some((_, 255)) => {}
                    Some((_, f)) => {
                        if family.is_some_and(|x| x != f) {
                            quantity = false;
                        }
                        family = Some(f);
                    }
                    None => quantity = false,
                }
                if !(number || quantity || ip || version) {
                    break;
                }
            }
            if !seen {
                ColKind::Text
            } else if version
                && (name == "version" || name.ends_with(".version") || name.ends_with("_version"))
            {
                // `8.13` also reads as a number: a column called version is compared part by part.
                ColKind::Version
            } else if number {
                ColKind::Number
            } else if quantity {
                ColKind::Quantity
            } else if ip {
                ColKind::Ip
            } else {
                ColKind::Text
            }
        })
        .collect()
}

fn detect_numeric(kinds: &[ColKind]) -> Vec<bool> {
    kinds
        .iter()
        .map(|k| matches!(k, ColKind::Number | ColKind::Quantity))
        .collect()
}

/// Parses a `_cat?format=json` body into a table. CPU-bound: call from the blocking pool.
pub fn parse_table(body: &[u8], taken_at: i64) -> Result<CatTable, EsError> {
    let mut builder = Builder {
        columns: Vec::new(),
        data: Vec::with_capacity(body.len() / 2),
        ends: Vec::new(),
        rows: 0,
        capped: false,
    };
    let mut de = serde_json::Deserializer::from_slice(body);
    let result = ArraySeed(&mut builder).deserialize(&mut de);
    match result {
        Ok(()) => de
            .end()
            .map_err(|e| EsError::Invalid(format!("cannot parse _cat response: {e}")))?,
        Err(_) if builder.capped => {}
        Err(e) => return Err(EsError::Invalid(format!("cannot parse _cat response: {e}"))),
    }
    builder.data.shrink_to_fit();
    builder.ends.shrink_to_fit();
    let mut table = CatTable {
        numeric: Vec::new(),
        kinds: Vec::new(),
        columns: builder.columns,
        rows: builder.rows,
        data: builder.data,
        ends: builder.ends,
        truncated: builder.capped,
        taken_at,
        order: Mutex::new(None),
    };
    table.kinds = detect_kinds(&table);
    table.numeric = detect_numeric(&table.kinds);
    Ok(table)
}

// ---- fetch and cache ----

/// Fetches and parses one `_cat` API (no caching).
pub async fn fetch_cat(
    client: &EsClient,
    auth: &BasicAuth,
    api: &str,
    h: Option<&str>,
) -> Result<CatTable, EsError> {
    fetch_cat_with(client, auth, api, h, None).await
}

/// [`fetch_cat`] with the `active_only` flag (see [`cat_path_with`]).
pub async fn fetch_cat_with(
    client: &EsClient,
    auth: &BasicAuth,
    api: &str,
    h: Option<&str>,
    active_only: Option<bool>,
) -> Result<CatTable, EsError> {
    let path = cat_path_with(api, h, active_only).map_err(|e| EsError::Config(e.to_string()))?;
    let raw = client.get_raw(auth, &path).await?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let body = raw.decode(max)?;
        parse_table(&body, taken_at)
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "cat parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })?
}

#[derive(Default)]
struct State {
    /// The table, when its fetch finished, and the entry's generation at the start of that fetch.
    table: Option<(Arc<CatTable>, Instant, u64)>,
    error: Option<(EsError, Instant)>,
}

struct Entry {
    state: tokio::sync::Mutex<State>,
    last_used_ms: AtomicU64,
    /// Estimated size of the cached table (0 while there is none).
    bytes: AtomicUsize,
    /// A copy of `state.table` that can be read while a fetch holds the state lock.
    published: Mutex<Option<(Arc<CatTable>, Instant, u64)>>,
    /// Bumped by [`CatCache::invalidate_cluster`]: a table of an older generation is never served,
    /// stale or not.
    generation: AtomicU64,
    /// A background refresh is queued or running.
    refreshing: AtomicBool,
    /// The last refresh failed and none has succeeded since.
    failing: AtomicBool,
}

/// (cluster, user, api, `h`, `active_only` requested as true).
type Key = (String, String, String, String, bool);

/// A table and how current it is ([`CatCache::get_swr`]).
pub struct CatServed {
    pub table: Arc<CatTable>,
    pub state: crate::cache::DataState,
}

/// Clears the `refreshing` flag of an entry when its background task ends (also when aborted).
struct RefreshGuard(Arc<Entry>);

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        self.0.refreshing.store(false, Ordering::Release);
    }
}

/// A background refresh of a table that takes longer than this is abandoned.
const BACKGROUND_CAP: Duration = Duration::from_secs(120);

/// Short-TTL cache of cat tables per (cluster, user, api, `h`), with single-flight: callers that
/// arrive while a fetch is running wait for it and share its result. With a hard limit
/// ([`CatCache::with_max_stale`]) [`CatCache::get_swr`] serves a table past its TTL at once while
/// one background task refreshes it.
pub struct CatCache {
    ttl: Duration,
    /// Tables older than this are never served by [`CatCache::get_swr`]; zero = no stale serving.
    max_stale: Duration,
    max_bytes: usize,
    max_per_user: usize,
    epoch: Instant,
    entries: Mutex<HashMap<Key, Arc<Entry>>>,
    stale_served: AtomicU64,
    background_refreshes: AtomicU64,
    refresh_failures: AtomicU64,
    waited: AtomicU64,
    last_failure: Mutex<Option<(String, Instant)>>,
}

impl Default for CatCache {
    fn default() -> Self {
        Self::new(DEFAULT_TTL)
    }
}

impl CatCache {
    pub fn new(ttl: Duration) -> Self {
        Self::with_limits(ttl, DEFAULT_MAX_BYTES, DEFAULT_MAX_PER_USER)
    }

    /// A cache that holds at most `max_bytes` of tables in total (estimated by
    /// [`CatTable::byte_size`]) and at most `max_per_user` entries per cluster and account; the
    /// least recently used entries are dropped first when a fetch pushes it over.
    pub fn with_limits(ttl: Duration, max_bytes: usize, max_per_user: usize) -> Self {
        Self {
            ttl,
            max_stale: Duration::ZERO,
            max_bytes,
            max_per_user: max_per_user.max(1),
            epoch: Instant::now(),
            entries: Mutex::new(HashMap::new()),
            stale_served: AtomicU64::new(0),
            background_refreshes: AtomicU64::new(0),
            refresh_failures: AtomicU64::new(0),
            waited: AtomicU64::new(0),
            last_failure: Mutex::new(None),
        }
    }

    /// Allows [`CatCache::get_swr`] to serve a table up to `max_stale` old (zero: never stale).
    pub fn with_max_stale(mut self, max_stale: Duration) -> Self {
        self.max_stale = if max_stale.is_zero() {
            Duration::ZERO
        } else {
            max_stale.max(self.ttl)
        };
        self
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn key(
        cluster: &str,
        user_key: &str,
        api: &str,
        h: Option<&str>,
        active_only: Option<bool>,
    ) -> Key {
        (
            cluster.to_owned(),
            user_key.to_owned(),
            api.to_owned(),
            h.unwrap_or("").to_owned(),
            active_only == Some(true),
        )
    }

    fn entry(&self, key: &Key) -> Arc<Entry> {
        let now = self.now_ms();
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Self::evict(&mut map, now);
        let entry = map.entry(key.clone()).or_insert_with(|| {
            Arc::new(Entry {
                state: tokio::sync::Mutex::new(State::default()),
                last_used_ms: AtomicU64::new(now),
                bytes: AtomicUsize::new(0),
                published: Mutex::new(None),
                generation: AtomicU64::new(0),
                refreshing: AtomicBool::new(false),
                failing: AtomicBool::new(false),
            })
        });
        entry.last_used_ms.store(now, Ordering::Relaxed);
        Arc::clone(entry)
    }

    /// The table for `api`, fetched when the cached one is older than the TTL. `user_key` must
    /// separate users (it includes a hash of the password); the in-flight cap of `client` applies.
    pub async fn get(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        api: &str,
        h: Option<&str>,
    ) -> Result<Arc<CatTable>, EsError> {
        self.get_with(client, auth, cluster, user_key, api, h, None)
            .await
    }

    /// [`CatCache::get`] with the `active_only` flag of `_cat/recovery`; it is part of the key.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_with(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        api: &str,
        h: Option<&str>,
        active_only: Option<bool>,
    ) -> Result<Arc<CatTable>, EsError> {
        // Validates the api, `h`, and `active_only` before any caching.
        cat_path_with(api, h, active_only).map_err(|e| EsError::Config(e.to_string()))?;
        let key = Self::key(cluster, user_key, api, h, active_only);
        let entry = self.entry(&key);
        self.load(&key, &entry, client, auth, api, h, active_only)
            .await
    }

    /// Like [`CatCache::get_with`], but a table past its TTL and younger than the hard limit is
    /// answered at once while one background task refreshes it (the task owns a copy of `auth`
    /// and the background form of `client`, and stores nothing else). A read waits for a fetch
    /// only when nothing servable is held: the first load, after a change
    /// ([`CatCache::invalidate_cluster`]), past the hard limit, or with the limit off.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_swr(
        self: &Arc<Self>,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        api: &str,
        h: Option<&str>,
        active_only: Option<bool>,
    ) -> Result<CatServed, EsError> {
        use crate::cache::DataState;
        cat_path_with(api, h, active_only).map_err(|e| EsError::Config(e.to_string()))?;
        let key = Self::key(cluster, user_key, api, h, active_only);
        let entry = self.entry(&key);
        let held = entry
            .published
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some((table, at, generation)) = held
            && generation == entry.generation.load(Ordering::Acquire)
        {
            let age = at.elapsed();
            let failing = entry.failing.load(Ordering::Acquire);
            let unreachable_or = |otherwise| {
                if failing {
                    DataState::Unreachable
                } else {
                    otherwise
                }
            };
            if age < self.ttl {
                ap_debug::note_cache("hit");
                return Ok(CatServed {
                    table,
                    state: unreachable_or(DataState::Fresh),
                });
            }
            if !self.max_stale.is_zero() && age < self.max_stale {
                self.stale_served.fetch_add(1, Ordering::Relaxed);
                ap_debug::note_cache("stale");
                self.start_background(&key, &entry, client, auth, api, h, active_only);
                return Ok(CatServed {
                    table,
                    state: unreachable_or(DataState::Refreshing),
                });
            }
        }
        self.waited.fetch_add(1, Ordering::Relaxed);
        let table = self
            .load(&key, &entry, client, auth, api, h, active_only)
            .await?;
        let state = if entry.failing.load(Ordering::Acquire) {
            DataState::Unreachable
        } else {
            DataState::Fresh
        };
        Ok(CatServed { table, state })
    }

    #[allow(clippy::too_many_arguments)]
    fn start_background(
        self: &Arc<Self>,
        key: &Key,
        entry: &Arc<Entry>,
        client: &EsClient,
        auth: &BasicAuth,
        api: &str,
        h: Option<&str>,
        active_only: Option<bool>,
    ) {
        if entry.refreshing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.background_refreshes.fetch_add(1, Ordering::Relaxed);
        let guard = RefreshGuard(Arc::clone(entry));
        let (cache, entry, key) = (Arc::clone(self), Arc::clone(entry), key.clone());
        let (client, auth) = (client.scoped(true), auth.clone());
        let (api, h) = (api.to_owned(), h.map(str::to_owned));
        tokio::spawn(ap_debug::with_current(async move {
            let _guard = guard;
            let run = cache.load(
                &key,
                &entry,
                &client,
                &auth,
                &api,
                h.as_deref(),
                active_only,
            );
            if tokio::time::timeout(BACKGROUND_CAP, run).await.is_err() {
                cache.note_failure("timeout");
                entry.failing.store(true, Ordering::Release);
            }
        }));
    }

    fn note_failure(&self, category: &str) {
        self.refresh_failures.fetch_add(1, Ordering::Relaxed);
        *self.last_failure.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((category.to_owned(), Instant::now()));
    }

    /// Single-flight fetch: holds the entry's lock across the fetch, the others queue here and
    /// find a fresh table (or the shared error) when they get in.
    #[allow(clippy::too_many_arguments)]
    async fn load(
        &self,
        key: &Key,
        entry: &Arc<Entry>,
        client: &EsClient,
        auth: &BasicAuth,
        api: &str,
        h: Option<&str>,
        active_only: Option<bool>,
    ) -> Result<Arc<CatTable>, EsError> {
        let waited = ap_debug::on().then(std::time::Instant::now);
        let mut state = entry.state.lock().await;
        let generation = entry.generation.load(Ordering::Acquire);
        if let Some((table, at, table_gen)) = &state.table
            && at.elapsed() < self.ttl
            && *table_gen == generation
        {
            ap_debug::note_cache(crate::debug::cache_outcome(waited));
            return Ok(Arc::clone(table));
        }
        // While an old table is kept for stale serving, a failure is retried at the TTL pace.
        let error_ttl = if state.table.is_some() {
            self.ttl.max(ERROR_TTL)
        } else {
            ERROR_TTL
        };
        if let Some((error, at)) = &state.error
            && at.elapsed() < error_ttl
        {
            ap_debug::note_cache("coalesced_error");
            return Err(error.clone());
        }
        ap_debug::note_cache("refreshed");
        match fetch_cat_with(client, auth, api, h, active_only).await {
            Ok(table) => {
                let table = Arc::new(table);
                let held = (Arc::clone(&table), Instant::now(), generation);
                *entry.published.lock().unwrap_or_else(|e| e.into_inner()) = Some(held.clone());
                state.table = Some(held);
                state.error = None;
                entry.failing.store(false, Ordering::Release);
                entry.bytes.store(table.byte_size(), Ordering::Relaxed);
                self.enforce_limits(key, entry);
                Ok(table)
            }
            Err(error) => {
                self.note_failure(&crate::cache::failure_category(&error));
                if error.allows_stale() && !self.max_stale.is_zero() && state.table.is_some() {
                    // The cluster is down or overloaded: keep the old table for stale serving
                    // (it ages out at the hard limit) and say so.
                    entry.failing.store(true, Ordering::Release);
                } else {
                    // Never serve another user's or an old table after a refusal.
                    state.table = None;
                    *entry.published.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    entry.bytes.store(0, Ordering::Relaxed);
                    entry.failing.store(false, Ordering::Release);
                }
                state.error = Some((error.clone(), Instant::now()));
                Err(error)
            }
        }
    }

    /// Marks every table of `cluster` (all accounts) as predating a change: none is served
    /// again, stale or not, and the next read fetches. Call after a mutation.
    pub fn invalidate_cluster(&self, cluster: &str) {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        for (key, entry) in map.iter() {
            if key.0 == cluster {
                entry.generation.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    /// What the stale-while-revalidate path did so far (Diagnostics).
    pub fn counters(&self) -> crate::cache::SwrCounters {
        crate::cache::SwrCounters {
            stale_served: self.stale_served.load(Ordering::Relaxed),
            background_refreshes: self.background_refreshes.load(Ordering::Relaxed),
            refresh_failures: self.refresh_failures.load(Ordering::Relaxed),
            waited: self.waited.load(Ordering::Relaxed),
            last_failure: self
                .last_failure
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|(category, at)| crate::cache::RefreshFailure {
                    category: category.clone(),
                    age_secs: at.elapsed().as_secs(),
                }),
        }
    }

    /// Brings the cache back under its caps after `key` stored a table: first the entries of
    /// that account (cluster and user), then the total bytes, least recently used first. The
    /// entry just stored is dropped last (only when it alone is over the byte cap, in which
    /// case the caller still gets its table but it is not kept). Readers that still hold a
    /// dropped table keep it until they are done.
    fn enforce_limits(&self, key: &Key, own: &Arc<Entry>) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let same_user = |k: &Key| k.0 == key.0 && k.1 == key.1;
        let oldest = |map: &HashMap<Key, Arc<Entry>>, user_only: bool| {
            map.iter()
                .filter(|(k, e)| !Arc::ptr_eq(e, own) && (!user_only || same_user(k)))
                .min_by_key(|(_, e)| e.last_used_ms.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
        };
        while map.keys().filter(|k| same_user(k)).count() > self.max_per_user {
            match oldest(&map, true) {
                Some(k) => map.remove(&k),
                None => break,
            };
        }
        let total = |map: &HashMap<Key, Arc<Entry>>| -> usize {
            map.values().map(|e| e.bytes.load(Ordering::Relaxed)).sum()
        };
        while total(&map) > self.max_bytes {
            match oldest(&map, false) {
                Some(k) => map.remove(&k),
                None => {
                    map.remove(key);
                    break;
                }
            };
        }
    }

    /// Estimated bytes of all cached tables (what the byte cap is checked against).
    pub fn bytes(&self) -> usize {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.values().map(|e| e.bytes.load(Ordering::Relaxed)).sum()
    }

    fn evict(map: &mut HashMap<Key, Arc<Entry>>, now_ms: u64) {
        let idle = IDLE_AFTER.as_millis() as u64;
        map.retain(|_, e| {
            // A locked entry is being fetched or read: keep it.
            now_ms.saturating_sub(e.last_used_ms.load(Ordering::Relaxed)) < idle
                || e.state.try_lock().is_err()
        });
        while map.len() >= MAX_ENTRIES {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, e)| e.last_used_ms.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
    }

    /// Drops idle tables (for a periodic sweeper); returns how many entries were dropped.
    pub fn sweep(&self) -> usize {
        let now = self.now_ms();
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        let idle = IDLE_AFTER.as_millis() as u64;
        map.retain(|_, e| {
            now.saturating_sub(e.last_used_ms.load(Ordering::Relaxed)) < idle
                || e.state.try_lock().is_err()
        });
        before - map.len()
    }

    /// Number of cached entries.
    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(json: &str) -> CatTable {
        parse_table(json.as_bytes(), 1_700_000_000_000).expect("parse")
    }

    const SAMPLE: &str = r#"[
        {"name":"beta","n":"10","size":"2000","role":"dim"},
        {"name":"Alpha","n":"9","size":"-","role":"-"},
        {"name":"gamma","n":"100","size":"5","role":null},
        {"name":"alpha2","n":"9","size":"7","role":"d"}
    ]"#;

    fn q(f: impl FnOnce(&mut CatQuery)) -> CatQuery {
        let mut query = CatQuery::default();
        f(&mut query);
        query
    }

    fn names(w: &CatWindow) -> Vec<&str> {
        w.rows.iter().map(|r| r[0].as_str()).collect()
    }

    #[test]
    fn allowlist_and_h() {
        assert_eq!(
            cat_path("shards", None).unwrap(),
            "/_cat/shards?format=json&bytes=b"
        );
        assert!(
            cat_path("indices", None)
                .unwrap()
                .contains("expand_wildcards=all")
        );
        assert!(
            cat_path("shards", Some("index,node,docs.*"))
                .unwrap()
                .ends_with("&h=index,node,docs.*")
        );
        for bad in [
            "_all",
            "nope",
            "../x",
            "indices/foo",
            "ml/trained_models",
            "",
            "master?x=1",
        ] {
            assert!(cat_path(bad, None).is_err(), "{bad}");
        }
        for bad in ["a&b=c", "a b", "a;b", "%41", "é"] {
            assert!(cat_path("shards", Some(bad)).is_err(), "{bad}");
        }
        assert!(cat_path("shards", Some(&"a".repeat(513))).is_err());
        assert!(cat_path("shards", Some("")).is_ok());
    }

    #[test]
    fn parses_columns_numeric_and_missing() {
        let t = table(SAMPLE);
        assert_eq!(t.columns(), ["name", "n", "size", "role"]);
        assert_eq!(t.len(), 4);
        assert_eq!(t.numeric, [false, true, true, false]);
        assert_eq!(t.cell(2, 3), "");
        assert_eq!(t.cell(1, 2), "-");
        assert!(!t.truncated);
    }

    #[test]
    fn key_order_and_missing_keys_are_tolerated() {
        let t = table(r#"[{"a":"1","b":"2"},{"b":"x","a":"y","zz":"ignored"},{"a":"only"}]"#);
        assert_eq!(t.columns(), ["a", "b"]);
        assert_eq!((t.cell(1, 0), t.cell(1, 1)), ("y", "x"));
        assert_eq!((t.cell(2, 0), t.cell(2, 1)), ("only", ""));
    }

    #[test]
    fn empty_and_garbage() {
        let t = table("[]");
        assert!(t.is_empty() && t.columns().is_empty());
        let w = t
            .window("x", &q(|c| c.sort = Some("whatever".into())))
            .unwrap();
        assert_eq!((w.total, w.matched, w.rows.len()), (0, 0, 0));
        assert!(parse_table(b"{}", 0).is_err());
        assert!(parse_table(br#"[{"a":"1"}"#, 0).is_err());
        assert!(parse_table(br#"[] x"#, 0).is_err());
    }

    #[test]
    fn paging_and_default_order() {
        let t = table(SAMPLE);
        let w = t
            .window(
                "x",
                &q(|c| {
                    c.offset = Some(1);
                    c.limit = Some(2);
                }),
            )
            .unwrap();
        assert_eq!(names(&w), ["Alpha", "gamma"]);
        assert_eq!((w.total, w.matched, w.offset), (4, 4, 1));
        let w = t.window("x", &q(|c| c.offset = Some(99))).unwrap();
        assert!(w.rows.is_empty() && w.matched == 4);
        assert!(w.columns[1].numeric);
    }

    #[test]
    fn numeric_sort_is_numeric_and_stable() {
        let t = table(SAMPLE);
        let w = t.window("x", &q(|c| c.sort = Some("n".into()))).unwrap();
        // 9 (Alpha), 9 (alpha2) keep the original order, then 10, 100.
        assert_eq!(names(&w), ["Alpha", "alpha2", "beta", "gamma"]);
        let w = t
            .window(
                "x",
                &q(|c| {
                    c.sort = Some("n".into());
                    c.dir = Some("desc".into());
                }),
            )
            .unwrap();
        assert_eq!(names(&w), ["gamma", "beta", "Alpha", "alpha2"]);
    }

    #[test]
    fn sizes_durations_ips_and_versions_sort_by_value() {
        let t = table(
            r#"[
            {"name":"a","size":"999mb","age":"1.5m","ip":"10.0.0.10","version":"8.13.4","pct":"9%","n":"10"},
            {"name":"b","size":"1gb","age":"500ms","ip":"10.0.0.2","version":"8.9.0","pct":"100%","n":"2"},
            {"name":"c","size":"12kb","age":"2h","ip":"9.1.1.1","version":"9.0.0","pct":"25%","n":"1"},
            {"name":"d","size":"-","age":"-","ip":"-","version":"-","pct":"-","n":"3"}
        ]"#,
        );
        let sorted = |col: &str, dir: &str| {
            let w = t
                .window(
                    "x",
                    &q(|c| {
                        c.sort = Some(col.into());
                        c.dir = Some(dir.into());
                    }),
                )
                .unwrap();
            names(&w).join("")
        };
        // Missing values (d) are last in both directions.
        assert_eq!(sorted("size", "asc"), "cabd");
        assert_eq!(sorted("size", "desc"), "bacd");
        assert_eq!(sorted("age", "asc"), "bacd");
        assert_eq!(sorted("ip", "asc"), "cbad");
        assert_eq!(sorted("version", "asc"), "bacd");
        assert_eq!(sorted("version", "desc"), "cabd");
        assert_eq!(sorted("pct", "asc"), "acbd");
        assert_eq!(sorted("n", "asc"), "cbda");
    }

    #[test]
    fn missing_sorts_last_in_both_directions() {
        let t = table(SAMPLE);
        for dir in ["asc", "desc"] {
            let w = t
                .window(
                    "x",
                    &q(|c| {
                        c.sort = Some("size".into());
                        c.dir = Some(dir.into());
                    }),
                )
                .unwrap();
            assert_eq!(names(&w).last(), Some(&"Alpha"), "{dir}");
        }
        let w = t.window("x", &q(|c| c.sort = Some("role".into()))).unwrap();
        assert_eq!(names(&w), ["alpha2", "beta", "Alpha", "gamma"]);
    }

    #[test]
    fn string_sort_is_case_insensitive() {
        let t = table(SAMPLE);
        let w = t.window("x", &q(|c| c.sort = Some("name".into()))).unwrap();
        assert_eq!(names(&w), ["Alpha", "alpha2", "beta", "gamma"]);
    }

    #[test]
    fn search_is_a_case_insensitive_substring_over_all_cells() {
        let t = table(SAMPLE);
        let w = t.window("x", &q(|c| c.q = Some("ALPHA".into()))).unwrap();
        assert_eq!(names(&w), ["Alpha", "alpha2"]);
        assert_eq!((w.total, w.matched), (4, 2));
        // A cell other than the first, and a hit at the very end of the data.
        let w = t.window("x", &q(|c| c.q = Some("dim".into()))).unwrap();
        assert_eq!(names(&w), ["beta"]);
        let w = t.window("x", &q(|c| c.q = Some("2000".into()))).unwrap();
        assert_eq!(names(&w), ["beta"]);
        // Never across cells: "beta" ends in "a", the next cell starts with "1".
        let w = t.window("x", &q(|c| c.q = Some("a10".into()))).unwrap();
        assert_eq!(w.matched, 0);
        // Search plus sort plus paging.
        let w = t
            .window(
                "x",
                &q(|c| {
                    c.q = Some("a".into());
                    c.sort = Some("n".into());
                    c.dir = Some("desc".into());
                    c.limit = Some(2);
                }),
            )
            .unwrap();
        assert_eq!(names(&w), ["gamma", "beta"]);
        assert_eq!(w.matched, 4);
        // Unicode needle.
        let t = table(r#"[{"a":"Zürich"},{"a":"x"}]"#);
        let w = t.window("x", &q(|c| c.q = Some("ZÜR".into()))).unwrap();
        assert_eq!(w.matched, 1);
    }

    #[test]
    fn bad_params() {
        let t = table(SAMPLE);
        assert!(t.window("x", &q(|c| c.sort = Some("nope".into()))).is_err());
        assert!(
            t.window("x", &q(|c| c.dir = Some("sideways".into())))
                .is_err()
        );
        assert!(
            t.window("x", &q(|c| c.q = Some("a\u{1f}b".into())))
                .is_err()
        );
        let w = t.window("x", &q(|c| c.limit = Some(1_000_000))).unwrap();
        assert_eq!(w.rows.len(), 4);
    }

    #[test]
    fn row_cap_truncates() {
        let mut json = String::from("[");
        for i in 0..(row_cap() + 10) {
            if i > 0 {
                json.push(',');
            }
            json.push_str(&format!(r#"{{"i":"{i}"}}"#));
        }
        json.push(']');
        let t = table(&json);
        assert_eq!(t.len(), row_cap());
        assert!(t.truncated);
        let w = t.window("x", &q(|c| c.sort = Some("i".into()))).unwrap();
        assert!(w.truncated && w.total as usize == row_cap());
    }

    #[test]
    fn a_shards_table_is_compact() {
        let mut json = String::from("[");
        for i in 0..row_cap() {
            if i > 0 {
                json.push(',');
            }
            json.push_str(&format!(
                r#"{{"index":"logs-app-{}-2026.10.{:02}","shard":"{}","prirep":"p","state":"STARTED","docs":"{}","store":"{}","dataset":"{}","ip":"10.0.{}.{}","node":"es-hot-{:03}"}}"#,
                i % 5000, i % 28, i % 3, i * 7, i * 1013, i * 1013, i % 200, i % 250, i % 200
            ));
        }
        json.push(']');
        let t = table(&json);
        let per_row = t.approx_bytes() / t.len();
        eprintln!(
            "{} rows, {} bytes, {per_row} bytes per row",
            t.len(),
            t.approx_bytes()
        );
        // Far below one allocation per cell (9 cells x 40 bytes).
        assert!(per_row < 160, "{per_row}");
    }

    #[test]
    fn separator_in_cell_is_replaced() {
        let t = table("[{\"a\":\"x\\u001fy\",\"b\":\"z\"}]");
        assert_eq!(t.cell(0, 0), "x y");
        assert_eq!(t.cell(0, 1), "z");
    }

    #[test]
    fn broken_cat_answers_never_panic() {
        let bytes = SAMPLE.as_bytes();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut inputs: Vec<Vec<u8>> = (0..bytes.len()).map(|c| bytes[..c].to_vec()).collect();
        for _ in 0..500 {
            let mut m = bytes.to_vec();
            for _ in 0..=(next() % 3) {
                let at = (next() as usize) % m.len();
                m[at] = (next() & 0xff) as u8;
            }
            inputs.push(m);
        }
        inputs.push(b"[[1,2],[3]]".to_vec());
        inputs.push(b"[{\"a\":{\"b\":1}}]".to_vec());
        inputs.push(b"[{\"a\":[1]}]".to_vec());
        inputs.push(b"[{},{}]".to_vec());
        inputs.push("[".repeat(100_000).into_bytes());
        for input in inputs {
            if let Ok(table) = parse_table(&input, 1) {
                // Whatever parsed must also be searchable and sortable.
                for q in ["", "a", "*", "\u{0}"] {
                    let query = CatQuery {
                        q: Some(q.to_owned()),
                        sort: table.columns().first().cloned(),
                        ..CatQuery::default()
                    };
                    let _ = table.window("x", &query);
                }
            }
        }
    }

    #[test]
    fn active_only_is_for_recovery_only() {
        assert_eq!(
            cat_path_with("recovery", None, Some(true)).unwrap(),
            "/_cat/recovery?format=json&bytes=b&active_only=true"
        );
        // `false` is the same request as no parameter.
        assert_eq!(
            cat_path_with("recovery", None, Some(false)).unwrap(),
            cat_path("recovery", None).unwrap()
        );
        assert_eq!(
            cat_path_with("recovery", Some("index,stage"), Some(true)).unwrap(),
            "/_cat/recovery?format=json&bytes=b&active_only=true&h=index,stage"
        );
        for api in CAT_APIS.iter().filter(|a| **a != "recovery") {
            assert!(cat_path_with(api, None, Some(true)).is_err(), "{api}");
            assert!(cat_path_with(api, None, Some(false)).is_err(), "{api}");
            assert!(cat_path_with(api, None, None).is_ok(), "{api}");
        }
    }

    #[test]
    fn cat_window_parameters_never_panic() {
        let t = table(SAMPLE);
        let nasty_numbers = [0u32, 1, 499, 500, 501, u32::MAX];
        for offset in nasty_numbers {
            for limit in nasty_numbers {
                for dir in [None, Some("asc"), Some("desc"), Some("up"), Some("")] {
                    for sort in [None, Some("name"), Some("n"), Some("nope"), Some("")] {
                        let query = CatQuery {
                            offset: Some(offset),
                            limit: Some(limit),
                            dir: dir.map(str::to_owned),
                            sort: sort.map(str::to_owned),
                            q: Some("é*[".to_owned()),
                            h: None,
                            active_only: None,
                        };
                        let _ = t.window("x", &query);
                    }
                }
            }
        }
        for h in [
            "",
            "a,b",
            "*",
            ",,,",
            &"a".repeat(513),
            "a b",
            "a\u{0}",
            "é",
            "a%2fb",
        ] {
            let _ = cat_path("shards", Some(h));
        }
        for api in ["", "..", "_all", "shards/../x", "shards?x=1", "SHARDS", "é"] {
            assert!(cat_path(api, None).is_err(), "{api:?}");
        }
    }
}
