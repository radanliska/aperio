//! The Relocating tab endpoints (ARCHITECTURE 5.16) against an in-process ap-mockes whose
//! relocations, planned moves, and desired-balance availability the test controls.

mod common;

use ap_api::{ExplainResponse, PlannedResponse, RelocationSettings, RelocationsResponse};
use ap_mockes::generator::ShardState;
use ap_mockes::server::Privileges;
use ap_mockes::server::relocation::{DesiredBalance, seed_planned, seed_relocations};
use axum::http::Method;
use common::{Harness, Resp, start_mock_state};
use serde_json::{Value, json};

/// Relocating shards of the generated cluster (seed 7, 600 indices, 10 nodes).
const PRE: u64 = 2;

async fn setup(
    relocating: usize,
    planned: usize,
) -> (Harness, std::sync::Arc<ap_mockes::server::AppState>) {
    let (url, mock) = start_mock_state(600, 10, Some(("elastic", "changeme"))).await;
    // The generator leaves a few relocations of its own: `PRE` is that count.
    assert_eq!(mock.snapshot().counts().relocating, PRE);
    mock.mutate(|c| seed_relocations(c, relocating));
    let moves = seed_planned(&mock.snapshot(), planned);
    assert_eq!(moves.len(), planned, "the mock found enough shards to move");
    mock.relocation().set_planned(moves);
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    (h, mock)
}

#[tokio::test]
async fn active_moves_have_progress_totals_and_per_node_counts() {
    let (h, mock) = setup(6, 0).await;
    let r = h.get("/api/c/mock/relocations").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let w: RelocationsResponse = r.json();
    assert!(w.total >= 6, "{}", w.total);
    assert_eq!(
        u64::from(w.summary.relocating),
        6 + PRE,
        "the snapshot confirms the relocations"
    );
    assert_eq!(w.matched, w.total);
    let relocations: Vec<_> = w.rows.iter().filter(|r| r.reason == "relocation").collect();
    assert_eq!(relocations.len() as u64, 6 + PRE);
    for row in &relocations {
        assert_eq!(row.recovery_type, "peer");
        assert!(row.source_node.is_some() && row.target_node.is_some());
        assert!(
            row.bytes_percent
                .is_some_and(|p| (0.0..=100.0).contains(&p))
        );
        assert!(row.bytes_to_copy.is_some() && row.time_ms.is_some());
    }
    // The per-node strip adds up to the rows.
    let incoming: u32 = w.nodes.iter().map(|n| n.incoming).sum();
    let outgoing: u32 = w.nodes.iter().map(|n| n.outgoing).sum();
    assert_eq!(incoming, w.total);
    assert!(u64::from(outgoing) >= 6 + PRE);
    assert!(w.summary.bytes_to_copy >= w.summary.bytes_recovered);
    assert_eq!(
        w.summary.bytes_remaining,
        w.summary.bytes_to_copy - w.summary.bytes_recovered
    );
    // The mock's relocating shards are the ones the snapshot sees.
    let snap = mock.snapshot();
    let moving = snap
        .shards
        .iter()
        .filter(|s| s.state == ShardState::Relocating)
        .count();
    assert_eq!(moving as u64, 6 + PRE);
}

#[tokio::test]
async fn active_moves_filter_sort_page_and_validate() {
    let (h, _mock) = setup(8, 0).await;
    let all: RelocationsResponse = h.get("/api/c/mock/relocations?limit=500").await.json();
    let first = &all.rows[0];
    // q over index and node names.
    let target = first.target_node.clone().unwrap();
    let by_node: RelocationsResponse = h
        .get(&format!("/api/c/mock/relocations?q={target}&limit=500"))
        .await
        .json();
    assert!(by_node.matched >= 1 && by_node.matched <= all.total);
    assert_eq!(by_node.total, all.total, "q does not change the total");
    let none: RelocationsResponse = h
        .get("/api/c/mock/relocations?q=no-such-thing")
        .await
        .json();
    assert_eq!((none.matched, none.rows.len()), (0, 0));
    assert_eq!(
        none.summary.relocating, all.summary.relocating,
        "totals ignore q"
    );
    // Sort and page.
    let sorted: RelocationsResponse = h
        .get("/api/c/mock/relocations?sort=progress&dir=desc&limit=3&offset=1")
        .await
        .json();
    assert_eq!(sorted.rows.len(), 3);
    assert_eq!(sorted.offset, 1);
    let percents: Vec<f64> = sorted.rows.iter().filter_map(|r| r.bytes_percent).collect();
    assert!(percents.windows(2).all(|w| w[0] >= w[1]));
    // Bad input is a 400 before ES is asked.
    for bad in ["sort=nope", "dir=sideways", "limit=0", "offset=x"] {
        let r = h.get(&format!("/api/c/mock/relocations?{bad}")).await;
        assert_eq!(r.status, 400, "{bad}");
        assert_eq!(r.error_kind(), "bad_request");
    }
    // ETag and 304 while nothing changed.
    let r = h.get("/api/c/mock/relocations?limit=5").await;
    let etag = r.header("etag").expect("etag").to_owned();
    assert_eq!(r.header("cache-control"), Some("private, no-cache"));
    let again = h
        .get_with(
            "/api/c/mock/relocations?limit=5",
            &[("if-none-match", &etag)],
        )
        .await;
    assert_eq!(again.status, 304);
}

#[tokio::test]
async fn nothing_moving_is_an_empty_answer() {
    let (h, _mock) = setup(0, 0).await;
    let w: RelocationsResponse = h.get("/api/c/mock/relocations").await.json();
    // The generator leaves two relocations of its own (PRE) and nothing else is moving.
    assert_eq!(u64::from(w.summary.relocating), PRE);
    assert!(w.rows.iter().filter(|r| r.reason == "relocation").count() as u64 == PRE);
}

#[tokio::test]
async fn planned_moves_come_from_the_desired_balance_with_node_names() {
    let (h, mock) = setup(0, 12).await;
    let r = h.get("/api/c/mock/relocations/planned?limit=500").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let p: PlannedResponse = r.json();
    assert!(p.available && p.reason.is_none());
    assert_eq!((p.total_moves, p.total, p.matched), (12, 12, 12));
    assert!(!p.truncated);
    assert_eq!(p.rows.len(), 12);
    let stats = p.stats.expect("stats");
    assert_eq!(stats.undesired_allocations, Some(12));
    assert_eq!(stats.converged, Some(true));
    let names: Vec<String> = mock
        .snapshot()
        .nodes
        .iter()
        .map(|n| n.name.clone())
        .collect();
    for m in &p.rows {
        let (from, to) = (m.from.as_deref().unwrap(), m.to.as_deref().unwrap());
        assert!(
            names.iter().any(|n| n == from),
            "{from} is a node name, not an id"
        );
        assert!(
            names.iter().any(|n| n == to),
            "{to} is a node name, not an id"
        );
        assert_ne!(from, to);
    }
    // Window rules.
    let page: PlannedResponse = h
        .get("/api/c/mock/relocations/planned?limit=5&offset=10&sort=to&dir=desc")
        .await
        .json();
    assert_eq!((page.rows.len(), page.matched, page.offset), (2, 12, 10));
    let one = &p.rows[0];
    let by_index: PlannedResponse = h
        .get(&format!("/api/c/mock/relocations/planned?q={}", one.index))
        .await
        .json();
    assert!(by_index.matched >= 1);
    assert!(
        by_index
            .rows
            .iter()
            .any(|m| m.index == one.index && m.shard == one.shard)
    );
    assert_eq!(
        h.get("/api/c/mock/relocations/planned?sort=progress")
            .await
            .status,
        400
    );
    // ETag.
    let r = h.get("/api/c/mock/relocations/planned").await;
    let etag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/relocations/planned",
            &[("if-none-match", &etag)],
        )
        .await;
    assert_eq!(again.status, 304);
}

#[tokio::test]
async fn a_running_relocation_is_not_a_planned_move() {
    // Relocations already running count as "arrived": the desired balance lists their target.
    let (h, _mock) = setup(5, 0).await;
    let p: PlannedResponse = h.get("/api/c/mock/relocations/planned").await.json();
    assert!(p.available);
    assert_eq!(p.total_moves, 0);
}

#[tokio::test]
async fn an_unavailable_internal_api_degrades_instead_of_failing() {
    for (how, status, word) in [
        (DesiredBalance::NotFound, Some(404u16), "no internal"),
        (DesiredBalance::Forbidden, Some(403), "may not read"),
        (DesiredBalance::BadShape, None, "unexpected response shape"),
    ] {
        let (h, _mock) = setup(0, 3).await;
        _mock.relocation().set_desired_balance(how);
        let r = h.get("/api/c/mock/relocations/planned").await;
        assert_eq!(
            r.status,
            200,
            "{how:?}: {}",
            String::from_utf8_lossy(&r.body)
        );
        let p: PlannedResponse = r.json();
        assert!(!p.available, "{how:?}");
        assert_eq!(p.es_status, status, "{how:?}");
        assert!(
            p.reason.as_deref().is_some_and(|m| m.contains(word)),
            "{how:?}: {:?}",
            p.reason
        );
        assert!(p.rows.is_empty() && p.stats.is_none());
        assert_eq!((p.total_moves, p.total, p.matched), (0, 0, 0));
    }
}

#[tokio::test]
async fn a_rejected_login_is_not_hidden_as_unavailable() {
    // 401 from ES is an error, not "unavailable": it must reach the user as such.
    let (url, _mock) = start_mock_state(50, 4, Some(("elastic", "changeme"))).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "wrong").await;
    let r = h.get("/api/c/mock/relocations/planned").await;
    assert_eq!(r.status, 401);
    assert_eq!(h.get("/api/c/mock/relocations").await.status, 401);
    assert_eq!(h.get("/api/c/mock/relocations/settings").await.status, 401);
}

#[tokio::test]
async fn the_throttling_settings_show_the_effective_values() {
    let (h, _mock) = setup(0, 0).await;
    let r = h.get("/api/c/mock/relocations/settings").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let s: RelocationSettings = r.json();
    let get = |key: &str| s.settings.iter().find(|x| x.key == key).expect("key");
    let c = get("cluster.routing.allocation.node_concurrent_recoveries");
    assert_eq!(
        (c.value.as_deref(), c.source.as_str()),
        (Some("2"), "default")
    );
    let b = get("indices.recovery.max_bytes_per_sec");
    assert_eq!(b.value.as_deref(), Some("40mb"));
    assert_eq!(s.settings.len(), ap_es::relocating::SETTING_KEYS.len());
}

#[tokio::test]
async fn explain_digests_an_unassigned_and_a_started_shard() {
    let (h, mock) = setup(0, 0).await;
    let c = mock.snapshot();
    let un = c
        .shards
        .iter()
        .find(|s| s.state == ShardState::Unassigned)
        .expect("an unassigned shard");
    let (name, shard, primary) = (&c.indices[un.index as usize].name, un.shard, un.primary);
    let r = h
        .get(&format!(
            "/api/c/mock/relocations/explain?index={name}&shard={shard}&primary={primary}"
        ))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let e: ExplainResponse = r.json();
    assert_eq!(
        (e.index.as_str(), e.shard, e.primary),
        (name.as_str(), u32::from(shard), primary)
    );
    assert_eq!(e.current_state.as_deref(), Some("unassigned"));
    assert!(e.unassigned_reason.is_some());
    assert!(
        e.facts
            .iter()
            .any(|f| f.label == "can_allocate" && f.decision.as_deref() == Some("no"))
    );
    assert!(!e.nodes.is_empty() && e.nodes.iter().all(|n| n.decision == "no"));
    // Every node says why not (the mock judges all of its data nodes, like Elasticsearch).
    assert!(e.nodes.iter().all(|n| !n.deciders.is_empty()));
    assert!(e.nodes_total as usize >= e.nodes.len());
    assert!(!e.node_groups.is_empty());
    // A started shard.
    let st = c
        .shards
        .iter()
        .find(|s| s.state == ShardState::Started && s.primary)
        .expect("a started shard");
    let name = &c.indices[st.index as usize].name;
    let e: ExplainResponse = h
        .get(&format!(
            "/api/c/mock/relocations/explain?index={name}&shard={}&primary=true",
            st.shard
        ))
        .await
        .json();
    assert_eq!(e.current_state.as_deref(), Some("started"));
    assert!(e.current_node.is_some());
    assert!(
        e.facts
            .iter()
            .any(|f| f.label == "can_remain_on_current_node")
    );
}

#[tokio::test]
async fn explain_requests_are_validated_and_es_errors_pass_through() {
    let (h, _mock) = setup(0, 0).await;
    for bad in [
        "",
        "?index=a*&shard=0",
        "?index=a,b&shard=0",
        "?index=ok",
        "?shard=0",
        "?index=ok&shard=70000",
        "?index=ok&shard=0&primary=maybe",
    ] {
        let r = h
            .get(&format!("/api/c/mock/relocations/explain{bad}"))
            .await;
        assert_eq!(r.status, 400, "{bad:?}");
        assert_eq!(r.error_kind(), "bad_request");
    }
    let r = h
        .get("/api/c/mock/relocations/explain?index=does-not-exist&shard=0")
        .await;
    assert_eq!(r.status, 404);
    assert_eq!(r.error_kind(), "not_found");
}

// ---- item 14: the size estimate of the planned moves ----

#[tokio::test]
async fn planned_moves_carry_the_store_size_of_the_copy_that_moves() {
    let (h, mock) = setup(0, 12).await;
    let p: PlannedResponse = h
        .get("/api/c/mock/relocations/planned?limit=500")
        .await
        .json();
    assert_eq!(p.rows.len(), 12);
    let snap = mock.snapshot();
    // Every row's bytes is the store size of that shard copy on its source node in the snapshot.
    let mut sum = 0u64;
    for m in &p.rows {
        let from = m.from.as_deref().unwrap();
        let copy = snap
            .shards
            .iter()
            .find(|s| {
                snap.indices[s.index as usize].name == m.index
                    && u32::from(s.shard) == m.shard
                    && s.node != ap_mockes::generator::NO_NODE
                    && snap.nodes[s.node as usize].name == from
            })
            .expect("the moving copy is in the snapshot");
        assert_eq!(m.bytes, Some(copy.store), "{} [{}]", m.index, m.shard);
        sum += copy.store;
    }
    assert!(sum > 0, "the mock's shards have sizes");
    assert_eq!(p.moves_bytes_total, sum);
    assert_eq!(p.moves_unknown_size, 0);
    // Per target node: all moves are counted, biggest first.
    let moves: u64 = p.target_nodes.iter().map(|t| t.moves).sum();
    let bytes: u64 = p.target_nodes.iter().map(|t| t.bytes).sum();
    assert_eq!((moves, bytes, p.target_nodes_more), (12, sum, 0));
    assert!(p.target_nodes.windows(2).all(|w| w[0].bytes >= w[1].bytes));
    // Sorting by size, both ways.
    let desc: PlannedResponse = h
        .get("/api/c/mock/relocations/planned?sort=bytes&dir=desc&limit=500")
        .await
        .json();
    let sizes: Vec<u64> = desc.rows.iter().filter_map(|r| r.bytes).collect();
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "{sizes:?}");
    assert_eq!(
        desc.moves_bytes_total, sum,
        "a window never changes the totals"
    );
    let paged: PlannedResponse = h
        .get("/api/c/mock/relocations/planned?limit=3&offset=3&q=no-such-thing")
        .await
        .json();
    assert_eq!(
        (paged.matched, paged.moves_bytes_total),
        (0, sum),
        "q does not change the totals"
    );
    // The size fields stay in the ETag world: a repeat is a 304.
    let r = h.get("/api/c/mock/relocations/planned").await;
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/relocations/planned",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, 304);
}

#[tokio::test]
async fn nothing_planned_has_zero_totals_and_no_targets() {
    let (h, _mock) = setup(0, 0).await;
    let p: PlannedResponse = h.get("/api/c/mock/relocations/planned").await.json();
    assert!(p.available);
    assert_eq!(
        (p.total_moves, p.moves_bytes_total, p.moves_unknown_size),
        (0, 0, 0)
    );
    assert!(p.target_nodes.is_empty() && p.target_nodes_more == 0);
}

// ---- item 12: editable limits ----

async fn put(h: &Harness, path: &str, body: &Value) -> Resp {
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    let headers = [
        ("cookie", cookie.as_str()),
        ("content-type", "application/json"),
        ("x-requested-with", "aperio"),
    ];
    h.raw(
        Method::PUT,
        &format!("{}{path}", h.prefix),
        Some(serde_json::to_vec(body).unwrap()),
        &headers,
    )
    .await
}

#[tokio::test]
async fn can_edit_follows_the_privilege_check_and_unknown_is_null() {
    for (mode, expected) in [
        (Privileges::Granted, Some(true)),
        (Privileges::Denied, Some(false)),
        // No _security API, or a failing check: unknown, so the UI stays editable.
        (Privileges::NoSecurity, None),
        (Privileges::NotFound, None),
        (Privileges::Broken, None),
    ] {
        let (h, mock) = setup(0, 0).await;
        mock.security().set_privileges(mode);
        let r = h.get("/api/c/mock/relocations/settings").await;
        assert_eq!(
            r.status,
            200,
            "{mode:?}: {}",
            String::from_utf8_lossy(&r.body)
        );
        let s: RelocationSettings = r.json();
        assert_eq!(s.can_edit, expected, "{mode:?}");
        // The settings themselves are unaffected by the answer of the check.
        assert_eq!(
            s.settings.len(),
            ap_es::relocating::SETTING_KEYS.len(),
            "{mode:?}"
        );
        let raw = r.value();
        assert!(
            raw.get("can_edit").is_some(),
            "the field is always present: {raw}"
        );
    }
}

#[tokio::test]
async fn the_privilege_check_is_cached_per_user_but_a_failure_is_not_kept() {
    let (h, mock) = setup(0, 0).await;
    for _ in 0..3 {
        let s: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
        assert_eq!(s.can_edit, Some(true));
    }
    assert_eq!(mock.security().privilege_checks(), 1, "kept for minutes");
    // A permission that changes meanwhile is picked up after the cache expires, not before.
    mock.security().set_privileges(Privileges::Denied);
    let s: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(s.can_edit, Some(true));
    // A check that fails answers null and is retried (the failure is shared for 1 s only).
    let (h, mock) = setup(0, 0).await;
    mock.security().set_privileges(Privileges::Broken);
    let s: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(s.can_edit, None);
    mock.security().set_privileges(Privileges::Granted);
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let s: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(s.can_edit, Some(true));
}

#[tokio::test]
async fn a_settings_write_shows_in_the_strip_at_once_and_a_reset_restores_it() {
    let (h, _mock) = setup(0, 0).await;
    let key = "cluster.routing.allocation.node_concurrent_recoveries";
    let value = |s: &RelocationSettings| {
        let x = s.settings.iter().find(|x| x.key == key).expect("key");
        (x.value.clone(), x.source.clone())
    };
    let before: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(value(&before), (Some("2".to_owned()), "default".to_owned()));
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {key: "5"}}),
    )
    .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    // The strip's own 15 s cache was dropped by the write.
    let after: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(
        value(&after),
        (Some("5".to_owned()), "persistent".to_owned())
    );
    // A transient value wins, and resetting both restores the default.
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"transient": {key: "7"}}),
    )
    .await;
    assert_eq!(r.status, 200);
    let t: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(value(&t), (Some("7".to_owned()), "transient".to_owned()));
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {key: null}, "transient": {key: null}}),
    )
    .await;
    assert_eq!(r.status, 200);
    let end: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    assert_eq!(value(&end), (Some("2".to_owned()), "default".to_owned()));
}

#[tokio::test]
async fn a_refused_write_names_the_missing_privilege_and_needs_the_csrf_header() {
    let (h, mock) = setup(0, 0).await;
    let key = "cluster.routing.allocation.node_concurrent_outgoing_recoveries";
    mock.security().refuse_setting_containing(Some("outgoing"));
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {key: "4"}}),
    )
    .await;
    assert_eq!(r.status, 403, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.error_kind(), "forbidden");
    let es = r.value()["error"]["es"].clone();
    assert!(
        es["privilege"]
            .as_str()
            .is_some_and(|p| p.contains("manage")),
        "{es}"
    );
    // Nothing was applied.
    let s: RelocationSettings = h.get("/api/c/mock/relocations/settings").await.json();
    let x = s.settings.iter().find(|x| x.key == key).expect("key");
    assert_eq!(x.source, "default");
    // Without the CSRF header the write is refused before ES is asked.
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    let r = h
        .raw(
            Method::PUT,
            &format!("{}/api/c/mock/settings", h.prefix),
            Some(
                br#"{"persistent":{"cluster.routing.allocation.node_concurrent_recoveries":"3"}}"#
                    .to_vec(),
            ),
            &[
                ("cookie", cookie.as_str()),
                ("content-type", "application/json"),
            ],
        )
        .await;
    assert_eq!(r.status, 403);
}
