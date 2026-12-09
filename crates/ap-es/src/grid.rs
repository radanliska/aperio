//! Data of the index x node shard grid and of the per-index shard listing (ARCHITECTURE 5.2).
//!
//! The browser never holds the 50k x 200 matrix. Rows are the indices of the (filtered, sorted)
//! index list, columns are the nodes sorted by name plus one pseudo column for shards without a
//! node. A request is either a *slice* (a window of rows, one cell per non-empty (index, node)
//! pair) or an *aggregate* (rows bucketed K at a time, one tile per non-empty (bucket, node
//! group) pair). Both walk the per-index shard lists of the columnar snapshot, so a request costs
//! O(shards of the selected rows) and allocates only what it returns.

use ap_api::{
    GridBucket, GridCols, GridData, GridQuery, GridResponse, GridRow, ShardRow, ShardsResponse,
};

use crate::gridrate::RateSource;
use crate::query::{QueryError, node_row_mask, select};
use crate::snapshot::ClusterSnapshot;
use crate::sort::{NodeSort, SortDir};
use crate::tables::{Health, NONE_ID, NULL_U64, ShardState};

pub const SLICE_DEFAULT_ROWS: u32 = 100;
pub const SLICE_MAX_ROWS: u32 = 200;
pub const AGGREGATE_DEFAULT_BUCKETS: u32 = 200;
pub const AGGREGATE_MAX_BUCKETS: u32 = 500;
pub const MAX_BUCKET: u32 = 100_000;
pub const MAX_COLS: u32 = 1000;
pub const MAX_NODE_BUCKET: u32 = 1000;

/// Cell state codes, ordered by severity (the worst state of a cell wins).
const CODE_STARTED: u32 = 0;
const CODE_RELOCATING: u32 = 1;
const CODE_INITIALIZING: u32 = 2;
const CODE_UNASSIGNED: u32 = 3;

fn state_code(state: ShardState) -> u32 {
    match state {
        ShardState::Started => CODE_STARTED,
        ShardState::Relocating => CODE_RELOCATING,
        // An unknown state is treated as not-yet-started.
        ShardState::Initializing | ShardState::Unknown => CODE_INITIALIZING,
        ShardState::Unassigned => CODE_UNASSIGNED,
    }
}

fn bad(msg: impl Into<String>) -> QueryError {
    QueryError::BadRequest(msg.into())
}

/// Rank of a node that the role filter hides (it has no column).
const HIDDEN: u32 = u32::MAX;

/// Column layout: node ids ranked by name, grouped `node_bucket` at a time, plus the pseudo
/// column for shards without a node. With a role filter only the matching nodes are ranked
/// (bucketing applies to that narrowed list); the other nodes have no column.
struct Layout {
    /// Node ids in name order (the shown nodes only).
    order: Vec<u32>,
    /// Name rank of every node id among the shown nodes; [`HIDDEN`] for hidden nodes.
    rank: Vec<u32>,
    node_bucket: u32,
    /// Number of node columns; also the position of the pseudo column.
    groups: u32,
}

impl Layout {
    fn new(s: &ClusterSnapshot, node_bucket: u32, shown: Option<&[bool]>) -> Self {
        let order: Vec<u32> = s
            .nodes
            .sorted(NodeSort::Name, SortDir::Asc)
            .iter()
            .copied()
            .filter(|&id| shown.is_none_or(|m| m[id as usize]))
            .collect();
        let mut rank = vec![HIDDEN; s.nodes.len()];
        for (pos, &id) in order.iter().enumerate() {
            rank[id as usize] = pos as u32;
        }
        let groups = (order.len() as u32).div_ceil(node_bucket);
        Self {
            order,
            rank,
            node_bucket,
            groups,
        }
    }

    fn total(&self) -> u32 {
        self.groups + 1
    }

    /// Column of a shard row's node id; [`HIDDEN`] (outside every column window) for a node
    /// that the role filter hides.
    fn col(&self, node: u32) -> u32 {
        match self.rank.get(node as usize) {
            Some(&HIDDEN) if node != NONE_ID => HIDDEN,
            Some(&r) if node != NONE_ID => r / self.node_bucket,
            _ => self.groups,
        }
    }

    fn cols(&self, s: &ClusterSnapshot, offset: u32, limit: u32) -> GridCols {
        let end = offset.saturating_add(limit).min(self.total());
        let names = (offset.min(end)..end)
            .map(|c| {
                (c < self.groups).then(|| {
                    let first = self.order[(c * self.node_bucket) as usize];
                    s.nodes.name(first as usize).to_owned()
                })
            })
            .collect();
        GridCols {
            offset: offset.min(end),
            total: self.total(),
            node_bucket: self.node_bucket,
            names,
        }
    }
}

fn param(
    value: Option<u32>,
    default: u32,
    min: u32,
    max: u32,
    name: &str,
) -> Result<u32, QueryError> {
    match value {
        None => Ok(default),
        Some(v) if v < min || v > max => Err(bad(format!(
            "{name} must be between {min} and {max}, got {v}"
        ))),
        Some(v) => Ok(v),
    }
}

/// What the cells and tiles are colored by (`GET grid?metric=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// Shard state and density; the answer carries no extra numbers.
    State,
    /// Store bytes of the shard copies, from the snapshot.
    Size,
    /// Indexing docs/s from the counter samples of the Rates screen.
    Rate,
}

impl Metric {
    pub fn parse(value: Option<&str>) -> Result<Self, QueryError> {
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            None | Some("state") => Ok(Self::State),
            Some("size") => Ok(Self::Size),
            Some("rate") => Ok(Self::Rate),
            Some(other) => Err(bad(format!(
                "unknown metric {other:?}: use state, size, or rate"
            ))),
        }
    }
}

/// The per-cell number to add up besides the shard counts.
enum Layer<'a> {
    State,
    Size,
    Rate(&'a RateSource),
}

impl Layer<'_> {
    fn active(&self) -> bool {
        !matches!(self, Layer::State)
    }

    /// A sum as sent: whole bytes, or docs/s to two decimals (keeps the JSON short; the color
    /// steps start at 0.1 docs/s).
    fn finish(&self, v: f64) -> f64 {
        match self {
            Layer::Size => v.round(),
            Layer::Rate(_) => (v * 100.0).round() / 100.0,
            Layer::State => v,
        }
    }

    /// What one assigned shard copy of index `i` is worth: the index rate divided evenly over its
    /// assigned copies for a rate (the counters are index totals, so there is no primary/replica
    /// split), nothing for the other layers.
    fn unit(&self, s: &ClusterSnapshot, i: usize, rows: &[u32]) -> f64 {
        let Layer::Rate(src) = self else { return 0.0 };
        let Some(rate) = src.rate_of(s.indices.name(i)) else {
            return 0.0;
        };
        let assigned = rows
            .iter()
            .filter(|&&r| s.shards.node[r as usize] != NONE_ID)
            .count();
        if assigned == 0 {
            0.0
        } else {
            rate / assigned as f64
        }
    }

    /// The value of one shard copy.
    fn shard(&self, s: &ClusterSnapshot, row: usize, unit: f64) -> f64 {
        match self {
            Layer::State => 0.0,
            Layer::Size => match s.shards.store[row] {
                NULL_U64 => 0.0,
                bytes => bytes as f64,
            },
            Layer::Rate(_) => {
                if s.shards.node[row] == NONE_ID {
                    0.0
                } else {
                    unit
                }
            }
        }
    }
}

/// Answers `GET grid` for one snapshot (no rate source: `metric=rate` is then not ready).
pub fn grid(s: &ClusterSnapshot, q: &GridQuery) -> Result<GridResponse, QueryError> {
    grid_with(s, q, None)
}

/// Answers `GET grid`. `rates` is the counter pair of the Rates screen, read without any
/// Elasticsearch call; it only matters for `metric=rate`.
pub fn grid_with(
    s: &ClusterSnapshot,
    q: &GridQuery,
    rates: Option<&RateSource>,
) -> Result<GridResponse, QueryError> {
    let metric = Metric::parse(q.metric.as_deref())?;
    let rates = rates.filter(|r| r.ready());
    let layer = match (metric, rates) {
        (Metric::Size, _) => Layer::Size,
        (Metric::Rate, Some(src)) => Layer::Rate(src),
        _ => Layer::State,
    };
    let bucket = param(q.bucket, 1, 1, MAX_BUCKET, "bucket")?;
    let node_bucket = param(q.node_bucket, 1, 1, MAX_NODE_BUCKET, "node_bucket")?;
    let aggregate = bucket > 1;
    let (default_limit, max_limit) = if aggregate {
        (AGGREGATE_DEFAULT_BUCKETS, AGGREGATE_MAX_BUCKETS)
    } else {
        (SLICE_DEFAULT_ROWS, SLICE_MAX_ROWS)
    };
    let limit = q.limit.unwrap_or(default_limit).min(max_limit);
    let offset = q.offset.unwrap_or(0);
    let mut selection = select(
        s,
        q.sort.as_deref(),
        q.dir.as_deref(),
        (
            q.q.as_deref(),
            q.health.as_deref(),
            q.status.as_deref(),
            q.shard_state.as_deref(),
        ),
    )?;
    let shown = node_row_mask(
        s,
        None,
        q.role.as_deref(),
        q.role_mode.as_deref(),
        q.attr.as_deref(),
    )?;
    let layout = Layout::new(s, node_bucket, shown.as_deref());
    if shown.is_some() && !q.show_empty_rows.unwrap_or(false) {
        selection.restrict(&rows_with_shown_shards(s, &layout));
    }
    let col_offset = q.col_offset.unwrap_or(0);
    let col_limit = q
        .col_limit
        .unwrap_or_else(|| layout.total().min(MAX_COLS))
        .min(MAX_COLS);
    let cols = layout.cols(s, col_offset, col_limit);
    let c0 = cols.offset;
    let c1 = cols.offset + cols.names.len() as u32;

    let (data, values, matched) = if aggregate {
        let ids = selection.all();
        let matched = ids.len() as u32;
        let first = (u64::from(offset) * u64::from(bucket)).min(ids.len() as u64) as usize;
        let last = (u64::from(offset.saturating_add(limit)) * u64::from(bucket))
            .min(ids.len() as u64) as usize;
        let (data, values) =
            aggregate_tiles(s, &layout, &ids[first..last], bucket, (c0, c1), &layer);
        (data, values, matched)
    } else {
        let (ids, matched) = selection.cut(offset, limit);
        let (data, values) = slice_cells(s, &layout, &ids, (c0, c1), &layer);
        (data, values, matched)
    };
    let (metric_name, rate_ready) = match metric {
        Metric::State => (None, None),
        Metric::Size => (Some("size"), None),
        Metric::Rate => (Some("rate"), Some(rates.is_some())),
    };
    let rate_src = rates.filter(|_| metric == Metric::Rate);

    Ok(GridResponse {
        version: s.version,
        taken_at: s.taken_at,
        total: u32::try_from(s.indices.len()).unwrap_or(u32::MAX),
        matched,
        bucket,
        offset,
        cols,
        data,
        metric: metric_name.map(str::to_owned),
        values: layer.active().then_some(values),
        rate_ready,
        rate_window_s: rate_src.and_then(RateSource::window_s),
        rate_taken_at: rate_src.map(RateSource::taken_at),
    })
}

/// Per index (by storage id): has a shard on a shown node, or an unassigned one. One linear pass
/// over the shard table.
fn rows_with_shown_shards(s: &ClusterSnapshot, layout: &Layout) -> Vec<bool> {
    let mut keep = vec![false; s.indices.len()];
    for row in 0..s.shards.len() {
        if let Some(k) = keep.get_mut(s.shards.index[row] as usize)
            && !*k
            && layout.col(s.shards.node[row]) != HIDDEN
        {
            *k = true;
        }
    }
    keep
}

fn slice_cells(
    s: &ClusterSnapshot,
    layout: &Layout,
    ids: &[u32],
    (c0, c1): (u32, u32),
    layer: &Layer<'_>,
) -> (GridData, Vec<f64>) {
    let t = &s.indices;
    let by = s.shards.by_index(t.len());
    let rows: Vec<GridRow> = ids
        .iter()
        .map(|&i| {
            let i = i as usize;
            GridRow {
                name: t.name(i).to_owned(),
                health: t.health_of(i).map(|h| h.as_str().to_owned()),
                status: if t.closed[i] { "close" } else { "open" }.to_owned(),
            }
        })
        .collect();

    let mut cells: Vec<u32> = Vec::new();
    let mut values: Vec<f64> = Vec::new();
    // (column, state code, primary, value) of every shard of the current row.
    let mut scratch: Vec<(u32, u32, u32, f64)> = Vec::new();
    for (r, &id) in ids.iter().enumerate() {
        scratch.clear();
        let copies = by.of(id as usize);
        let unit = layer.unit(s, id as usize, copies);
        for &row in copies {
            let row = row as usize;
            let col = layout.col(s.shards.node[row]);
            if col >= c0 && col < c1 {
                scratch.push((
                    col,
                    state_code(s.shards.state(row)),
                    u32::from(s.shards.is_primary(row)),
                    layer.shard(s, row, unit),
                ));
            }
        }
        scratch.sort_unstable_by_key(|&(col, ..)| col);
        let mut at = 0;
        while at < scratch.len() {
            let col = scratch[at].0;
            let (mut count, mut worst, mut primary, mut value) = (0u32, 0u32, 0u32, 0.0f64);
            while at < scratch.len() && scratch[at].0 == col {
                count += 1;
                worst = worst.max(scratch[at].1);
                primary |= scratch[at].2;
                value += scratch[at].3;
                at += 1;
            }
            cells.extend_from_slice(&[r as u32, col - c0, count << 3 | primary << 2 | worst]);
            if layer.active() {
                values.push(layer.finish(value));
            }
        }
    }
    (GridData::Slice { rows, cells }, values)
}

fn aggregate_tiles(
    s: &ClusterSnapshot,
    layout: &Layout,
    ids: &[u32],
    bucket: u32,
    (c0, c1): (u32, u32),
    layer: &Layer<'_>,
) -> (GridData, Vec<f64>) {
    let t = &s.indices;
    let by = s.shards.by_index(t.len());
    let ncols = (c1 - c0) as usize;
    let bucket = bucket as usize;
    let nbuckets = ids.len().div_ceil(bucket);

    // total, relocating, initializing, unassigned, unassigned primaries
    const W: usize = 5;
    let mut acc = vec![0u32; nbuckets * ncols * W];
    let mut sums = vec![0.0f64; if layer.active() { nbuckets * ncols } else { 0 }];
    let mut buckets = Vec::with_capacity(nbuckets);
    for (b, chunk) in ids.chunks(bucket).enumerate() {
        let (mut red, mut yellow, mut closed) = (0u32, 0u32, 0u32);
        for &id in chunk {
            let i = id as usize;
            closed += u32::from(t.closed[i]);
            match t.health_of(i) {
                Some(Health::Red) => red += 1,
                Some(Health::Yellow) => yellow += 1,
                _ => {}
            }
            let copies = by.of(i);
            let unit = layer.unit(s, i, copies);
            for &row in copies {
                let row = row as usize;
                let col = layout.col(s.shards.node[row]);
                if col < c0 || col >= c1 {
                    continue;
                }
                let at = (b * ncols + (col - c0) as usize) * W;
                if layer.active() {
                    sums[b * ncols + (col - c0) as usize] += layer.shard(s, row, unit);
                }
                acc[at] += 1;
                match state_code(s.shards.state(row)) {
                    CODE_RELOCATING => acc[at + 1] += 1,
                    CODE_INITIALIZING => acc[at + 2] += 1,
                    CODE_UNASSIGNED => {
                        acc[at + 3] += 1;
                        acc[at + 4] += u32::from(s.shards.is_primary(row));
                    }
                    _ => {}
                }
            }
        }
        buckets.push(GridBucket {
            first: t.name(chunk[0] as usize).to_owned(),
            last: t.name(chunk[chunk.len() - 1] as usize).to_owned(),
            count: chunk.len() as u32,
            red,
            yellow,
            closed,
        });
    }

    let mut tiles = Vec::new();
    let mut values = Vec::new();
    for b in 0..nbuckets {
        for c in 0..ncols {
            let at = (b * ncols + c) * W;
            if acc[at] != 0 {
                tiles.push(b as u32);
                tiles.push(c as u32);
                tiles.extend_from_slice(&acc[at..at + W]);
                if layer.active() {
                    values.push(layer.finish(sums[b * ncols + c]));
                }
            }
        }
    }
    (GridData::Aggregate { buckets, tiles }, values)
}

/// The shards of one index (`GET shards?index=`), ordered by shard number with the primary first.
/// `None` when the snapshot has no such index.
pub fn shards_of(s: &ClusterSnapshot, index: &str) -> Option<ShardsResponse> {
    let t = &s.indices;
    let id = (0..t.len()).find(|&i| t.name(i) == index)?;
    let sh = &s.shards;
    let mut rows: Vec<u32> = sh.by_index(t.len()).of(id).to_vec();
    rows.sort_by_key(|&r| (sh.shard[r as usize], !sh.is_primary(r as usize), r));
    let node_name = |node: u32| (node != NONE_ID).then(|| s.nodes.name(node as usize).to_owned());
    let shards = rows
        .iter()
        .map(|&r| {
            let r = r as usize;
            let state = sh.state(r);
            let opt = |v: u64| (v != NULL_U64).then_some(v);
            ShardRow {
                shard: u32::from(sh.shard[r]),
                primary: sh.is_primary(r),
                state: state.as_str().to_owned(),
                docs: opt(sh.docs[r]),
                store_bytes: opt(sh.store[r]),
                node: node_name(sh.node[r]),
                relocating_to: if state == ShardState::Relocating {
                    sh.relocating_target(r).and_then(node_name)
                } else {
                    None
                },
                unassigned_reason: sh.reason_of(r).map(str::to_owned),
            }
        })
        .collect();
    Some(ShardsResponse {
        version: s.version,
        taken_at: s.taken_at,
        index: t.name(id).to_owned(),
        shards,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDICES: &str = r#"[
      {"index":"idx-c","uuid":"u3","health":"green","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"},
      {"index":"closed-1","uuid":"u0","health":null,"status":"close","pri":"1","rep":"1","docs.count":null,"store.size":null,"pri.store.size":null,"creation.date":"1"},
      {"index":"red-1","uuid":"u4","health":"red","status":"open","pri":"2","rep":"0","docs.count":"0","store.size":"0","pri.store.size":"0","creation.date":"1"},
      {"index":"idx-a","uuid":"u1","health":"green","status":"open","pri":"1","rep":"1","docs.count":"10","store.size":"40","pri.store.size":"20","creation.date":"1"},
      {"index":"idx-b","uuid":"u2","health":"yellow","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"}
    ]"#;

    const SHARDS: &str = r#"[
      {"index":"idx-a","shard":"0","prirep":"r","state":"RELOCATING","docs":"10","store":"20","node":"n1 -> 10.0.0.3 xyz n3","unassigned.reason":null},
      {"index":"idx-a","shard":"0","prirep":"p","state":"STARTED","docs":"10","store":"20","node":"n2","unassigned.reason":null},
      {"index":"idx-b","shard":"0","prirep":"p","state":"STARTED","docs":"5","store":"10","node":"n1","unassigned.reason":null},
      {"index":"idx-b","shard":"0","prirep":"r","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"NODE_LEFT"},
      {"index":"idx-c","shard":"0","prirep":"p","state":"STARTED","docs":"5","store":"10","node":"n3","unassigned.reason":null},
      {"index":"idx-c","shard":"0","prirep":"r","state":"STARTED","docs":"5","store":"10","node":"n1","unassigned.reason":null},
      {"index":"red-1","shard":"1","prirep":"p","state":"INITIALIZING","docs":null,"store":null,"node":"n2","unassigned.reason":""},
      {"index":"red-1","shard":"2","prirep":"p","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"ALLOCATION_FAILED"},
      {"index":"gone","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n1","unassigned.reason":null}
    ]"#;

    const NODES: &str = r#"[
      {"name":"n2","ip":"10.0.0.2","node.role":"dim","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"},
      {"name":"n1","ip":"10.0.0.1","node.role":"dim","master":"*","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"},
      {"name":"n3","ip":"10.0.0.3","node.role":"dim","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"}
    ]"#;

    fn snapshot() -> ClusterSnapshot {
        ClusterSnapshot::from_bodies(
            INDICES.as_bytes(),
            SHARDS.as_bytes(),
            NODES.as_bytes(),
            br#"{"status":"red"}"#,
            false,
            1,
        )
        .expect("snapshot")
    }

    fn q() -> GridQuery {
        GridQuery::default()
    }

    fn slice(g: &GridResponse) -> (&[GridRow], &[u32]) {
        match &g.data {
            GridData::Slice { rows, cells } => (rows, cells),
            GridData::Aggregate { .. } => panic!("expected a slice"),
        }
    }

    fn agg(g: &GridResponse) -> (&[GridBucket], &[u32]) {
        match &g.data {
            GridData::Aggregate { buckets, tiles } => (buckets, tiles),
            GridData::Slice { .. } => panic!("expected an aggregate"),
        }
    }

    fn names(cols: &GridCols) -> Vec<Option<&str>> {
        cols.names.iter().map(|n| n.as_deref()).collect()
    }

    // Index order by name: closed-1, idx-a, idx-b, idx-c, red-1. Columns: n1, n2, n3, pseudo.

    #[test]
    fn slice_cells_and_columns() {
        let s = snapshot();
        let g = grid(&s, &q()).expect("grid");
        assert_eq!((g.matched, g.total, g.bucket, g.offset), (5, 5, 1, 0));
        assert_eq!(g.cols.total, 4);
        assert_eq!(names(&g.cols), [Some("n1"), Some("n2"), Some("n3"), None]);
        let (rows, cells) = slice(&g);
        let row_names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(row_names, ["closed-1", "idx-a", "idx-b", "idx-c", "red-1"]);
        assert_eq!(rows[0].status, "close");
        assert_eq!(rows[0].health, None);
        assert_eq!(rows[4].health.as_deref(), Some("red"));
        #[rustfmt::skip]
        let expected: Vec<u32> = vec![
            1, 0, 1 << 3 | 1,           // idx-a on n1: relocating replica
            1, 1, 1 << 3 | 1 << 2,      // idx-a on n2: started primary
            2, 0, 1 << 3 | 1 << 2,      // idx-b on n1: started primary
            2, 3, 1 << 3 | 3,           // idx-b: unassigned replica
            3, 0, 1 << 3,               // idx-c on n1: started replica
            3, 2, 1 << 3 | 1 << 2,      // idx-c on n3: started primary
            4, 1, 1 << 3 | 1 << 2 | 2,  // red-1 on n2: initializing primary
            4, 3, 1 << 3 | 1 << 2 | 3,  // red-1: unassigned primary
        ];
        assert_eq!(cells, expected.as_slice());
    }

    #[test]
    fn slice_window_and_column_window() {
        let s = snapshot();
        let g = grid(
            &s,
            &GridQuery {
                offset: Some(1),
                limit: Some(2),
                col_offset: Some(1),
                col_limit: Some(2),
                ..q()
            },
        )
        .expect("grid");
        assert_eq!((g.matched, g.offset), (5, 1));
        assert_eq!((g.cols.offset, g.cols.total), (1, 4));
        assert_eq!(names(&g.cols), [Some("n2"), Some("n3")]);
        let (rows, cells) = slice(&g);
        assert_eq!(rows.len(), 2);
        // idx-a (row 0) only has n2 (col 0) in the window; idx-b (row 1) has nothing there
        assert_eq!(cells, [0, 0, 1 << 3 | 1 << 2]);
        // a column window starting at the pseudo column
        let g = grid(
            &s,
            &GridQuery {
                col_offset: Some(3),
                ..q()
            },
        )
        .expect("grid");
        assert_eq!(names(&g.cols), [None]);
        assert_eq!(slice(&g).1.len(), 3 * 2);
    }

    #[test]
    fn filter_and_sort_match_the_index_list() {
        let s = snapshot();
        let g = grid(
            &s,
            &GridQuery {
                health: Some("yellow,red".into()),
                sort: Some("health".into()),
                dir: Some("desc".into()),
                ..q()
            },
        )
        .expect("grid");
        let (rows, _) = slice(&g);
        let row_names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(row_names, ["red-1", "idx-b"]);
        assert_eq!((g.matched, g.total), (2, 5));
        assert!(
            grid(
                &s,
                &GridQuery {
                    sort: Some("nope".into()),
                    ..q()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn node_bucket_merges_columns_but_not_the_pseudo_column() {
        let s = snapshot();
        let g = grid(
            &s,
            &GridQuery {
                node_bucket: Some(2),
                ..q()
            },
        )
        .expect("grid");
        // groups: [n1, n2] and [n3]; pseudo column last
        assert_eq!(g.cols.total, 3);
        assert_eq!(g.cols.node_bucket, 2);
        assert_eq!(names(&g.cols), [Some("n1"), Some("n3"), None]);
        let (_, cells) = slice(&g);
        // idx-a: the relocating replica on n1 and the started primary on n2 share a cell:
        // count 2, has a primary, worst state relocating
        assert_eq!(&cells[0..3], &[1, 0, 2 << 3 | 1 << 2 | 1]);
    }

    #[test]
    fn aggregate_tiles_and_buckets() {
        let s = snapshot();
        let g = grid(
            &s,
            &GridQuery {
                bucket: Some(2),
                ..q()
            },
        )
        .expect("grid");
        assert_eq!((g.bucket, g.matched), (2, 5));
        let (buckets, tiles) = agg(&g);
        assert_eq!(buckets.len(), 3);
        assert_eq!(
            (buckets[0].first.as_str(), buckets[0].last.as_str()),
            ("closed-1", "idx-a")
        );
        assert_eq!((buckets[0].count, buckets[0].closed), (2, 1));
        assert_eq!(
            (buckets[1].count, buckets[1].yellow, buckets[1].red),
            (2, 1, 0)
        );
        assert_eq!((buckets[2].count, buckets[2].red), (1, 1));
        // tile = row, col, total, relocating, initializing, unassigned, unassigned primaries
        #[rustfmt::skip]
        let expected = [
            0, 0, 1, 1, 0, 0, 0, // bucket 0 on n1: the relocating replica
            0, 1, 1, 0, 0, 0, 0, // bucket 0 on n2: started primary
            1, 0, 2, 0, 0, 0, 0, // bucket 1 on n1: idx-b primary, idx-c replica
            1, 2, 1, 0, 0, 0, 0, // bucket 1 on n3
            1, 3, 1, 0, 0, 1, 0, // bucket 1 unassigned replica
            2, 1, 1, 0, 1, 0, 0, // bucket 2 on n2: initializing primary
            2, 3, 1, 0, 0, 1, 1, // bucket 2 unassigned primary
        ];
        assert_eq!(tiles, expected);

        // a bucket window
        let g = grid(
            &s,
            &GridQuery {
                bucket: Some(2),
                offset: Some(2),
                limit: Some(5),
                ..q()
            },
        )
        .expect("grid");
        let (buckets, tiles) = agg(&g);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].first, "red-1");
        assert_eq!(tiles.len(), 14);
        // an offset past the end is an empty answer, not an error
        let g = grid(
            &s,
            &GridQuery {
                bucket: Some(2),
                offset: Some(9),
                ..q()
            },
        )
        .expect("grid");
        assert!(agg(&g).0.is_empty() && agg(&g).1.is_empty());
    }

    #[test]
    fn aggregate_totals_match_the_shard_table() {
        let s = snapshot();
        for (bucket, nb) in [(2, 1), (3, 2), (5, 3), (100, 1000)] {
            let g = grid(
                &s,
                &GridQuery {
                    bucket: Some(bucket),
                    node_bucket: Some(nb),
                    ..q()
                },
            )
            .expect("grid");
            let (_, tiles) = agg(&g);
            let total: u32 = tiles.chunks(7).map(|t| t[2]).sum();
            // the "gone" index has no row in the index table, so its shard is not on the grid
            assert_eq!(total, s.shards.len() as u32 - 1, "bucket {bucket}/{nb}");
        }
    }

    // Roles: the test nodes all carry `dim`; make n3 a warm node and n2 coordinating-only so the
    // role filter has something to tell apart.
    const ROLE_NODES: &str = r#"[
      {"name":"n2","ip":"10.0.0.2","node.role":"-","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"},
      {"name":"n1","ip":"10.0.0.1","node.role":"hm","master":"*","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"},
      {"name":"n3","ip":"10.0.0.3","node.role":"w","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"}
    ]"#;

    fn role_snapshot() -> ClusterSnapshot {
        ClusterSnapshot::from_bodies(
            INDICES.as_bytes(),
            SHARDS.as_bytes(),
            ROLE_NODES.as_bytes(),
            br#"{"status":"red"}"#,
            false,
            1,
        )
        .expect("snapshot")
    }

    fn role_q(role: &str) -> GridQuery {
        GridQuery {
            role: Some(role.into()),
            ..q()
        }
    }

    fn row_names(g: &GridResponse) -> Vec<&str> {
        slice(g).0.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn role_filter_narrows_the_columns_and_keeps_the_unassigned_column() {
        let s = role_snapshot();
        let g = grid(&s, &role_q("warm")).expect("grid");
        assert_eq!(g.cols.total, 2);
        assert_eq!(names(&g.cols), [Some("n3"), None]);
        // idx-c has its primary on n3; idx-a (relocating replica n1 -> n3 is reported on n1) and
        // red-1/idx-b have only unassigned or other-node shards; unassigned ones keep the row
        assert_eq!(row_names(&g), ["idx-b", "idx-c", "red-1"]);
        assert_eq!((g.matched, g.total), (3, 5));
        // cells: only n3 (column 0) and the unassigned column (1)
        #[rustfmt::skip]
        let expected: Vec<u32> = vec![
            0, 1, 1 << 3 | 3,           // idx-b: unassigned replica
            1, 0, 1 << 3 | 1 << 2,      // idx-c on n3: started primary
            2, 1, 1 << 3 | 1 << 2 | 3,  // red-1: unassigned primary
        ];
        assert_eq!(slice(&g).1, expected.as_slice());
    }

    #[test]
    fn role_filter_hides_rows_without_shards_on_shown_nodes_unless_asked() {
        let s = role_snapshot();
        // coordinating-only n2: idx-a and red-1 (initializing shard) have shards there; idx-b and
        // red-1 have unassigned shards; closed-1 has no shard at all; idx-c only sits on n1/n3
        let g = grid(&s, &role_q("coordinating")).expect("grid");
        assert_eq!(names(&g.cols), [Some("n2"), None]);
        assert_eq!(row_names(&g), ["idx-a", "idx-b", "red-1"]);
        assert_eq!((g.matched, g.total), (3, 5));
        // show_empty_rows keeps every row, the columns stay narrowed
        let g = grid(
            &s,
            &GridQuery {
                show_empty_rows: Some(true),
                ..role_q("coordinating")
            },
        )
        .expect("grid");
        assert_eq!(names(&g.cols), [Some("n2"), None]);
        assert_eq!(g.matched, 5);
        assert_eq!(row_names(&g).len(), 5);
        // without a role filter the switch does nothing
        let g = grid(
            &s,
            &GridQuery {
                show_empty_rows: Some(false),
                ..q()
            },
        )
        .expect("grid");
        assert_eq!((g.matched, g.cols.total), (5, 4));
    }

    #[test]
    fn attr_filter_narrows_the_columns_like_the_role_filter() {
        let mut s = role_snapshot();
        let rows = vec![
            ("n1".to_owned(), "zone".to_owned(), "dc1".to_owned()),
            ("n2".to_owned(), "zone".to_owned(), "dc2".to_owned()),
            ("n3".to_owned(), "zone".to_owned(), "dc1".to_owned()),
        ];
        s.nodes.attrs = crate::snapshot::attrs_of(&s.nodes, &rows);
        let attr_q = |attr: &str| GridQuery {
            attr: Some(attr.into()),
            ..q()
        };
        let g = grid(&s, &attr_q("zone:dc1")).expect("grid");
        assert_eq!(names(&g.cols), [Some("n1"), Some("n3"), None]);
        let g = grid(&s, &attr_q("zone:dc2")).expect("grid");
        assert_eq!(names(&g.cols), [Some("n2"), None]);
        // several values are alternatives; it combines with a role by AND
        let g = grid(&s, &attr_q("zone:dc1,zone:dc2")).expect("grid");
        assert_eq!(names(&g.cols), [Some("n1"), Some("n2"), Some("n3"), None]);
        let g = grid(
            &s,
            &GridQuery {
                role: Some("warm".into()),
                ..attr_q("zone:dc1")
            },
        )
        .expect("grid");
        assert_eq!(names(&g.cols), [Some("n3"), None]);
        // a value nobody has leaves only the unassigned column; a malformed value is a 400
        let g = grid(&s, &attr_q("zone:dc9")).expect("grid");
        assert_eq!(names(&g.cols), [None]);
        assert!(grid(&s, &attr_q("zone")).is_err());
    }

    #[test]
    fn role_filter_and_mode_and_unknown_values() {
        let s = role_snapshot();
        // or (default): hot or warm = n1, n3; and: hot and master = n1 only
        let g = grid(&s, &role_q("hot,warm")).expect("grid");
        assert_eq!(names(&g.cols), [Some("n1"), Some("n3"), None]);
        let g = grid(
            &s,
            &GridQuery {
                role_mode: Some("and".into()),
                ..role_q("hot,master")
            },
        )
        .expect("grid");
        assert_eq!(names(&g.cols), [Some("n1"), None]);
        // nothing matches: only the unassigned column and the rows with unassigned shards
        let g = grid(&s, &role_q("frozen")).expect("grid");
        assert_eq!(names(&g.cols), [None]);
        assert_eq!(row_names(&g), ["idx-b", "red-1"]);
        assert!(grid(&s, &role_q("bogus")).is_err());
        assert!(
            grid(
                &s,
                &GridQuery {
                    role_mode: Some("xor".into()),
                    ..role_q("hot")
                }
            )
            .is_err()
        );
    }

    #[test]
    fn node_bucket_applies_to_the_narrowed_node_list() {
        let s = role_snapshot();
        // hot or warm = n1, n3; bucket 2 puts both into one column; n2 is not counted
        let g = grid(
            &s,
            &GridQuery {
                node_bucket: Some(2),
                ..role_q("hot,warm")
            },
        )
        .expect("grid");
        assert_eq!(g.cols.total, 2);
        assert_eq!(names(&g.cols), [Some("n1"), None]);
        let g = grid(
            &s,
            &GridQuery {
                node_bucket: Some(2),
                show_empty_rows: Some(true),
                ..role_q("hot,warm")
            },
        )
        .expect("grid");
        // idx-c: replica on n1 and primary on n3 share the first column
        let (rows, cells) = slice(&g);
        let r = rows.iter().position(|r| r.name == "idx-c").expect("row");
        assert!(
            cells
                .chunks(3)
                .any(|c| c[0] == r as u32 && c[1] == 0 && c[2] >> 3 == 2)
        );
    }

    #[test]
    fn aggregate_counts_only_shown_columns_and_hides_empty_rows() {
        let s = role_snapshot();
        let g = grid(
            &s,
            &GridQuery {
                bucket: Some(2),
                ..role_q("warm")
            },
        )
        .expect("grid");
        // rows kept: idx-b, idx-c, red-1 (see the slice test); matched counts them
        assert_eq!(g.matched, 3);
        assert_eq!(names(&g.cols), [Some("n3"), None]);
        let (buckets, tiles) = agg(&g);
        assert_eq!(buckets.len(), 2);
        assert_eq!(
            (buckets[0].first.as_str(), buckets[0].last.as_str()),
            ("idx-b", "idx-c")
        );
        assert_eq!(buckets[1].first, "red-1");
        // total shards on n3 + unassigned over the three kept indices: idx-b unassigned replica,
        // idx-c primary on n3, red-1 unassigned primary
        let total: u32 = tiles.chunks(7).map(|t| t[2]).sum();
        assert_eq!(total, 3);
        // with all rows kept the totals are the same (the other rows have no shard in the columns)
        let g = grid(
            &s,
            &GridQuery {
                bucket: Some(2),
                show_empty_rows: Some(true),
                ..role_q("warm")
            },
        )
        .expect("grid");
        assert_eq!(g.matched, 5);
        let total: u32 = agg(&g).1.chunks(7).map(|t| t[2]).sum();
        assert_eq!(total, 3);
    }

    #[test]
    fn rejects_bad_parameters_and_caps_limits() {
        let s = snapshot();
        for query in [
            GridQuery {
                bucket: Some(0),
                ..q()
            },
            GridQuery {
                bucket: Some(MAX_BUCKET + 1),
                ..q()
            },
            GridQuery {
                node_bucket: Some(0),
                ..q()
            },
            GridQuery {
                node_bucket: Some(MAX_NODE_BUCKET + 1),
                ..q()
            },
        ] {
            assert!(grid(&s, &query).is_err());
        }
        let g = grid(
            &s,
            &GridQuery {
                limit: Some(9999),
                ..q()
            },
        )
        .expect("capped");
        assert_eq!(slice(&g).0.len(), 5);
    }

    fn rate_source(ready: bool) -> RateSource {
        use crate::rates::{IndexCounters, IndexRow};
        use crate::sampling::{Pair, Stamped};
        use std::sync::Arc;
        let rows = |totals: [u64; 4]| IndexCounters {
            rows: ["idx-a", "idx-b", "idx-c", "red-1"]
                .iter()
                .zip(totals)
                .map(|(n, t)| IndexRow {
                    name: (*n).to_owned(),
                    indexing: Some(t),
                    pri_indexing: None,
                    search: None,
                    docs: None,
                    size: None,
                })
                .collect(),
            truncated: false,
        };
        let base = Arc::new(Stamped {
            at_ms: 0,
            value: rows([0, 0, 0, 0]),
        });
        let cur = Arc::new(Stamped {
            at_ms: 10_000,
            value: rows([200, 100, 300, 0]),
        });
        let pair = Pair {
            base: ready.then_some(base),
            cur,
        };
        RateSource::new(pair, 10_000)
    }

    fn metric_q(metric: &str) -> GridQuery {
        GridQuery {
            metric: Some(metric.into()),
            ..q()
        }
    }

    #[test]
    fn rate_layer_spreads_an_index_rate_over_its_assigned_copies() {
        let s = snapshot();
        let src = rate_source(true);
        let g = grid_with(&s, &metric_q("rate"), Some(&src)).expect("grid");
        assert_eq!(g.metric.as_deref(), Some("rate"));
        assert_eq!(g.rate_ready, Some(true));
        assert_eq!(g.rate_window_s, Some(10.0));
        assert_eq!(g.rate_taken_at, Some(10_000));
        // one value per cell, in the order of the cells: idx-a 20/s over its two assigned copies,
        // idx-b 10/s on its only assigned copy (the unassigned one gets nothing), idx-c 30/s over
        // two copies, red-1 has no rate
        let values = g.values.expect("values");
        assert_eq!(values, [10.0, 10.0, 10.0, 0.0, 15.0, 15.0, 0.0, 0.0]);
        assert_eq!(
            values.len() * 3,
            slice(&grid(&s, &q()).expect("plain")).1.len()
        );
    }

    #[test]
    fn rate_layer_sums_per_tile_and_keeps_the_total() {
        let s = snapshot();
        let src = rate_source(true);
        let g = grid_with(
            &s,
            &GridQuery {
                bucket: Some(2),
                ..metric_q("rate")
            },
            Some(&src),
        )
        .expect("grid");
        let (_, tiles) = agg(&g);
        let values = g.values.clone().expect("values");
        assert_eq!(values.len() * 7, tiles.len());
        // tiles: (0,n1) (0,n2) (1,n1) (1,n3) (1,unassigned) (2,n2) (2,unassigned)
        assert_eq!(values, [10.0, 10.0, 25.0, 15.0, 0.0, 0.0, 0.0]);
        assert!((values.iter().sum::<f64>() - 60.0).abs() < 1e-9);
        // a column window keeps the values of its own tiles only
        let g = grid_with(
            &s,
            &GridQuery {
                bucket: Some(2),
                col_offset: Some(2),
                col_limit: Some(1),
                ..metric_q("rate")
            },
            Some(&src),
        )
        .expect("grid");
        assert_eq!(g.values.expect("values"), [15.0]);
    }

    #[test]
    fn rate_layer_is_not_ready_without_two_fresh_samples() {
        let s = snapshot();
        let plain = grid(&s, &q()).expect("plain");
        for src in [None, Some(rate_source(false))] {
            let g = grid_with(&s, &metric_q("rate"), src.as_ref()).expect("grid");
            assert_eq!(g.rate_ready, Some(false));
            assert_eq!(g.values, None);
            assert_eq!(g.rate_window_s, None);
            // the data part is the default one
            assert_eq!(slice(&g).1, slice(&plain).1);
        }
        // the default metric carries no extra fields at all
        assert_eq!(
            (plain.metric, plain.values, plain.rate_ready),
            (None, None, None)
        );
        // a rate source is ignored unless the metric asks for it
        let g = grid_with(&s, &q(), Some(&rate_source(true))).expect("grid");
        assert_eq!((g.metric, g.values, g.rate_ready), (None, None, None));
    }

    #[test]
    fn size_layer_sums_store_bytes_and_unknown_metrics_are_rejected() {
        let s = snapshot();
        let g = grid(&s, &metric_q("size")).expect("grid");
        assert_eq!(g.metric.as_deref(), Some("size"));
        assert_eq!(g.rate_ready, None);
        // store bytes per cell: idx-a 20 + 20, idx-b 10 and the unassigned replica (unknown), idx-c
        // 10 + 10, red-1 unknown
        assert_eq!(
            g.values.expect("values"),
            [20.0, 20.0, 10.0, 0.0, 10.0, 10.0, 0.0, 0.0]
        );
        let g = grid(
            &s,
            &GridQuery {
                node_bucket: Some(2),
                ..metric_q("size")
            },
        )
        .expect("grid");
        // idx-a: both copies share the first column
        assert_eq!(g.values.expect("values")[0], 40.0);
        assert!(grid(&s, &metric_q("bogus")).is_err());
        assert_eq!(Metric::parse(Some("state")).expect("state"), Metric::State);
        assert_eq!(Metric::parse(None).expect("default"), Metric::State);
    }

    #[test]
    fn shards_of_one_index() {
        let s = snapshot();
        let r = shards_of(&s, "idx-a").expect("index");
        assert_eq!(r.index, "idx-a");
        assert_eq!(r.shards.len(), 2);
        // primary first
        assert!(r.shards[0].primary && r.shards[0].state == "STARTED");
        assert_eq!(r.shards[0].node.as_deref(), Some("n2"));
        assert_eq!(r.shards[0].docs, Some(10));
        assert_eq!(r.shards[0].relocating_to, None);
        assert!(!r.shards[1].primary);
        assert_eq!(r.shards[1].state, "RELOCATING");
        assert_eq!(r.shards[1].node.as_deref(), Some("n1"));
        assert_eq!(r.shards[1].relocating_to.as_deref(), Some("n3"));

        let r = shards_of(&s, "red-1").expect("index");
        assert_eq!(r.shards.iter().map(|x| x.shard).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(r.shards[1].state, "UNASSIGNED");
        assert_eq!(r.shards[1].node, None);
        assert_eq!(
            r.shards[1].unassigned_reason.as_deref(),
            Some("ALLOCATION_FAILED")
        );
        assert_eq!(r.shards[1].docs, None);
        let r = shards_of(&s, "idx-b").expect("index");
        assert_eq!(r.shards[1].unassigned_reason.as_deref(), Some("NODE_LEFT"));
        assert!(shards_of(&s, "closed-1").expect("closed").shards.is_empty());
        assert!(shards_of(&s, "missing").is_none());
    }
}
