//! The Allocation screen (`docs/ARCHITECTURE.md` 5.41): why shards are not where they should be.
//!
//! The list is made of the unassigned shards (from the cluster snapshot Aperio already has) and,
//! when the account may read the internal desired-balance API, of the copies the master wants on
//! another node (the planned moves of the Relocating tab, taken from the same cache). The index
//! and node filters, the sort, and the paging run on the server over that list; only the shards of
//! the page (at most [`MAX_PAGE`]) are sent to `POST _cluster/allocation/explain`, in parallel and
//! under the per-cluster in-flight cap of the client, and the digests are cached for a few seconds
//! per (cluster, user, shard) with single-flight. The reading of the answers is the pure catalog in
//! [`crate::allocadvice`]. Everything is read-only.

use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::time::Duration;

use ap_api::{
    Advice, AllocationDesired, AllocationExplainStatus, AllocationKind, AllocationQuery,
    AllocationResponse, AllocationRow, ExplainResponse, PlannedReasonsQuery,
    PlannedReasonsResponse,
};

use crate::allocadvice::{advise, advise_without_explain, undesired_waiting};
use crate::client::{BasicAuth, EsClient};
use crate::detail::validate_index_name;
use crate::error::EsError;
use crate::query::QueryError;
use crate::relocating::{Matcher, PlannedData, cmp_opt, cmp_text, fetch_explain};
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::tables::{NONE_ID, ShardState};
use crate::ttlcache::TtlCache;

/// Rows per page when the request does not say.
pub const DEFAULT_PAGE: u32 = 25;
/// Most shards explained per request: every row of a page is explained, plus the picked one.
pub const MAX_PAGE: u32 = 30;
/// Explain calls of one request in flight at once (the client's per-cluster cap applies as well).
const EXPLAIN_PARALLEL: usize = 6;
/// How long a digest is reused.
pub const EXPLAIN_TTL: Duration = Duration::from_secs(10);
/// Digests kept (all users and shards of the process).
const EXPLAIN_ENTRIES: usize = 512;
/// A list with more candidates than this is cut on the blocking pool.
const INLINE_CANDIDATES: u32 = 2_000;
/// Characters of an error text shown on a row.
const MAX_ERROR_CHARS: usize = 240;

// ---------------------------------------------------------------- query

/// Sort keys the server knows: the columns that are known without an explanation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Kind,
    Index,
    Shard,
    Copy,
    State,
    Node,
    Desired,
}

/// The shard the user asked to explain whatever its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
}

/// A validated request.
#[derive(Debug, Clone)]
pub struct ParsedQuery {
    offset: usize,
    limit: usize,
    sort: Sort,
    desc: bool,
    index: Matcher,
    node: Matcher,
    pick: Option<Pick>,
}

impl ParsedQuery {
    pub fn parse(q: &AllocationQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref() {
            None | Some("kind") => Sort::Kind,
            Some("index") => Sort::Index,
            Some("shard") => Sort::Shard,
            Some("copy") => Sort::Copy,
            Some("state") => Sort::State,
            Some("node") => Sort::Node,
            Some("desired") => Sort::Desired,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "unknown sort field {other:?}: use kind, index, shard, copy, state, node, or desired"
                )));
            }
        };
        let desc = match q.dir.as_deref() {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "unknown dir {other:?}: use asc or desc"
                )));
            }
        };
        let limit = q.limit.unwrap_or(DEFAULT_PAGE).min(MAX_PAGE);
        if limit == 0 {
            return Err(QueryError::BadRequest(
                "limit must be at least 1".to_owned(),
            ));
        }
        let pick = match q.pick_index.as_deref().filter(|i| !i.is_empty()) {
            None => None,
            Some(index) => {
                validate_index_name(index)?;
                let shard = q.pick_shard.ok_or_else(|| {
                    QueryError::BadRequest("pick_shard is required with pick_index".to_owned())
                })?;
                if shard > 65_535 {
                    return Err(QueryError::BadRequest(
                        "pick_shard must be at most 65535".to_owned(),
                    ));
                }
                Some(Pick {
                    index: index.to_owned(),
                    shard,
                    primary: q.pick_primary.unwrap_or(true),
                })
            }
        };
        Ok(Self {
            offset: q.offset.unwrap_or(0) as usize,
            limit: limit as usize,
            sort,
            desc,
            index: Matcher::new(q.index.as_deref())?,
            node: Matcher::new(q.node.as_deref())?,
            pick,
        })
    }

    pub fn pick(&self) -> Option<&Pick> {
        self.pick.as_ref()
    }
}

// ---------------------------------------------------------------- the list

/// A shard copy on the list, borrowing from the snapshot and the planned moves.
struct Cand<'a> {
    index: &'a str,
    shard: u32,
    primary: bool,
    state: &'static str,
    node: Option<&'a str>,
    desired: Option<&'a str>,
    kind: AllocationKind,
    reason: Option<&'a str>,
}

/// A shard copy of the page (owned).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    pub state: String,
    pub node: Option<String>,
    pub desired: Option<String>,
    pub kind: AllocationKind,
    pub reason: Option<String>,
}

impl Cand<'_> {
    fn own(&self) -> Item {
        Item {
            index: self.index.to_owned(),
            shard: self.shard,
            primary: self.primary,
            state: self.state.to_owned(),
            node: self.node.map(str::to_owned),
            desired: self.desired.map(str::to_owned),
            kind: self.kind,
            reason: self.reason.map(str::to_owned),
        }
    }
}

/// What the filters and the paging made of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Before the filters.
    pub total: u32,
    /// Unassigned shards among `total`.
    pub unassigned: u32,
    /// After the filters.
    pub matched: u32,
    pub page: Vec<Item>,
}

fn kind_rank(k: AllocationKind) -> u8 {
    match k {
        AllocationKind::Unassigned => 0,
        AllocationKind::Undesired => 1,
        AllocationKind::Picked => 2,
    }
}

fn order(a: &Cand<'_>, b: &Cand<'_>, sort: Sort, desc: bool) -> Ordering {
    let first = match sort {
        Sort::Kind => {
            let o = kind_rank(a.kind).cmp(&kind_rank(b.kind));
            if desc { o.reverse() } else { o }
        }
        Sort::Index => cmp_text(a.index, b.index, desc),
        Sort::Shard => {
            let o = a.shard.cmp(&b.shard);
            if desc { o.reverse() } else { o }
        }
        // Ascending: the primaries first.
        Sort::Copy => {
            let o = b.primary.cmp(&a.primary);
            if desc { o.reverse() } else { o }
        }
        Sort::State => {
            let o = a.state.cmp(b.state);
            if desc { o.reverse() } else { o }
        }
        Sort::Node => cmp_opt(
            a.node.map(str::to_lowercase),
            b.node.map(str::to_lowercase),
            desc,
        ),
        Sort::Desired => cmp_opt(
            a.desired.map(str::to_lowercase),
            b.desired.map(str::to_lowercase),
            desc,
        ),
    };
    first
        .then_with(|| cmp_text(a.index, b.index, false))
        .then_with(|| a.shard.cmp(&b.shard))
        .then_with(|| b.primary.cmp(&a.primary))
}

/// Cuts the page out of the list: the unassigned shards of the snapshot and the planned moves,
/// filtered by index and node, sorted, and paged. Pure; the cost is one pass over the shard rows
/// that are unassigned and one over the planned moves (at most 5,000).
pub fn list_page(
    snapshot: &ClusterSnapshot,
    planned: Option<&PlannedData>,
    q: &ParsedQuery,
) -> Listing {
    let mut cands: Vec<Cand<'_>> = Vec::new();
    let mut total = 0_u32;
    let mut unassigned = 0_u32;
    let shards = &snapshot.shards;
    if shards.counts.unassigned > 0 {
        for row in 0..shards.len() {
            if shards.state(row) != ShardState::Unassigned || shards.index[row] == NONE_ID {
                continue;
            }
            total = total.saturating_add(1);
            unassigned = unassigned.saturating_add(1);
            let name = snapshot.indices.name(shards.index[row] as usize);
            // An unassigned copy is blocked from every node, so the node filter keeps it.
            if !q.index.matches(name) {
                continue;
            }
            cands.push(Cand {
                index: name,
                shard: u32::from(shards.shard[row]),
                primary: shards.is_primary(row),
                state: ShardState::Unassigned.as_str(),
                node: None,
                desired: None,
                kind: AllocationKind::Unassigned,
                reason: shards.reason_of(row),
            });
        }
    }
    if let Some(p) = planned.filter(|p| p.available) {
        for m in &p.moves {
            total = total.saturating_add(1);
            if !q.index.matches(&m.index) {
                continue;
            }
            let on = m.from.as_deref();
            let to = m.to.as_deref();
            if !q.node.is_any()
                && !on.is_some_and(|n| q.node.matches(n))
                && !to.is_some_and(|n| q.node.matches(n))
            {
                continue;
            }
            cands.push(Cand {
                index: &m.index,
                shard: m.shard,
                primary: m.primary.unwrap_or(true),
                state: ShardState::Started.as_str(),
                node: on,
                desired: to,
                kind: AllocationKind::Undesired,
                reason: None,
            });
        }
    }
    let matched = u32::try_from(cands.len()).unwrap_or(u32::MAX);
    cands.sort_by(|a, b| order(a, b, q.sort, q.desc));
    let page = cands
        .iter()
        .skip(q.offset)
        .take(q.limit)
        .map(Cand::own)
        .collect();
    Listing {
        total,
        unassigned,
        matched,
        page,
    }
}

/// The picked shard as the snapshot knows it, or a bare item when the snapshot does not list it.
pub fn pick_item(snapshot: &ClusterSnapshot, pick: &Pick) -> Item {
    let indices = &snapshot.indices;
    let shards = &snapshot.shards;
    let by_index = shards.by_index(indices.len());
    let found = (0..indices.len())
        .find(|&i| indices.name(i) == pick.index)
        .and_then(|ix| {
            by_index.of(ix).iter().copied().find_map(|r| {
                let row = r as usize;
                (u32::from(shards.shard[row]) == pick.shard
                    && shards.is_primary(row) == pick.primary)
                    .then_some(row)
            })
        });
    let mut item = Item {
        index: pick.index.clone(),
        shard: pick.shard,
        primary: pick.primary,
        state: ShardState::Unknown.as_str().to_owned(),
        node: None,
        desired: None,
        kind: AllocationKind::Picked,
        reason: None,
    };
    if let Some(row) = found {
        item.state = shards.state(row).as_str().to_owned();
        item.reason = shards.reason_of(row).map(str::to_owned);
        let node = shards.node[row];
        if node != NONE_ID && (node as usize) < snapshot.nodes.len() {
            item.node = Some(snapshot.nodes.name(node as usize).to_owned());
        }
    }
    item
}

// ---------------------------------------------------------------- explain

/// A digest and what the catalog makes of it. The per-node list of the digest is dropped (the
/// groups carry the counts), so a cached answer stays small.
#[derive(Debug, Clone)]
pub struct Explained {
    pub digest: ExplainResponse,
    pub advice: Advice,
}

/// The digests of the last few seconds, per (cluster, user, shard). Cheap to clone.
#[derive(Clone)]
pub struct AllocationCache {
    explain: Arc<TtlCache<Explained>>,
}

impl Default for AllocationCache {
    fn default() -> Self {
        Self {
            explain: Arc::new(TtlCache::new(EXPLAIN_TTL).tuned(
                EXPLAIN_TTL,
                EXPLAIN_TTL,
                EXPLAIN_ENTRIES,
                Arc::default(),
            )),
        }
    }
}

impl AllocationCache {
    /// A cluster setting or an allocation change happened: the next read asks again.
    pub fn changed(&self, cluster: &str) {
        self.explain.invalidate_cluster(cluster);
    }

    /// Drops idle entries; returns how many were dropped.
    pub fn sweep(&self) -> usize {
        self.explain.sweep()
    }

    fn key(user_key: &str, item: &Item) -> String {
        format!(
            "{user_key}\u{0}{}\u{0}{}\u{0}{}",
            item.index, item.shard, item.primary
        )
    }
}

/// One explain call; the digest is reduced and read by the catalog.
async fn explain_one(
    client: &EsClient,
    auth: &BasicAuth,
    item: &Item,
) -> Result<Explained, EsError> {
    let mut digest = fetch_explain(client, auth, &item.index, item.shard, item.primary).await?;
    digest.nodes = Vec::new();
    let advice = advise(&digest);
    Ok(Explained { digest, advice })
}

type Answer = Result<Arc<Explained>, EsError>;

/// Explains `items` in parallel (at most [`EXPLAIN_PARALLEL`] at once), through the cache. The
/// answers are in the order of `items`; `fetched` counts the calls that really went to
/// Elasticsearch.
async fn explain_all(
    client: &EsClient,
    auth: &BasicAuth,
    cache: &AllocationCache,
    cluster: &str,
    user_key: &str,
    items: &[Item],
    fetched: &Arc<AtomicU32>,
) -> Vec<Answer> {
    let mut out: Vec<Option<Answer>> = (0..items.len()).map(|_| None).collect();
    let mut pending = items.iter().cloned().enumerate();
    let mut set = tokio::task::JoinSet::new();
    loop {
        while set.len() < EXPLAIN_PARALLEL
            && let Some((at, item)) = pending.next()
        {
            let (client, auth, cache) = (client.clone(), auth.clone(), cache.clone());
            let (cluster, key, fetched) = (
                cluster.to_owned(),
                AllocationCache::key(user_key, &item),
                Arc::clone(fetched),
            );
            set.spawn(async move {
                let answer = cache
                    .explain
                    .get(&cluster, &key, || async {
                        fetched.fetch_add(1, AtomicOrdering::Relaxed);
                        explain_one(&client, &auth, &item).await
                    })
                    .await;
                (at, answer)
            });
        }
        let Some(joined) = set.join_next().await else {
            break;
        };
        match joined {
            Ok((at, answer)) => out[at] = Some(answer),
            Err(e) => tracing::error!(error = %e, "allocation explain task failed"),
        }
    }
    out.into_iter()
        .map(|a| a.unwrap_or_else(|| Err(EsError::Invalid("internal task failed".to_owned()))))
        .collect()
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn error_text(e: &EsError) -> String {
    match e.refusal(MAX_ERROR_CHARS) {
        Some((status, text)) => format!("Elasticsearch refused it ({status}): {text}"),
        None => cut(&e.to_string(), MAX_ERROR_CHARS),
    }
}

fn is_denied(e: &EsError) -> bool {
    matches!(e, EsError::Forbidden(_) | EsError::Unauthorized(_))
}

/// A row without an explanation: only what the snapshot knows, and why there is none.
fn bare_row(item: &Item, error: Option<String>) -> AllocationRow {
    let advice = (item.kind == AllocationKind::Unassigned || item.state == "UNASSIGNED")
        .then(|| advise_without_explain(item.reason.as_deref()));
    AllocationRow {
        index: item.index.clone(),
        shard: item.shard,
        primary: item.primary,
        state: item.state.clone(),
        kind: item.kind,
        node: item.node.clone(),
        desired: item.desired.clone(),
        unassigned_reason: item.reason.clone(),
        explained: false,
        explain_error: error,
        unassigned_details: None,
        last_allocation_status: None,
        advice,
        nodes_total: 0,
        node_groups: Vec::new(),
        groups_truncated: false,
    }
}

fn row_of(item: &Item, answer: &Answer) -> AllocationRow {
    let ex = match answer {
        Ok(ex) => ex,
        Err(e) => return bare_row(item, Some(error_text(e))),
    };
    let d = &ex.digest;
    // The snapshot says unassigned but Elasticsearch explains a copy that is placed: the shard was
    // allocated since the snapshot, or it has several replicas and the answer is about another one.
    // Showing that copy's verdict on this row would mislead.
    if item.kind == AllocationKind::Unassigned
        && d.current_state
            .as_deref()
            .is_some_and(|s| !s.eq_ignore_ascii_case("unassigned"))
    {
        let state = d
            .current_state
            .as_deref()
            .unwrap_or_default()
            .to_ascii_uppercase();
        return bare_row(
            item,
            Some(format!(
                "Elasticsearch explained a copy that is {state}, not the unassigned one: the shard was allocated since the last refresh, or it has several replicas and the explain API cannot tell them apart."
            )),
        );
    }
    let mut advice = ex.advice.clone();
    if item.kind == AllocationKind::Undesired
        && let Some(f) = undesired_waiting(&advice)
    {
        advice.findings.push(f);
    }
    AllocationRow {
        index: item.index.clone(),
        shard: item.shard,
        primary: item.primary,
        // The explain answer is fresher than the snapshot.
        state: d
            .current_state
            .as_deref()
            .map_or_else(|| item.state.clone(), str::to_ascii_uppercase),
        kind: item.kind,
        node: d.current_node.clone().or_else(|| item.node.clone()),
        desired: item.desired.clone(),
        unassigned_reason: d.unassigned_reason.clone().or_else(|| item.reason.clone()),
        explained: true,
        explain_error: None,
        unassigned_details: d.unassigned_details.clone(),
        last_allocation_status: d.last_allocation_status.clone(),
        advice: Some(advice),
        nodes_total: d.nodes_total,
        node_groups: d.node_groups.clone(),
        groups_truncated: d.groups_truncated,
    }
}

// ---------------------------------------------------------------- the answer

/// The reason the explain API cannot be used, for the notice above the table.
fn denied_reason(e: &EsError) -> String {
    format!(
        "This account may not call the allocation explain API (POST _cluster/allocation/explain). {}",
        error_text(e)
    )
}

/// What happened to the explain calls: how many worked, failed, or came from the cache, and
/// whether the account may call the API at all.
fn explain_status(answers: &[Answer], fetched: u32) -> AllocationExplainStatus {
    let denied = answers
        .iter()
        .filter_map(|a| a.as_ref().err())
        .find(|e| is_denied(e));
    let total = u32::try_from(answers.len()).unwrap_or(u32::MAX);
    let explained = u32::try_from(answers.iter().filter(|a| a.is_ok()).count()).unwrap_or(u32::MAX);
    let all_denied =
        !answers.is_empty() && answers.iter().all(|a| a.as_ref().is_err_and(is_denied));
    AllocationExplainStatus {
        available: !all_denied,
        reason: all_denied.then(|| denied.map(denied_reason)).flatten(),
        explained,
        failed: total - explained,
        cached: total.saturating_sub(fetched),
    }
}

/// Why the planned moves in `moves` (index, shard, primary) have not started: each is explained
/// like a row of the Allocation screen (same cache, same cap of parallel calls), and a move whose
/// explanation has nothing to fix gets the "waiting its turn" finding. Never fails: a refusal or a
/// failure is in the status and in the row.
pub async fn planned_reasons(
    client: &EsClient,
    auth: &BasicAuth,
    cache: &AllocationCache,
    cluster: &str,
    user_key: &str,
    moves: &[(String, u32, bool)],
) -> PlannedReasonsResponse {
    let items: Vec<Item> = moves
        .iter()
        .map(|(index, shard, primary)| Item {
            index: index.clone(),
            shard: *shard,
            primary: *primary,
            state: ShardState::Started.as_str().to_owned(),
            node: None,
            desired: None,
            kind: AllocationKind::Undesired,
            reason: None,
        })
        .collect();
    let fetched = Arc::new(AtomicU32::new(0));
    let answers = explain_all(client, auth, cache, cluster, user_key, &items, &fetched).await;
    PlannedReasonsResponse {
        taken_at: now_ms(),
        explain: explain_status(&answers, fetched.load(AtomicOrdering::Relaxed)),
        rows: items
            .iter()
            .zip(&answers)
            .map(|(item, a)| row_of(item, a))
            .collect(),
    }
}

/// Parses `moves=index:shard:p|r,...`: at most [`MAX_PAGE`] entries, duplicates dropped.
pub fn parse_moves(q: &PlannedReasonsQuery) -> Result<Vec<(String, u32, bool)>, QueryError> {
    let bad = |m: String| QueryError::BadRequest(m);
    let text = q.moves.as_deref().unwrap_or("").trim();
    if text.is_empty() {
        return Err(bad(
            "moves is required: index:shard:p|r, comma separated".to_owned()
        ));
    }
    let mut out: Vec<(String, u32, bool)> = Vec::new();
    for part in text.split(',') {
        let mut it = part.rsplitn(3, ':');
        let (copy, shard, index) = (it.next(), it.next(), it.next());
        let (Some(copy), Some(shard), Some(index)) = (copy, shard, index) else {
            return Err(bad(format!(
                "bad move {part:?}: use index:shard:p or index:shard:r"
            )));
        };
        let primary = match copy {
            "p" => true,
            "r" => false,
            _ => return Err(bad(format!("bad copy {copy:?} in {part:?}: use p or r"))),
        };
        let shard: u32 = shard
            .parse()
            .ok()
            .filter(|s| *s <= 65_535)
            .ok_or_else(|| bad(format!("bad shard number in {part:?}")))?;
        validate_index_name(index)?;
        let entry = (index.to_owned(), shard, primary);
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    if out.len() > MAX_PAGE as usize {
        return Err(bad(format!("at most {MAX_PAGE} moves per request")));
    }
    Ok(out)
}

/// Builds the answer of `GET allocation-problems`: the list from the snapshot and the planned
/// moves, then the explanation of the page and of the picked shard.
///
/// `planned` is `None` when its fetch failed outright (a transport error); an unavailable API is
/// a `PlannedData` with `available: false`.
#[allow(clippy::too_many_arguments)]
pub async fn window(
    client: &EsClient,
    auth: &BasicAuth,
    cache: &AllocationCache,
    cluster: &str,
    user_key: &str,
    snapshot: Arc<ClusterSnapshot>,
    planned: Option<Arc<PlannedData>>,
    q: ParsedQuery,
) -> Result<AllocationResponse, EsError> {
    let size = snapshot.shards.counts.unassigned
        + planned
            .as_ref()
            .map_or(0, |p| u32::try_from(p.moves.len()).unwrap_or(u32::MAX));
    let cut_list = {
        let (snapshot, planned, q) = (Arc::clone(&snapshot), planned.clone(), q.clone());
        move || {
            let listing = list_page(&snapshot, planned.as_deref(), &q);
            let picked = q.pick().map(|p| pick_item(&snapshot, p));
            (listing, picked)
        }
    };
    let (listing, picked) = if size > INLINE_CANDIDATES {
        tokio::task::spawn_blocking(cut_list).await.map_err(|e| {
            tracing::error!(error = %e, "allocation list task failed");
            EsError::Invalid("internal task failed".to_owned())
        })?
    } else {
        cut_list()
    };

    let mut items = listing.page.clone();
    if let Some(p) = &picked {
        items.push(p.clone());
    }
    let fetched = Arc::new(AtomicU32::new(0));
    let answers = explain_all(client, auth, cache, cluster, user_key, &items, &fetched).await;
    let explain = explain_status(&answers, fetched.load(AtomicOrdering::Relaxed));

    let mut rows: Vec<AllocationRow> = items
        .iter()
        .zip(&answers)
        .map(|(item, a)| row_of(item, a))
        .collect();
    let picked_row = picked.is_some().then(|| rows.pop()).flatten();

    let desired = match &planned {
        Some(p) => AllocationDesired {
            available: p.available,
            reason: p.reason.clone(),
            es_status: p.es_status,
            undesired: p.total_moves,
            truncated: p.truncated,
        },
        None => AllocationDesired {
            available: false,
            reason: Some(
                "The desired balance could not be read just now (Elasticsearch did not answer)."
                    .to_owned(),
            ),
            es_status: None,
            undesired: 0,
            truncated: false,
        },
    };
    Ok(AllocationResponse {
        version: snapshot.version,
        taken_at: now_ms(),
        total: listing.total,
        matched: listing.matched,
        offset: u32::try_from(q.offset).unwrap_or(u32::MAX),
        unassigned: listing.unassigned,
        desired,
        explain,
        picked: picked_row,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::testdata::snapshot;
    use ap_api::PlannedMove;

    fn parsed(q: AllocationQuery) -> ParsedQuery {
        ParsedQuery::parse(&q).expect("valid query")
    }

    fn moves(list: &[(&str, u32, &str, &str)]) -> PlannedData {
        PlannedData {
            taken_at: 1,
            available: true,
            reason: None,
            es_status: None,
            stats: None,
            moves: list
                .iter()
                .map(|(i, s, from, to)| PlannedMove {
                    index: (*i).to_owned(),
                    shard: *s,
                    primary: Some(false),
                    from: Some((*from).to_owned()),
                    to: Some((*to).to_owned()),
                    bytes: None,
                })
                .collect(),
            total_moves: list.len() as u64,
            truncated: false,
            moves_bytes_total: 0,
            moves_unknown_size: 0,
            target_nodes: Vec::new(),
            target_nodes_more: 0,
            source_nodes: Vec::new(),
            source_nodes_more: 0,
        }
    }

    #[test]
    fn the_list_is_the_unassigned_shards_of_the_snapshot() {
        let s = snapshot();
        let l = list_page(&s, None, &parsed(AllocationQuery::default()));
        assert_eq!((l.total, l.unassigned, l.matched), (2, 2, 2));
        let names: Vec<_> = l
            .page
            .iter()
            .map(|i| (i.index.as_str(), i.shard, i.primary, i.reason.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("logs-b", 0, false, Some("NODE_LEFT")),
                ("red-1", 2, true, Some("ALLOCATION_FAILED"))
            ]
        );
        assert!(
            l.page
                .iter()
                .all(|i| i.kind == AllocationKind::Unassigned && i.node.is_none())
        );
    }

    #[test]
    fn planned_moves_join_the_list_after_the_unassigned_ones() {
        let s = snapshot();
        let p = moves(&[("Logs-A", 0, "n2", "n1")]);
        let l = list_page(&s, Some(&p), &parsed(AllocationQuery::default()));
        assert_eq!((l.total, l.unassigned, l.matched), (3, 2, 3));
        let last = &l.page[2];
        assert_eq!(last.kind, AllocationKind::Undesired);
        assert_eq!(
            (last.node.as_deref(), last.desired.as_deref()),
            (Some("n2"), Some("n1"))
        );
        assert_eq!(last.state, "STARTED");
        // An unavailable desired balance adds nothing.
        let mut gone = moves(&[("Logs-A", 0, "n2", "n1")]);
        gone.available = false;
        assert_eq!(
            list_page(&s, Some(&gone), &parsed(AllocationQuery::default())).total,
            2
        );
    }

    #[test]
    fn the_index_filter_is_a_substring_or_a_glob() {
        let s = snapshot();
        let by = |index: &str| {
            list_page(
                &s,
                None,
                &parsed(AllocationQuery {
                    index: Some(index.to_owned()),
                    ..Default::default()
                }),
            )
        };
        assert_eq!(by("RED").matched, 1);
        assert_eq!(by("logs-*").matched, 1);
        assert_eq!(by("nothing").matched, 0);
        // The total does not shrink with the filter.
        assert_eq!(by("RED").total, 2);
    }

    #[test]
    fn the_node_filter_keeps_unassigned_and_matches_the_current_or_wanted_node() {
        let s = snapshot();
        let p = moves(&[("Logs-A", 0, "n2", "n1"), ("logs-c", 0, "n3", "n3")]);
        let by = |node: &str| {
            list_page(
                &s,
                Some(&p),
                &parsed(AllocationQuery {
                    node: Some(node.to_owned()),
                    ..Default::default()
                }),
            )
        };
        // Unassigned shards are blocked from every node: always kept (2), plus the moves that touch n1.
        assert_eq!(by("n1").matched, 3);
        // n2 is the current node of the first move; n3 holds the second.
        assert_eq!(by("n2").matched, 3);
        assert_eq!(by("n3").matched, 3);
        assert_eq!(by("n9").matched, 2);
        // The intersection with an index filter.
        let both = list_page(
            &s,
            Some(&p),
            &parsed(AllocationQuery {
                node: Some("n1".to_owned()),
                index: Some("logs-a".to_owned()),
                ..Default::default()
            }),
        );
        assert_eq!(both.matched, 1);
        assert_eq!(both.page[0].index, "Logs-A");
    }

    #[test]
    fn sort_and_paging_run_on_the_whole_list() {
        let s = snapshot();
        let p = moves(&[("Logs-A", 0, "n2", "n1")]);
        let page = |sort: &str, dir: &str, offset: u32, limit: u32| {
            list_page(
                &s,
                Some(&p),
                &parsed(AllocationQuery {
                    sort: Some(sort.to_owned()),
                    dir: Some(dir.to_owned()),
                    offset: Some(offset),
                    limit: Some(limit),
                    ..Default::default()
                }),
            )
            .page
            .iter()
            .map(|i| i.index.clone())
            .collect::<Vec<_>>()
        };
        assert_eq!(page("index", "asc", 0, 10), ["Logs-A", "logs-b", "red-1"]);
        assert_eq!(page("index", "desc", 0, 1), ["red-1"]);
        assert_eq!(page("index", "asc", 1, 1), ["logs-b"]);
        assert_eq!(
            page("kind", "desc", 0, 1),
            ["Logs-A"],
            "undesired first when reversed"
        );
        // Missing values sort last in both directions: the unassigned have no node.
        assert_eq!(page("node", "asc", 0, 1), ["Logs-A"]);
        assert_eq!(page("node", "desc", 0, 1), ["Logs-A"]);
        assert_eq!(page("copy", "asc", 0, 3).len(), 3);
        assert_eq!(
            page("state", "asc", 0, 1),
            ["Logs-A"],
            "STARTED before UNASSIGNED"
        );
        assert_eq!(page("desired", "asc", 0, 1), ["Logs-A"]);
        assert_eq!(page("shard", "desc", 0, 1), ["red-1"]);
    }

    #[test]
    fn the_page_is_capped_and_a_bad_query_is_refused() {
        let q = parsed(AllocationQuery {
            limit: Some(500),
            ..Default::default()
        });
        assert_eq!(q.limit, MAX_PAGE as usize);
        for bad in [
            AllocationQuery {
                limit: Some(0),
                ..Default::default()
            },
            AllocationQuery {
                sort: Some("reason".to_owned()),
                ..Default::default()
            },
            AllocationQuery {
                dir: Some("up".to_owned()),
                ..Default::default()
            },
            AllocationQuery {
                index: Some("a\u{7}b".to_owned()),
                ..Default::default()
            },
            AllocationQuery {
                pick_index: Some("ok".to_owned()),
                ..Default::default()
            },
            AllocationQuery {
                pick_index: Some("ok".to_owned()),
                pick_shard: Some(70_000),
                ..Default::default()
            },
            AllocationQuery {
                pick_index: Some("a b".to_owned()),
                pick_shard: Some(1),
                ..Default::default()
            },
        ] {
            assert!(ParsedQuery::parse(&bad).is_err(), "{bad:?}");
        }
        let ok = parsed(AllocationQuery {
            pick_index: Some("logs-b".to_owned()),
            pick_shard: Some(0),
            ..Default::default()
        });
        assert_eq!(
            ok.pick(),
            Some(&Pick {
                index: "logs-b".to_owned(),
                shard: 0,
                primary: true
            })
        );
    }

    #[test]
    fn a_picked_shard_is_read_from_the_snapshot() {
        let s = snapshot();
        let pick = |index: &str, shard, primary| {
            pick_item(
                &s,
                &Pick {
                    index: index.to_owned(),
                    shard,
                    primary,
                },
            )
        };
        let started = pick("logs-b", 0, true);
        assert_eq!(
            (started.state.as_str(), started.node.as_deref()),
            ("STARTED", Some("n1"))
        );
        assert_eq!(started.kind, AllocationKind::Picked);
        let lost = pick("logs-b", 0, false);
        assert_eq!(lost.state, "UNASSIGNED");
        assert_eq!(lost.reason.as_deref(), Some("NODE_LEFT"));
        let unknown = pick("not-there", 0, true);
        assert_eq!((unknown.state.as_str(), unknown.node), ("UNKNOWN", None));
    }

    #[test]
    fn a_failed_explanation_leaves_the_snapshot_facts_and_says_why() {
        let item = Item {
            index: "red-1".to_owned(),
            shard: 2,
            primary: true,
            state: "UNASSIGNED".to_owned(),
            node: None,
            desired: None,
            kind: AllocationKind::Unassigned,
            reason: Some("ALLOCATION_FAILED".to_owned()),
        };
        let err: Answer = Err(EsError::Unavailable("timed out".to_owned()));
        let row = row_of(&item, &err);
        assert!(!row.explained);
        assert!(row.explain_error.as_deref().unwrap().contains("timed out"));
        let advice = row.advice.expect("advice from the reason code");
        assert_eq!(advice.findings[0].code, "reason_code");
        assert_eq!(advice.findings[0].uncertainty, ap_api::Uncertainty::U4);
        // A started copy without an explanation has no advice at all.
        let started = Item {
            state: "STARTED".to_owned(),
            kind: AllocationKind::Undesired,
            reason: None,
            ..item
        };
        assert!(row_of(&started, &err).advice.is_none());
    }

    #[test]
    fn an_explained_undesired_copy_that_is_balanced_gets_the_inferred_finding() {
        let digest = crate::relocating::digest_explain(
            "idx",
            0,
            true,
            &serde_json::from_str(include_str!("../fixtures/allocation/b1_9_balanced.json"))
                .expect("fixture"),
        );
        let advice = advise(&digest);
        let ex: Answer = Ok(Arc::new(Explained { digest, advice }));
        let item = Item {
            index: "idx".to_owned(),
            shard: 0,
            primary: true,
            state: "STARTED".to_owned(),
            node: Some("n1".to_owned()),
            desired: Some("n2".to_owned()),
            kind: AllocationKind::Undesired,
            reason: None,
        };
        let row = row_of(&item, &ex);
        assert!(row.explained);
        let f = &row.advice.unwrap().findings;
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].code, "undesired_waiting");
        assert_eq!(f[0].uncertainty, ap_api::Uncertainty::U4);
    }

    #[test]
    fn an_explanation_of_another_copy_is_not_shown_as_the_answer_for_an_unassigned_one() {
        let digest = crate::relocating::digest_explain(
            "idx",
            0,
            false,
            &serde_json::from_str(include_str!("../fixtures/allocation/b1_9_balanced.json"))
                .expect("fixture"),
        );
        assert_eq!(digest.current_state.as_deref(), Some("started"));
        let advice = advise(&digest);
        let answer: Answer = Ok(Arc::new(Explained { digest, advice }));
        let item = Item {
            index: "idx".to_owned(),
            shard: 0,
            primary: false,
            state: "UNASSIGNED".to_owned(),
            node: None,
            desired: None,
            kind: AllocationKind::Unassigned,
            reason: Some("NODE_LEFT".to_owned()),
        };
        let row = row_of(&item, &answer);
        assert!(!row.explained);
        assert_eq!(row.state, "UNASSIGNED");
        let why = row.explain_error.expect("says why");
        assert!(
            why.contains("STARTED") && why.contains("several replicas"),
            "{why}"
        );
        assert_eq!(
            row.advice.expect("reason code only").findings[0].code,
            "reason_code"
        );
    }

    #[test]
    fn the_explain_cache_key_separates_users_and_copies() {
        let item = |primary| Item {
            index: "a".to_owned(),
            shard: 1,
            primary,
            state: String::new(),
            node: None,
            desired: None,
            kind: AllocationKind::Unassigned,
            reason: None,
        };
        assert_ne!(
            AllocationCache::key("u1", &item(true)),
            AllocationCache::key("u2", &item(true))
        );
        assert_ne!(
            AllocationCache::key("u1", &item(true)),
            AllocationCache::key("u1", &item(false))
        );
    }
}
