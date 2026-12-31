//! The policy switch what-if: which tier each selected index would be on if it were managed by
//! another policy (a stored one or an ad-hoc edit of one). Built on the same schedule logic as the
//! ILM what-if.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use ap_api::{
    CapacityAdhocPolicy, CapacityIlmTier, CapacitySwitchRequest, CapacitySwitchResult,
    CapacitySwitchSource, IlmIndexRow,
};

use super::*;
use crate::tables::ShardsByIndex;

/// Entries of `by_policy`; the rest is folded into one.
const MAX_SOURCES: usize = 50;
const NONE_POLICY: &str = "(none)";
const OTHER_POLICIES: &str = "(other policies)";

/// The policy the selection would get.
enum Target {
    Stored(String),
    Adhoc {
        base: Option<String>,
        edits: [Edit; 4],
    },
}

/// A validated switch request.
pub struct SwitchQuery {
    names: Option<Matcher>,
    data_stream: Option<Matcher>,
    current_policy: Option<Matcher>,
    include_hidden: bool,
    target: Target,
    factor: f64,
    stream_indices: Option<HashSet<String>>,
}

/// The new policy resolved against the stored ones.
struct Resolved<'a> {
    label: String,
    schedule: Schedule,
    /// Stored policies whose not-modelled actions count (the new one, or the base).
    unmodelled_of: Option<&'a str>,
}

impl SwitchQuery {
    pub fn parse(req: &CapacitySwitchRequest) -> Result<Self, CapacityError> {
        let matcher = |what: &str, n: &Option<ap_api::CapacityName>| {
            n.as_ref().map(|n| Matcher::new(what, n)).transpose()
        };
        let names = matcher("names", &req.names)?;
        let data_stream = matcher("data_stream", &req.data_stream)?;
        let current_policy = matcher("current_policy", &req.current_policy)?;
        if names.is_none() && data_stream.is_none() && current_policy.is_none() {
            return Err(bad(
                "at least one of names, data_stream, and current_policy is required",
            ));
        }
        let target = match (&req.policy, &req.adhoc) {
            (Some(p), None) => {
                // Validate the form of the name now; the lookup needs the stored table.
                Matcher::new("policy", p)?;
                if p.kind != "exact" {
                    return Err(bad("policy: the kind must be exact"));
                }
                Target::Stored(p.value.clone())
            }
            (None, Some(a)) => {
                let CapacityAdhocPolicy {
                    base,
                    warm,
                    cold,
                    frozen,
                    delete,
                } = a;
                if let Some(b) = base {
                    crate::ilm::validate_policy_name(b)?;
                }
                let edits = parse_edits(warm, cold, frozen, delete)?;
                if base.is_none() {
                    // Nothing to look up: the ages can be checked now.
                    Schedule::hot_only().edited(&edits).validate("(ad hoc)")?;
                }
                Target::Adhoc {
                    base: base.clone(),
                    edits,
                }
            }
            _ => return Err(bad("exactly one of policy and adhoc is required")),
        };
        Ok(Self {
            names,
            data_stream,
            current_policy,
            include_hidden: req.include_hidden.unwrap_or(false),
            target,
            factor: check_factor(req.forcemerge_factor, "forcemerge_factor")?,
            stream_indices: None,
        })
    }

    /// A switch of exactly these indices to the stored policy `policy` (the bulk ILM change
    /// uses the same model for its impact preview). Hidden indices are not filtered out: the
    /// caller already chose the names.
    pub fn for_selection(policy: &str, names: HashSet<String>) -> Self {
        Self {
            names: None,
            data_stream: None,
            current_policy: None,
            include_hidden: true,
            target: Target::Stored(policy.to_owned()),
            factor: 1.0,
            stream_indices: Some(names),
        }
    }

    pub fn data_stream_matcher(&self) -> Option<&Matcher> {
        self.data_stream.as_ref()
    }

    pub fn set_data_stream_indices(&mut self, names: HashSet<String>) {
        self.stream_indices = Some(names);
    }

    fn stored<'a>(
        policies: &'a PolicyTable,
        name: &str,
    ) -> Result<&'a IlmPolicyRow, CapacityError> {
        policies
            .rows()
            .iter()
            .find(|r| r.name == name)
            .ok_or_else(|| CapacityError::NotFound(format!("no ILM policy named {name}")))
    }

    /// Looks the new policy up and validates its ages; call it before the big reads to refuse an
    /// unknown policy early.
    pub fn check(&self, policies: &PolicyTable) -> Result<(), CapacityError> {
        self.resolve(policies).map(|_| ())
    }

    fn resolve<'a>(&'a self, policies: &PolicyTable) -> Result<Resolved<'a>, CapacityError> {
        match &self.target {
            Target::Stored(name) => {
                let schedule = Schedule::stored(Self::stored(policies, name)?);
                Ok(Resolved {
                    label: name.clone(),
                    schedule,
                    unmodelled_of: Some(name),
                })
            }
            Target::Adhoc { base, edits } => {
                let start = match base {
                    Some(b) => Schedule::stored(Self::stored(policies, b)?),
                    None => Schedule::hot_only(),
                };
                let schedule = start.edited(edits);
                schedule.validate("(ad hoc)")?;
                Ok(Resolved {
                    label: "(ad hoc)".to_owned(),
                    schedule,
                    unmodelled_of: base.as_deref(),
                })
            }
        }
    }
}

/// The tier that holds most of the bytes of an index now (hot for `other`, or when nothing is
/// assigned).
fn current_tier(snap: &ClusterSnapshot, by_index: &ShardsByIndex, bits: &[u8], i: usize) -> usize {
    let mut tally = [(0u64, 0u32); 5];
    for &row in by_index.of(i) {
        let row = row as usize;
        let node = snap.shards.node[row];
        if node == NONE_ID || node as usize >= bits.len() {
            continue;
        }
        let b = bits[node as usize];
        let k = (0..4).find(|k| b & (1 << k) != 0).unwrap_or(OTHER);
        let bytes = match snap.shards.store[row] {
            NULL_U64 => 0,
            v => v,
        };
        tally[k].0 = tally[k].0.saturating_add(bytes);
        tally[k].1 += 1;
    }
    let mut best = 0;
    for k in 1..5 {
        if tally[k] > tally[best] {
            best = k;
        }
    }
    if best == OTHER { 0 } else { best }
}

/// The policy switch what-if. Pure CPU: run it on the blocking pool.
pub fn plan_switch(
    snap: &ClusterSnapshot,
    policies: &PolicyTable,
    explain: &ExplainTable,
    q: &SwitchQuery,
    now: i64,
) -> Result<CapacitySwitchResult, CapacityError> {
    let new = q.resolve(policies)?;
    let t = &snap.indices;
    let managed: HashMap<&str, &IlmIndexRow> = explain
        .rows()
        .iter()
        .filter(|r| r.managed && r.policy.is_some())
        .map(|r| (r.index.as_str(), r))
        .collect();
    let schedules: HashMap<&str, Schedule> = policies
        .rows()
        .iter()
        .map(|r| (r.name.as_str(), Schedule::stored(r)))
        .collect();

    // Tier lookup for unmanaged indices, built only when one is selected.
    let tier_bits: OnceCell<Vec<u8>> = OnceCell::new();

    let mut c = Counts {
        idx_before: [0; 5],
        idx_after: [0; 5],
        bytes_before: [0; 5],
        bytes_after: [0; 5],
    };
    let (mut kept_count, mut kept_bytes, mut skipped, mut closed) = (0u32, 0u64, 0u32, 0u32);
    let (mut selected, mut total_bytes) = (0u32, 0u64);
    let (mut unmanaged, mut unmanaged_bytes) = (0u32, 0u64);
    let mut sizes: Vec<(i64, u64)> = Vec::new();
    let mut sources: HashMap<&str, (u32, u64)> = HashMap::new();
    let mut current_policies: HashSet<&str> = HashSet::new();
    let mut missing_current = false;

    for i in 0..t.len() {
        let name = t.name(i);
        if !q.include_hidden && is_hidden(name) {
            continue;
        }
        if q.names.as_ref().is_some_and(|m| !m.is_match(name)) {
            continue;
        }
        if q.stream_indices.as_ref().is_some_and(|s| !s.contains(name)) {
            continue;
        }
        let row = managed.get(name).copied();
        if let Some(m) = &q.current_policy
            && !row
                .and_then(|r| r.policy.as_deref())
                .is_some_and(|p| m.is_match(p))
        {
            continue;
        }
        if t.closed[i] {
            closed += 1;
            continue;
        }
        let created = t.created_of(i);
        let size = t.store_of(i);
        let own = row.and_then(|r| r.policy.as_deref());

        // (size, age, actual phase) of the index, or None when it cannot be placed.
        let placed = match row {
            Some(r) => (|| {
                if r.failed {
                    return None;
                }
                let lifecycle = r.lifecycle_ms?;
                let size = size?;
                let age = now.saturating_sub(lifecycle).max(0);
                let by_own = own.and_then(|p| schedules.get(p)).map(|s| s.by_age(age));
                let actual = if r.phase.as_deref() == Some("completed") {
                    by_own
                } else {
                    phase_rank(r.phase.as_deref())
                }
                .unwrap_or(0);
                Some((size, age, actual, by_own))
            })(),
            None => (|| {
                let size = size?;
                let age = now.saturating_sub(created?).max(0);
                let bits = tier_bits.get_or_init(|| {
                    snap.nodes
                        .role_mask
                        .iter()
                        .map(|&m| node_tier_bits(m))
                        .collect()
                });
                let by_index = snap.shards.by_index(t.len());
                Some((size, age, current_tier(snap, by_index, bits, i), None))
            })(),
        };
        let Some((size, age, actual, by_own)) = placed else {
            if row.is_some() {
                skipped += 1;
            }
            continue;
        };

        let before = actual.max(by_own.unwrap_or(0));
        let by_new = new.schedule.by_age(age);
        let after = actual.max(by_new);
        if by_new < actual {
            kept_count += 1;
            kept_bytes = kept_bytes.saturating_add(size);
        }
        let after_size = if after != before && (1..=3).contains(&after) {
            (size as f64 * q.factor).round() as u64
        } else {
            size
        };
        c.idx_before[before] += 1;
        c.bytes_before[before] = c.bytes_before[before].saturating_add(size);
        c.idx_after[after] += 1;
        c.bytes_after[after] = c.bytes_after[after].saturating_add(after_size);
        selected += 1;
        total_bytes = total_bytes.saturating_add(size);
        match own {
            Some(p) => {
                current_policies.insert(p);
                missing_current |= by_own.is_none();
            }
            None => {
                unmanaged += 1;
                unmanaged_bytes = unmanaged_bytes.saturating_add(size);
            }
        }
        let e = sources.entry(own.unwrap_or(NONE_POLICY)).or_default();
        e.0 += 1;
        e.1 = e.1.saturating_add(size);
        if let Some(created) = created {
            sizes.push((created, size));
        }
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
            policy: OTHER_POLICIES.to_owned(),
            indices: rest.iter().map(|s| s.indices).sum(),
            bytes: rest.iter().fold(0u64, |a, s| a.saturating_add(s.bytes)),
        });
    }

    // One current policy gives the days and the steady state "before".
    let single: Option<Schedule> = (current_policies.len() == 1 && !missing_current)
        .then(|| {
            current_policies
                .iter()
                .next()
                .and_then(|p| schedules.get(p))
        })
        .flatten()
        .copied();
    let ingest = daily_ingest(&sizes, now);
    let steady = |sched: Option<Schedule>, k: usize, factor: f64| -> Option<u64> {
        if k >= 4 {
            return None;
        }
        let days = sched?.days(k)?;
        let f = if (1..=3).contains(&k) { factor } else { 1.0 };
        Some(round_secs(ingest? * days * f))
    };
    let new_schedule = Some(new.schedule);
    let tiers: Vec<CapacityIlmTier> = ilm_tier_rows(
        &c,
        |k| single.and_then(|s| s.days(k)),
        |k| new.schedule.days(k),
        |k| steady(single, k, 1.0),
        |k| steady(new_schedule, k, q.factor),
    );

    let mut warnings = vec![
        "Assigning a policy through index.lifecycle.name restarts the lifecycle state at the beginning of the new policy, while the age keeps counting from the lifecycle date (managed indices) or the creation date (unmanaged ones).".to_owned(),
        "ILM never moves data back to an earlier tier, so the estimate uses the later of the tier the index is in now and the tier its age implies (the kept row counts those that stay).".to_owned(),
    ];
    if unmanaged > 0 {
        warnings.push(format!(
            "{unmanaged} selected indices have no ILM policy; they are included, use their creation date as the age and the tier of their nodes today."
        ));
    }
    if current_policies.len() > 1 {
        warnings.push(
            "The selection has several current policies, so the days before are not shown and the steady state before is unknown."
                .to_owned(),
        );
    }
    if explain.truncated {
        warnings.push(
            "The ILM explain list was cut at its row limit; indices beyond it may be counted as unmanaged."
                .to_owned(),
        );
    }
    if selected == 0 {
        warnings
            .push("No usable open index matches the filters, so the numbers are empty.".to_owned());
    }
    if closed > 0 {
        warnings.push(format!(
            "{closed} closed indices match the filters and are ignored."
        ));
    }
    if skipped > 0 {
        warnings.push(format!(
            "{skipped} managed indices have no usable lifecycle date or size, or are in an error step, and are left out."
        ));
    }
    if (q.factor - 1.0).abs() > f64::EPSILON {
        warnings.push(
            "The force merge factor is applied only to indices that change tier because of the switch, and to the steady state of the warm, cold, and frozen tiers."
                .to_owned(),
        );
    }
    if c.idx_after[3] > 0 || c.idx_before[3] > 0 || new.schedule.start[3].is_some() {
        warnings.push(
            "A frozen index is a searchable snapshot that keeps only a cache on local disk; the frozen bytes shown are an upper bound for the local disk."
                .to_owned(),
        );
    }
    if let Some(name) = new.unmodelled_of {
        let found = policies.unmodelled(name);
        if !found.is_empty() {
            warnings.push(format!(
                "Policy {name} has actions that change sizes and are not modelled: {}.",
                found.join(", ")
            ));
        }
    }
    limit_warnings(snap, &mut warnings);

    Ok(CapacitySwitchResult {
        taken_at: snap.taken_at,
        new_policy: new.label,
        selected,
        bytes: total_bytes,
        unmanaged,
        unmanaged_bytes,
        by_policy,
        kept_count,
        kept_bytes,
        skipped,
        tiers,
        daily_ingest_bytes: ingest.map(round_secs),
        warnings,
    })
}
