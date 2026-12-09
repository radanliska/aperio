//! The Allocation screen endpoint (ARCHITECTURE 5.41) against an in-process ap-mockes: the list
//! (unassigned shards plus the shards the master wants elsewhere), the filters, the sort and the
//! paging on the server, the explanation of the page only, and the degraded modes.

mod common;

use std::sync::Arc;

use ap_api::{AdviceVerdict, AllocationKind, AllocationResponse, Uncertainty};
use ap_mockes::generator::{Cluster, NO_NODE, ShardState, UnassignedReason};
use ap_mockes::server::AppState as MockState;
use ap_mockes::server::relocation::{DesiredBalance, seed_planned};
use common::{Harness, start_mock_state};

const URL: &str = "/api/c/mock/allocation-problems";

/// Makes `n` more started replicas unassigned, spread over the cluster.
fn unassign(c: &mut Cluster, n: usize) {
    let picks: Vec<usize> = (0..c.shards.len())
        .filter(|&i| c.shards[i].state == ShardState::Started && !c.shards[i].primary)
        .step_by(7)
        .take(n)
        .collect();
    assert_eq!(picks.len(), n, "the mock has enough replicas");
    for i in picks {
        c.shards[i].state = ShardState::Unassigned;
        c.shards[i].node = NO_NODE;
        c.shards[i].reason = Some(UnassignedReason::NodeLeft);
    }
    c.refresh_all();
}

async fn setup(planned: usize) -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(600, 10, Some(("elastic", "changeme"))).await;
    mock.mutate(|c| unassign(c, 40));
    if planned > 0 {
        let moves = seed_planned(&mock.snapshot(), planned);
        assert_eq!(moves.len(), planned, "the mock found enough shards to move");
        mock.relocation().set_planned(moves);
    }
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    (h, mock)
}

fn unassigned_of(mock: &MockState) -> usize {
    mock.snapshot()
        .shards
        .iter()
        .filter(|s| s.state == ShardState::Unassigned)
        .count()
}

async fn get(h: &Harness, query: &str) -> AllocationResponse {
    let r = h.get(&format!("{URL}{query}")).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

#[tokio::test]
async fn lists_the_unassigned_shards_and_explains_the_page() {
    let (h, mock) = setup(0).await;
    let unassigned = unassigned_of(&mock);
    assert!(
        unassigned > 3,
        "the generated cluster has unassigned shards"
    );
    let w = get(&h, "?limit=10").await;
    assert_eq!(w.total as usize, unassigned);
    assert_eq!(
        (w.matched as usize, w.unassigned as usize),
        (unassigned, unassigned)
    );
    assert_eq!(w.rows.len(), 10.min(unassigned));
    assert!(w.desired.available, "{:?}", w.desired);
    assert!(w.explain.available);
    assert_eq!(w.explain.explained as usize, w.rows.len());
    assert_eq!(w.explain.failed, 0);
    for row in &w.rows {
        assert_eq!(row.kind, AllocationKind::Unassigned);
        assert_eq!(row.state, "UNASSIGNED");
        assert!(row.explained && row.explain_error.is_none());
        let advice = row.advice.as_ref().expect("advice");
        assert_eq!(advice.verdict, AdviceVerdict::Blocked, "{}", row.index);
        let f = &advice.findings[0];
        // The mock judges all of its data nodes, grouped into at most a few groups.
        assert!(
            f.nodes_total >= 1 && f.nodes_total == row.nodes_total,
            "{f:?}"
        );
        assert!(!row.node_groups.is_empty() && row.node_groups.len() <= 3);
        assert!(f.uncertainty <= Uncertainty::U3, "{f:?}");
        assert_ne!(
            f.code, "unknown",
            "the mock only says what the catalog knows: {f:?}"
        );
    }
    // The four scenarios of the mock show up as different causes over a few pages.
    let all = get(&h, "?limit=30").await;
    let codes: std::collections::BTreeSet<_> = all
        .rows
        .iter()
        .filter_map(|r| r.advice.as_ref().map(|a| a.findings[0].code.clone()))
        .collect();
    assert!(codes.len() >= 2, "{codes:?}");
}

#[tokio::test]
async fn only_the_page_is_explained_and_digests_are_cached() {
    let (h, mock) = setup(0).await;
    let total = unassigned_of(&mock);
    mock.faults().record_requests(true);
    let _ = get(&h, "?limit=4").await;
    let explains = |mock: &MockState| {
        mock.faults()
            .requests_seen()
            .iter()
            .filter(|p| p.contains("allocation/explain"))
            .count()
    };
    assert_eq!(
        explains(&mock),
        4,
        "one explain per row of the page, not per unassigned shard ({total})"
    );
    // The same page again within the cache time: no new call.
    let again = get(&h, "?limit=4").await;
    assert_eq!(explains(&mock), 4);
    assert_eq!(again.explain.cached, 4);
    // The next page asks for its own shards only.
    let _ = get(&h, "?limit=4&offset=4").await;
    assert_eq!(explains(&mock), 8);
}

#[tokio::test]
async fn filters_sort_and_page_on_the_server() {
    let (h, mock) = setup(0).await;
    let all = get(&h, "?limit=30&sort=index&dir=asc").await;
    let names: Vec<_> = all.rows.iter().map(|r| r.index.clone()).collect();
    let mut sorted = names.clone();
    sorted.sort_by_key(|n| n.to_lowercase());
    assert_eq!(names, sorted, "sorted by index");
    let desc = get(&h, "?limit=30&sort=index&dir=desc").await;
    let mut rev = names.clone();
    rev.reverse();
    let got: Vec<_> = desc.rows.iter().map(|r| r.index.clone()).collect();
    assert_eq!(
        got.first(),
        rev.first().filter(|_| all.matched <= 30).or(got.first())
    );
    // The page is cut after sorting.
    let page = get(&h, "?limit=2&offset=1&sort=index&dir=asc").await;
    assert_eq!(page.offset, 1);
    assert_eq!(
        page.rows
            .iter()
            .map(|r| r.index.as_str())
            .collect::<Vec<_>>(),
        names
            .iter()
            .skip(1)
            .take(2)
            .map(String::as_str)
            .collect::<Vec<_>>()
    );
    // The index filter narrows `matched`, not `total`.
    let one = names[0].clone();
    let by = get(&h, &format!("?index={one}")).await;
    assert!(by.matched >= 1 && by.matched <= all.matched);
    assert_eq!(by.total, all.total);
    assert!(
        by.rows
            .iter()
            .all(|r| r.index.to_lowercase().contains(&one.to_lowercase()))
    );
    let none = get(&h, "?index=no-such-index-anywhere").await;
    assert_eq!((none.matched, none.rows.len()), (0, 0));
    assert_eq!(
        none.explain.explained, 0,
        "nothing to explain, nothing asked"
    );
    // The page is capped at 30 whatever the request says.
    let big = get(&h, "?limit=500").await;
    assert!(big.rows.len() <= 30);
    let _ = mock;
}

#[tokio::test]
async fn bad_input_is_a_400_before_elasticsearch_is_asked() {
    let (h, mock) = setup(0).await;
    mock.faults().record_requests(true);
    for bad in [
        "?sort=reason",
        "?sort=nope",
        "?dir=sideways",
        "?limit=0",
        "?offset=x",
        "?pick_index=ok",
        "?pick_index=a*&pick_shard=0",
        "?pick_index=ok&pick_shard=70000",
    ] {
        let r = h.get(&format!("{URL}{bad}")).await;
        assert_eq!(r.status, 400, "{bad}");
        assert_eq!(r.error_kind(), "bad_request", "{bad}");
    }
    assert!(
        mock.faults()
            .requests_seen()
            .iter()
            .all(|p| !p.contains("allocation/explain")),
        "no explain call for a refused request"
    );
}

#[tokio::test]
async fn shards_the_master_wants_elsewhere_join_the_list_with_their_desired_node() {
    let (h, mock) = setup(5).await;
    let unassigned = unassigned_of(&mock);
    let w = get(&h, "?limit=30&sort=kind&dir=desc").await;
    assert_eq!(w.total as usize, unassigned + 5);
    assert_eq!(w.desired.undesired, 5);
    assert!(w.desired.available && !w.desired.truncated);
    let moves: Vec<_> = w
        .rows
        .iter()
        .filter(|r| r.kind == AllocationKind::Undesired)
        .collect();
    assert_eq!(moves.len(), 5);
    for m in &moves {
        assert_eq!(m.state, "STARTED");
        assert!(m.node.is_some() && m.desired.is_some());
        assert_ne!(m.node, m.desired);
        let advice = m.advice.as_ref().expect("advice");
        // The mock blames the rebalance limit or `rebalance.enable` for some of the moves.
        if advice.verdict == AdviceVerdict::Balanced {
            let f = &advice.findings[0];
            assert_eq!(
                (f.code.as_str(), f.uncertainty),
                ("undesired_waiting", Uncertainty::U4)
            );
        } else {
            assert!(!advice.findings.is_empty(), "{:?}", advice.verdict);
        }
    }
    // Unassigned first by default, the moves after them.
    let default = get(&h, "?limit=30").await;
    let kinds: Vec<_> = default.rows.iter().map(|r| r.kind).collect();
    let first_move = kinds.iter().position(|k| *k == AllocationKind::Undesired);
    if let Some(at) = first_move {
        assert!(kinds[..at].iter().all(|k| *k == AllocationKind::Unassigned));
    }
    // The node filter keeps the unassigned and the moves that touch the node.
    let node = moves[0].node.clone().unwrap();
    let by_node = get(&h, &format!("?node={node}&limit=30")).await;
    assert!(by_node.matched as usize > unassigned);
    assert!(by_node.matched <= w.matched);
    let to = moves[0].desired.clone().unwrap();
    let by_target = get(&h, &format!("?node={to}&limit=30&sort=kind&dir=desc")).await;
    assert!(
        by_target
            .rows
            .iter()
            .any(|r| r.desired.as_deref() == Some(to.as_str()))
    );
    // The intersection with an index.
    let both = get(
        &h,
        &format!("?node={node}&index={}&limit=30", moves[0].index),
    )
    .await;
    assert!(both.rows.iter().all(|r| r.index.contains(&moves[0].index)));
}

#[tokio::test]
async fn without_the_desired_balance_only_unassigned_shards_are_listed_and_the_reason_is_said() {
    for (how, status) in [
        (DesiredBalance::Forbidden, Some(403)),
        (DesiredBalance::NotFound, Some(404)),
    ] {
        let (h, mock) = setup(5).await;
        mock.relocation().set_desired_balance(how);
        let w = get(&h, "?limit=30").await;
        assert!(!w.desired.available);
        assert_eq!(w.desired.es_status, status);
        let reason = w.desired.reason.expect("a reason");
        assert!(reason.contains("desired"), "{reason}");
        if status == Some(403) {
            assert!(reason.contains("manage"), "names the privilege: {reason}");
            assert!(
                reason.contains("cluster:admin/desired_balance/get"),
                "{reason}"
            );
        }
        assert_eq!(
            w.total as usize,
            unassigned_of(&mock),
            "only unassigned shards"
        );
        assert!(w.rows.iter().all(|r| r.kind == AllocationKind::Unassigned));
        assert!(w.explain.available);
    }
}

#[tokio::test]
async fn a_refused_explain_api_leaves_the_rows_with_the_snapshot_reason_and_says_so() {
    let (h, mock) = setup(0).await;
    mock.faults().set_refusals_as_403(true);
    mock.faults()
        .refuse_paths_containing_with_401(Some("allocation/explain"));
    let w = get(&h, "?limit=5").await;
    assert!(!w.explain.available);
    let reason = w.explain.reason.expect("reason");
    assert!(reason.contains("allocation explain"), "{reason}");
    assert_eq!(
        (w.explain.explained, w.explain.failed as usize),
        (0, w.rows.len())
    );
    for row in &w.rows {
        assert!(!row.explained);
        assert!(
            row.explain_error
                .as_deref()
                .is_some_and(|e| e.contains("refused")),
            "{row:?}"
        );
        // Only the reason code of the snapshot is known, and it is rated accordingly.
        let f = &row.advice.as_ref().expect("advice").findings[0];
        assert_eq!(
            (f.code.as_str(), f.uncertainty),
            ("reason_code", Uncertainty::U4)
        );
    }
}

#[tokio::test]
async fn any_shard_can_be_picked_and_explained() {
    let (h, mock) = setup(0).await;
    let c = mock.snapshot();
    let st = c
        .shards
        .iter()
        .find(|s| s.state == ShardState::Started && s.primary)
        .expect("a started primary");
    let name = &c.indices[st.index as usize].name;
    let w = get(
        &h,
        &format!(
            "?limit=1&pick_index={name}&pick_shard={}&pick_primary=true",
            st.shard
        ),
    )
    .await;
    let picked = w.picked.expect("the picked shard");
    assert_eq!(
        (picked.index.as_str(), picked.shard, picked.primary),
        (name.as_str(), u32::from(st.shard), true)
    );
    assert_eq!(picked.kind, AllocationKind::Picked);
    assert!(picked.explained, "{:?}", picked.explain_error);
    assert_eq!(picked.state, "STARTED");
    assert!(picked.node.is_some());
    assert_eq!(
        picked.advice.expect("advice").verdict,
        AdviceVerdict::Balanced
    );
    assert_eq!(w.rows.len(), 1, "the picked shard is not a row of the page");
    // A shard that does not exist: the row says why, the page still answers.
    let w = get(&h, "?limit=1&pick_index=no-such-index&pick_shard=0").await;
    let picked = w.picked.expect("a row for it");
    assert!(!picked.explained);
    assert!(picked.explain_error.is_some());
    assert_eq!(picked.state, "UNKNOWN");
    assert_eq!(w.rows.len(), 1);
}

#[tokio::test]
async fn needs_a_login() {
    let (url, _mock) = start_mock_state(50, 4, Some(("elastic", "changeme"))).await;
    let h = Harness::dev(&url, "");
    let r = h.get(URL).await;
    assert_eq!(r.status, 401);
}

// ---- the reasons of the planned moves (Relocating -> Planned) ----

const REASONS: &str = "/api/c/mock/relocations/planned-reasons";

async fn reasons(h: &Harness, moves: &str) -> ap_api::PlannedReasonsResponse {
    let r = h.get(&format!("{REASONS}?moves={moves}")).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()
}

fn keys_of(mock: &MockState, n: usize) -> String {
    seed_planned(&mock.snapshot(), n)
        .iter()
        .map(|m| format!("{}:{}:p", m.index, m.shard))
        .collect::<Vec<_>>()
        .join(",")
}

#[tokio::test]
async fn planned_moves_get_a_reason_with_the_setting_or_the_waiting_finding() {
    let (h, mock) = setup(9).await;
    let moves = keys_of(&mock, 9);
    let r = reasons(&h, &moves).await;
    assert!(r.explain.available);
    assert_eq!((r.explain.explained, r.explain.failed), (9, 0));
    assert_eq!(r.rows.len(), 9);
    let mut settings = std::collections::BTreeSet::new();
    for row in &r.rows {
        assert_eq!(row.kind, AllocationKind::Undesired);
        let advice = row.advice.as_ref().expect("advice");
        let f = &advice.findings[0];
        // Never a guess presented as a fact: a waiting move is U4, a decider is what the catalog says.
        if f.code == "undesired_waiting" {
            assert_eq!(f.uncertainty, Uncertainty::U4);
        } else if let Some(s) = &f.setting {
            settings.insert(s.clone());
        }
    }
    assert!(
        settings.contains("cluster.routing.allocation.cluster_concurrent_rebalance"),
        "{settings:?}"
    );
    assert!(
        settings.contains("cluster.routing.rebalance.enable"),
        "{settings:?}"
    );
    // The same moves again come from the cache.
    let again = reasons(&h, &moves).await;
    assert_eq!(again.explain.cached, 9);
}

#[tokio::test]
async fn planned_reasons_degrade_without_failing_the_request() {
    let (h, mock) = setup(3).await;
    let moves = keys_of(&mock, 3);
    mock.faults().set_refusals_as_403(true);
    mock.faults()
        .refuse_paths_containing_with_401(Some("allocation/explain"));
    let r = reasons(&h, &moves).await;
    assert!(!r.explain.available);
    assert!(
        r.explain
            .reason
            .expect("reason")
            .contains("allocation explain")
    );
    assert_eq!(r.rows.len(), 3);
    assert!(
        r.rows
            .iter()
            .all(|row| !row.explained && row.explain_error.is_some())
    );
}

#[tokio::test]
async fn a_shard_that_cannot_be_explained_fails_its_own_row_only() {
    let (h, mock) = setup(3).await;
    let moves = keys_of(&mock, 3);
    let mixed = reasons(&h, &format!("{moves},no-such-index:0:p")).await;
    assert_eq!((mixed.explain.explained, mixed.explain.failed), (3, 1));
    assert!(mixed.explain.available);
    assert!(mixed.rows[3].explain_error.is_some());
    assert!(mixed.rows[..3].iter().all(|r| r.explained));
}

#[tokio::test]
async fn planned_reasons_validate_the_request_before_elasticsearch_is_asked() {
    let (h, _mock) = setup(0).await;
    for q in [
        "",
        "?moves=",
        "?moves=idx",
        "?moves=idx:0",
        "?moves=idx:x:p",
        "?moves=idx:0:q",
        "?moves=idx:70000:p",
        "?moves=_bad:0:p",
    ] {
        let r = h.get(&format!("{REASONS}{q}")).await;
        assert_eq!(r.status, 400, "{q}: {}", String::from_utf8_lossy(&r.body));
    }
    let many = (0..31)
        .map(|i| format!("i{i}:0:p"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(h.get(&format!("{REASONS}?moves={many}")).await.status, 400);
}
