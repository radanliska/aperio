//! Pure query functions over a [`ClusterSnapshot`]: `summary`, window queries for indices and
//! nodes, the shared filter (also used to resolve bulk operation targets), and ETags.
//!
//! The filter runs in storage order over pre-lowercased name arenas (no allocation per name), the
//! result is a boolean mask, and a window is then cut out of the cached sort permutation. The cost
//! of a window is one mask pass (only when a filter is set) plus a walk over the permutation until
//! `offset + limit` matches are seen.

use std::hash::Hasher;

use ap_api::{
    Counts, IndexFilter, IndexRow, IndexWindow, NodeRow, NodeWindow, Summary, Window, WindowQuery,
};
use memchr::memmem;
use rustc_hash::FxHasher;

use crate::search::{ExtraText, Terms, values_lower};
use crate::snapshot::ClusterSnapshot;
use crate::sort::{IndexSort, NodeSort, SortDir};
use crate::tables::{Health, ShardState, role, state_bit};

pub const DEFAULT_LIMIT: u32 = 200;
pub const MAX_LIMIT: u32 = 500;

/// A request the server answers with 400.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error("{0}")]
    BadRequest(String),
}

/// `GET summary`: counts come from the shard and index tables, health from `_cluster/health`.
///
/// `shards` counts every shard copy `_cat/shards` listed for an index of the index table (assigned
/// or not; a shard of an index the account cannot list is not counted); `primaries` counts the
/// primary copies among them.
pub fn summary(s: &ClusterSnapshot, refresh_interval_ms: u64) -> Summary {
    let c = s.shards.counts;
    Summary {
        version: s.version,
        taken_at: s.taken_at,
        refresh_interval_ms,
        cluster_name: s.cluster_name.clone(),
        es_version: s.es_version.clone(),
        insecure: s.insecure,
        health: s.health.clone(),
        store_bytes_primaries: s.indices.pri_store_total,
        store_bytes_total: s.indices.store_total,
        counts: Counts {
            indices: clamp(s.indices.len()),
            closed_indices: s.indices.closed_count,
            primaries: c.primaries,
            shards: c.total,
            nodes: clamp(s.nodes.len()),
            unassigned: c.unassigned,
            initializing: c.initializing,
            relocating: c.relocating,
        },
        limits: s.limits.to_option(),
    }
}

fn clamp(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

// ------------------------------------------------------------------ name matching

/// `q`: a case-insensitive substring, or a glob over the whole name when it contains `*`.
#[derive(Debug, Clone)]
pub(crate) enum NameMatcher {
    Any,
    Substring(Box<memmem::Finder<'static>>),
    Glob(Glob),
}

#[derive(Debug, Clone)]
pub(crate) struct Glob {
    /// Lowercased literal pieces between the `*`s (empty pieces dropped).
    parts: Vec<Vec<u8>>,
    anchored_start: bool,
    anchored_end: bool,
}

impl NameMatcher {
    pub(crate) fn new(q: Option<&str>) -> Self {
        let q = q.map(str::trim).unwrap_or("");
        if q.is_empty() {
            return Self::Any;
        }
        let q = q.to_lowercase();
        if !q.contains('*') {
            return Self::Substring(Box::new(memmem::Finder::new(q.as_bytes()).into_owned()));
        }
        let parts: Vec<Vec<u8>> = q
            .split('*')
            .filter(|p| !p.is_empty())
            .map(|p| p.as_bytes().to_vec())
            .collect();
        if parts.is_empty() {
            return Self::Any; // only stars
        }
        Self::Glob(Glob {
            parts,
            anchored_start: !q.starts_with('*'),
            anchored_end: !q.ends_with('*'),
        })
    }

    pub(crate) fn is_any(&self) -> bool {
        matches!(self, Self::Any)
    }

    /// `name` must already be lowercase.
    pub(crate) fn matches(&self, name: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Substring(f) => f.find(name.as_bytes()).is_some(),
            Self::Glob(g) => g.matches(name.as_bytes()),
        }
    }
}

impl Glob {
    fn matches(&self, name: &[u8]) -> bool {
        let mut rest = name;
        let last = self.parts.len() - 1;
        for (i, part) in self.parts.iter().enumerate() {
            let first = i == 0;
            if first && self.anchored_start {
                let Some(r) = rest.strip_prefix(part.as_slice()) else {
                    return false;
                };
                // A single anchored-both piece must consume everything.
                if last == 0 && self.anchored_end {
                    return r.is_empty();
                }
                rest = r;
            } else if i == last && self.anchored_end {
                // The final piece must be a suffix of what is left (and not overlap earlier ones,
                // which `rest` already guarantees).
                return rest.ends_with(part.as_slice());
            } else {
                match memmem::find(rest, part) {
                    Some(at) => rest = &rest[at + part.len()..],
                    None => return false,
                }
            }
        }
        true
    }
}

fn mask(len: usize, mut keep: impl FnMut(usize) -> bool) -> Vec<bool> {
    (0..len).map(&mut keep).collect()
}

// ------------------------------------------------------------------ filters

/// A validated node role filter (`role`, `role_mode`): a bit set over [`role`] bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoleFilter {
    wanted: u16,
    all: bool,
}

impl RoleFilter {
    /// `None` when no role is requested (an empty value counts as none).
    pub(crate) fn parse(
        role: Option<&str>,
        mode: Option<&str>,
    ) -> Result<Option<Self>, QueryError> {
        let all = match mode {
            None | Some("or") => false,
            Some("and") => true,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "unknown role_mode \"{other}\" (expected or, and)"
                )));
            }
        };
        let mut wanted = 0u16;
        for name in role.unwrap_or("").split(',').map(str::trim) {
            if name.is_empty() {
                continue;
            }
            wanted |= role::bit(name).ok_or_else(|| {
                QueryError::BadRequest(format!(
                    "unknown role \"{name}\" (expected hot, warm, cold, frozen, content, data, ingest, master, ml, transform, remote, voting_only, coordinating)"
                ))
            })?;
        }
        Ok((wanted != 0).then_some(Self { wanted, all }))
    }

    /// True when a node with these [`role_bits`] passes.
    pub(crate) fn accepts(self, bits: u16) -> bool {
        if self.all {
            bits & self.wanted == self.wanted
        } else {
            bits & self.wanted != 0
        }
    }
}

/// A validated node attribute filter (`attr=name:value,...`): values of one name are
/// alternatives, different names all have to match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttrFilter {
    groups: Vec<(String, Vec<String>)>,
}

impl AttrFilter {
    /// `None` when no attribute is requested (an empty value counts as none).
    pub(crate) fn parse(attr: Option<&str>) -> Result<Option<Self>, QueryError> {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for item in attr.unwrap_or("").split(',').map(str::trim) {
            if item.is_empty() {
                continue;
            }
            let (name, value) = item
                .split_once(':')
                .filter(|(n, _)| !n.is_empty())
                .ok_or_else(|| {
                    QueryError::BadRequest(format!(
                        "bad attr \"{item}\" (expected name:value, for example zone:dc1)"
                    ))
                })?;
            match groups.iter_mut().find(|(n, _)| n == name) {
                Some((_, values)) => values.push(value.to_owned()),
                None => groups.push((name.to_owned(), vec![value.to_owned()])),
            }
        }
        Ok((!groups.is_empty()).then_some(Self { groups }))
    }

    /// True when node `i` has, for every requested name, one of the requested values.
    pub(crate) fn accepts(&self, nodes: &crate::tables::NodeTable, i: usize) -> bool {
        self.groups.iter().all(|(name, values)| {
            nodes
                .attrs
                .get(i, name)
                .is_some_and(|v| values.iter().any(|w| w == v))
        })
    }
}

/// A validated index filter (`q`, `health`, `status`).
struct IndexMatcher {
    /// The free-text term: every word has to match some column of the row.
    terms: Terms,
    /// Bitset over [`Health`] codes; `None` = no health filter.
    health: Option<u8>,
    /// `(open, closed)` accepted; `None` = no status filter.
    status: Option<(bool, bool)>,
    /// Bitset of [`state_bit`]s: keep indices with a shard copy in any of them (per index, the
    /// matching indices keep all their shards); `None` = no shard-state filter.
    shard_states: Option<u8>,
}

/// Parses the `shard_state` list (unassigned, relocating, initializing, started).
pub(crate) fn parse_shard_states(value: Option<&str>) -> Result<Option<u8>, QueryError> {
    Ok(parse_list(value, |v| {
        if v.eq_ignore_ascii_case("unassigned") {
            Ok(state_bit(ShardState::Unassigned))
        } else if v.eq_ignore_ascii_case("relocating") {
            Ok(state_bit(ShardState::Relocating))
        } else if v.eq_ignore_ascii_case("initializing") {
            Ok(state_bit(ShardState::Initializing))
        } else if v.eq_ignore_ascii_case("started") {
            Ok(state_bit(ShardState::Started))
        } else {
            Err(format!(
                "invalid shard_state value {v:?} (use unassigned, relocating, initializing, started)"
            ))
        }
    })?
    .map(|bits| bits.into_iter().fold(0, |a, b| a | b)))
}

impl IndexMatcher {
    fn new(
        q: Option<&str>,
        health: Option<&str>,
        status: Option<&str>,
        shard_state: Option<&str>,
    ) -> Result<Self, QueryError> {
        Ok(Self {
            shard_states: parse_shard_states(shard_state)?,
            terms: Terms::new(q),
            health: parse_list(health, |v| {
                Health::parse(v)
                    .map(|h| 1u8 << (h as u8))
                    .ok_or_else(|| format!("invalid health value {v:?} (use green, yellow, red)"))
            })?
            .map(|bits| bits.into_iter().fold(0, |a, b| a | b)),
            status: parse_list(status, |v| {
                if v.eq_ignore_ascii_case("open") {
                    Ok((true, false))
                } else if v.eq_ignore_ascii_case("close") || v.eq_ignore_ascii_case("closed") {
                    Ok((false, true))
                } else {
                    Err(format!("invalid status value {v:?} (use open, close)"))
                }
            })?
            .map(|v| {
                v.into_iter()
                    .fold((false, false), |a, b| (a.0 | b.0, a.1 | b.1))
            }),
        })
    }

    fn is_empty(&self) -> bool {
        self.terms.is_any()
            && self.health.is_none()
            && self.status.is_none()
            && self.shard_states.is_none()
    }

    /// Keep-mask in storage order, or `None` when nothing is filtered. `rates` are the sampled
    /// rate columns of the screen; their figures are searched too (only for a row whose
    /// snapshot text did not match already).
    fn mask(
        &self,
        s: &ClusterSnapshot,
        rates: Option<&crate::rates::IndexRates>,
    ) -> Option<Vec<bool>> {
        if self.is_empty() {
            return None;
        }
        let t = &s.indices;
        let text = t.search_text();
        Some(mask(t.len(), |i| {
            if let Some((open, closed)) = self.status {
                let is_closed = t.closed[i];
                if (is_closed && !closed) || (!is_closed && !open) {
                    return false;
                }
            }
            if let Some(bits) = self.health {
                match t.health_of(i) {
                    Some(h) if bits & (1 << (h as u8)) != 0 => {}
                    _ => return false,
                }
            }
            if let Some(bits) = self.shard_states
                && s.shards.index_states.get(i).copied().unwrap_or(0) & bits == 0
            {
                return false;
            }
            self.terms.matches_with(text.get(i), || {
                let (indexing, search) = rates?.get(t.names.get(i))?;
                Some(values_lower(
                    &serde_json::json!({"indexing_per_s": indexing, "search_per_s": search}),
                ))
            })
        }))
    }
}

/// Parses a comma-separated list; `None` for absent or empty lists.
fn parse_list<T>(
    value: Option<&str>,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<Option<Vec<T>>, QueryError> {
    let Some(value) = value else { return Ok(None) };
    let items: Vec<T> = value
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| parse(v).map_err(QueryError::BadRequest))
        .collect::<Result<_, _>>()?;
    Ok((!items.is_empty()).then_some(items))
}

/// Names of the indices matching `filter`, in name order. Shares the filter code with
/// [`indices_window`]; stage 3 uses it to resolve bulk operation targets (count and names).
pub fn resolve_filter<'s>(
    s: &'s ClusterSnapshot,
    filter: &IndexFilter,
) -> Result<Vec<&'s str>, QueryError> {
    let matcher = IndexMatcher::new(
        filter.q.as_deref(),
        filter.health.as_deref(),
        filter.status.as_deref(),
        filter.shard_state.as_deref(),
    )?;
    let order = s.indices.sorted(IndexSort::Name, SortDir::Asc);
    let keep = matcher.mask(s, None);
    Ok(order
        .iter()
        .filter(|&&i| keep.as_ref().is_none_or(|m| m[i as usize]))
        .map(|&i| s.indices.name(i as usize))
        .collect())
}

/// Number of indices matching `filter` (no names materialized).
pub fn count_filter(s: &ClusterSnapshot, filter: &IndexFilter) -> Result<u32, QueryError> {
    let matcher = IndexMatcher::new(
        filter.q.as_deref(),
        filter.health.as_deref(),
        filter.status.as_deref(),
        filter.shard_state.as_deref(),
    )?;
    Ok(match matcher.mask(s, None) {
        None => clamp(s.indices.len()),
        Some(m) => clamp(m.iter().filter(|k| **k).count()),
    })
}

// ------------------------------------------------------------------ windows

struct Paging {
    offset: u32,
    limit: u32,
    dir: SortDir,
}

impl Paging {
    fn new(q: &WindowQuery) -> Result<Self, QueryError> {
        Ok(Self {
            offset: q.offset.unwrap_or(0),
            limit: q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT),
            dir: SortDir::parse(q.dir.as_deref())?,
        })
    }
}

/// Cuts `[offset, offset + limit)` out of the filtered permutation; returns the row ids and the
/// number of rows that matched the filter.
fn cut(perm: &[u32], keep: Option<&[bool]>, offset: u32, limit: u32) -> (Vec<u32>, u32) {
    let (offset, limit) = (offset as usize, limit as usize);
    match keep {
        None => {
            let end = offset.saturating_add(limit).min(perm.len());
            let rows = perm.get(offset.min(end)..end).unwrap_or(&[]).to_vec();
            (rows, clamp(perm.len()))
        }
        Some(keep) => {
            let matched = keep.iter().filter(|k| **k).count();
            let rows = perm
                .iter()
                .copied()
                .filter(|&i| keep[i as usize])
                .skip(offset)
                .take(limit)
                .collect();
            (rows, clamp(matched))
        }
    }
}

/// The filtered, sorted index list as a lazily cut selection (used by the grid, which shows
/// the same rows as the index list).
pub(crate) struct Selection<'s> {
    perm: &'s [u32],
    keep: Option<Vec<bool>>,
}

impl Selection<'_> {
    /// `[offset, offset + limit)` of the selection and the number of matching indices.
    pub(crate) fn cut(&self, offset: u32, limit: u32) -> (Vec<u32>, u32) {
        cut(self.perm, self.keep.as_deref(), offset, limit)
    }

    /// Keeps only the indices (by storage id) for which `extra` is true.
    pub(crate) fn restrict(&mut self, extra: &[bool]) {
        self.keep = Some(match self.keep.take() {
            None => extra.to_vec(),
            Some(mut keep) => {
                for (k, e) in keep.iter_mut().zip(extra) {
                    *k &= *e;
                }
                keep
            }
        });
    }

    /// Every matching index id in display order.
    pub(crate) fn all(&self) -> Vec<u32> {
        match &self.keep {
            None => self.perm.to_vec(),
            Some(keep) => self
                .perm
                .iter()
                .copied()
                .filter(|&i| keep[i as usize])
                .collect(),
        }
    }
}

/// Validates the index filter and sort of a request and prepares the selection.
pub(crate) fn select<'s>(
    s: &'s ClusterSnapshot,
    sort: Option<&str>,
    dir: Option<&str>,
    filter: (Option<&str>, Option<&str>, Option<&str>, Option<&str>),
) -> Result<Selection<'s>, QueryError> {
    let field = IndexSort::parse(sort)?;
    let dir = SortDir::parse(dir)?;
    let matcher = IndexMatcher::new(filter.0, filter.1, filter.2, filter.3)?;
    Ok(Selection {
        perm: s.indices.sorted(field, dir),
        keep: matcher.mask(s, None),
    })
}

/// A window of the index list (`GET indices`).
pub fn indices_window(s: &ClusterSnapshot, q: &WindowQuery) -> Result<IndexWindow, QueryError> {
    indices_window_rated(s, q, None)
}

/// True when the window needs the rates before it can be cut: it sorts by one, or keeps only the
/// indices that are writing. Such a window walks every index, so the caller runs it on the
/// blocking pool.
pub fn index_window_needs_rates(q: &WindowQuery) -> bool {
    q.writing.unwrap_or(false)
        || matches!(
            q.sort.as_deref().map(str::trim),
            Some(v) if v.eq_ignore_ascii_case("indexing") || v.eq_ignore_ascii_case("search")
        )
}

/// [`indices_window`] with the rates of the indices: the rows carry `indexing_per_s` and
/// `search_per_s`, `sort=indexing|search` orders by them (an index without a rate is last in
/// both directions), and `writing=true` keeps the indices whose indexing rate is above zero
/// (none until the rates are ready). With `rates` as `None` the rate sorts fall back to the name
/// order and `writing` keeps everything.
pub fn indices_window_rated(
    s: &ClusterSnapshot,
    q: &WindowQuery,
    rates: Option<&crate::rates::IndexRates>,
) -> Result<IndexWindow, QueryError> {
    let field = IndexSort::parse(q.sort.as_deref())?;
    let paging = Paging::new(q)?;
    let matcher = IndexMatcher::new(
        q.q.as_deref(),
        q.health.as_deref(),
        q.status.as_deref(),
        q.shard_state.as_deref(),
    )?;

    let by_rate;
    let perm: &[u32] = match (field, rates) {
        (IndexSort::Indexing | IndexSort::Search, Some(r)) => {
            by_rate = s.indices.sorted_by_rate(paging.dir, |name| {
                let (indexing, search) = r.get(name)?;
                if field == IndexSort::Indexing {
                    indexing
                } else {
                    search
                }
            });
            &by_rate
        }
        _ => s.indices.sorted(field, paging.dir),
    };
    let mut keep = matcher.mask(s, rates);
    if let (true, Some(r)) = (q.writing.unwrap_or(false), rates) {
        let writing = mask(s.indices.len(), |i| r.is_writing(s.indices.names.get(i)));
        keep = Some(match keep {
            None => writing,
            Some(mut k) => {
                for (k, w) in k.iter_mut().zip(&writing) {
                    *k &= *w;
                }
                k
            }
        });
    }
    let (ids, matched) = cut(perm, keep.as_deref(), paging.offset, paging.limit);
    let rows: Vec<IndexRow> = ids
        .iter()
        .map(|&i| {
            let mut row = s.indices.row(i as usize);
            if let Some((indexing, search)) = rates.and_then(|r| r.get(&row.name)) {
                row.indexing_per_s = indexing;
                row.search_per_s = search;
            }
            row
        })
        .collect();
    Ok(Window {
        version: s.version,
        taken_at: s.taken_at,
        total: clamp(s.indices.len()),
        matched,
        offset: paging.offset,
        rows,
        limits: s.limits.to_option(),
        watermarks: None,
        rates: rates.map(|r| ap_api::WindowRates {
            ready: r.ready,
            window_s: r.window_s,
        }),
    })
}

/// A window of the node list (`GET nodes`). `health` and `status` do not apply to nodes.
pub fn nodes_window(s: &ClusterSnapshot, q: &WindowQuery) -> Result<NodeWindow, QueryError> {
    nodes_window_with(s, q, None)
}

/// The indexing and search rate per second of each node, by node name (from Rates).
pub type NodeRates = std::collections::HashMap<String, (Option<f64>, Option<f64>)>;

/// [`nodes_window`] with the cluster's disk watermarks: rows carry `disk_marks`, the window
/// carries the watermarks, and `sort=watermark` orders by the distance to the next mark.
pub fn nodes_window_with(
    s: &ClusterSnapshot,
    q: &WindowQuery,
    watermarks: Option<&ap_api::Watermarks>,
) -> Result<NodeWindow, QueryError> {
    nodes_window_rated(s, q, watermarks, None)
}

/// The text of the columns of node `i` that are not part of the snapshot: what `extra` holds for
/// its name and the "To watermark" cell. `None` when there is neither.
fn node_extra_text(
    s: &ClusterSnapshot,
    i: usize,
    watermarks: Option<&ap_api::Watermarks>,
    extra: Option<&ExtraText>,
) -> Option<String> {
    let mut out = extra
        .and_then(|e| e.get(s.nodes.names.get(i)))
        .cloned()
        .unwrap_or_default();
    if let (Some(w), Some(total), Some(used)) = (
        watermarks,
        s.nodes
            .disk_total
            .get(i)
            .copied()
            .filter(|&v| v != crate::tables::NULL_U64),
        s.nodes
            .disk_used
            .get(i)
            .copied()
            .filter(|&v| v != crate::tables::NULL_U64),
    ) && let Some(marks) = crate::watermarks::marks_for(w, total)
    {
        if !out.is_empty() {
            out.push(crate::search::SEP);
        }
        out.push_str(&crate::watermarks::to_mark_text(used, &marks).to_lowercase());
    }
    (!out.is_empty()).then_some(out)
}

/// The value a node window sorts by for the sorts that come from sampled sources other than the
/// rates (network traffic, time until the disk is full), by node name; a node without an entry
/// is last in both directions.
pub type NodeSortValues = std::collections::HashMap<String, f64>;

/// True for the node sorts whose values come with the request in a [`NodeSortValues`].
pub fn node_sort_needs_values(sort: NodeSort) -> bool {
    matches!(
        sort,
        NodeSort::NetRx
            | NodeSort::NetTx
            | NodeSort::NetRxTotal
            | NodeSort::NetTxTotal
            | NodeSort::Fill
    )
}

/// [`nodes_window_with`] that can also order by the rates of the nodes: `sort=indexing` and
/// `sort=search` use `rates`, and fall back to the name order when it is `None`.
pub fn nodes_window_rated(
    s: &ClusterSnapshot,
    q: &WindowQuery,
    watermarks: Option<&ap_api::Watermarks>,
    rates: Option<&NodeRates>,
) -> Result<NodeWindow, QueryError> {
    nodes_window_sorted(s, q, watermarks, rates, None)
}

/// [`nodes_window_rated`] that can also order by network traffic (`sort=net_rx`, `net_tx`,
/// `net_rx_total`, `net_tx_total`) with `values`, the figure of each node by name; without them
/// those sorts fall back to the name order.
pub fn nodes_window_sorted(
    s: &ClusterSnapshot,
    q: &WindowQuery,
    watermarks: Option<&ap_api::Watermarks>,
    rates: Option<&NodeRates>,
    values: Option<&NodeSortValues>,
) -> Result<NodeWindow, QueryError> {
    nodes_window_full(s, q, watermarks, rates, values, None)
}

/// [`nodes_window_sorted`] whose free-text filter also searches `extra`: the text of the sampled
/// columns (rates, network traffic, disk-full estimate) of each node by name, written by
/// [`add_extra`]. The "To watermark" column is searched too when the watermarks are given.
pub fn nodes_window_full(
    s: &ClusterSnapshot,
    q: &WindowQuery,
    watermarks: Option<&ap_api::Watermarks>,
    rates: Option<&NodeRates>,
    values: Option<&NodeSortValues>,
    extra: Option<&ExtraText>,
) -> Result<NodeWindow, QueryError> {
    let field = NodeSort::parse(q.sort.as_deref())?;
    let paging = Paging::new(q)?;
    let terms = Terms::new(q.q.as_deref());
    let roles = RoleFilter::parse(q.role.as_deref(), q.role_mode.as_deref())?;
    let attrs = AttrFilter::parse(q.attr.as_deref())?;

    let by_mark;
    let perm: &[u32] = match (field, watermarks, rates) {
        (f, _, _) if node_sort_needs_values(f) && values.is_some() => {
            by_mark = s
                .nodes
                .sorted_by_rate(paging.dir, |name| values.and_then(|v| v.get(name).copied()));
            &by_mark
        }
        (NodeSort::Watermark, Some(w), _) => {
            by_mark = s
                .nodes
                .sorted_by_watermark(paging.dir, |total| crate::watermarks::marks_for(w, total));
            &by_mark
        }
        (NodeSort::Indexing | NodeSort::Search, _, Some(rates)) => {
            by_mark = s.nodes.sorted_by_rate(paging.dir, |name| {
                let (indexing, search) = rates.get(name).copied()?;
                if field == NodeSort::Indexing {
                    indexing
                } else {
                    search
                }
            });
            &by_mark
        }
        _ => s.nodes.sorted(field, paging.dir),
    };
    let text = s.nodes.search_text();
    let keep = (!terms.is_any() || roles.is_some() || attrs.is_some()).then(|| {
        mask(s.nodes.len(), |i| {
            (terms.is_any()
                || terms.matches_with(text.get(i), || node_extra_text(s, i, watermarks, extra)))
                && roles.is_none_or(|r| r.accepts(s.nodes.role_mask[i]))
                && attrs.as_ref().is_none_or(|a| a.accepts(&s.nodes, i))
        })
    });
    let (ids, matched) = cut(perm, keep.as_deref(), paging.offset, paging.limit);
    let rows: Vec<NodeRow> = ids
        .iter()
        .map(|&i| {
            let mut row = s.nodes.row(i as usize);
            if let (Some(w), Some(total)) = (watermarks, row.disk_total_bytes) {
                row.disk_marks = crate::watermarks::marks_for(w, total);
            }
            row
        })
        .collect();
    Ok(Window {
        version: s.version,
        taken_at: s.taken_at,
        total: clamp(s.nodes.len()),
        matched,
        offset: paging.offset,
        rows,
        limits: s.limits.to_option(),
        watermarks: watermarks.cloned(),
        rates: None,
    })
}

/// Keep-mask over the node table for the overview's node rows: `node` (free text over every
/// column of the Nodes table, like `q` of `GET nodes`), `role`/`role_mode`, and `attr` (the filters of `GET nodes`). `None` when nothing is
/// filtered.
pub(crate) fn node_row_mask(
    s: &ClusterSnapshot,
    node: Option<&str>,
    role: Option<&str>,
    role_mode: Option<&str>,
    attr: Option<&str>,
) -> Result<Option<Vec<bool>>, QueryError> {
    let terms = Terms::new(node);
    let roles = RoleFilter::parse(role, role_mode)?;
    let attrs = AttrFilter::parse(attr)?;
    Ok(
        (!terms.is_any() || roles.is_some() || attrs.is_some()).then(|| {
            let text = s.nodes.search_text();
            mask(s.nodes.len(), |i| {
                (terms.is_any() || terms.matches(text.get(i)))
                    && roles.is_none_or(|r| r.accepts(s.nodes.role_mask[i]))
                    && attrs.as_ref().is_none_or(|a| a.accepts(&s.nodes, i))
            })
        }),
    )
}

// ------------------------------------------------------------------ ETag

/// Weak ETag of a response: the snapshot version plus a hash of the query string.
pub fn etag(version: u64, query_string: &str) -> String {
    let mut h = FxHasher::default();
    h.write(query_string.as_bytes());
    format!("W/\"{version}-{:016x}\"", h.finish())
}

/// True when an `If-None-Match` header value matches `etag` (weak comparison, lists and `*`).
pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let strip = |t: &str| t.trim().trim_start_matches("W/").to_owned();
    let ours = strip(etag);
    if_none_match
        .split(',')
        .map(|t| t.trim())
        .any(|t| t == "*" || strip(t) == ours)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::testdata::snapshot;

    fn q() -> WindowQuery {
        WindowQuery::default()
    }

    fn names(w: &IndexWindow) -> Vec<&str> {
        w.rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn summary_counts() {
        let s = snapshot();
        let sum = summary(&s, 10_000);
        assert_eq!(sum.refresh_interval_ms, 10_000);
        assert_eq!(sum.cluster_name, "test");
        // 2000 + 4000 + 0 + 2000 (the closed index has no size and is not counted).
        assert_eq!(sum.store_bytes_total, 8000);
        assert_eq!(sum.store_bytes_primaries, 4000);
        let c = sum.counts;
        assert_eq!((c.indices, c.closed_indices, c.nodes), (5, 1, 3));
        assert_eq!(
            (
                c.shards,
                c.primaries,
                c.unassigned,
                c.initializing,
                c.relocating
            ),
            // the shard of the index `gone` is not in the index table: not counted
            (6, 4, 2, 1, 1)
        );
    }

    #[test]
    fn default_sort_is_name_case_insensitive() {
        let s = snapshot();
        let w = indices_window(&s, &q()).expect("window");
        assert_eq!(
            names(&w),
            ["closed-1", "Logs-A", "logs-b", "logs-c", "red-1"]
        );
        assert_eq!((w.total, w.matched, w.offset), (5, 5, 0));
        let w = indices_window(
            &s,
            &WindowQuery {
                dir: Some("desc".into()),
                ..q()
            },
        )
        .expect("w");
        assert_eq!(
            names(&w),
            ["red-1", "logs-c", "logs-b", "Logs-A", "closed-1"]
        );
    }

    #[test]
    fn every_index_sort_field_both_directions() {
        let s = snapshot();
        let sorted = |field: &str, dir: &str| -> Vec<String> {
            let w = indices_window(
                &s,
                &WindowQuery {
                    sort: Some(field.into()),
                    dir: Some(dir.into()),
                    ..q()
                },
            )
            .expect("window");
            w.rows.into_iter().map(|r| r.name).collect()
        };
        // store: Logs-A 4000, logs-b 2000, logs-c 2000, red-1 0, closed null (last in both)
        assert_eq!(
            sorted("store", "asc"),
            ["red-1", "logs-b", "logs-c", "Logs-A", "closed-1"]
        );
        assert_eq!(
            sorted("store", "desc"),
            ["Logs-A", "logs-b", "logs-c", "red-1", "closed-1"]
        );
        assert_eq!(
            sorted("docs", "desc"),
            ["Logs-A", "logs-b", "logs-c", "red-1", "closed-1"]
        );
        assert_eq!(
            sorted("docs", "asc"),
            ["red-1", "logs-b", "logs-c", "Logs-A", "closed-1"]
        );
        // health: green < yellow < red; closed last
        assert_eq!(
            sorted("health", "asc"),
            ["Logs-A", "logs-c", "logs-b", "red-1", "closed-1"]
        );
        assert_eq!(
            sorted("health", "desc"),
            ["red-1", "logs-b", "Logs-A", "logs-c", "closed-1"]
        );
        // status: open before close ascending
        assert_eq!(
            sorted("status", "asc"),
            ["Logs-A", "logs-b", "logs-c", "red-1", "closed-1"]
        );
        assert_eq!(
            sorted("status", "desc"),
            ["closed-1", "Logs-A", "logs-b", "logs-c", "red-1"]
        );
        // pri: 1,2,3 -> closed-1(1) Logs-A(1) logs-c(1) logs-b(2) red-1(3)
        assert_eq!(
            sorted("pri", "asc"),
            ["closed-1", "Logs-A", "logs-c", "logs-b", "red-1"]
        );
        assert_eq!(
            sorted("pri", "desc"),
            ["red-1", "logs-b", "closed-1", "Logs-A", "logs-c"]
        );
        // rep: red-1 has 0
        assert_eq!(
            sorted("rep", "asc"),
            ["red-1", "closed-1", "Logs-A", "logs-b", "logs-c"]
        );
        assert_eq!(
            sorted("rep", "desc"),
            ["closed-1", "Logs-A", "logs-b", "logs-c", "red-1"]
        );
        // created: red-1 has none (last); closed-1 oldest
        assert_eq!(
            sorted("created", "asc"),
            ["closed-1", "logs-b", "logs-c", "Logs-A", "red-1"]
        );
        assert_eq!(
            sorted("created", "desc"),
            ["Logs-A", "logs-b", "logs-c", "closed-1", "red-1"]
        );
        assert_eq!(
            sorted("name", "asc"),
            ["closed-1", "Logs-A", "logs-b", "logs-c", "red-1"]
        );
    }

    #[test]
    fn every_node_sort_field_both_directions() {
        let s = snapshot();
        let sorted = |field: &str, dir: &str| -> Vec<String> {
            nodes_window(
                &s,
                &WindowQuery {
                    sort: Some(field.into()),
                    dir: Some(dir.into()),
                    ..q()
                },
            )
            .expect("window")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        // nodes: N2 (ip .10, v8.15.0, heap 40), n1 (.2, 8.15.1, heap 60, master), n3 (.3, 8.9.0, no heap)
        assert_eq!(sorted("name", "asc"), ["n1", "N2", "n3"]);
        assert_eq!(sorted("name", "desc"), ["n3", "N2", "n1"]);
        assert_eq!(sorted("ip", "asc"), ["n1", "n3", "N2"]);
        assert_eq!(sorted("ip", "desc"), ["N2", "n3", "n1"]);
        assert_eq!(sorted("master", "asc"), ["n1", "N2", "n3"]);
        assert_eq!(sorted("master", "desc"), ["N2", "n3", "n1"]);
        assert_eq!(sorted("heap", "asc"), ["N2", "n1", "n3"]);
        assert_eq!(sorted("heap", "desc"), ["n1", "N2", "n3"]);
        assert_eq!(sorted("ram", "asc"), ["n3", "N2", "n1"]);
        assert_eq!(sorted("ram", "desc"), ["N2", "n3", "n1"]);
        assert_eq!(sorted("cpu", "asc"), ["N2", "n3", "n1"]);
        assert_eq!(sorted("cpu", "desc"), ["n3", "N2", "n1"]);
        assert_eq!(sorted("load", "asc"), ["N2", "n1", "n3"]);
        assert_eq!(sorted("load", "desc"), ["n1", "N2", "n3"]);
        assert_eq!(sorted("disk", "asc"), ["N2", "n1", "n3"]);
        assert_eq!(sorted("disk", "desc"), ["n1", "N2", "n3"]);
        assert_eq!(sorted("version", "asc"), ["n3", "N2", "n1"]);
        assert_eq!(sorted("version", "desc"), ["n1", "N2", "n3"]);
        // uptime: the shortest first when ascending, a node without one last in both directions
        assert_eq!(sorted("uptime", "asc"), ["n1", "N2", "n3"]);
        assert_eq!(sorted("uptime", "desc"), ["N2", "n1", "n3"]);
    }

    #[test]
    fn nodes_sort_by_rates_zone_and_roles() {
        let s = snapshot();
        let window = |field: &str, dir: &str, rates: Option<&NodeRates>| -> Vec<String> {
            nodes_window_rated(
                &s,
                &WindowQuery {
                    sort: Some(field.into()),
                    dir: Some(dir.into()),
                    ..q()
                },
                None,
                rates,
            )
            .expect("window")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        let mut rates = NodeRates::new();
        rates.insert("n1".into(), (Some(5.0), Some(0.5)));
        rates.insert("N2".into(), (Some(20.0), None));
        // n3 has no rate at all: last in both directions.
        assert_eq!(window("indexing", "desc", Some(&rates)), ["N2", "n1", "n3"]);
        assert_eq!(window("indexing", "asc", Some(&rates)), ["n1", "N2", "n3"]);
        assert_eq!(window("search", "desc", Some(&rates)), ["n1", "N2", "n3"]);
        assert_eq!(window("search", "asc", Some(&rates)), ["n1", "N2", "n3"]);
        // Without the rates (not readable) the order is by name.
        assert_eq!(window("indexing", "asc", None), ["n1", "N2", "n3"]);
        // Roles and zone are plain columns of the snapshot: every node is returned in some order.
        for field in ["roles", "zone"] {
            for dir in ["asc", "desc"] {
                let mut names = window(field, dir, None);
                names.sort();
                assert_eq!(names, ["N2", "n1", "n3"], "{field} {dir}");
            }
        }
    }

    #[test]
    fn nodes_sort_by_shard_copies() {
        let shards = r#"[
          {"index":"logs-b","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n3","unassigned.reason":null},
          {"index":"logs-b","shard":"0","prirep":"r","state":"STARTED","docs":"1","store":"1","node":"n3","unassigned.reason":null},
          {"index":"Logs-A","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n3","unassigned.reason":null},
          {"index":"Logs-A","shard":"0","prirep":"r","state":"STARTED","docs":"1","store":"1","node":"n1","unassigned.reason":null},
          {"index":"logs-c","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n1","unassigned.reason":null},
          {"index":"logs-c","shard":"0","prirep":"r","state":"STARTED","docs":"1","store":"1","node":"N2","unassigned.reason":null},
          {"index":"red-1","shard":"0","prirep":"p","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"NODE_LEFT"}
        ]"#;
        let s = ClusterSnapshot::from_bodies(
            crate::snapshot::testdata::INDICES.as_bytes(),
            shards.as_bytes(),
            crate::snapshot::testdata::NODES.as_bytes(),
            crate::snapshot::testdata::HEALTH.as_bytes(),
            true,
            1_000,
        )
        .expect("snapshot");
        let rows = |dir: &str| {
            nodes_window(
                &s,
                &WindowQuery {
                    sort: Some("shards".into()),
                    dir: Some(dir.into()),
                    ..q()
                },
            )
            .expect("window")
            .rows
            .into_iter()
            .map(|r| (r.name, r.shards, r.shards_primary))
            .collect::<Vec<_>>()
        };
        let asc = rows("asc");
        assert_eq!(
            asc,
            [
                ("N2".into(), 1, 0),
                ("n1".into(), 2, 1),
                ("n3".into(), 3, 2)
            ]
        );
        let mut desc = asc.clone();
        desc.reverse();
        assert_eq!(rows("desc"), desc);
    }

    #[test]
    fn nodes_sort_by_distance_to_the_next_watermark() {
        // Disks of 1000 bytes: a is at 800 (50 to low at 85 %), b at 880 (20 to high), c at 960
        // (past flood stage, 10 over), d reports no disk figures.
        let nodes = r#"[
          {"name":"a","ip":"1","node.role":"d","master":"*","disk.total":"1000","disk.used":"800"},
          {"name":"b","ip":"2","node.role":"d","master":"-","disk.total":"1000","disk.used":"880"},
          {"name":"c","ip":"3","node.role":"d","master":"-","disk.total":"1000","disk.used":"960"},
          {"name":"d","ip":"4","node.role":"d","master":"-"}
        ]"#;
        let s = ClusterSnapshot::from_bodies(
            crate::snapshot::testdata::INDICES.as_bytes(),
            crate::snapshot::testdata::SHARDS.as_bytes(),
            nodes.as_bytes(),
            crate::snapshot::testdata::HEALTH.as_bytes(),
            true,
            1_000,
        )
        .expect("snapshot");
        let mut w = crate::watermarks::defaults(None);
        // Free-bytes form keeps the arithmetic obvious: 150 / 100 / 50 bytes free are needed,
        // so the marks are at 850 / 900 / 950 used.
        for (m, b) in [(&mut w.low, 150), (&mut w.high, 100), (&mut w.flood, 50)] {
            m.kind = "bytes".into();
            m.percent = None;
            m.bytes = Some(b);
            m.max_headroom_bytes = None;
        }
        let rows = |dir: &str, w: Option<&ap_api::Watermarks>| {
            nodes_window_with(
                &s,
                &WindowQuery {
                    sort: Some("watermark".into()),
                    dir: Some(dir.into()),
                    ..q()
                },
                w,
            )
            .expect("window")
        };
        let names = |win: &NodeWindow| win.rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        let asc = rows("asc", Some(&w));
        // c: -10, b: 20, a: 50, d unknown (last in both directions).
        assert_eq!(names(&asc), ["c", "b", "a", "d"]);
        assert_eq!(names(&rows("desc", Some(&w))), ["a", "b", "c", "d"]);
        let b = asc.rows.iter().find(|r| r.name == "b").unwrap();
        assert_eq!(
            b.disk_marks,
            Some(ap_api::DiskMarks {
                low: 850,
                high: 900,
                flood: 950
            })
        );
        assert!(
            asc.rows
                .iter()
                .find(|r| r.name == "d")
                .unwrap()
                .disk_marks
                .is_none()
        );
        assert!(asc.watermarks.is_some());
        // Switched off: no marks, order falls back to the name.
        let mut off = w.clone();
        off.enabled = false;
        let r = rows("asc", Some(&off));
        assert_eq!(names(&r), ["a", "b", "c", "d"]);
        assert!(r.rows.iter().all(|x| x.disk_marks.is_none()));
        // Without watermarks at all (plain `nodes_window`) the sort key is accepted and ties by name.
        assert_eq!(names(&rows("asc", None)), ["a", "b", "c", "d"]);
    }

    #[test]
    fn sort_ties_break_by_name() {
        let s = snapshot();
        // logs-b and logs-c have identical store/docs; Logs-A sorts before them by name in
        // the other direction too.
        let w = indices_window(
            &s,
            &WindowQuery {
                sort: Some("docs".into()),
                dir: Some("asc".into()),
                limit: Some(10),
                ..q()
            },
        )
        .expect("w");
        let pos = |n: &str| names(&w).iter().position(|x| *x == n);
        assert!(pos("logs-b") < pos("logs-c"));
        let w = indices_window(
            &s,
            &WindowQuery {
                sort: Some("docs".into()),
                dir: Some("desc".into()),
                ..q()
            },
        )
        .expect("w");
        let pos = |n: &str| names(&w).iter().position(|x| *x == n);
        assert!(pos("logs-b") < pos("logs-c"));
    }

    #[test]
    fn bad_requests() {
        let s = snapshot();
        let bad = |query: WindowQuery| {
            matches!(indices_window(&s, &query), Err(QueryError::BadRequest(_)))
        };
        assert!(bad(WindowQuery {
            sort: Some("bogus".into()),
            ..q()
        }));
        assert!(bad(WindowQuery {
            dir: Some("sideways".into()),
            ..q()
        }));
        assert!(bad(WindowQuery {
            health: Some("green,purple".into()),
            ..q()
        }));
        assert!(bad(WindowQuery {
            status: Some("ajar".into()),
            ..q()
        }));
        assert!(matches!(
            nodes_window(
                &s,
                &WindowQuery {
                    sort: Some("store".into()),
                    ..q()
                }
            ),
            Err(QueryError::BadRequest(_))
        ));
    }

    #[test]
    fn substring_and_glob() {
        let s = snapshot();
        let run = |query: &str| {
            let w = indices_window(
                &s,
                &WindowQuery {
                    q: Some(query.into()),
                    ..q()
                },
            )
            .expect("w");
            (
                names(&w).iter().map(|n| n.to_string()).collect::<Vec<_>>(),
                w.matched,
                w.total,
            )
        };
        assert_eq!(run("LOGS").0, ["Logs-A", "logs-b", "logs-c"]);
        assert_eq!(run("-b").0, ["logs-b"]);
        assert_eq!(run("nothing").0, Vec::<String>::new());
        assert_eq!(run("nothing").1, 0);
        assert_eq!(run("nothing").2, 5);
        assert_eq!(run("").1, 5);
        // glob over the whole name
        assert_eq!(run("logs-*").0, ["Logs-A", "logs-b", "logs-c"]);
        assert_eq!(run("*-1").0, ["closed-1", "red-1"]);
        assert_eq!(run("l*-c").0, ["logs-c"]);
        assert_eq!(run("logs").1, 3);
        assert_eq!(run("logs-").1, 3);
        assert_eq!(run("logs*").1, 3);
        assert_eq!(run("ogs-*").1, 0); // anchored at the start
        assert_eq!(run("*").1, 5);
        assert_eq!(run("**").1, 5);
        assert_eq!(run("red-1*").0, ["red-1"]);
        assert_eq!(run("red-1").0, ["red-1"]);
        assert_eq!(run("*d*-*").0, ["closed-1", "red-1"]);
        assert_eq!(run("c*c").1, 0); // pieces must not overlap: only "c" in logs-c, no c*c
    }

    #[test]
    fn glob_pieces_do_not_overlap() {
        let g = |p: &str, n: &str| NameMatcher::new(Some(p)).matches(n);
        assert!(!g("ab*ba", "aba"));
        assert!(g("ab*ba", "abba"));
        assert!(g("a*a", "aa"));
        assert!(!g("a*a", "a"));
        assert!(g("*a*b*", "xxaxxbxx"));
        assert!(!g("*b*a*", "xxaxxbxx"));
    }

    #[test]
    fn health_and_status_filters() {
        let s = snapshot();
        let run = |health: Option<&str>, status: Option<&str>| {
            let w = indices_window(
                &s,
                &WindowQuery {
                    health: health.map(Into::into),
                    status: status.map(Into::into),
                    ..q()
                },
            )
            .expect("w");
            names(&w).iter().map(|n| n.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(run(Some("red"), None), ["red-1"]);
        assert_eq!(run(Some("red,yellow"), None), ["logs-b", "red-1"]);
        assert_eq!(run(Some("GREEN"), None), ["Logs-A", "logs-c"]);
        assert_eq!(run(None, Some("close")), ["closed-1"]);
        assert_eq!(run(None, Some("closed")), ["closed-1"]);
        assert_eq!(run(None, Some("open")).len(), 4);
        assert_eq!(run(None, Some("open,close")).len(), 5);
        assert_eq!(run(Some("green"), Some("close")), Vec::<String>::new());
        assert_eq!(run(Some(""), Some("")).len(), 5);
    }

    #[test]
    fn paging_bounds() {
        let s = snapshot();
        let page = |offset: u32, limit: u32| {
            let w = indices_window(
                &s,
                &WindowQuery {
                    offset: Some(offset),
                    limit: Some(limit),
                    ..q()
                },
            )
            .expect("w");
            (names(&w).len(), w.matched, w.offset)
        };
        assert_eq!(page(0, 2), (2, 5, 0));
        assert_eq!(page(4, 2), (1, 5, 4));
        assert_eq!(page(5, 2), (0, 5, 5));
        assert_eq!(page(1_000_000, 2), (0, 5, 1_000_000));
        assert_eq!(page(0, 0), (0, 5, 0));
        assert_eq!(page(u32::MAX, u32::MAX).0, 0);
        // paging with a filter
        let w = indices_window(
            &s,
            &WindowQuery {
                q: Some("logs".into()),
                offset: Some(1),
                limit: Some(1),
                ..q()
            },
        )
        .expect("w");
        assert_eq!(names(&w), ["logs-b"]);
        assert_eq!(w.matched, 3);
    }

    #[test]
    fn limit_is_capped() {
        // 600 synthetic indices
        let mut rows = String::from("[");
        for i in 0..600 {
            if i > 0 {
                rows.push(',');
            }
            rows.push_str(&format!(
                r#"{{"index":"i-{i:04}","uuid":"u","health":"green","status":"open","pri":"1","rep":"1","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"}}"#
            ));
        }
        rows.push(']');
        let s = ClusterSnapshot::from_bodies(rows.as_bytes(), b"[]", b"[]", b"{}", false, 0)
            .expect("s");
        let w = indices_window(
            &s,
            &WindowQuery {
                limit: Some(10_000),
                ..q()
            },
        )
        .expect("w");
        assert_eq!(w.rows.len(), 500);
        let w = indices_window(&s, &q()).expect("w");
        assert_eq!(w.rows.len(), 200);
        assert_eq!(w.rows[0].name, "i-0000");
    }

    #[test]
    fn nodes_filter_and_paging() {
        let s = snapshot();
        let w = nodes_window(
            &s,
            &WindowQuery {
                q: Some("N".into()),
                limit: Some(2),
                ..q()
            },
        )
        .expect("w");
        assert_eq!((w.matched, w.total, w.rows.len()), (3, 3, 2));
        let w = nodes_window(
            &s,
            &WindowQuery {
                q: Some("n*3".into()),
                ..q()
            },
        )
        .expect("w");
        assert_eq!(
            w.rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["n3"]
        );
    }

    fn node_names(s: &ClusterSnapshot, role: &str, mode: Option<&str>) -> Vec<String> {
        let w = nodes_window(
            s,
            &WindowQuery {
                role: Some(role.into()),
                role_mode: mode.map(Into::into),
                ..q()
            },
        )
        .expect("w");
        assert_eq!(w.total, 3);
        assert_eq!(w.matched as usize, w.rows.len());
        w.rows.into_iter().map(|r| r.name).collect()
    }

    fn leaves(v: &serde_json::Value, out: &mut Vec<(String, String)>, key: &str) {
        match v {
            serde_json::Value::Null => out.push((key.to_owned(), String::new())),
            serde_json::Value::Array(a) => a.iter().for_each(|x| leaves(x, out, key)),
            serde_json::Value::Object(m) => m.iter().for_each(|(k, x)| leaves(x, out, k)),
            serde_json::Value::String(t) => out.push((key.to_owned(), t.to_lowercase())),
            serde_json::Value::Bool(b) => {
                out.push((key.to_owned(), if *b { key } else { "false" }.to_owned()))
            }
            serde_json::Value::Number(n) => {
                let whole = n.as_f64().filter(|f| f.fract() == 0.0 && n.is_f64());
                out.push((
                    key.to_owned(),
                    whole.map_or_else(|| n.to_string(), |f| format!("{f:.0}")),
                ));
            }
        }
    }

    /// The search string of a row holds every value of the row the screen shows: a field added to
    /// the row type later is found here without any other change, and this test sees a new field
    /// that no sample row fills.
    #[test]
    fn index_search_text_holds_every_column_of_the_row() {
        let s = snapshot();
        let t = &s.indices;
        let i = (0..t.len()).find(|&i| t.name(i) == "Logs-A").unwrap();
        let row = serde_json::to_value(t.row(i)).unwrap();
        let mut found = Vec::new();
        leaves(&row, &mut found, "");
        let text = t.search_text().get(i).to_owned();
        for (key, value) in &found {
            assert!(!value.is_empty(), "the sample row must fill {key:?}");
            assert!(
                text.contains(value.as_str()),
                "{key:?}={value:?} not in {text:?}"
            );
        }
        // Sizes and dates as the screen shows them.
        for shown in ["3.91 kb", "1.95 kb", "2024-03-09 16:00", "2024-03-09"] {
            assert!(text.contains(shown), "{shown:?} not in {text:?}");
        }
        assert!(t.search_text().get(2).contains("closed"));
        assert!(text.chars().all(|c| !c.is_uppercase()));
    }

    #[test]
    fn index_free_text_searches_every_column() {
        let s = snapshot();
        let run = |query: &str| -> Vec<String> {
            indices_window(
                &s,
                &WindowQuery {
                    q: Some(query.into()),
                    ..q()
                },
            )
            .expect("w")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        assert_eq!(run("yellow"), ["logs-b"]);
        assert_eq!(run("GREEN 4000"), ["Logs-A"]);
        assert_eq!(run("4000 green"), ["Logs-A"]);
        assert_eq!(run("close"), ["closed-1"]);
        assert_eq!(run("u3"), ["closed-1"]);
        assert_eq!(run("2023-11-14"), ["logs-b", "logs-c"]);
        assert_eq!(run("3.91 kb"), ["Logs-A"]);
        assert_eq!(run("LOGS-B Yellow"), ["logs-b"]);
        assert_eq!(run("logs-*"), ["Logs-A", "logs-b", "logs-c"]);
        assert_eq!(run("logs-* red"), Vec::<String>::new());
        assert_eq!(run("red 3"), ["red-1"]);
        assert!(run("zzz").is_empty());
        assert!(run("logs zzz").is_empty());
        assert_eq!(run("   ").len(), 5);
        // Bulk operations resolve the same way.
        let filter = ap_api::IndexFilter {
            q: Some("yellow".into()),
            ..Default::default()
        };
        assert_eq!(resolve_filter(&s, &filter).unwrap(), ["logs-b"]);
        assert_eq!(count_filter(&s, &filter).unwrap(), 1);
    }

    #[test]
    fn node_search_text_holds_every_column_of_the_row() {
        let mut s = snapshot();
        s.nodes.set_cores(|_| Some(8));
        s.nodes.reset_search();
        let rows = vec![
            ("N2".to_owned(), "zone".to_owned(), "dc2".to_owned()),
            ("N2".to_owned(), "rack".to_owned(), "r7".to_owned()),
        ];
        s.nodes.attrs = crate::snapshot::attrs_of(&s.nodes, &rows);
        s.nodes.reset_search();
        let t = &s.nodes;
        let i = (0..t.len()).find(|&i| t.name(i) == "N2").unwrap();
        let row = serde_json::to_value(t.row(i)).unwrap();
        let mut found = Vec::new();
        leaves(&row, &mut found, "");
        let text = t.search_text().get(i).to_owned();
        for (key, value) in &found {
            // The marks come with the request (watermarks) and are searched as "To watermark".
            if key == "disk_marks" {
                continue;
            }
            assert!(!value.is_empty(), "the sample row must fill {key:?}");
            assert!(
                text.contains(value.as_str()),
                "{key:?}={value:?} not in {text:?}"
            );
        }
        for shown in [
            "3d 0h",
            "8.00 gb",
            "10.0.0.10",
            "8.15.0",
            "dc2",
            "r7",
            "data",
            "ingest",
            "master-eligible",
        ] {
            assert!(text.contains(shown), "{shown:?} not in {text:?}");
        }
        // A node that is not master-eligible has no `master` among its roles words.
        let n3 = (0..t.len()).find(|&i| t.name(i) == "n3").unwrap();
        assert!(t.search_text().get(n3).contains("coordinating"));
    }

    #[test]
    fn node_free_text_searches_every_column() {
        let mut s = snapshot();
        let rows = vec![
            ("n1".to_owned(), "zone".to_owned(), "dc1".to_owned()),
            ("N2".to_owned(), "zone".to_owned(), "dc2".to_owned()),
        ];
        s.nodes.attrs = crate::snapshot::attrs_of(&s.nodes, &rows);
        s.nodes.reset_search();
        let run = |query: &str| -> Vec<String> {
            nodes_window(
                &s,
                &WindowQuery {
                    q: Some(query.into()),
                    ..q()
                },
            )
            .expect("w")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        assert_eq!(run("8.15.1"), ["n1"]);
        assert_eq!(run("8.15"), ["n1", "N2"]);
        assert_eq!(run("10.0.0.3"), ["n3"]);
        assert_eq!(run("10.0.0.*"), ["n1", "N2", "n3"]);
        assert_eq!(run("dc2"), ["N2"]);
        assert_eq!(run("DC1 8.15.1"), ["n1"]);
        assert_eq!(run("dc1 8.15.0"), Vec::<String>::new());
        assert_eq!(run("coordinating"), ["n3"]);
        assert_eq!(run("data"), ["n1", "N2"]);
        assert_eq!(run("3d 0h"), ["N2"]);
        assert_eq!(run("master"), ["n1", "N2"]);
        assert!(run("zzz").is_empty());
        // The name still works, with the pattern syntax.
        assert_eq!(run("n*3"), ["n3"]);
    }

    #[test]
    fn sampled_node_columns_are_searched_through_the_extra_text() {
        let s = snapshot();
        let mut extra = ExtraText::new();
        crate::search::add_extra(
            &mut extra,
            "n1",
            &serde_json::json!({"indexing_per_s": 12.5, "rx_total": 1_610_612_736u64}),
        );
        let run = |query: &str, extra: Option<&ExtraText>| -> Vec<String> {
            nodes_window_full(
                &s,
                &WindowQuery {
                    q: Some(query.into()),
                    ..q()
                },
                None,
                None,
                None,
                extra,
            )
            .expect("w")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        assert_eq!(run("12.5", Some(&extra)), ["n1"]);
        assert_eq!(run("12.5 8.15.1", Some(&extra)), ["n1"]);
        assert_eq!(run("12.5 8.15.0", Some(&extra)), Vec::<String>::new());
        assert_eq!(run("1610612736", Some(&extra)), ["n1"]);
        assert!(run("12.5", None).is_empty());
    }

    #[test]
    fn role_bits_of_letters() {
        use crate::tables::{role, role_bits};
        assert_eq!(role_bits("dim"), role::DATA | role::INGEST | role::MASTER);
        assert_eq!(role_bits("hs"), role::HOT | role::CONTENT);
        assert_eq!(role_bits("-"), role::COORDINATING);
        assert_eq!(role_bits(""), role::COORDINATING);
        // remote and voting-only nodes still coordinate only.
        assert_eq!(role_bits("r"), role::REMOTE | role::COORDINATING);
        assert_eq!(role_bits("mv") & role::COORDINATING, 0);
        assert_eq!(role::bit("coordinating"), Some(role::COORDINATING));
        assert_eq!(role::bit("nope"), None);
    }

    #[test]
    fn nodes_role_filter() {
        // N2 dim, n1 dim (master), n3 `-`.
        let s = snapshot();
        assert_eq!(node_names(&s, "master", None), ["n1", "N2"]);
        assert_eq!(node_names(&s, "data", None), ["n1", "N2"]);
        assert_eq!(node_names(&s, "coordinating", None), ["n3"]);
        // or (default): any listed role.
        assert_eq!(
            node_names(&s, "ingest,coordinating", None),
            ["n1", "N2", "n3"]
        );
        assert_eq!(node_names(&s, "coordinating,hot", None), ["n3"]);
        assert_eq!(node_names(&s, "coordinating,hot", Some("or")), ["n3"]);
        // and: all listed roles.
        assert_eq!(node_names(&s, "data,master", Some("and")), ["n1", "N2"]);
        assert!(node_names(&s, "master,coordinating", Some("and")).is_empty());
        assert!(node_names(&s, "hot", Some("and")).is_empty());
        // Combined with the name filter; empty value means no filter.
        let w = nodes_window(
            &s,
            &WindowQuery {
                q: Some("n".into()),
                role: Some("data".into()),
                ..q()
            },
        )
        .expect("w");
        assert_eq!((w.matched, w.total), (2, 3));
        let w = nodes_window(
            &s,
            &WindowQuery {
                role: Some(String::new()),
                ..q()
            },
        )
        .expect("w");
        assert_eq!(w.matched, 3);
    }

    #[test]
    fn nodes_attr_filter() {
        let mut s = snapshot();
        let rows = vec![
            ("n1".to_owned(), "zone".to_owned(), "dc1".to_owned()),
            ("N2".to_owned(), "zone".to_owned(), "dc2".to_owned()),
            ("N2".to_owned(), "box".to_owned(), "hot".to_owned()),
            ("ghost".to_owned(), "zone".to_owned(), "dc1".to_owned()),
        ];
        s.nodes.attrs = crate::snapshot::attrs_of(&s.nodes, &rows);
        let names = |attr: &str| -> Vec<String> {
            nodes_window(
                &s,
                &WindowQuery {
                    attr: Some(attr.into()),
                    ..q()
                },
            )
            .expect("w")
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        assert_eq!(names("zone:dc1"), ["n1"]);
        assert_eq!(names("zone:dc1,zone:dc2"), ["n1", "N2"]);
        assert_eq!(names("zone:dc2,box:hot"), ["N2"]);
        assert!(names("zone:dc1,box:hot").is_empty());
        assert!(names("zone:nope").is_empty());
        assert_eq!(names("").len(), 3);
        let w = nodes_window(&s, &q()).expect("w");
        let n2 = w.rows.iter().find(|r| r.name == "N2").expect("N2");
        assert_eq!(n2.zone.as_deref(), Some("dc2"));
        let attrs: Vec<_> = n2.attrs.iter().map(|a| (&*a.name, &*a.value)).collect();
        assert_eq!(attrs, [("box", "hot"), ("zone", "dc2")]);
        let n3 = w.rows.iter().find(|r| r.name == "n3").expect("n3");
        assert!(n3.zone.is_none() && n3.attrs.is_empty());
        for bad in ["zone", ":x"] {
            assert!(
                nodes_window(
                    &s,
                    &WindowQuery {
                        attr: Some(bad.into()),
                        ..q()
                    }
                )
                .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn nodes_role_filter_rejects_unknown_values() {
        let s = snapshot();
        for (role, mode) in [("hot,bogus", None), ("hot", Some("xor"))] {
            let e = nodes_window(
                &s,
                &WindowQuery {
                    role: Some(role.into()),
                    role_mode: mode.map(Into::into),
                    ..q()
                },
            )
            .expect_err("bad");
            assert!(matches!(e, QueryError::BadRequest(_)));
        }
    }

    #[test]
    fn resolve_filter_matches_window_filter() {
        let s = snapshot();
        let f = IndexFilter {
            q: Some("logs-*".into()),
            health: Some("green,yellow".into()),
            status: None,
            shard_state: None,
        };
        let names = resolve_filter(&s, &f).expect("resolve");
        assert_eq!(names, ["Logs-A", "logs-b", "logs-c"]);
        assert_eq!(count_filter(&s, &f).expect("count"), 3);
        assert_eq!(
            resolve_filter(&s, &IndexFilter::default())
                .expect("all")
                .len(),
            5
        );
        let bad = IndexFilter {
            health: Some("pink".into()),
            ..IndexFilter::default()
        };
        assert!(resolve_filter(&s, &bad).is_err());
    }

    #[test]
    fn etags() {
        let a = etag(3, "limit=10");
        assert_eq!(a, etag(3, "limit=10"));
        assert_ne!(a, etag(4, "limit=10"));
        assert_ne!(a, etag(3, "limit=11"));
        assert!(a.starts_with("W/\"3-"));
        assert!(etag_matches(&a, &a));
        assert!(etag_matches(&a[2..], &a)); // strong form of the same tag
        assert!(etag_matches(&format!("\"x\", {a}"), &a));
        assert!(etag_matches("*", &a));
        assert!(!etag_matches("W/\"1-aa\"", &a));
    }

    fn rated() -> crate::rates::IndexRates {
        // logs-b writes most, Logs-A a little, logs-c searches; red-1 has no rate yet; closed-1
        // and logs-c are not writing.
        crate::rates::IndexRates::from_rates(
            1,
            Some(10.0),
            [
                ("Logs-A".to_owned(), Some(2.0), Some(1.0)),
                ("logs-b".to_owned(), Some(50.0), Some(0.0)),
                ("logs-c".to_owned(), Some(0.0), Some(9.0)),
                ("red-1".to_owned(), None, None),
            ],
        )
    }

    fn rated_names(query: WindowQuery) -> (Vec<String>, IndexWindow) {
        let s = snapshot();
        let w = indices_window_rated(&s, &query, Some(&rated())).expect("window");
        (w.rows.iter().map(|r| r.name.clone()).collect(), w)
    }

    #[test]
    fn rate_sorts_put_missing_rates_last_in_both_directions() {
        let sort = |field: &str, dir: &str| {
            rated_names(WindowQuery {
                sort: Some(field.into()),
                dir: Some(dir.into()),
                ..q()
            })
            .0
        };
        assert_eq!(
            sort("indexing", "desc"),
            ["logs-b", "Logs-A", "logs-c", "closed-1", "red-1"]
        );
        assert_eq!(
            sort("indexing", "asc"),
            ["logs-c", "Logs-A", "logs-b", "closed-1", "red-1"]
        );
        assert_eq!(
            sort("search", "desc"),
            ["logs-c", "Logs-A", "logs-b", "closed-1", "red-1"]
        );
    }

    #[test]
    fn rows_carry_rates_and_the_window_says_whether_they_are_ready() {
        let (_, w) = rated_names(q());
        let a = w.rows.iter().find(|r| r.name == "Logs-A").expect("row");
        assert_eq!((a.indexing_per_s, a.search_per_s), (Some(2.0), Some(1.0)));
        assert_eq!(
            w.rates,
            Some(ap_api::WindowRates {
                ready: true,
                window_s: Some(10.0)
            })
        );
        // Without rates the answer has none (and the rate sorts fall back to the name order).
        let s = snapshot();
        let plain = indices_window_rated(
            &s,
            &WindowQuery {
                sort: Some("indexing".into()),
                ..q()
            },
            None,
        )
        .expect("window");
        assert!(plain.rates.is_none() && plain.rows.iter().all(|r| r.indexing_per_s.is_none()));
        assert_eq!(
            names(&plain),
            ["closed-1", "Logs-A", "logs-b", "logs-c", "red-1"]
        );
    }

    #[test]
    fn writing_keeps_only_indices_with_a_rate_above_zero() {
        let (names, w) = rated_names(WindowQuery {
            writing: Some(true),
            ..q()
        });
        assert_eq!(names, ["Logs-A", "logs-b"]);
        assert_eq!((w.total, w.matched), (5, 2));
        // Combined with the name filter.
        let (names, _) = rated_names(WindowQuery {
            writing: Some(true),
            q: Some("logs-b".into()),
            ..q()
        });
        assert_eq!(names, ["logs-b"]);
        // Rates that are not ready yet: nothing is known to write.
        let s = snapshot();
        let early =
            crate::rates::IndexRates::from_rates(1, None, [("logs-b".to_owned(), None, None)]);
        let w = indices_window_rated(
            &s,
            &WindowQuery {
                writing: Some(true),
                ..q()
            },
            Some(&early),
        )
        .expect("window");
        assert_eq!(w.matched, 0);
        assert!(!w.rates.expect("state").ready);
    }

    #[test]
    fn rate_window_detection() {
        assert!(!index_window_needs_rates(&q()));
        for sort in ["indexing", "SEARCH"] {
            assert!(index_window_needs_rates(&WindowQuery {
                sort: Some(sort.into()),
                ..q()
            }));
        }
        assert!(index_window_needs_rates(&WindowQuery {
            writing: Some(true),
            ..q()
        }));
        assert!(!index_window_needs_rates(&WindowQuery {
            sort: Some("store".into()),
            ..q()
        }));
    }
}
