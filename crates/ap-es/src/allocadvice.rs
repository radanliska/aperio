//! The advice catalog of the Allocation screen (`docs/ARCHITECTURE.md` 5.41): it reads a digest of
//! `POST _cluster/allocation/explain` ([`crate::relocating::digest_explain`]) and says WHY a shard
//! is not where it should be, which setting controls that, and how sure the diagnosis is.
//!
//! The module is pure (digest in, [`Advice`] out; no I/O, no state), so other screens can reuse
//! it, for example to say why a planned move does not run.
//!
//! The catalog keys on the decider id and the text pattern of the decider's explanation. Every
//! pattern was captured from a live Elasticsearch 8.19 or 9.3 (`fixtures/allocation`); a cause
//! that could not be reproduced there is not in the catalog. A decider text the catalog does not
//! know gives a `U5` finding that carries the raw Elasticsearch text and no advice: nothing is
//! invented.
//!
//! Wording lives in the frontend (`web/src/lib/allocadvice.ts`), keyed by [`Finding::code`]; the
//! test `every_code_has_wording` keeps the two lists in step.
//!
//! # Uncertainty
//!
//! For a decider about the shard as a whole (`can_remain_decisions`,
//! `can_rebalance_cluster_decisions`) Elasticsearch names the cause itself: `U1`. For the
//! node-by-node verdicts a cause gets:
//!
//! - `U1` when it is the only thing that stops the copy on at least one node (lifting it opens
//!   that node, as Elasticsearch's own verdicts say),
//! - `U2` when it stops every node but another cause stops them too,
//! - `U3` when it stops some nodes only (or when the counts are incomplete because the digest
//!   was cut),
//! - `U4` for what is inferred beyond the decider text (the reason code alone),
//! - `U5` for a text that is not in the catalog.

use ap_api::{
    Advice, AdviceParam, AdviceVerdict, ExplainDecider, ExplainFact, ExplainNodeGroup,
    ExplainResponse, Finding, FindingPart, SettingScope, Uncertainty,
};

/// Findings kept in one advice (the most useful first).
const MAX_FINDINGS: usize = 6;
/// A node that reached its explain text cap is cut at this many characters in `raw`.
const MAX_RAW: usize = 400;

/// Every reason code the catalog can emit, for the test that checks the frontend has wording for
/// each. `unknown` is the U5 code of a text that is not in the catalog.
pub const CODES: &[&str] = &[
    "filter_require",
    "filter_include",
    "filter_exclude",
    "data_tier_missing",
    "same_shard",
    "shards_limit_index",
    "shards_limit_cluster",
    "enable_allocation",
    "enable_rebalance",
    "disk_low",
    "disk_high",
    "awareness_attribute_missing",
    "throttle_incoming",
    "throttle_outgoing",
    "throttle_initial_primaries",
    "rebalance_concurrent",
    "rebalance_wait_active",
    "rebalance_cluster_inactive",
    "replica_waits_primary",
    "undesired_waiting",
    "reason_code",
    "unknown",
];

// ---------------------------------------------------------------- text helpers

/// The contents of the top-level `[...]` groups of `s`, in order (nested brackets stay inside).
fn brackets(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0_usize;
    for (i, c) in s.char_indices() {
        match c {
            '[' => {
                if depth == 0 {
                    start = i + 1;
                }
                depth += 1;
            }
            ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push(&s[start..i]);
                }
            }
            _ => {}
        }
    }
    out
}

/// The bracket group that follows `marker` directly (`marker` ends with `[`), without nesting.
fn after<'a>(s: &'a str, marker: &str) -> Option<&'a str> {
    let at = s.find(marker)? + marker.len();
    let rest = &s[at..];
    let end = rest.find(']')?;
    Some(&rest[..end])
}

/// The first setting the text names: a bracket group `key` or `key=value` that starts with
/// `cluster.` or `index.`.
fn setting_in(s: &str) -> Option<(String, Option<String>, SettingScope)> {
    for b in brackets(s) {
        let scope = if b.starts_with("cluster.") {
            SettingScope::Cluster
        } else if b.starts_with("index.") {
            SettingScope::Index
        } else {
            continue;
        };
        if b.contains(char::is_whitespace) || b.contains('[') {
            continue;
        }
        // The index-level filters name their prefix with a trailing dot (live, ES 9.3: "node
        // matches index setting [index.routing.allocation.exclude.] filters [...]").
        return Some(match b.split_once('=') {
            Some((k, v)) => (
                k.trim_end_matches('.').to_owned(),
                Some(v.to_owned()),
                scope,
            ),
            None => (b.trim_end_matches('.').to_owned(), None, scope),
        });
    }
    None
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------- the catalog

/// What the catalog knows about one decider text.
struct Hit {
    code: &'static str,
    setting: Option<(String, Option<String>, SettingScope)>,
    params: Vec<AdviceParam>,
}

impl Hit {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            setting: None,
            params: Vec::new(),
        }
    }

    fn setting(mut self, s: Option<(String, Option<String>, SettingScope)>) -> Self {
        self.setting = s;
        self
    }

    fn fixed_setting(mut self, key: &str, scope: SettingScope) -> Self {
        self.setting = Some((key.to_owned(), None, scope));
        self
    }

    fn param(mut self, name: &str, value: Option<&str>) -> Self {
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            self.params.push(AdviceParam {
                name: name.to_owned(),
                value: cut(v, 160),
            });
        }
        self
    }
}

/// Maps the text of one decider to a catalog entry; `None` when the catalog does not know it.
fn classify(decider: &str, t: &str) -> Option<Hit> {
    match decider {
        "filter" => {
            // "node does not match index setting [index.routing.allocation.require] filters [...]"
            // "node matches cluster setting [cluster.routing.allocation.exclude] filters [...]"
            let setting = setting_in(t)?;
            let kind = setting.0.rsplit('.').next()?;
            let code = match kind {
                "require" => "filter_require",
                "include" => "filter_include",
                "exclude" => "filter_exclude",
                _ => return None,
            };
            let filters = brackets(t).last().copied();
            Some(
                Hit::new(code)
                    .setting(Some(setting))
                    .param("filters", filters),
            )
        }
        "data_tier" => {
            if let (Some(pref), Some(req)) = (
                after(t, "has a preference for tiers ["),
                after(t, "meet the required ["),
            ) {
                return Some(
                    Hit::new("data_tier_missing")
                        .fixed_setting(
                            "index.routing.allocation.include._tier_preference",
                            SettingScope::Index,
                        )
                        .param("preferred", Some(pref))
                        .param("required", Some(req)),
                );
            }
            None
        }
        "same_shard" => t
            .starts_with("a copy of this shard is already allocated to this node")
            .then(|| {
                Hit::new("same_shard")
                    .fixed_setting("index.number_of_replicas", SettingScope::Index)
            }),
        "shards_limit" => {
            // "too many shards [1] allocated to this node for index [x], index setting [...=1]"
            if !t.starts_with("too many shards [") {
                return None;
            }
            let setting = setting_in(t)?;
            let code = match setting.2 {
                SettingScope::Index => "shards_limit_index",
                SettingScope::Cluster => "shards_limit_cluster",
            };
            let count = brackets(t).first().copied();
            Some(Hit::new(code).setting(Some(setting)).param("count", count))
        }
        "enable" => {
            let setting = setting_in(t)?;
            let code = if setting.0.ends_with("rebalance.enable") {
                "enable_rebalance"
            } else if setting.0.ends_with("allocation.enable") {
                "enable_allocation"
            } else {
                return None;
            };
            Some(Hit::new(code).setting(Some(setting)))
        }
        "disk_threshold" => {
            let code = if t.contains("above the high watermark") {
                "disk_high"
            } else if t.contains("above the low watermark") {
                "disk_low"
            } else {
                return None;
            };
            Some(
                Hit::new(code)
                    .setting(setting_in(t))
                    .param("required", after(t, "required ["))
                    .param("free", after(t, "actual free: ["))
                    .param("used", after(t, "actual used: [")),
            )
        }
        "awareness" => {
            if let Some(attr) = after(t, "does not contain the awareness attribute [") {
                return Some(
                    Hit::new("awareness_attribute_missing")
                        .setting(setting_in(t))
                        .param("attribute", Some(attr)),
                );
            }
            None
        }
        "throttling" => {
            // Live (ES 8.19): a replica whose primary is not active is also "throttled", with the
            // same text as the replica decider.
            if t.contains("primary shard for this replica is not yet active") {
                return Some(Hit::new("replica_waits_primary"));
            }
            if !t.starts_with("reached the limit of ") {
                return None;
            }
            let setting = setting_in(t)?;
            let code = if setting.0.ends_with("node_initial_primaries_recoveries") {
                "throttle_initial_primaries"
            } else if t.contains("outgoing shard recoveries") {
                "throttle_outgoing"
            } else if t.contains("incoming shard recoveries") {
                "throttle_incoming"
            } else {
                return None;
            };
            let limit = setting.1.clone();
            Some(
                Hit::new(code)
                    .setting(Some(setting))
                    .param("limit", limit.as_deref())
                    .param("node", after(t, "on the node [")),
            )
        }
        "concurrent_rebalance" => {
            if !t.starts_with("reached the limit of concurrently rebalancing shards [") {
                return None;
            }
            let setting = setting_in(t)?;
            let limit = setting.1.clone();
            Some(
                Hit::new("rebalance_concurrent")
                    .setting(Some(setting))
                    .param("limit", limit.as_deref()),
            )
        }
        "rebalance_only_when_active" => t
            .starts_with("rebalancing is not allowed until all copies of this shard are active")
            .then(|| Hit::new("rebalance_wait_active")),
        // Live, ES 8.19: "the cluster has unassigned shards and cluster setting
        // [cluster.routing.allocation.allow_rebalance] is set to [indices_all_active]". Only this
        // variant was captured, so the other wordings of the decider are not in the catalog.
        "cluster_rebalance" => {
            if !t.starts_with("the cluster has unassigned shards and cluster setting [") {
                return None;
            }
            let b = brackets(t);
            let key = b.first().copied().filter(|k| k.starts_with("cluster."))?;
            let value = b.get(1).copied().map(str::to_owned);
            Some(Hit::new("rebalance_cluster_inactive").setting(Some((
                key.to_owned(),
                value,
                SettingScope::Cluster,
            ))))
        }
        "replica_after_primary_active" => t
            .contains("primary shard for this replica is not yet active")
            .then(|| Hit::new("replica_waits_primary")),
        _ => None,
    }
}

// ---------------------------------------------------------------- findings

fn is_blocking(decision: &str) -> bool {
    !decision.eq_ignore_ascii_case("yes") && !decision.eq_ignore_ascii_case("always")
}

fn unknown_finding(decider: &str, raw: &str, part: FindingPart) -> Finding {
    Finding {
        code: "unknown".to_owned(),
        uncertainty: Uncertainty::U5,
        decider: decider.to_owned(),
        part,
        setting: None,
        setting_value: None,
        setting_scope: None,
        params: Vec::new(),
        nodes: 0,
        nodes_sole: 0,
        nodes_total: 0,
        raw: Some(cut(raw, MAX_RAW)),
    }
}

/// The decider a cause is filed under: the replica rule is named by two deciders, one name is kept.
fn canonical_decider<'a>(code: &str, decider: &'a str) -> &'a str {
    if code == "replica_waits_primary" {
        "replica_after_primary_active"
    } else {
        decider
    }
}

fn finding_of(hit: Hit, decider: &str, part: FindingPart, uncertainty: Uncertainty) -> Finding {
    let (setting, setting_value, setting_scope) = match hit.setting {
        Some((k, v, s)) => (Some(k), v, Some(s)),
        None => (None, None, None),
    };
    Finding {
        code: hit.code.to_owned(),
        uncertainty,
        decider: decider.to_owned(),
        part,
        setting,
        setting_value,
        setting_scope,
        params: hit.params,
        nodes: 0,
        nodes_sole: 0,
        nodes_total: 0,
        raw: None,
    }
}

/// A finding about the shard as a whole, from a list of deciders ES gave for it: Elasticsearch
/// names the cause itself, so it is `U1`.
fn shard_level(deciders: &[ExplainDecider], part: FindingPart) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    for d in deciders.iter().filter(|d| is_blocking(&d.decision)) {
        let f = match classify(&d.decider, &d.explanation) {
            Some(hit) => {
                let decider = canonical_decider(hit.code, &d.decider);
                finding_of(hit, decider, part, Uncertainty::U1)
            }
            None => unknown_finding(&d.decider, &d.explanation, part),
        };
        if !out
            .iter()
            .any(|o| o.code == f.code && o.decider == f.decider && o.raw == f.raw)
        {
            out.push(f);
        }
    }
    out
}

/// Findings from the node-by-node verdicts: how many nodes each cause stops, and on how many it
/// is the only cause.
fn node_level(
    groups: &[ExplainNodeGroup],
    nodes_total: u32,
    groups_truncated: bool,
    part: FindingPart,
) -> Vec<Finding> {
    struct Acc {
        finding: Finding,
        blocked: u32,
        sole: u32,
    }
    let mut accs: Vec<Acc> = Vec::new();
    let mut seen_nodes = 0_u32;
    for g in groups {
        seen_nodes = seen_nodes.saturating_add(g.node_count);
        let blocking: Vec<&ExplainDecider> = g
            .deciders
            .iter()
            .filter(|d| is_blocking(&d.decision))
            .collect();
        let sole_group = blocking.len() == 1;
        // One cause can be said by two deciders of the same node (live: a replica whose primary
        // is not active is named by `replica_after_primary_active` and by `throttling`): it
        // counts once per node.
        let mut counted: Vec<usize> = Vec::new();
        for d in blocking {
            let f = match classify(&d.decider, &d.explanation) {
                Some(hit) => {
                    let decider = canonical_decider(hit.code, &d.decider);
                    finding_of(hit, decider, part, Uncertainty::U1)
                }
                None => unknown_finding(&d.decider, &d.explanation, part),
            };
            let at = accs.iter().position(|a| {
                a.finding.code == f.code && a.finding.decider == f.decider && a.finding.raw == f.raw
            });
            let at = match at {
                Some(at) => at,
                None => {
                    accs.push(Acc {
                        finding: f,
                        blocked: 0,
                        sole: 0,
                    });
                    accs.len() - 1
                }
            };
            if counted.contains(&at) {
                continue;
            }
            counted.push(at);
            let acc = &mut accs[at];
            acc.blocked = acc.blocked.saturating_add(g.node_count);
            if sole_group {
                acc.sole = acc.sole.saturating_add(g.node_count);
            }
        }
    }
    let total = nodes_total.max(seen_nodes);
    for a in &mut accs {
        a.finding.nodes = a.blocked;
        a.finding.nodes_sole = a.sole;
        a.finding.nodes_total = total;
        if a.finding.code == "unknown" {
            continue;
        }
        let base = if a.sole > 0 {
            Uncertainty::U1
        } else if a.blocked >= total {
            Uncertainty::U2
        } else {
            Uncertainty::U3
        };
        // Counts of a cut digest are incomplete: never better than U3.
        let base = if groups_truncated {
            base.max(Uncertainty::U3)
        } else {
            base
        };
        a.finding.uncertainty = base;
    }
    // The causes that open a node first, then the ones that stop the most nodes.
    accs.sort_by(|a, b| {
        (b.sole > 0)
            .cmp(&(a.sole > 0))
            .then(b.blocked.cmp(&a.blocked))
            .then(b.sole.cmp(&a.sole))
            .then(a.finding.code.cmp(&b.finding.code))
    });
    accs.into_iter().map(|a| a.finding).collect()
}

fn info_finding(code: &'static str, uncertainty: Uncertainty, raw: Option<&str>) -> Finding {
    Finding {
        code: code.to_owned(),
        uncertainty,
        decider: String::new(),
        part: FindingPart::Info,
        setting: None,
        setting_value: None,
        setting_scope: None,
        params: Vec::new(),
        nodes: 0,
        nodes_sole: 0,
        nodes_total: 0,
        raw: raw.map(|r| cut(r, MAX_RAW)),
    }
}

fn fact<'a>(d: &'a ExplainResponse, label: &str) -> Option<&'a ExplainFact> {
    d.facts.iter().find(|f| f.label == label)
}

fn decision_of<'a>(d: &'a ExplainResponse, label: &str) -> Option<&'a str> {
    fact(d, label).and_then(|f| f.decision.as_deref())
}

// ---------------------------------------------------------------- the API

/// Turns one explain digest into the verdict and the causes, the most useful first.
///
/// An unassigned copy is read from `can_allocate` and the node verdicts; a started copy from
/// `can_remain_on_current_node` (and `can_move_to_other_node` when it may not stay) and then
/// from the cluster-wide rebalance deciders. A digest that none of that covers gives
/// [`AdviceVerdict::Unknown`] with a `U5` finding that carries Elasticsearch's own explanation.
pub fn advise(d: &ExplainResponse) -> Advice {
    let node_findings = |part| node_level(&d.node_groups, d.nodes_total, d.groups_truncated, part);
    let finish = |verdict, mut findings: Vec<Finding>| {
        findings.truncate(MAX_FINDINGS);
        Advice { verdict, findings }
    };

    if let Some(allocate) = decision_of(d, "can_allocate") {
        let explanation = fact(d, "can_allocate").and_then(|f| f.explanation.as_deref());
        return match allocate.to_ascii_lowercase().as_str() {
            "yes" => finish(AdviceVerdict::WillAllocate, Vec::new()),
            "no" | "throttled" => {
                let verdict = if allocate.eq_ignore_ascii_case("no") {
                    AdviceVerdict::Blocked
                } else {
                    AdviceVerdict::Throttled
                };
                let mut findings = node_findings(FindingPart::Allocate);
                if findings.is_empty() {
                    findings.push(unknown_finding(
                        "",
                        explanation.unwrap_or(allocate),
                        FindingPart::Allocate,
                    ));
                }
                finish(verdict, findings)
            }
            other => finish(
                AdviceVerdict::Unknown,
                vec![unknown_finding(
                    "",
                    explanation.unwrap_or(other),
                    FindingPart::Allocate,
                )],
            ),
        };
    }

    if let Some(remain) = decision_of(d, "can_remain_on_current_node") {
        if remain.eq_ignore_ascii_case("no") {
            let mut findings = fact(d, "can_remain_on_current_node")
                .map(|f| shard_level(&f.deciders, FindingPart::Remain))
                .unwrap_or_default();
            let moves = decision_of(d, "can_move_to_other_node");
            let stuck = moves.is_some_and(|m| !m.eq_ignore_ascii_case("yes"));
            if stuck {
                findings.extend(node_findings(FindingPart::Move));
            }
            if findings.is_empty() {
                let raw = fact(d, "can_move_to_other_node").and_then(|f| f.explanation.as_deref());
                findings.push(unknown_finding(
                    "",
                    raw.unwrap_or("may not remain on this node"),
                    FindingPart::Remain,
                ));
            }
            return finish(
                if stuck {
                    AdviceVerdict::Stuck
                } else {
                    AdviceVerdict::CannotRemain
                },
                findings,
            );
        }
        // May stay: is the cluster allowed to improve the balance?
        let cluster = decision_of(d, "can_rebalance_cluster");
        if cluster.is_some_and(|c| !c.eq_ignore_ascii_case("yes")) {
            let findings = fact(d, "can_rebalance_cluster")
                .map(|f| shard_level(&f.deciders, FindingPart::Rebalance))
                .unwrap_or_default();
            if !findings.is_empty() {
                return finish(AdviceVerdict::WontRebalance, findings);
            }
        }
        return match decision_of(d, "can_rebalance_to_other_node") {
            Some(m)
                if m.eq_ignore_ascii_case("no")
                    && cluster.is_none_or(|c| c.eq_ignore_ascii_case("yes")) =>
            {
                finish(AdviceVerdict::Balanced, Vec::new())
            }
            Some(m) if m.eq_ignore_ascii_case("yes") => finish(AdviceVerdict::Balanced, Vec::new()),
            _ => {
                let raw =
                    fact(d, "can_rebalance_to_other_node").and_then(|f| f.explanation.as_deref());
                finish(
                    AdviceVerdict::Unknown,
                    vec![unknown_finding(
                        "",
                        raw.unwrap_or("no verdict in the explain answer"),
                        FindingPart::Rebalance,
                    )],
                )
            }
        };
    }

    finish(
        AdviceVerdict::Unknown,
        vec![unknown_finding(
            "",
            "the explain answer carries no verdict for this shard",
            FindingPart::Info,
        )],
    )
}

/// The advice for a copy the master wants on another node (the desired balance) when the
/// explain digest has nothing to fix: the move is waiting its turn. This is inferred from the
/// desired balance, not from a decider, so it is `U4`.
pub fn undesired_waiting(advice: &Advice) -> Option<Finding> {
    matches!(
        advice.verdict,
        AdviceVerdict::Balanced | AdviceVerdict::Unknown
    )
    .then(|| info_finding("undesired_waiting", Uncertainty::U4, None))
}

/// The advice when no explanation could be had (the account may not call the explain API): only
/// the reason code of the snapshot is known, which says how the copy became unassigned, not why
/// it stays so: `U4`.
pub fn advise_without_explain(unassigned_reason: Option<&str>) -> Advice {
    match unassigned_reason.filter(|r| !r.is_empty()) {
        Some(code) => {
            let mut f = info_finding("reason_code", Uncertainty::U4, Some(code));
            f.params.push(AdviceParam {
                name: "code".to_owned(),
                value: cut(code, 60),
            });
            Advice {
                verdict: AdviceVerdict::Unknown,
                findings: vec![f],
            }
        }
        None => Advice {
            verdict: AdviceVerdict::Unknown,
            findings: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relocating::digest_explain;
    use serde_json::Value;

    fn digest(name: &str, body: &str) -> ExplainResponse {
        let v: Value = serde_json::from_str(body).unwrap_or_else(|e| panic!("{name}: {e}"));
        digest_explain("idx", 0, true, &v)
    }

    macro_rules! fixture {
        ($name:literal) => {
            digest(
                $name,
                include_str!(concat!("../fixtures/allocation/", $name, ".json")),
            )
        };
    }

    fn first(a: &Advice) -> &Finding {
        a.findings.first().expect("a finding")
    }

    fn param<'a>(f: &'a Finding, name: &str) -> Option<&'a str> {
        f.params
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.value.as_str())
    }

    #[test]
    fn require_filter_stops_every_node_and_opens_the_hot_ones() {
        let d = fixture!("b3_9_require");
        let a = advise(&d);
        assert_eq!(a.verdict, AdviceVerdict::Blocked);
        let f = first(&a);
        assert_eq!(f.code, "filter_require");
        assert_eq!(
            f.uncertainty,
            Uncertainty::U1,
            "sole blocker on the hot nodes"
        );
        assert_eq!(
            f.setting.as_deref(),
            Some("index.routing.allocation.require")
        );
        assert_eq!(f.setting_scope, Some(SettingScope::Index));
        assert_eq!(param(f, "filters"), Some("_name:\"no-such-node\""));
        assert_eq!((f.nodes, f.nodes_total), (8, 8));
        assert_eq!(f.nodes_sole, 4);
        assert_eq!(f.part, FindingPart::Allocate);
        // The tier is a second cause on the other four nodes: it opens none of them alone.
        let tier = a
            .findings
            .iter()
            .find(|f| f.code == "data_tier_missing")
            .unwrap();
        assert_eq!(tier.nodes, 4);
        assert_eq!(tier.nodes_sole, 0);
        assert_eq!(tier.uncertainty, Uncertainty::U3);
    }

    #[test]
    fn single_node_8x_has_the_same_findings() {
        let a = advise(&fixture!("b3_8_require"));
        let f = first(&a);
        assert_eq!(f.code, "filter_require");
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!((f.nodes, f.nodes_total, f.nodes_sole), (1, 1, 1));
    }

    #[test]
    fn replica_pinned_to_the_primarys_node_names_the_filter_first() {
        let a = advise(&fixture!("b2_9_replica_require"));
        assert_eq!(a.verdict, AdviceVerdict::Blocked);
        assert_eq!(first(&a).code, "filter_require");
        assert_eq!(first(&a).uncertainty, Uncertainty::U1);
        assert!(a.findings.iter().any(|f| f.code == "same_shard"));
    }

    #[test]
    fn replica_on_the_only_node_is_the_same_shard_rule() {
        let a = advise(&fixture!("b0_8_same_shard"));
        let f = first(&a);
        assert_eq!(f.code, "same_shard");
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(f.setting.as_deref(), Some("index.number_of_replicas"));
    }

    #[test]
    fn tier_and_filter_each_open_a_node() {
        let a = advise(&fixture!("b8_9_tier"));
        assert_eq!(first(&a).code, "filter_require");
        let tier = a
            .findings
            .iter()
            .find(|f| f.code == "data_tier_missing")
            .unwrap();
        assert_eq!(tier.uncertainty, Uncertainty::U1);
        assert_eq!(param(tier, "preferred"), Some("data_cold"));
        assert_eq!(param(tier, "required"), Some("data_cold"));
        assert_eq!(
            tier.setting.as_deref(),
            Some("index.routing.allocation.include._tier_preference")
        );
    }

    #[test]
    fn awareness_names_the_attribute_and_the_cluster_setting() {
        let a = advise(&fixture!("a1_9_awareness"));
        let f = first(&a);
        assert_eq!(f.code, "awareness_attribute_missing");
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(param(f, "attribute"), Some("zone"));
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.awareness.attributes")
        );
        assert_eq!(f.setting_value.as_deref(), Some("zone"));
        assert_eq!(f.setting_scope, Some(SettingScope::Cluster));
    }

    #[test]
    fn awareness_on_a_started_copy_is_a_shard_level_certainty_and_stuck() {
        let a = advise(&fixture!("a2_9_awareness_started"));
        assert_eq!(a.verdict, AdviceVerdict::Stuck);
        let f = first(&a);
        assert_eq!(f.code, "awareness_attribute_missing");
        assert_eq!(f.part, FindingPart::Remain);
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(f.nodes, 0);
        // Why it cannot go elsewhere either: the node verdicts.
        assert!(a.findings.iter().any(|f| f.part == FindingPart::Move));
    }

    #[test]
    fn shard_limit_per_node_is_an_index_setting() {
        let a = advise(&fixture!("b5_9_total_shards"));
        // The require filter pins the index to one node, and that node is full: both open a node.
        let f = a
            .findings
            .iter()
            .find(|f| f.code == "shards_limit_index")
            .unwrap();
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(
            f.setting.as_deref(),
            Some("index.routing.allocation.total_shards_per_node")
        );
        assert_eq!(f.setting_value.as_deref(), Some("1"));
        assert_eq!(param(f, "count"), Some("1"));
        let a8 = advise(&fixture!("b5_8_total_shards"));
        assert_eq!(first(&a8).code, "shards_limit_index");
    }

    #[test]
    fn allocation_disabled_is_a_cluster_setting_that_stops_every_node() {
        let a = advise(&fixture!("b6_9_enable_none"));
        let f = first(&a);
        assert_eq!(f.code, "enable_allocation");
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.enable")
        );
        assert_eq!(f.setting_value.as_deref(), Some("none"));
        assert_eq!(f.setting_scope, Some(SettingScope::Cluster));
        assert_eq!(f.uncertainty, Uncertainty::U1);
    }

    #[test]
    fn low_watermark_blocks_a_replica_with_the_numbers() {
        let a = advise(&fixture!("w2_9_low_watermark_replica"));
        let f = first(&a);
        assert_eq!(f.code, "disk_low");
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.disk.watermark.low")
        );
        assert_eq!(f.setting_value.as_deref(), Some("1%"));
        assert_eq!(param(f, "required"), Some("58.1gb"));
        assert_eq!(param(f, "free"), Some("44.1gb"));
        assert_eq!(param(f, "used"), Some("24.9%"));
    }

    #[test]
    fn high_watermark_on_a_started_copy_is_a_remain_verdict() {
        let a = advise(&fixture!("w3_8_high_watermark_started"));
        assert_eq!(a.verdict, AdviceVerdict::Stuck);
        let f = first(&a);
        assert_eq!(f.code, "disk_high");
        assert_eq!(f.part, FindingPart::Remain);
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(param(f, "required"), Some("57.5gb"));
    }

    #[test]
    fn exclude_filter_on_a_started_copy_and_why_it_cannot_leave() {
        let a = advise(&fixture!("b4_9_exclude_started_throttled"));
        assert_eq!(a.verdict, AdviceVerdict::Stuck);
        let f = first(&a);
        assert_eq!(f.code, "filter_exclude");
        assert_eq!(f.part, FindingPart::Remain);
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.exclude")
        );
        assert_eq!(f.setting_scope, Some(SettingScope::Cluster));
        assert_eq!(param(f, "filters"), Some("_name:\"es9-hot-3\""));
        let throttle: Vec<&Finding> = a
            .findings
            .iter()
            .filter(|f| f.part == FindingPart::Move && f.code.starts_with("throttle_"))
            .collect();
        assert!(
            !throttle.is_empty(),
            "the node verdicts name the recovery limits"
        );
        let incoming = throttle
            .iter()
            .find(|f| f.code == "throttle_incoming")
            .unwrap();
        assert_eq!(
            incoming.setting.as_deref(),
            Some("cluster.routing.allocation.node_concurrent_incoming_recoveries")
        );
    }

    #[test]
    fn index_level_exclude_has_a_dotted_prefix_and_primaries_only_holds_replicas() {
        // Live, ES 9.3: a replica forced off its node by `index.routing.allocation.exclude._name`
        // while `cluster.routing.allocation.enable` is `primaries`.
        let a = advise(&fixture!("v1_9_index_exclude_replica_primaries"));
        assert_eq!(a.verdict, AdviceVerdict::Stuck);
        let f = first(&a);
        assert_eq!(f.code, "filter_exclude");
        assert_eq!(f.part, FindingPart::Remain);
        assert_eq!(
            f.setting.as_deref(),
            Some("index.routing.allocation.exclude")
        );
        assert_eq!(f.setting_scope, Some(SettingScope::Index));
        assert_eq!(param(f, "filters"), Some("_name:\"es9-hot-2\""));
        let enable = a
            .findings
            .iter()
            .find(|f| f.code == "enable_allocation")
            .expect("the enable setting stops the move");
        assert_eq!(enable.setting_value.as_deref(), Some("primaries"));
        assert_eq!(enable.part, FindingPart::Move);
    }

    #[test]
    fn exclude_filter_on_an_unassigned_copy_is_a_node_level_finding() {
        let a = advise(&fixture!("b4_9_exclude_unassigned"));
        assert!(a.findings.iter().any(|f| f.code == "filter_exclude"));
        assert!(a.findings.iter().any(|f| f.code == "filter_require"));
    }

    #[test]
    fn busy_nodes_stuck_copy_names_the_outgoing_limit() {
        let a = advise(&fixture!("b4_9_exclude_started_busy"));
        assert_eq!(a.verdict, AdviceVerdict::Stuck);
        assert!(a.findings.iter().any(|f| f.code == "throttle_outgoing"));
    }

    #[test]
    fn only_when_active_is_a_shard_level_rebalance_block_without_a_setting() {
        let a = advise(&fixture!("b1_8_rebalance_only_when_active"));
        assert_eq!(a.verdict, AdviceVerdict::WontRebalance);
        let f = first(&a);
        assert_eq!(f.code, "rebalance_wait_active");
        assert_eq!(f.part, FindingPart::Rebalance);
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert!(f.setting.is_none());
    }

    #[test]
    fn rebalance_limits_come_with_their_numbers() {
        let a = advise(&fixture!("cc0_concurrent_zero"));
        assert_eq!(a.verdict, AdviceVerdict::WontRebalance);
        let f = first(&a);
        assert_eq!(f.code, "rebalance_concurrent");
        assert_eq!(f.setting_value.as_deref(), Some("0"));
        assert_eq!(param(f, "limit"), Some("0"));
        let busy = advise(&fixture!("b1b_9_rebalance_throttled"));
        assert_eq!(first(&busy).code, "rebalance_concurrent");
        assert_eq!(first(&busy).setting_value.as_deref(), Some("2"));
    }

    #[test]
    fn allow_rebalance_waits_for_all_shards_while_some_are_unassigned() {
        // Live, ES 8.19: shards of 150 indices that were opening, with
        // `cluster.routing.allocation.allow_rebalance` at `indices_all_active`.
        let a = advise(&fixture!("v4_8_allow_rebalance_unassigned"));
        assert_eq!(a.verdict, AdviceVerdict::WontRebalance);
        let f = first(&a);
        assert_eq!(f.code, "rebalance_cluster_inactive");
        assert_eq!(f.part, FindingPart::Rebalance);
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.allow_rebalance")
        );
        assert_eq!(f.setting_value.as_deref(), Some("indices_all_active"));
        assert_eq!(f.setting_scope, Some(SettingScope::Cluster));
    }

    #[test]
    fn rebalance_disabled_names_the_rebalance_setting() {
        let a = advise(&fixture!("renone_rebalance_disabled"));
        assert_eq!(a.verdict, AdviceVerdict::WontRebalance);
        let f = first(&a);
        assert_eq!(f.code, "enable_rebalance");
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.rebalance.enable")
        );
        assert_eq!(f.setting_value.as_deref(), Some("none"));
    }

    #[test]
    fn a_well_balanced_shard_has_nothing_to_fix() {
        for a in [
            advise(&fixture!("b1_9_balanced")),
            advise(&fixture!("w1_9_low_watermark_started")),
        ] {
            assert_eq!(a.verdict, AdviceVerdict::Balanced);
            assert!(a.findings.is_empty());
        }
    }

    #[test]
    fn a_waiting_move_is_inferred_and_says_so() {
        let balanced = advise(&fixture!("b1_9_balanced"));
        let f =
            undesired_waiting(&balanced).expect("a balanced copy that the master wants elsewhere");
        assert_eq!(f.uncertainty, Uncertainty::U4);
        let blocked = advise(&fixture!("b3_9_require"));
        assert!(undesired_waiting(&blocked).is_none());
    }

    fn digest_of(json: &str) -> ExplainResponse {
        digest("inline", json)
    }

    #[test]
    fn unknown_decider_text_is_shown_raw_as_u5_without_advice() {
        let d = digest_of(
            r#"{"index":"i","shard":0,"primary":true,"current_state":"unassigned",
              "can_allocate":"no","allocate_explanation":"x",
              "node_allocation_decisions":[{"node_name":"n1","node_decision":"no","deciders":[
                {"decider":"quantum_flux","decision":"NO","explanation":"the flux capacitor is unhappy"}]}]}"#,
        );
        let a = advise(&d);
        assert_eq!(a.verdict, AdviceVerdict::Blocked);
        let f = first(&a);
        assert_eq!(f.code, "unknown");
        assert_eq!(f.uncertainty, Uncertainty::U5);
        assert_eq!(f.decider, "quantum_flux");
        assert_eq!(f.raw.as_deref(), Some("the flux capacitor is unhappy"));
        assert!(f.setting.is_none());
    }

    #[test]
    fn a_known_decider_with_new_wording_is_not_guessed() {
        let d = digest_of(
            r#"{"index":"i","shard":0,"primary":true,"current_state":"unassigned",
              "can_allocate":"no","allocate_explanation":"x",
              "node_allocation_decisions":[{"node_name":"n1","node_decision":"no","deciders":[
                {"decider":"filter","decision":"NO","explanation":"something a newer Elasticsearch says"}]}]}"#,
        );
        let f = &advise(&d).findings[0];
        assert_eq!(
            (f.code.as_str(), f.uncertainty),
            ("unknown", Uncertainty::U5)
        );
        assert_eq!(f.decider, "filter");
    }

    #[test]
    fn include_filter_names_the_include_setting() {
        // Live, ES 8.19.
        let a = advise(&fixture!("v4_8_include"));
        assert_eq!(a.verdict, AdviceVerdict::Blocked);
        let f = first(&a);
        assert_eq!(f.code, "filter_include");
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(
            f.setting.as_deref(),
            Some("index.routing.allocation.include")
        );
        assert_eq!(param(f, "filters"), Some("_name:\"no-such-node\""));
    }

    #[test]
    fn a_replica_waits_for_its_primary_and_the_two_deciders_count_once() {
        // Live, ES 8.19: `replica_after_primary_active` and `throttling` say the same sentence.
        let a = advise(&fixture!("v4_8_replica_waits_primary"));
        assert_eq!(a.verdict, AdviceVerdict::Blocked);
        let waits: Vec<&Finding> = a
            .findings
            .iter()
            .filter(|f| f.code == "replica_waits_primary")
            .collect();
        assert_eq!(waits.len(), 1, "one finding, not one per decider");
        assert_eq!((waits[0].nodes, waits[0].nodes_total), (1, 1));
        assert!(
            a.findings.iter().all(|f| f.code != "unknown"),
            "every text of the answer is in the catalog: {:?}",
            a.findings
        );
        assert!(a.findings.iter().any(|f| f.code == "filter_include"));
    }

    #[test]
    fn the_cluster_wide_shard_limit_is_a_cluster_setting() {
        // Live, ES 8.19: `cluster.routing.allocation.total_shards_per_node=1` with 27 shards.
        let a = advise(&fixture!("v4_8_shards_limit_cluster"));
        let f = first(&a);
        assert_eq!(f.code, "shards_limit_cluster");
        assert_eq!(f.uncertainty, Uncertainty::U1);
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.total_shards_per_node")
        );
        assert_eq!(f.setting_value.as_deref(), Some("1"));
        assert_eq!(f.setting_scope, Some(SettingScope::Cluster));
        assert_eq!(param(f, "count"), Some("27"));
    }

    #[test]
    fn initial_primary_recoveries_wait_for_a_slot() {
        // Live, ES 8.19: `node_initial_primaries_recoveries=1` while 150 closed indices open.
        let a = advise(&fixture!("v4_8_throttle_initial_primaries"));
        assert_eq!(a.verdict, AdviceVerdict::Throttled);
        let f = first(&a);
        assert_eq!(f.code, "throttle_initial_primaries");
        assert_eq!(
            f.setting.as_deref(),
            Some("cluster.routing.allocation.node_initial_primaries_recoveries")
        );
        assert_eq!(f.setting_value.as_deref(), Some("1"));
    }

    #[test]
    fn top_level_statuses_the_catalog_does_not_know_are_unknown_and_shown_raw() {
        // Not reproducible on the dev stacks, so no wording is invented for them: the answer
        // falls into the "not in the catalog" path with Elasticsearch's own text.
        for status in [
            "allocation_delayed",
            "awaiting_info",
            "no_valid_shard_copy",
            "maybe",
        ] {
            let a = advise(&digest_of(&format!(
                r#"{{"index":"i","shard":0,"primary":true,"current_state":"unassigned",
                  "can_allocate":"{status}","allocate_explanation":"Elasticsearch says this."}}"#
            )));
            assert_eq!(a.verdict, AdviceVerdict::Unknown, "{status}");
            assert_eq!(first(&a).uncertainty, Uncertainty::U5, "{status}");
            assert_eq!(first(&a).code, "unknown", "{status}");
            assert_eq!(first(&a).raw.as_deref(), Some("Elasticsearch says this."));
        }
        let will = advise(&digest_of(
            r#"{"index":"i","shard":0,"primary":true,"current_state":"unassigned","can_allocate":"yes"}"#,
        ));
        assert_eq!(will.verdict, AdviceVerdict::WillAllocate);
        assert!(will.findings.is_empty());
    }

    #[test]
    fn a_decider_text_the_catalog_dropped_is_not_in_the_catalog() {
        // These texts could not be produced on a live cluster (the flood stage only sets an
        // index block, the others need nodes that come and go), so they are not catalogued.
        for (decider, text) in [
            (
                "max_retry",
                "shard has exceeded the maximum number of retries [5] on failed allocation attempts",
            ),
            (
                "disk_threshold",
                "the node is above the flood stage watermark",
            ),
            (
                "awareness",
                "there are too many copies of the shard allocated to nodes with attribute [zone]",
            ),
            (
                "data_tier",
                "index has a preference for tiers [data_frozen], but no nodes for any of those tiers are available in the cluster",
            ),
        ] {
            let d = digest_of(&format!(
                r#"{{"index":"i","shard":0,"primary":true,"current_state":"unassigned",
                  "can_allocate":"no","allocate_explanation":"x",
                  "node_allocation_decisions":[{{"node_name":"n1","node_decision":"no","deciders":[
                    {{"decider":"{decider}","decision":"NO","explanation":"{text}"}}]}}]}}"#
            ));
            let f = &advise(&d).findings[0];
            assert_eq!(
                (f.code.as_str(), f.uncertainty),
                ("unknown", Uncertainty::U5),
                "{decider}"
            );
            assert_eq!(f.raw.as_deref(), Some(text));
        }
    }

    #[test]
    fn an_answer_without_a_verdict_is_unknown() {
        let a = advise(&digest_of(r#"{"index":"i","shard":0,"primary":true}"#));
        assert_eq!(a.verdict, AdviceVerdict::Unknown);
        assert_eq!(first(&a).uncertainty, Uncertainty::U5);
    }

    #[test]
    fn a_cut_digest_never_claims_more_than_u3_for_node_counts() {
        let mut d = fixture!("b3_9_require");
        d.groups_truncated = true;
        let a = advise(&d);
        assert_eq!(first(&a).uncertainty, Uncertainty::U3);
    }

    #[test]
    fn without_an_explanation_only_the_reason_code_is_known() {
        let a = advise_without_explain(Some("NODE_LEFT"));
        assert_eq!(a.verdict, AdviceVerdict::Unknown);
        let f = first(&a);
        assert_eq!(
            (f.code.as_str(), f.uncertainty),
            ("reason_code", Uncertainty::U4)
        );
        assert_eq!(param(f, "code"), Some("NODE_LEFT"));
        assert!(advise_without_explain(None).findings.is_empty());
    }

    #[test]
    fn digest_groups_collapse_nodes_and_count_all_of_them() {
        let d = fixture!("b3_9_require");
        assert_eq!(d.nodes_total, 8);
        assert_eq!(d.node_groups.iter().map(|g| g.node_count).sum::<u32>(), 8);
        assert_eq!(
            d.node_groups.len(),
            2,
            "filter alone, and filter with the tier"
        );
        assert!(!d.groups_truncated);
        // The digest is still cut to 50 nodes for the Relocating panel, the groups are not.
        let many: Vec<Value> = (0..120)
            .map(|i| {
                serde_json::json!({"node_id": format!("id{i}"), "node_name": format!("n{i}"),
                  "node_decision": "no", "deciders": [{"decider":"filter","decision":"NO",
                  "explanation":"node does not match index setting [index.routing.allocation.require] filters [_name:\"x\"]"}]})
            })
            .collect();
        let v = serde_json::json!({"index":"i","shard":0,"primary":true,"current_state":"unassigned",
            "can_allocate":"no","node_allocation_decisions": many});
        let big = digest_explain("i", 0, true, &v);
        assert_eq!(big.nodes.len(), 50);
        assert_eq!(big.nodes_total, 120);
        assert_eq!(big.node_groups.len(), 1);
        assert_eq!(big.node_groups[0].node_count, 120);
        assert_eq!(big.node_groups[0].names.len(), 8);
        let f = &advise(&big).findings[0];
        assert_eq!((f.nodes, f.nodes_total, f.nodes_sole), (120, 120, 120));
    }

    #[test]
    fn the_new_digest_fields_are_filled() {
        let d = fixture!("a2_9_awareness_started");
        assert!(d.facts.iter().any(|f| f.label == "can_move_to_other_node"));
        let v: Value = serde_json::json!({"index":"i","shard":1,"primary":false,
            "current_state":"unassigned",
            "unassigned_info":{"reason":"ALLOCATION_FAILED","details":"failed shard on node [x]: boom","last_allocation_status":"no"},
            "can_allocate":"no"});
        let d = digest_explain("i", 1, false, &v);
        assert_eq!(
            d.unassigned_details.as_deref(),
            Some("failed shard on node [x]: boom")
        );
    }

    #[test]
    fn every_code_has_wording() {
        let ts = include_str!("../../../web/src/lib/allocadvice.ts");
        for code in CODES {
            assert!(
                ts.contains(&format!("  {code}: {{")),
                "web/src/lib/allocadvice.ts has no wording entry `{code}`"
            );
        }
    }

    #[test]
    fn every_code_the_fixtures_produce_is_listed() {
        let names = [
            "a1_9_awareness",
            "a2_9_awareness_started",
            "b0_8_same_shard",
            "b1_8_rebalance_only_when_active",
            "b1b_9_rebalance_throttled",
            "b2_9_replica_require",
            "b3_9_require",
            "b4_9_exclude_started_throttled",
            "b4_9_exclude_unassigned",
            "b5_9_total_shards",
            "b6_9_enable_none",
            "b8_9_tier",
            "cc0_concurrent_zero",
            "renone_rebalance_disabled",
            "v1_9_index_exclude_replica_primaries",
            "v4_8_allow_rebalance_unassigned",
            "v4_8_include",
            "v4_8_replica_waits_primary",
            "v4_8_shards_limit_cluster",
            "v4_8_throttle_initial_primaries",
            "w2_9_low_watermark_replica",
            "w3_8_high_watermark_started",
        ];
        let mut seen = std::collections::BTreeSet::new();
        for n in names {
            let body = std::fs::read_to_string(format!(
                "{}/fixtures/allocation/{n}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .expect("fixture");
            for f in advise(&digest(n, &body)).findings {
                assert!(
                    CODES.contains(&f.code.as_str()),
                    "{n}: {} is not in CODES",
                    f.code
                );
                assert_ne!(
                    f.code, "unknown",
                    "{n}: a captured text is not in the catalog"
                );
                seen.insert(f.code);
            }
        }
        assert!(seen.len() >= 14, "the fixtures cover the catalog: {seen:?}");
    }
}
