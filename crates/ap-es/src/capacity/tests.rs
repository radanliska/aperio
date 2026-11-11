use ap_api::{
    CapacityAdhocPolicy, CapacityIlmRequest, CapacityMoveRequest, CapacityName, CapacityParams,
    CapacityPhaseEdit, CapacitySwitchRequest, RelocationSetting, RelocationSettings,
};
use serde_json::json;

use super::*;
use crate::ilm::{parse_explain, parse_policies};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_800_000_000_000;

fn name(kind: &str, value: &str) -> CapacityName {
    CapacityName {
        kind: kind.to_owned(),
        value: value.to_owned(),
    }
}

/// Six nodes: two hot, two warm, one cold, one without a tier role. Disks of 1000 bytes.
fn nodes_json() -> String {
    let n = |name: &str, role: &str, used: u64| {
        json!({"name": name, "ip": "10.0.0.1", "node.role": role, "master": "-",
            "disk.total": "1000", "disk.used": used.to_string()})
    };
    json!([
        n("hot1", "hs", 500),
        n("hot2", "hs", 600),
        n("warm1", "w", 100),
        n("warm2", "w", 200),
        n("cold1", "c", 300),
        n("data1", "di", 400),
    ])
    .to_string()
}

struct Idx {
    name: &'static str,
    rep: u32,
    age_days: i64,
    closed: bool,
    /// Shard 0 of one primary: the node of the primary and of the replicas.
    nodes: Vec<&'static str>,
    size: u64,
}

fn idx(name: &'static str, rep: u32, age_days: i64, nodes: &[&'static str], size: u64) -> Idx {
    Idx {
        name,
        rep,
        age_days,
        closed: false,
        nodes: nodes.to_vec(),
        size,
    }
}

/// One shard per index (primary plus replicas), `size` bytes per copy.
fn snapshot(indices: &[Idx]) -> ClusterSnapshot {
    let mut rows = Vec::new();
    let mut shards = Vec::new();
    for i in indices {
        let copies = (1 + i.rep) as u64;
        rows.push(json!({
            "index": i.name, "uuid": "u", "health": if i.closed { json!(null) } else { json!("green") },
            "status": if i.closed { "close" } else { "open" },
            "pri": "1", "rep": i.rep.to_string(),
            "docs.count": if i.closed { json!(null) } else { json!("10") },
            "store.size": if i.closed { json!(null) } else { json!((i.size * copies).to_string()) },
            "pri.store.size": if i.closed { json!(null) } else { json!(i.size.to_string()) },
            "creation.date": (NOW - i.age_days * DAY).to_string(),
        }));
        if i.closed {
            continue;
        }
        for (k, node) in i.nodes.iter().enumerate() {
            let state = if *node == "-" {
                "UNASSIGNED"
            } else {
                "STARTED"
            };
            shards.push(json!({
                "index": i.name, "shard": "0", "prirep": if k == 0 { "p" } else { "r" },
                "state": state, "docs": "10",
                "store": if *node == "-" { json!(null) } else { json!(i.size.to_string()) },
                "node": if *node == "-" { json!(null) } else { json!(node) },
                "unassigned.reason": null,
            }));
        }
    }
    ClusterSnapshot::from_bodies(
        json!(rows).to_string().as_bytes(),
        json!(shards).to_string().as_bytes(),
        nodes_json().as_bytes(),
        br#"{"status":"green"}"#,
        false,
        NOW,
    )
    .unwrap()
}

fn request(to: &str) -> CapacityMoveRequest {
    CapacityMoveRequest {
        names: Some(name("regex", ".*")),
        to_tier: to.to_owned(),
        ..Default::default()
    }
}

fn run(snap: &ClusterSnapshot, req: &CapacityMoveRequest) -> ap_api::CapacityMoveResult {
    plan_move(
        snap,
        &MoveQuery::parse(req).unwrap(),
        &PaceInput::default(),
        NOW,
    )
}

fn sample_snapshot() -> ClusterSnapshot {
    snapshot(&[
        // On hot (primary + replica): moves to warm, 2 copies of 100 bytes.
        idx("a", 1, 10, &["hot1", "hot2"], 100),
        // Already on warm.
        idx("b", 1, 30, &["warm1", "warm2"], 50),
        // Mixed: primary on cold, replica on a node without a tier role.
        idx("c", 1, 60, &["cold1", "data1"], 10),
        // Three copies, warm has only two nodes: unplaceable.
        idx("d", 2, 5, &["hot1", "hot2", "data1"], 20),
        idx(".hidden", 0, 5, &["hot1"], 1),
        idx(".ds-logs-1", 0, 5, &["hot1"], 1),
    ])
}

#[test]
fn matchers_cover_the_four_kinds() {
    let m = |k: &str, v: &str| Matcher::new("x", &name(k, v)).unwrap();
    assert!(m("exact", "logs").is_match("logs"));
    assert!(!m("exact", "logs").is_match("logs-1"));
    assert!(m("prefix", "logs-").is_match("logs-1"));
    assert!(!m("prefix", "logs-").is_match("xlogs-1"));
    assert!(m("glob", "logs-*-?").is_match("logs-app-1"));
    assert!(m("glob", "*").is_match(""));
    assert!(!m("glob", "logs-?").is_match("logs-12"));
    assert!(m("glob", "a*b*c").is_match("aXXbYYc"));
    assert!(!m("glob", "a*b*c").is_match("aXXbYY"));
    assert!(m("glob", "é?").is_match("éa"));
    // Whole-name match: a partial hit is not a match.
    assert!(m("regex", "logs-[0-9]+").is_match("logs-12"));
    assert!(!m("regex", "logs-[0-9]+").is_match("logs-12x"));
    assert!(!m("regex", "logs").is_match("my-logs"));
    assert!(m("regex", "a|ab").is_match("ab"));
}

#[test]
fn matcher_errors_are_clear() {
    let err = |k: &str, v: &str| match Matcher::new("names", &name(k, v)) {
        Err(CapacityError::BadRequest(m)) => m,
        _ => panic!("expected an error for {k} {v}"),
    };
    assert!(err("regex", "(").contains("names: invalid regular expression"));
    assert!(err("glob", "").contains("must not be empty"));
    assert!(err("fuzzy", "x").contains("unknown kind"));
    assert!(err("regex", &"a".repeat(600)).contains("longer than"));
    assert!(err("exact", &"a".repeat(300)).contains("longer than"));
    assert!(err("exact", "a\nb").contains("control"));
    // A pattern that is too large for the engine.
    assert!(err("regex", "((a{100}){100}){100}").contains("regular expression"));
}

#[test]
fn request_validation() {
    let bad = |f: &dyn Fn(&mut CapacityMoveRequest)| {
        let mut r = request("warm");
        f(&mut r);
        assert!(matches!(
            MoveQuery::parse(&r),
            Err(CapacityError::BadRequest(_))
        ));
    };
    bad(&|r| r.to_tier = "other".into());
    bad(&|r| r.from_tier = Some("other".into()));
    bad(&|r| r.min_age_days = Some(-1.0));
    bad(&|r| r.max_age_days = Some(f64::NAN));
    bad(&|r| {
        r.min_age_days = Some(5.0);
        r.max_age_days = Some(2.0);
    });
    bad(&|r| {
        r.params = Some(CapacityParams {
            forcemerge_factor: Some(0.05),
            ..Default::default()
        })
    });
    bad(&|r| {
        r.params = Some(CapacityParams {
            recovery_bytes_per_sec: Some(0),
            ..Default::default()
        })
    });
    assert!(MoveQuery::parse(&request("frozen")).is_ok());
}

#[test]
fn counts_primary_and_replica_and_already_on_target() {
    let snap = sample_snapshot();
    let r = run(&snap, &request("warm"));
    // .hidden is excluded; .ds- is not hidden; b matches but has nothing to move.
    assert_eq!(r.matched_indices, 5);
    assert_eq!(r.moving_indices, 4);
    let (primary, replica) = (r.moving.primary, r.moving.replica);
    // a: p+r, c: p+r, d: p+2r, .ds: p (but d's unassigned? none) -> primaries a,c,d,ds = 4.
    assert_eq!((primary, replica), (4, 4));
    assert_eq!(r.moving.total, 8);
    assert_eq!(r.moving.primary_bytes, 100 + 10 + 20 + 1);
    assert_eq!(r.moving.replica_bytes, 100 + 10 + 40);
    assert_eq!(
        r.moving.total_bytes,
        r.moving.primary_bytes + r.moving.replica_bytes
    );
    // b sits on warm.
    assert_eq!(r.already_on_target.total, 2);
    assert_eq!(r.already_on_target.primary, 1);
    assert_eq!(r.already_on_target.total_bytes, 100);
}

#[test]
fn the_tier_of_a_node_comes_from_its_roles() {
    let snap = sample_snapshot();
    let r = run(&snap, &request("warm"));
    let src = |t: &str| r.sources.iter().find(|s| s.tier == t).map(|s| s.shards);
    // hot: a(2) + d(2) + .ds(1); cold: c primary; other: c replica + d replica.
    assert_eq!(src("hot"), Some(5));
    assert_eq!(src("cold"), Some(1));
    assert_eq!(src("other"), Some(2));
    assert_eq!(src("warm"), None);
    assert_eq!(src("frozen"), None);
    // Tiers with nodes are listed; nodes without a tier role are in none.
    let names: Vec<&str> = r.tiers.iter().map(|t| t.tier.as_str()).collect();
    assert_eq!(names, ["hot", "warm", "cold"]);
    assert_eq!(r.tiers[0].nodes, 2);
    assert_eq!(r.tiers[0].shared_nodes, 0);
}

#[test]
fn a_node_with_several_tier_roles_counts_in_each() {
    let mut nodes: Vec<serde_json::Value> = serde_json::from_str(&nodes_json()).unwrap();
    nodes[4]["node.role"] = json!("cw");
    let snap = ClusterSnapshot::from_bodies(
        json!([{"index":"a","uuid":"u","health":"green","status":"open","pri":"1","rep":"0","docs.count":"1","store.size":"10","pri.store.size":"10","creation.date":"1"}]).to_string().as_bytes(),
        json!([{"index":"a","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"10","node":"cold1","unassigned.reason":null}]).to_string().as_bytes(),
        json!(nodes).to_string().as_bytes(),
        br#"{}"#,
        false,
        NOW,
    )
    .unwrap();
    let r = run(&snap, &request("warm"));
    let warm = r.tiers.iter().find(|t| t.tier == "warm").unwrap();
    let cold = r.tiers.iter().find(|t| t.tier == "cold").unwrap();
    assert_eq!((warm.nodes, warm.shared_nodes), (3, 1));
    assert_eq!((cold.nodes, cold.shared_nodes), (1, 1));
    // The copy sits on a node that carries the warm role: it is already on the target.
    assert_eq!(r.moving.total, 0);
    assert_eq!(r.already_on_target.total, 1);
}

#[test]
fn from_tier_limits_the_sources() {
    let snap = sample_snapshot();
    let mut req = request("warm");
    req.from_tier = Some("cold".into());
    let r = run(&snap, &req);
    assert_eq!(r.moving.total, 1);
    assert_eq!(r.sources.len(), 1);
    assert_eq!(r.sources[0].tier, "cold");
}

#[test]
fn unplaceable_indices_are_listed() {
    let snap = sample_snapshot();
    let r = run(&snap, &request("warm"));
    assert_eq!(r.unplaceable_count, 1);
    assert_eq!(r.unplaceable[0].index, "d");
    assert_eq!(r.unplaceable[0].copies, 3);
    assert_eq!(r.unplaceable[0].target_nodes, 2);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("more copies of a shard"))
    );
    // The cold tier has one node: every index with a replica cannot be placed.
    let r = run(&snap, &request("cold"));
    assert!(r.unplaceable_count >= 3);
    assert!(r.unplaceable.len() <= MAX_UNPLACEABLE);
}

#[test]
fn an_empty_target_tier_is_a_warning() {
    let snap = sample_snapshot();
    let r = run(&snap, &request("frozen"));
    assert!(r.warnings.iter().any(|w| w.contains("has no nodes")));
    assert_eq!(r.duration.basis, "unknown");
    assert!(r.duration.seconds.is_none());
    assert_eq!(r.duration.parallel, 0);
    assert_eq!(r.unplaceable_count, r.moving_indices);
    assert!(r.tiers.iter().all(|t| t.tier != "frozen"));
}

#[test]
fn capacity_before_and_after() {
    let snap = sample_snapshot();
    let r = run(&snap, &request("warm"));
    let tier = |n: &str| r.tiers.iter().find(|t| t.tier == n).unwrap();
    let (hot, warm, cold) = (tier("hot"), tier("warm"), tier("cold"));
    assert_eq!((hot.disk_total, hot.used_before), (2000, 1100));
    // Hot loses 5 copies: a 100+100, d 20+20, .ds 1 = 241.
    assert_eq!(hot.used_after, 1100 - 241);
    assert_eq!(hot.delta, -241);
    // Warm receives everything that moves: 8 copies = 100+10+20+1 + 100+10+40 = 281.
    assert_eq!((warm.used_before, warm.used_after), (300, 300 + 281));
    assert_eq!(warm.delta, 281);
    assert!((warm.used_pct_after - 29.05).abs() < 0.01);
    // Cold loses the primary of c.
    assert_eq!((cold.used_before, cold.used_after), (300, 290));
}

#[test]
fn watermarks_and_clamping() {
    let snap = snapshot(&[idx("big", 0, 1, &["hot1"], 1600)]);
    let r = run(&snap, &request("warm"));
    let warm = r.tiers.iter().find(|t| t.tier == "warm").unwrap();
    // 300 used + 1600 arriving of 2000: 95 %.
    assert!(warm.over_low_after && warm.over_high_after);
    // The hot tier lost more than it had used: never below 0.
    let hot = r.tiers.iter().find(|t| t.tier == "hot").unwrap();
    assert_eq!(hot.used_after, 0);
    let small = snapshot(&[idx("s", 0, 1, &["hot1"], 10)]);
    let r = run(&small, &request("warm"));
    let warm = r.tiers.iter().find(|t| t.tier == "warm").unwrap();
    assert!(!warm.over_low_after && !warm.over_high_after);
}

fn run_with(snap: &ClusterSnapshot, w: ap_api::Watermarks) -> ap_api::CapacityMoveResult {
    let pace = PaceInput {
        watermarks: Some(w),
        ..PaceInput::default()
    };
    plan_move(
        snap,
        &MoveQuery::parse(&request("warm")).unwrap(),
        &pace,
        NOW,
    )
}

fn cluster_marks(low: &str, high: &str, flood: &str) -> ap_api::Watermarks {
    let body = serde_json::json!({"persistent": {"cluster.routing.allocation.disk.watermark.low": low,
        "cluster.routing.allocation.disk.watermark.high": high,
        "cluster.routing.allocation.disk.watermark.flood_stage": flood}});
    crate::watermarks::from_settings(&body).expect("marks")
}

#[test]
fn the_tiers_use_the_watermarks_of_the_cluster() {
    // Warm: 2000 bytes of disk, 300 used, 1600 arriving: 1900 used after.
    let snap = snapshot(&[idx("big", 0, 1, &["hot1"], 1600)]);
    let warm =
        |r: &ap_api::CapacityMoveResult| r.tiers.iter().find(|t| t.tier == "warm").unwrap().clone();
    // Defaults: 1900 is over low (1700), high (1800), and not over flood (1900 is not above 1900).
    let d = run(&snap, &request("warm"));
    let w = warm(&d);
    assert!(w.over_low_after && w.over_high_after && !w.over_flood_after);
    assert_eq!(d.watermarks.source, "default");
    assert!(
        d.warnings
            .iter()
            .any(|m| m.contains("default watermarks") && m.contains("85%"))
    );
    // Relaxed percentages: nothing is over.
    let r = run_with(&snap, cluster_marks("96%", "97%", "98%"));
    let w = warm(&r);
    assert!(!w.over_low_after && !w.over_high_after && !w.over_flood_after);
    assert_eq!(r.watermarks.source, "cluster");
    assert!(
        r.warnings
            .iter()
            .any(|m| m.contains("read from the cluster settings") && m.contains("low 96%"))
    );
    // Free-bytes marks: 300 / 200 / 50 bytes free are needed; 100 are free after the move, so
    // low and high are passed, flood stage is not.
    let r = run_with(&snap, cluster_marks("300b", "200b", "50b"));
    let w = warm(&r);
    assert!(w.over_low_after && w.over_high_after && !w.over_flood_after);
    // Past flood stage.
    let r = run_with(&snap, cluster_marks("500b", "300b", "150b"));
    assert!(warm(&r).over_flood_after);
    // Switched off: never over, and the warning says so.
    let mut off = cluster_marks("85%", "90%", "95%");
    off.enabled = false;
    let r = run_with(&snap, off);
    let w = warm(&r);
    assert!(!w.over_low_after && !w.over_high_after && !w.over_flood_after);
    assert!(r.warnings.iter().any(|m| m.contains("switched off")));
}

#[test]
fn a_refused_settings_read_is_labeled_in_the_result() {
    let snap = snapshot(&[idx("s", 0, 1, &["hot1"], 10)]);
    let r = run_with(
        &snap,
        crate::watermarks::defaults(Some("this account may not read the cluster settings")),
    );
    assert_eq!(r.watermarks.source, "default");
    assert!(
        r.warnings
            .iter()
            .any(|m| m.contains("may not read the cluster settings"))
    );
}

#[test]
fn the_forcemerge_factor_scales_what_arrives() {
    let snap = sample_snapshot();
    let mut req = request("warm");
    req.params = Some(CapacityParams {
        forcemerge_factor: Some(0.5),
        ..Default::default()
    });
    let r = run(&snap, &req);
    let warm = r.tiers.iter().find(|t| t.tier == "warm").unwrap();
    assert_eq!(warm.used_after, 300 + 141); // 281 / 2, rounded
    let hot = r.tiers.iter().find(|t| t.tier == "hot").unwrap();
    assert_eq!(hot.used_after, 1100 - 241);
    // What moves is counted at today's size.
    assert_eq!(r.moving.total_bytes, 281);
    assert!(r.warnings.iter().any(|w| w.contains("force merge")));
}

#[test]
fn filters_by_age_size_hidden_and_sets() {
    let snap = sample_snapshot();
    let mut req = request("warm");
    req.min_age_days = Some(20.0);
    assert_eq!(run(&snap, &req).matched_indices, 2); // b (30 d), c (60 d)
    req.min_age_days = None;
    req.max_age_days = Some(7.0);
    assert_eq!(run(&snap, &req).matched_indices, 2); // d and .ds-logs-1 (5 d)
    let mut req = request("warm");
    req.min_size_bytes = Some(150);
    assert_eq!(run(&snap, &req).matched_indices, 1); // only a (200 bytes in all)
    let mut req = request("warm");
    req.include_hidden = Some(true);
    assert_eq!(run(&snap, &req).matched_indices, 7 - 1);
    let mut req = request("warm");
    req.names = Some(name("glob", "?"));
    assert_eq!(run(&snap, &req).matched_indices, 4);
    let mut q = MoveQuery::parse(&request("warm")).unwrap();
    q.set_data_stream_indices(["a".to_owned(), "zzz".to_owned()].into());
    assert_eq!(
        plan_move(&snap, &q, &PaceInput::default(), NOW).matched_indices,
        1
    );
    let mut q = MoveQuery::parse(&request("warm")).unwrap();
    q.set_ilm_indices(["b".to_owned(), "c".to_owned()].into());
    assert_eq!(
        plan_move(&snap, &q, &PaceInput::default(), NOW).matched_indices,
        2
    );
}

#[test]
fn closed_and_unassigned_are_left_out() {
    let mut closed = idx("closed", 0, 1, &["hot1"], 5);
    closed.closed = true;
    let snap = snapshot(&[closed, idx("u", 1, 1, &["hot1", "-"], 7)]);
    let r = run(&snap, &request("warm"));
    assert_eq!(r.matched_indices, 1);
    assert_eq!(r.moving.total, 1);
    assert!(r.warnings.iter().any(|w| w.contains("closed")));
    assert!(r.warnings.iter().any(|w| w.contains("unassigned")));
}

#[test]
fn top_is_sorted_and_capped() {
    let many: Vec<Idx> = (0..40)
        .map(|i| {
            let n: &'static str = Box::leak(format!("i{i:02}").into_boxed_str());
            idx(n, 0, 1, &["hot1"], 10 + i as u64)
        })
        .collect();
    let snap = snapshot(&many);
    let r = run(&snap, &request("warm"));
    assert_eq!(r.top.len(), TOP);
    assert_eq!(r.top[0].name, "i39");
    assert_eq!(r.top[0].total_bytes, 49);
    assert_eq!(r.top[0].tier, "hot");
    assert_eq!(r.top[0].shards_moving, 1);
    assert!(
        r.top
            .windows(2)
            .all(|w| w[0].total_bytes >= w[1].total_bytes)
    );
    assert!((r.top[0].age_days.unwrap() - 1.0).abs() < 1e-6);
}

#[test]
fn top_marks_mixed_indices() {
    let snap = sample_snapshot();
    let r = run(&snap, &request("warm"));
    let c = r.top.iter().find(|t| t.name == "c").unwrap();
    assert_eq!(c.tier, "mixed");
}

// ---- duration ----

fn peer(bytes: u64, ms: u64) -> RawMove {
    RawMove {
        index: "x".into(),
        shard: 0,
        recovery_type: "peer".into(),
        stage: "index".into(),
        source: None,
        target: None,
        bytes_percent: None,
        bytes_recovered: Some(bytes),
        bytes_to_copy: None,
        files_percent: None,
        files_recovered: None,
        files_to_copy: None,
        translog_percent: None,
        time_ms: Some(ms),
    }
}

fn settings_with(pairs: &[(&str, &str)]) -> RelocationSettings {
    RelocationSettings {
        settings: pairs
            .iter()
            .map(|(k, v)| RelocationSetting {
                key: (*k).to_owned(),
                value: Some((*v).to_owned()),
                source: "default".to_owned(),
            })
            .collect(),
        can_edit: None,
    }
}

fn one_big_move() -> ClusterSnapshot {
    // Two copies of 1000 MB each from hot to warm.
    snapshot(&[idx("a", 1, 1, &["hot1", "hot2"], 1_000_000_000)])
}

#[test]
fn observed_speed_uses_the_median_of_long_recoveries() {
    let rows = vec![
        peer(100_000_000, 10_000),   // 10 MB/s
        peer(300_000_000, 10_000),   // 30 MB/s
        peer(9_000_000_000, 10_000), // 900 MB/s, an outlier
        peer(500, 1_000),            // too short: ignored
        peer(0, 60_000),             // nothing copied: ignored
        RawMove {
            recovery_type: "existing_store".into(),
            ..peer(1_000_000_000, 10_000)
        },
    ];
    let samples = observed_samples(&rows);
    assert_eq!(samples.len(), 3);
    assert_eq!(median(&samples), Some(30_000_000.0));
    let snap = one_big_move();
    let pace = PaceInput {
        samples,
        settings: Some(pace_from_settings(&settings_with(&[(
            "indices.recovery.max_bytes_per_sec",
            "1gb",
        )]))),
        ..PaceInput::default()
    };
    let r = plan_move(
        &snap,
        &MoveQuery::parse(&request("warm")).unwrap(),
        &pace,
        NOW,
    );
    let d = &r.duration;
    // Observed wins over the setting.
    assert_eq!(d.basis, "observed");
    assert_eq!(d.active_recoveries, 3);
    assert_eq!(d.per_recovery_bytes_per_sec, Some(30_000_000));
    // 2 target nodes x 2 = 4, 2 source nodes x 2 = 4, 2 copies: parallel 2.
    assert_eq!(d.parallel, 2);
    // 2 GB / (2 x 30 MB/s) = 33.3 s.
    assert_eq!(d.seconds, Some(34));
    assert_eq!(d.seconds_low, Some(17));
    assert_eq!(d.seconds_high, Some(67));
    assert!(d.note.contains("order of magnitude"));
}

#[test]
fn the_setting_is_a_weaker_basis() {
    let snap = one_big_move();
    let pace = PaceInput {
        samples: vec![],
        settings: Some(pace_from_settings(&settings_with(&[
            ("indices.recovery.max_bytes_per_sec", "100mb"),
            ("cluster.routing.allocation.node_concurrent_recoveries", "1"),
        ]))),
        ..PaceInput::default()
    };
    let r = plan_move(
        &snap,
        &MoveQuery::parse(&request("warm")).unwrap(),
        &pace,
        NOW,
    );
    let d = &r.duration;
    assert_eq!(d.basis, "settings");
    assert_eq!(d.per_recovery_bytes_per_sec, Some(100 * 1024 * 1024));
    assert_eq!(d.active_recoveries, 0);
    assert!(d.note.contains("weaker"));
    // Concurrency 1: 2 target nodes x 1 = 2 copies in parallel.
    assert_eq!(d.parallel, 2);
}

#[test]
fn an_unset_limit_falls_back_to_the_default_and_unlimited_is_unknown() {
    let snap = one_big_move();
    let q = || MoveQuery::parse(&request("warm")).unwrap();
    let pace = PaceInput {
        samples: vec![],
        settings: Some(pace_from_settings(&settings_with(&[]))),
        ..PaceInput::default()
    };
    let d = plan_move(&snap, &q(), &pace, NOW).duration;
    assert_eq!(d.basis, "settings");
    assert_eq!(d.per_recovery_bytes_per_sec, Some(40 * 1024 * 1024));
    assert!(d.note.contains("40 MB/s"));
    let pace = PaceInput {
        samples: vec![],
        settings: Some(pace_from_settings(&settings_with(&[(
            "indices.recovery.max_bytes_per_sec",
            "0b",
        )]))),
        ..PaceInput::default()
    };
    let d = plan_move(&snap, &q(), &pace, NOW).duration;
    assert_eq!(d.basis, "unknown");
    assert!(d.seconds.is_none());
}

#[test]
fn without_any_basis_the_duration_is_unknown() {
    let snap = one_big_move();
    let d = plan_move(
        &snap,
        &MoveQuery::parse(&request("warm")).unwrap(),
        &PaceInput::default(),
        NOW,
    )
    .duration;
    assert_eq!(d.basis, "unknown");
    assert!(d.seconds.is_none() && d.seconds_low.is_none() && d.seconds_high.is_none());
    assert!(d.parallel > 0);
}

#[test]
fn the_manual_speed_and_concurrency_win() {
    let snap = one_big_move();
    let mut req = request("warm");
    req.params = Some(CapacityParams {
        recovery_bytes_per_sec: Some(1_000_000),
        concurrent_per_node: Some(1),
        forcemerge_factor: None,
    });
    let pace = PaceInput {
        samples: vec![5e9],
        settings: Some(pace_from_settings(&settings_with(&[]))),
        ..PaceInput::default()
    };
    let d = plan_move(&snap, &MoveQuery::parse(&req).unwrap(), &pace, NOW).duration;
    assert_eq!(d.basis, "manual");
    assert_eq!(d.per_recovery_bytes_per_sec, Some(1_000_000));
    assert_eq!(d.parallel, 2);
    assert_eq!(d.seconds, Some(1000));
}

#[test]
fn parallel_is_capped_by_source_nodes_and_copies() {
    // Everything leaves one node: outgoing 2 x 1 source node.
    let snap = snapshot(&[
        idx("a", 0, 1, &["hot1"], 1000),
        idx("b", 0, 1, &["hot1"], 1000),
        idx("c", 0, 1, &["hot1"], 1000),
    ]);
    let mut req = request("warm");
    req.params = Some(CapacityParams {
        recovery_bytes_per_sec: Some(1000),
        concurrent_per_node: Some(2),
        forcemerge_factor: None,
    });
    let d = plan_move(
        &snap,
        &MoveQuery::parse(&req).unwrap(),
        &PaceInput::default(),
        NOW,
    )
    .duration;
    assert_eq!(d.parallel, 2);
    assert_eq!(d.seconds, Some(2)); // 3000 / (2 x 1000) = 1.5 -> 2
}

#[test]
fn nothing_to_move_takes_no_time() {
    let snap = snapshot(&[idx("b", 1, 1, &["warm1", "warm2"], 50)]);
    let r = run(&snap, &request("warm"));
    assert_eq!(r.moving.total, 0);
    assert_eq!(r.duration.seconds, Some(0));
    assert!(r.warnings.iter().any(|w| w.contains("Nothing to move")));
}

#[test]
fn byte_sizes_parse() {
    assert_eq!(parse_byte_size("40mb"), Some(40 * 1024 * 1024));
    assert_eq!(parse_byte_size("1GB"), Some(1 << 30));
    assert_eq!(parse_byte_size("512"), Some(512));
    assert_eq!(parse_byte_size("0b"), Some(0));
    assert_eq!(parse_byte_size("-1"), Some(-1));
    assert_eq!(parse_byte_size("fast"), None);
}

// ---- the ILM what-if ----

fn policies(phases: serde_json::Value) -> PolicyTable {
    parse_policies(
        json!({"pol": {"version": 1, "policy": {"phases": phases}, "in_use_by": {"indices": []}},
               "other": {"version": 1, "policy": {"phases": {"hot": {"min_age": "0ms", "actions": {}}}}}})
        .to_string()
        .as_bytes(),
        NOW,
    )
    .unwrap()
}

fn std_policy() -> PolicyTable {
    policies(json!({
        "hot": {"min_age": "0ms", "actions": {"rollover": {}}},
        "warm": {"min_age": "7d", "actions": {}},
        "delete": {"min_age": "30d", "actions": {"delete": {}}}
    }))
}

/// Explain rows: (index, phase, age in days since the lifecycle date).
fn explain(rows: &[(&str, &str, i64)]) -> ExplainTable {
    let indices: serde_json::Map<String, serde_json::Value> = rows
        .iter()
        .map(|(n, phase, age)| {
            (
                (*n).to_owned(),
                json!({"managed": true, "policy": "pol", "phase": phase, "action": "x", "step": "y",
                    "lifecycle_date_millis": NOW - age * DAY}),
            )
        })
        .collect();
    parse_explain(json!({"indices": indices}).to_string().as_bytes(), NOW).unwrap()
}

fn ilm_request(f: impl FnOnce(&mut CapacityIlmRequest)) -> CapacityIlmRequest {
    let mut r = CapacityIlmRequest {
        policy: name("exact", "pol"),
        ..Default::default()
    };
    f(&mut r);
    r
}

fn edit(days: f64) -> Option<CapacityPhaseEdit> {
    Some(CapacityPhaseEdit {
        min_age_days: Some(days),
        remove: None,
    })
}

fn remove() -> Option<CapacityPhaseEdit> {
    Some(CapacityPhaseEdit {
        min_age_days: None,
        remove: Some(true),
    })
}

fn ilm_run(
    snap: &ClusterSnapshot,
    pol: &PolicyTable,
    ex: &ExplainTable,
    req: &CapacityIlmRequest,
) -> Result<ap_api::CapacityIlmResult, CapacityError> {
    plan_ilm(snap, pol, ex, &IlmQuery::parse(req).unwrap(), NOW)
}

/// Indices h (3 days), w (10 d), d (40 d), each 100 bytes, all created when their lifecycle began.
fn ilm_snapshot() -> ClusterSnapshot {
    snapshot(&[
        idx("h", 0, 3, &["hot1"], 100),
        idx("w", 0, 10, &["hot1"], 100),
        idx("d", 0, 40, &["hot1"], 100),
    ])
}

#[test]
fn the_schedule_follows_the_stored_policy() {
    let pol = std_policy();
    let row = &pol.rows().iter().find(|r| r.name == "pol").unwrap();
    let s = Schedule::stored(row);
    assert_eq!(s.by_age(0), 0);
    assert_eq!(s.by_age(6 * DAY), 0);
    assert_eq!(s.by_age(7 * DAY), 1);
    assert_eq!(s.by_age(29 * DAY), 1);
    assert_eq!(s.by_age(30 * DAY), 4);
    assert_eq!(s.days(0), Some(7.0));
    assert_eq!(s.days(1), Some(23.0));
    assert_eq!(s.days(2), Some(0.0)); // absent phase: no time
    assert_eq!(s.days(4), None);
    // A policy that never deletes: the last tier is open ended.
    let pol = policies(json!({"hot": {"min_age": "0ms"}, "cold": {"min_age": "5d"}}));
    let s = Schedule::stored(pol.rows().iter().find(|r| r.name == "pol").unwrap());
    assert_eq!(s.days(0), Some(5.0));
    assert_eq!(s.days(2), None);
}

#[test]
fn an_edit_moves_indices_between_tiers() {
    let snap = ilm_snapshot();
    let ex = explain(&[("h", "hot", 3), ("w", "warm", 10), ("d", "delete", 40)]);
    let r = ilm_run(
        &snap,
        &std_policy(),
        &ex,
        &ilm_request(|r| r.warm = edit(2.0)),
    )
    .unwrap();
    assert_eq!(r.policies, ["pol"]);
    assert_eq!(r.indices, 3);
    assert_eq!(r.bytes, 300);
    let t = |n: &str| r.tiers.iter().find(|t| t.tier == n).unwrap();
    // Before: h hot, w warm, d delete. After: h (3 d >= 2 d) moves to warm.
    assert_eq!((t("hot").indices_before, t("hot").indices_after), (1, 0));
    assert_eq!((t("warm").indices_before, t("warm").indices_after), (1, 2));
    assert_eq!(t("warm").delta, 100);
    assert_eq!(t("hot").delta, -100);
    assert_eq!(
        (t("delete").indices_before, t("delete").indices_after),
        (1, 1)
    );
    assert_eq!(t("hot").days_before, Some(7.0));
    assert_eq!(t("hot").days_after, Some(2.0));
    assert_eq!(t("warm").days_after, Some(28.0));
    assert_eq!(
        r.tiers.iter().map(|t| t.tier.as_str()).collect::<Vec<_>>(),
        ["hot", "warm", "cold", "frozen", "delete"]
    );
    assert_eq!(r.kept_count, 0);
}

#[test]
fn ilm_never_moves_an_index_back() {
    let snap = ilm_snapshot();
    // w is already in warm (10 d). Raising the warm age to 20 d would put it back in hot.
    let ex = explain(&[("h", "hot", 3), ("w", "warm", 10), ("d", "delete", 40)]);
    let r = ilm_run(
        &snap,
        &std_policy(),
        &ex,
        &ilm_request(|r| r.warm = edit(20.0)),
    )
    .unwrap();
    assert_eq!(r.kept_count, 1);
    assert_eq!(r.kept_bytes, 100);
    let warm = r.tiers.iter().find(|t| t.tier == "warm").unwrap();
    assert_eq!((warm.indices_before, warm.indices_after), (1, 1));
    // The deleted one stays deleted too (actual = delete).
    let del = r.tiers.iter().find(|t| t.tier == "delete").unwrap();
    assert_eq!(del.indices_after, 1);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("never moves an index back"))
    );
    assert!(r.warnings.iter().any(|w| w.contains("rollover")));
}

#[test]
fn a_not_yet_run_index_is_placed_by_age() {
    let snap = ilm_snapshot();
    // ILM has not run on d yet (phase new): the policy implies delete at 40 days.
    let ex = explain(&[("d", "new", 40)]);
    let r = ilm_run(&snap, &std_policy(), &ex, &ilm_request(|_| {})).unwrap();
    let del = r.tiers.iter().find(|t| t.tier == "delete").unwrap();
    assert_eq!((del.indices_before, del.bytes_before), (1, 100));
}

#[test]
fn removing_delete_keeps_the_data() {
    let snap = ilm_snapshot();
    let ex = explain(&[("h", "hot", 3), ("w", "warm", 10), ("d", "new", 40)]);
    let r = ilm_run(
        &snap,
        &std_policy(),
        &ex,
        &ilm_request(|r| r.delete = remove()),
    )
    .unwrap();
    let t = |n: &str| r.tiers.iter().find(|t| t.tier == n).unwrap();
    assert_eq!(
        (t("delete").indices_before, t("delete").indices_after),
        (1, 0)
    );
    assert_eq!(t("delete").delta, -100);
    // d now ends in warm.
    assert_eq!(t("warm").indices_after, 2);
    assert_eq!(t("warm").days_after, None);
}

#[test]
fn the_forcemerge_factor_applies_to_changed_indices_only() {
    let snap = ilm_snapshot();
    let ex = explain(&[("h", "hot", 3), ("w", "warm", 10)]);
    let r = ilm_run(
        &snap,
        &std_policy(),
        &ex,
        &ilm_request(|r| {
            r.warm = edit(2.0);
            r.forcemerge_factor = Some(0.5);
        }),
    )
    .unwrap();
    let warm = r.tiers.iter().find(|t| t.tier == "warm").unwrap();
    // w stays (100), h arrives merged (50).
    assert_eq!(warm.bytes_after, 150);
    assert_eq!(warm.bytes_before, 100);
    assert!(r.warnings.iter().any(|w| w.contains("force merge")));
}

#[test]
fn steady_state_uses_the_daily_ingest() {
    // 10 indices of 100 bytes, one per day for 10 days.
    let all: Vec<Idx> = (0..10)
        .map(|d| {
            let n: &'static str = Box::leak(format!("i{d}").into_boxed_str());
            idx(n, 0, d + 1, &["hot1"], 100)
        })
        .collect();
    let snap = snapshot(&all);
    let rows: Vec<(String, i64)> = (0..10).map(|d| (format!("i{d}"), d + 1)).collect();
    let rows: Vec<(&str, &str, i64)> = rows.iter().map(|(n, a)| (n.as_str(), "hot", *a)).collect();
    let ex = explain(&rows);
    let r = ilm_run(
        &snap,
        &std_policy(),
        &ex,
        &ilm_request(|r| r.warm = edit(2.0)),
    )
    .unwrap();
    // 1000 bytes over a span of 10 days.
    assert_eq!(r.daily_ingest_bytes, Some(100));
    let t = |n: &str| r.tiers.iter().find(|t| t.tier == n).unwrap();
    assert_eq!(t("hot").steady_before, Some(700));
    assert_eq!(t("hot").steady_after, Some(200));
    assert_eq!(t("warm").steady_before, Some(2300));
    assert_eq!(t("warm").steady_after, Some(2800));
    assert_eq!(t("delete").steady_before, None);
    // With a force merge the warm side shrinks.
    let r = ilm_run(
        &snap,
        &std_policy(),
        &ex,
        &ilm_request(|r| {
            r.warm = edit(2.0);
            r.forcemerge_factor = Some(0.5);
        }),
    )
    .unwrap();
    let t = |n: &str| r.tiers.iter().find(|t| t.tier == n).unwrap();
    assert_eq!(t("warm").steady_after, Some(1400));
    assert_eq!(t("hot").steady_after, Some(200));
}

#[test]
fn too_little_data_gives_no_steady_state() {
    let snap = snapshot(&[idx("a", 0, 1, &["hot1"], 100)]);
    let ex = explain(&[("a", "hot", 1)]);
    let r = ilm_run(&snap, &std_policy(), &ex, &ilm_request(|_| {})).unwrap();
    assert_eq!(r.daily_ingest_bytes, None);
    assert!(
        r.tiers
            .iter()
            .all(|t| t.steady_before.is_none() && t.steady_after.is_none())
    );
}

#[test]
fn unusable_indices_are_skipped() {
    let snap = snapshot(&[idx("ok", 0, 5, &["hot1"], 100)]);
    let ex = parse_explain(
        json!({"indices": {
            "ok": {"managed": true, "policy": "pol", "phase": "hot", "lifecycle_date_millis": NOW - 5 * DAY},
            "nodate": {"managed": true, "policy": "pol", "phase": "new"},
            "failed": {"managed": true, "policy": "pol", "phase": "hot", "step": "ERROR", "failed_step": "x", "lifecycle_date_millis": NOW - DAY},
            "ghost": {"managed": true, "policy": "pol", "phase": "hot", "lifecycle_date_millis": NOW - DAY},
            "foreign": {"managed": true, "policy": "other", "phase": "hot", "lifecycle_date_millis": NOW - DAY}
        }})
        .to_string()
        .as_bytes(),
        NOW,
    )
    .unwrap();
    let r = ilm_run(&snap, &std_policy(), &ex, &ilm_request(|_| {})).unwrap();
    assert_eq!(r.indices, 1);
    assert_eq!(r.skipped, 3);
}

#[test]
fn validation_errors_name_the_problem() {
    let snap = ilm_snapshot();
    let ex = explain(&[("h", "hot", 3)]);
    let bad = |req: CapacityIlmRequest| -> String {
        match IlmQuery::parse(&req).map(|q| plan_ilm(&snap, &std_policy(), &ex, &q, NOW)) {
            Err(CapacityError::BadRequest(m)) | Ok(Err(CapacityError::BadRequest(m))) => m,
            other => panic!("expected a 400, got {:?}", other.map(|_| ())),
        }
    };
    assert!(bad(ilm_request(|r| r.warm = edit(-1.0))).contains("warm.min_age_days"));
    assert!(bad(ilm_request(|r| r.warm = edit(f64::INFINITY))).contains("days"));
    assert!(bad(ilm_request(|r| r.forcemerge_factor = Some(2.0))).contains("forcemerge_factor"));
    assert!(bad(ilm_request(|r| r.forcemerge_factor = Some(0.0))).contains("forcemerge_factor"));
    // Cold before warm.
    let m = bad(ilm_request(|r| r.cold = edit(3.0)));
    assert!(m.contains("cold phase") && m.contains("warm phase"), "{m}");
    // Delete before warm.
    assert!(bad(ilm_request(|r| r.delete = edit(5.0))).contains("delete phase"));
    assert!(bad(ilm_request(|r| r.policy = name("regex", "("))).contains("regular expression"));
}

#[test]
fn matching_policies_and_not_found() {
    let pol = std_policy();
    let q = IlmQuery::parse(&ilm_request(|r| r.policy = name("prefix", "p"))).unwrap();
    assert_eq!(q.matching(&pol).unwrap().0.len(), 1);
    let q = IlmQuery::parse(&ilm_request(|r| r.policy = name("glob", "*"))).unwrap();
    assert_eq!(q.matching(&pol).unwrap().0.len(), 2);
    let q = IlmQuery::parse(&ilm_request(|r| r.policy = name("exact", "nope"))).unwrap();
    assert!(matches!(q.matching(&pol), Err(CapacityError::NotFound(_))));
}

#[test]
fn unmodelled_actions_and_frozen_are_warned_about() {
    let pol = policies(json!({
        "hot": {"min_age": "0ms"},
        "warm": {"min_age": "7d", "actions": {"shrink": {"number_of_shards": 1}, "allocate": {"number_of_replicas": 0}}},
        "cold": {"min_age": "30d", "actions": {"allocate": {"include": {}}}},
        "frozen": {"min_age": "60d", "actions": {"searchable_snapshot": {"snapshot_repository": "r"}}}
    }));
    assert_eq!(
        pol.unmodelled("pol"),
        [
            "warm: shrink",
            "warm: allocate (number_of_replicas)",
            "frozen: searchable_snapshot"
        ]
    );
    let snap = ilm_snapshot();
    let ex = explain(&[("h", "hot", 3)]);
    let r = ilm_run(&snap, &pol, &ex, &ilm_request(|_| {})).unwrap();
    let text = r.warnings.join("\n");
    assert!(text.contains("warm: shrink"));
    assert!(text.contains("not modelled"));
    assert!(text.contains("searchable snapshot"));
    assert!(!text.contains("cold: allocate"));
}

// ---- the policy switch ----

fn switch_request(f: impl FnOnce(&mut CapacitySwitchRequest)) -> CapacitySwitchRequest {
    let mut r = CapacitySwitchRequest {
        names: Some(name("regex", ".*")),
        policy: Some(name("exact", "other")),
        ..Default::default()
    };
    f(&mut r);
    r
}

fn switch_run(
    snap: &ClusterSnapshot,
    pol: &PolicyTable,
    ex: &ExplainTable,
    req: &CapacitySwitchRequest,
) -> Result<ap_api::CapacitySwitchResult, CapacityError> {
    plan_switch(snap, pol, ex, &SwitchQuery::parse(req)?, NOW)
}

fn adhoc(f: impl FnOnce(&mut CapacityAdhocPolicy)) -> Option<CapacityAdhocPolicy> {
    let mut a = CapacityAdhocPolicy::default();
    f(&mut a);
    Some(a)
}

/// h (3 d, hot), w (10 d, in warm), d (40 d, hot) managed by `pol`; u1 (20 d) on a warm node and
/// u2 (20 d) on a hot node have no policy.
fn switch_snapshot() -> ClusterSnapshot {
    snapshot(&[
        idx("h", 0, 3, &["hot1"], 100),
        idx("w", 0, 10, &["warm1"], 100),
        idx("d", 0, 40, &["hot1"], 100),
        idx("u1", 0, 20, &["warm1"], 100),
        idx("u2", 0, 20, &["hot1"], 100),
    ])
}

fn switch_explain() -> ExplainTable {
    explain(&[("h", "hot", 3), ("w", "warm", 10), ("d", "hot", 40)])
}

fn tier_idx(r: &ap_api::CapacitySwitchResult, k: usize) -> (u32, u32) {
    (r.tiers[k].indices_before, r.tiers[k].indices_after)
}

#[test]
fn a_switch_needs_a_filter_and_exactly_one_policy() {
    let parse = |r: &CapacitySwitchRequest| SwitchQuery::parse(r).err();
    assert!(matches!(
        parse(&switch_request(|r| r.names = None)),
        Some(CapacityError::BadRequest(m)) if m.contains("at least one")
    ));
    assert!(parse(&switch_request(|r| r.policy = None)).is_some());
    assert!(parse(&switch_request(|r| r.adhoc = adhoc(|_| {}))).is_some());
    assert!(parse(&switch_request(|r| r.names = Some(name("regex", "(")))).is_some());
    assert!(parse(&switch_request(|r| r.forcemerge_factor = Some(0.01))).is_some());
    assert!(
        parse(&switch_request(|r| {
            r.names = None;
            r.current_policy = Some(name("exact", "pol"));
        }))
        .is_none()
    );
}

#[test]
fn adhoc_ages_are_validated_and_the_policy_must_exist() {
    let bad_order = switch_request(|r| {
        r.policy = None;
        r.adhoc = adhoc(|a| {
            a.warm = edit(9.0);
            a.cold = edit(3.0);
        });
    });
    assert!(matches!(
        SwitchQuery::parse(&bad_order),
        Err(CapacityError::BadRequest(_))
    ));
    let negative = switch_request(|r| {
        r.policy = None;
        r.adhoc = adhoc(|a| a.warm = edit(-1.0));
    });
    assert!(SwitchQuery::parse(&negative).is_err());
    // Against the base: warm at 7 days, so cold at 3 days is out of order.
    let vs_base = switch_request(|r| {
        r.policy = None;
        r.adhoc = adhoc(|a| {
            a.base = Some("pol".to_owned());
            a.cold = edit(3.0);
        });
    });
    let q = SwitchQuery::parse(&vs_base).unwrap();
    assert!(matches!(
        q.check(&std_policy()),
        Err(CapacityError::BadRequest(_))
    ));
    let unknown = switch_request(|r| r.policy = Some(name("exact", "nope")));
    let q = SwitchQuery::parse(&unknown).unwrap();
    assert!(matches!(
        q.check(&std_policy()),
        Err(CapacityError::NotFound(_))
    ));
}

#[test]
fn a_switch_places_managed_and_unmanaged_indices() {
    let pol = std_policy();
    let ex = switch_explain();
    // New policy: warm after 5 days, cold after 15, delete after 100.
    let req = switch_request(|r| {
        r.policy = None;
        r.adhoc = adhoc(|a| {
            a.warm = edit(5.0);
            a.cold = edit(15.0);
            a.delete = edit(100.0);
        });
    });
    let r = switch_run(&switch_snapshot(), &pol, &ex, &req).unwrap();
    assert_eq!(r.new_policy, "(ad hoc)");
    assert_eq!(r.selected, 5);
    assert_eq!(r.bytes, 500);
    assert_eq!((r.unmanaged, r.unmanaged_bytes), (2, 200));
    // Before: h 0 hot; w warm (by age 10 d -> warm); d is 40 d -> delete under pol;
    // u1 warm (its node), u2 hot (its node).
    assert_eq!(tier_idx(&r, 0).0, 2);
    assert_eq!(r.tiers[1].indices_before, 2);
    assert_eq!(r.tiers[4].indices_before, 1);
    // After: h hot (3 d); w warm (10 d); d cold (40 d, no delete before 100);
    // u1 cold (20 d, and actual warm); u2 cold (20 d).
    assert_eq!(r.tiers[0].indices_after, 1);
    assert_eq!(r.tiers[1].indices_after, 1);
    assert_eq!(r.tiers[2].indices_after, 3);
    assert_eq!(r.tiers[4].indices_after, 0);
    assert_eq!(r.tiers[2].delta, 300);
    assert_eq!(r.tiers[4].delta, -100);
    // The age implied by pol puts d in delete; the new policy does not: not kept (earlier).
    assert_eq!(r.kept_count, 0);
    assert!(r.warnings.iter().any(|w| w.contains("no ILM policy")));
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("index.lifecycle.name"))
    );
}

#[test]
fn a_switch_counts_kept_and_breaks_down_by_policy() {
    let pol = std_policy();
    let ex = switch_explain();
    // The new policy is only hot: nothing is placed later than the actual phase.
    let req = switch_request(|r| {
        r.policy = None;
        r.adhoc = adhoc(|_| {});
    });
    let r = switch_run(&switch_snapshot(), &pol, &ex, &req).unwrap();
    // w is in warm and u1 sits on a warm node: both stay (kept).
    assert_eq!(r.kept_count, 2);
    let names: Vec<(&str, u32)> = r
        .by_policy
        .iter()
        .map(|s| (s.policy.as_str(), s.indices))
        .collect();
    assert_eq!(names, [("pol", 3), ("(none)", 2)]);
}

#[test]
fn selection_filters_combine_and_skip_hidden_and_closed() {
    let pol = std_policy();
    let ex = switch_explain();
    let snap = snapshot(&[
        idx("h", 0, 3, &["hot1"], 100),
        idx("w", 0, 10, &["warm1"], 100),
        idx(".hid", 0, 10, &["hot1"], 100),
        idx(".ds-x-1", 0, 10, &["hot1"], 100),
        Idx {
            closed: true,
            ..idx("c", 0, 10, &["hot1"], 100)
        },
    ]);
    let mut req = switch_request(|r| r.current_policy = Some(name("exact", "pol")));
    let r = switch_run(&snap, &pol, &ex, &req).unwrap();
    assert_eq!(r.selected, 2); // h and w are managed by pol; the others are not matched
    assert_eq!(r.unmanaged, 0);
    req.current_policy = None;
    let r = switch_run(&snap, &pol, &ex, &req).unwrap();
    assert_eq!(r.selected, 3); // h, w, .ds-x-1; .hid hidden, c closed
    assert!(r.warnings.iter().any(|w| w.contains("closed")));
    req.include_hidden = Some(true);
    assert_eq!(switch_run(&snap, &pol, &ex, &req).unwrap().selected, 4);
    req.names = Some(name("prefix", "h"));
    req.current_policy = Some(name("exact", "pol"));
    assert_eq!(switch_run(&snap, &pol, &ex, &req).unwrap().selected, 1);
}

#[test]
fn the_switch_forcemerge_applies_to_changed_indices_only() {
    let pol = std_policy();
    let ex = switch_explain();
    // pol: warm after 7 d. New policy: warm after 1 d. h (3 d, hot -> warm) shrinks; w stays
    // warm in both (unchanged), so it keeps its size.
    let req = switch_request(|r| {
        r.names = Some(name("regex", "h|w"));
        r.policy = None;
        r.adhoc = adhoc(|a| a.warm = edit(1.0));
        r.forcemerge_factor = Some(0.5);
    });
    let r = switch_run(&switch_snapshot(), &pol, &ex, &req).unwrap();
    assert_eq!(r.tiers[1].bytes_before, 100);
    assert_eq!(r.tiers[1].bytes_after, 150);
}

#[test]
fn several_current_policies_hide_the_days_before() {
    let pol = std_policy();
    let snap = switch_snapshot();
    let two = parse_explain(
        json!({"indices": {
            "h": {"managed": true, "policy": "pol", "phase": "hot", "lifecycle_date_millis": NOW - 3 * DAY},
            "w": {"managed": true, "policy": "other", "phase": "hot", "lifecycle_date_millis": NOW - 10 * DAY},
        }})
        .to_string()
        .as_bytes(),
        NOW,
    )
    .unwrap();
    let req = switch_request(|r| r.names = Some(name("regex", "h|w")));
    let r = switch_run(&snap, &pol, &two, &req).unwrap();
    assert_eq!(r.by_policy.len(), 2);
    assert!(r.tiers.iter().all(|t| t.days_before.is_none()));
    assert!(r.tiers.iter().all(|t| t.steady_before.is_none()));
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("several current policies"))
    );
    // A single current policy shows them.
    let r = switch_run(
        &snap,
        &pol,
        &switch_explain(),
        &switch_request(|r| {
            r.names = Some(name("regex", "h|w|d"));
            r.policy = Some(name("exact", "pol"));
        }),
    )
    .unwrap();
    assert_eq!(r.tiers[0].days_before, Some(7.0));
}

#[test]
fn managed_indices_in_error_are_skipped() {
    let pol = std_policy();
    let ex = parse_explain(
        json!({"indices": {
            "h": {"managed": true, "policy": "pol", "phase": "hot", "step": "ERROR", "lifecycle_date_millis": NOW - 3 * DAY},
            "w": {"managed": true, "policy": "pol", "phase": "hot"},
        }})
        .to_string()
        .as_bytes(),
        NOW,
    )
    .unwrap();
    let req = switch_request(|r| r.names = Some(name("regex", "h|w")));
    let r = switch_run(&switch_snapshot(), &pol, &ex, &req).unwrap();
    assert_eq!((r.selected, r.skipped), (0, 2));
}
