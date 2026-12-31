//! The bulk ILM policy change (ARCHITECTURE 5.22): resolving the target to concrete indices, the
//! indices that are left out and why, and the impact preview that comes before anything is
//! written. The impact of an assignment is the Capacity planner's switch model
//! ([`crate::capacity::plan_switch`]); this module adds the part that model does not know
//! (skips, removal, data streams, the request limits). The write itself is the bulk operation
//! machinery of [`crate::ops`] (`Action::IlmSet` / `Action::IlmRemove`).
//!
//! Everything is pure CPU over cached tables: run it on the blocking pool.

use std::collections::{HashMap, HashSet};

use ap_api::{
    CapacitySwitchSource, IlmBulkChange, IlmBulkIndex, IlmBulkPreview, IlmBulkRequest, IlmBulkSkip,
    IlmBulkStream, IlmBulkTarget, IlmBulkTierStay, IlmIndexRow, IlmPhaseSummary,
};

use crate::capacity::{SwitchQuery, plan_switch};
use crate::datastreams::DataStreamTable;
use crate::ilm::{ExplainTable, PolicyTable, validate_policy_name};
use crate::ops::{Action, MAX_NAMES, validate_name};
use crate::query::resolve_filter;
use crate::snapshot::ClusterSnapshot;

/// The most indices one request may change.
pub const MAX_INDICES: usize = 5000;
/// A change of more indices than this needs the explicit "wide change" confirmation.
pub const WIDE_THRESHOLD: u32 = 100;
const SAMPLE: usize = 25;
const MAX_STREAMS: usize = 50;
const EXAMPLES: usize = 5;
const NONE_POLICY: &str = "(none)";
const MAX_SOURCES: usize = 50;

#[derive(Debug, thiserror::Error)]
pub enum BulkError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    NotFound(String),
}

fn bad(m: impl Into<String>) -> BulkError {
    BulkError::BadRequest(m.into())
}

impl From<crate::query::QueryError> for BulkError {
    fn from(e: crate::query::QueryError) -> Self {
        BulkError::BadRequest(e.to_string())
    }
}

impl From<crate::capacity::CapacityError> for BulkError {
    fn from(e: crate::capacity::CapacityError) -> Self {
        match e {
            crate::capacity::CapacityError::BadRequest(m) => BulkError::BadRequest(m),
            crate::capacity::CapacityError::NotFound(m) => BulkError::NotFound(m),
        }
    }
}

/// A planned change: what to show and what to run.
pub struct Plan {
    pub preview: IlmBulkPreview,
    /// The indices to write, in name order.
    pub names: Vec<String>,
    pub action: Action,
}

/// The cached tables a plan reads. `explain` must hold the unmanaged indices too
/// (`only_managed=false`).
pub struct Tables<'a> {
    pub snapshot: &'a ClusterSnapshot,
    pub explain: &'a ExplainTable,
    pub policies: &'a PolicyTable,
    pub streams: &'a DataStreamTable,
}

/// The names the target stands for, sorted and without duplicates.
fn resolve(t: &Tables, target: &IlmBulkTarget) -> Result<Vec<String>, BulkError> {
    let mut names: Vec<String> = match target {
        IlmBulkTarget::Names { names } => {
            if names.is_empty() {
                return Err(bad("no indices selected"));
            }
            if names.len() > MAX_NAMES {
                return Err(bad(format!(
                    "at most {MAX_NAMES} names per request; select with a filter, a policy, or a data stream instead"
                )));
            }
            for (i, n) in names.iter().enumerate() {
                validate_name(n).map_err(|r| bad(format!("names[{i}]: {r}")))?;
            }
            names.clone()
        }
        IlmBulkTarget::DataStream { data_stream } => {
            crate::dsactions::validate_stream_name(data_stream)?;
            if !t.streams.contains(data_stream) {
                return Err(BulkError::NotFound(format!(
                    "no data stream named {data_stream:?}"
                )));
            }
            t.streams
                .backing_of_streams(|n| n == data_stream)
                .into_iter()
                .collect()
        }
        IlmBulkTarget::Policy { policy } => {
            validate_policy_name(policy)?;
            t.explain
                .rows()
                .iter()
                .filter(|r| r.managed && r.policy.as_deref() == Some(policy.as_str()))
                .map(|r| r.index.clone())
                .collect()
        }
        IlmBulkTarget::IlmFilter { ilm_filter } => t
            .explain
            .matching(ilm_filter)?
            .into_iter()
            .map(|r| r.index.clone())
            .collect(),
        IlmBulkTarget::Filter { filter } => resolve_filter(t.snapshot, filter)?
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        return Err(bad("the selection matches no indices"));
    }
    if names.len() > MAX_INDICES {
        return Err(bad(format!(
            "{} indices match, but at most {MAX_INDICES} can be changed in one request; narrow the selection (a name filter, a phase, or one policy at a time) and repeat",
            names.len()
        )));
    }
    Ok(names)
}

fn is_system(name: &str) -> bool {
    name.starts_with('.') && !name.starts_with(".ds-")
}

fn tier_of(phase: Option<&str>) -> &'static str {
    match phase {
        Some("warm") => "warm",
        Some("cold") => "cold",
        Some("frozen") => "frozen",
        _ => "hot",
    }
}

struct Candidate<'a> {
    name: &'a str,
    row: Option<&'a IlmIndexRow>,
    size: Option<u64>,
}

#[derive(Default)]
struct Skips {
    /// Reason, count, bytes, examples; in the order the reasons first appeared.
    list: Vec<(String, u32, u64, Vec<String>)>,
}

impl Skips {
    fn add(&mut self, reason: String, name: &str, size: Option<u64>) {
        let at = match self.list.iter().position(|s| s.0 == reason) {
            Some(i) => i,
            None => {
                self.list.push((reason, 0, 0, Vec::new()));
                self.list.len() - 1
            }
        };
        let e = &mut self.list[at];
        e.1 += 1;
        e.2 = e.2.saturating_add(size.unwrap_or(0));
        if e.3.len() < EXAMPLES {
            e.3.push(name.to_owned());
        }
    }

    fn finish(self) -> Vec<IlmBulkSkip> {
        self.list
            .into_iter()
            .map(|(reason, indices, bytes, examples)| IlmBulkSkip {
                reason,
                indices,
                bytes,
                examples,
            })
            .collect()
    }
}

/// Plans the change: resolves the target, leaves out what cannot or need not change, and builds
/// the impact preview. `now` is epoch milliseconds.
pub fn plan(t: &Tables, request: &IlmBulkRequest, now: i64) -> Result<Plan, BulkError> {
    let (mode, new_policy, action) = match &request.change {
        IlmBulkChange::Set { policy } => {
            validate_policy_name(policy)?;
            if !t.policies.rows().iter().any(|r| &r.name == policy) {
                return Err(BulkError::NotFound(format!(
                    "no ILM policy named {policy:?}; create it first"
                )));
            }
            (
                "set",
                Some(policy.as_str()),
                Action::IlmSet {
                    policy: policy.clone(),
                },
            )
        }
        IlmBulkChange::Remove => ("remove", None, Action::IlmRemove),
    };
    let names = resolve(t, &request.target)?;
    let matched = names.len() as u32;

    let wanted: HashSet<&str> = names.iter().map(String::as_str).collect();
    let rows: HashMap<&str, &IlmIndexRow> = t
        .explain
        .rows()
        .iter()
        .filter(|r| wanted.contains(r.index.as_str()))
        .map(|r| (r.index.as_str(), r))
        .collect();
    // Position of the wanted indices in the snapshot: closed state and sizes.
    let it = &t.snapshot.indices;
    let mut pos: HashMap<&str, usize> = HashMap::with_capacity(names.len());
    for i in 0..it.len() {
        let n = it.name(i);
        if wanted.contains(n) {
            pos.insert(n, i);
        }
    }

    let mut skips = Skips::default();
    let mut keep: Vec<Candidate> = Vec::with_capacity(names.len());
    for name in &names {
        let row = rows.get(name.as_str()).copied();
        let at = pos.get(name.as_str()).copied();
        let size = row
            .and_then(|r| r.size_bytes)
            .or_else(|| at.and_then(|i| it.store_of(i)));
        if row.is_none() && at.is_none() {
            skips.add(
                "not found in the cluster (deleted since the list was read?)".to_owned(),
                name,
                None,
            );
        } else if at.is_some_and(|i| it.closed[i]) {
            skips.add(
                "closed (ILM does not run on a closed index; open it first)".to_owned(),
                name,
                size,
            );
        } else if is_system(name) {
            skips.add("system or hidden index".to_owned(), name, size);
        } else if let (Some(p), Some(r)) = (new_policy, row)
            && r.managed
            && r.policy.as_deref() == Some(p)
        {
            skips.add(format!("already uses the policy {p}"), name, size);
        } else if new_policy.is_none() && !row.is_some_and(|r| r.managed) {
            skips.add("has no policy".to_owned(), name, size);
        } else {
            keep.push(Candidate { name, row, size });
        }
    }

    let to_change = keep.len() as u32;
    let to_change_bytes: u64 = keep
        .iter()
        .fold(0u64, |a, c| a.saturating_add(c.size.unwrap_or(0)));

    // Where the indices are now.
    let mut sources: HashMap<&str, (u32, u64)> = HashMap::new();
    for c in &keep {
        let own = c
            .row
            .and_then(|r| r.policy.as_deref())
            .filter(|_| c.row.is_some_and(|r| r.managed));
        let e = sources.entry(own.unwrap_or(NONE_POLICY)).or_default();
        e.0 += 1;
        e.1 = e.1.saturating_add(c.size.unwrap_or(0));
    }
    let mut by_policy: Vec<CapacitySwitchSource> = sources
        .into_iter()
        .map(|(p, (indices, bytes))| CapacitySwitchSource {
            policy: p.to_owned(),
            indices,
            bytes,
        })
        .collect();
    by_policy.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.policy.cmp(&b.policy)));
    if by_policy.len() > MAX_SOURCES {
        let rest = by_policy.split_off(MAX_SOURCES - 1);
        by_policy.push(CapacitySwitchSource {
            policy: "(other policies)".to_owned(),
            indices: rest.iter().map(|s| s.indices).sum(),
            bytes: rest.iter().fold(0u64, |a, s| a.saturating_add(s.bytes)),
        });
    }

    let mut warnings: Vec<String> = Vec::new();
    let mut tiers = Vec::new();
    let mut stays: Vec<IlmBulkTierStay> = Vec::new();
    let mut new_policy_phases: Vec<IlmPhaseSummary> = Vec::new();

    if let Some(policy) = new_policy {
        new_policy_phases = t
            .policies
            .rows()
            .iter()
            .find(|r| r.name == policy)
            .map(|r| r.phases.clone())
            .unwrap_or_default();
        if to_change > 0 {
            let set: HashSet<String> = keep.iter().map(|c| c.name.to_owned()).collect();
            let q = SwitchQuery::for_selection(policy, set);
            let result = plan_switch(t.snapshot, t.policies, t.explain, &q, now)?;
            tiers = result.tiers;
            warnings.extend(result.warnings);
        }
        let failed = keep
            .iter()
            .filter(|c| c.row.is_some_and(|r| r.failed))
            .count();
        if failed > 0 {
            warnings.push(format!(
                "{failed} of the indices are in an ILM error step; the new policy starts them again at its beginning."
            ));
        }
        let rolls = new_policy_phases
            .iter()
            .any(|p| p.name == "hot" && p.actions.iter().any(|a| a == "rollover"));
        let loose = keep
            .iter()
            .filter(|c| t.streams.stream_of(c.name).is_none())
            .count();
        if rolls && loose > 0 {
            warnings.push(format!(
                "The policy {policy} has a rollover action, and {loose} of the indices are not backing indices of a data stream: an index like that needs index.lifecycle.rollover_alias (it is not set here) or it fails at the rollover step."
            ));
        }
    } else {
        let mut tally: HashMap<&'static str, (u32, u64)> = HashMap::new();
        let mut in_delete = 0u32;
        for c in &keep {
            let phase = c.row.and_then(|r| r.phase.as_deref());
            if phase == Some("delete") {
                in_delete += 1;
            }
            let e = tally.entry(tier_of(phase)).or_default();
            e.0 += 1;
            e.1 = e.1.saturating_add(c.size.unwrap_or(0));
        }
        for tier in ["hot", "warm", "cold", "frozen"] {
            if let Some(&(indices, bytes)) = tally.get(tier) {
                stays.push(IlmBulkTierStay {
                    tier: tier.to_owned(),
                    indices,
                    bytes,
                });
            }
        }
        if to_change > 0 {
            warnings.push(
                "Without a policy an index is never rolled over, moved to a cheaper tier, shrunk, or deleted again: the data stays on the tier it is on now, for good, until someone deletes it."
                    .to_owned(),
            );
        }
        if in_delete > 0 {
            warnings.push(format!(
                "{in_delete} of the indices are in the delete phase now; without a policy they are kept instead of deleted."
            ));
        }
    }
    if t.explain.truncated {
        warnings.push(
            "The ILM list was cut at its row limit, so indices beyond it are treated as unmanaged here."
                .to_owned(),
        );
    }

    // Data streams: their templates are not changed by this.
    let mut per_stream: HashMap<&str, u32> = HashMap::new();
    for c in &keep {
        if let Some(s) = t.streams.stream_of(c.name) {
            *per_stream.entry(s).or_default() += 1;
        }
    }
    let streams_total = per_stream.len() as u32;
    let mut streams: Vec<IlmBulkStream> = per_stream
        .into_iter()
        .map(|(name, indices)| IlmBulkStream {
            name: name.to_owned(),
            template: t.streams.template_of(name).flatten().map(str::to_owned),
            indices,
        })
        .collect();
    streams.sort_by(|a, b| a.name.cmp(&b.name));
    streams.truncate(MAX_STREAMS);
    if streams_total > 0 {
        warnings.push(
            "This changes the existing backing indices only. The index template of each data stream is not changed, so backing indices created by a later rollover still get the policy of the template."
                .to_owned(),
        );
    }

    let mut sample: Vec<&Candidate> = keep.iter().collect();
    sample.sort_by(|a, b| {
        b.size
            .unwrap_or(0)
            .cmp(&a.size.unwrap_or(0))
            .then_with(|| a.name.cmp(b.name))
    });
    let sample = sample
        .into_iter()
        .take(SAMPLE)
        .map(|c| IlmBulkIndex {
            index: c.name.to_owned(),
            policy: c.row.filter(|r| r.managed).and_then(|r| r.policy.clone()),
            phase: c.row.and_then(|r| r.phase.clone()),
            size_bytes: c.size,
            data_stream: t.streams.stream_of(c.name).map(str::to_owned),
        })
        .collect();

    let preview = IlmBulkPreview {
        taken_at: now,
        mode: mode.to_owned(),
        new_policy: new_policy.map(str::to_owned),
        matched,
        to_change,
        to_change_bytes,
        skipped: skips.finish(),
        by_policy,
        tiers,
        stays,
        new_policy_phases,
        sample,
        warnings,
        streams,
        streams_total,
        wide: to_change > WIDE_THRESHOLD,
        wide_threshold: WIDE_THRESHOLD,
        max_indices: MAX_INDICES as u32,
    };
    let names = keep.iter().map(|c| c.name.to_owned()).collect();
    Ok(Plan {
        preview,
        names,
        action,
    })
}
