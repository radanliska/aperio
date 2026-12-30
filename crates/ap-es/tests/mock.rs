//! End-to-end tests against an in-process ap-mockes (2000 indices, 20 nodes).

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_api::{ErrorKind, WindowQuery};
use ap_es::{
    BasicAuth, CacheSettings, ClusterCache, EsError, fetch_snapshot, indices_window, nodes_window,
    summary,
};
use ap_mockes::generator::ShardState;
use common::{any_auth, start_mock};

#[tokio::test]
async fn snapshot_matches_mock_dataset() {
    let mock = start_mock(2000, 20, None).await;
    let client = mock.client();
    let snap = fetch_snapshot(&client, &any_auth())
        .await
        .expect("snapshot");
    let c = &*mock.cluster;

    assert_eq!(snap.indices.len(), 2000);
    assert_eq!(snap.nodes.len(), 20);
    assert_eq!(snap.shards.len(), c.shards.len());
    assert_eq!(snap.cluster_name, c.name);
    assert_eq!(snap.es_version, "8.15.0");
    assert!(!snap.insecure);
    assert_eq!(
        snap.indices.closed_count as usize,
        c.indices.iter().filter(|i| i.closed).count()
    );

    let sum = summary(&snap, 10_000);
    let count = |st: ShardState| c.shards.iter().filter(|s| s.state == st).count() as u32;
    assert_eq!(sum.counts.shards as usize, c.shards.len());
    assert_eq!(
        sum.counts.primaries as usize,
        c.shards.iter().filter(|s| s.primary).count()
    );
    assert_eq!(sum.counts.unassigned, count(ShardState::Unassigned));
    assert_eq!(sum.counts.initializing, count(ShardState::Initializing));
    assert_eq!(sum.counts.relocating, count(ShardState::Relocating));
    assert_eq!(sum.counts.indices, 2000);
    // Closed indices report no size, so they are not part of the sums.
    assert_eq!(
        sum.store_bytes_total,
        c.indices
            .iter()
            .filter(|i| !i.closed)
            .map(|i| i.store)
            .sum::<u64>()
    );
    assert_eq!(
        sum.store_bytes_primaries,
        c.indices
            .iter()
            .filter(|i| !i.closed)
            .map(|i| i.pri_store)
            .sum::<u64>()
    );
    assert!(sum.store_bytes_total > sum.store_bytes_primaries);
    assert_eq!(sum.counts.nodes, 20);
    assert_eq!(sum.health.status, c.status().as_str());
    assert_eq!(sum.health.number_of_nodes, 20);

    // Every index row agrees with the mock, spot-checked through the sorted window.
    let w = indices_window(
        &snap,
        &WindowQuery {
            limit: Some(500),
            ..WindowQuery::default()
        },
    )
    .expect("window");
    assert_eq!(w.total, 2000);
    assert_eq!(w.rows.len(), 500);
    for row in &w.rows {
        let id = c.find_index(&row.name).expect("known index") as usize;
        let idx = &c.indices[id];
        assert_eq!(row.pri, u32::from(idx.pri));
        assert_eq!(row.rep, u32::from(idx.rep));
        assert_eq!(row.status == "close", idx.closed);
        if idx.closed {
            assert!(row.health.is_none() && row.docs.is_none() && row.store_bytes.is_none());
        } else {
            assert_eq!(row.store_bytes, Some(idx.store));
            assert_eq!(row.docs, Some(idx.docs));
            assert_eq!(row.health.as_deref(), idx.health.map(|h| h.as_str()));
        }
    }
    assert!(w.rows.windows(2).all(|p| p[0].name <= p[1].name));

    // store desc is really descending, nulls last
    let w = indices_window(
        &snap,
        &WindowQuery {
            sort: Some("store".into()),
            dir: Some("desc".into()),
            limit: Some(500),
            ..WindowQuery::default()
        },
    )
    .expect("window");
    let sizes: Vec<u64> = w.rows.iter().filter_map(|r| r.store_bytes).collect();
    assert!(sizes.windows(2).all(|p| p[0] >= p[1]));

    // nodes
    let nw = nodes_window(&snap, &WindowQuery::default()).expect("nodes");
    assert_eq!((nw.total, nw.rows.len()), (20, 20));
    assert_eq!(nw.rows.iter().filter(|r| r.master).count(), 1);
    assert!(
        nw.rows
            .iter()
            .all(|r| !r.version.is_empty() && !r.ip.is_empty())
    );
    let found = nodes_window(
        &snap,
        &WindowQuery {
            q: Some("MASTER".into()),
            ..WindowQuery::default()
        },
    )
    .expect("nodes");
    assert_eq!(found.matched, 3);

    // filters agree with a brute-force count over the mock
    let red = indices_window(
        &snap,
        &WindowQuery {
            health: Some("red".into()),
            ..WindowQuery::default()
        },
    )
    .expect("red");
    let expect_red = c
        .indices
        .iter()
        .filter(|i| !i.closed && i.health.map(|h| h.as_str()) == Some("red"))
        .count();
    assert_eq!(red.matched as usize, expect_red);

    // per-index shard counts add up
    let total: u64 = snap.indices.shard_count.iter().map(|&n| u64::from(n)).sum();
    assert_eq!(total as usize, c.shards.len());
}

#[tokio::test]
async fn responses_are_gzip_when_big() {
    let mock = start_mock(2000, 20, None).await;
    let raw = mock
        .client()
        .get_raw(
            &any_auth(),
            "/_cat/indices?format=json&bytes=b&h=index,uuid",
        )
        .await
        .expect("raw");
    assert!(raw.gzip, "the mock gzips big bodies when asked");
    let plain = raw.clone().decode(1 << 28).expect("decode");
    assert!(plain.len() > raw.bytes.len());
}

#[tokio::test]
async fn bad_credentials_are_unauthorized() {
    let mock = start_mock(100, 5, Some(("elastic", "changeme"))).await;
    let client = mock.client();
    assert!(fetch_snapshot(&client, &any_auth()).await.is_ok());
    let err = fetch_snapshot(&client, &BasicAuth::new("elastic", "nope"))
        .await
        .expect_err("must fail");
    assert!(matches!(err, EsError::Unauthorized(_)), "{err:?}");
    let (status, api) = err.to_api();
    assert_eq!((status, api.kind), (401, ErrorKind::Unauthorized));
    // The password never shows up in the error.
    assert!(!format!("{err:?}{err}").contains("nope"));
}

#[tokio::test]
async fn not_found_maps_to_404() {
    let mock = start_mock(50, 5, None).await;
    let err = mock
        .client()
        .get_bytes(&any_auth(), "/_cat/indices/no-such-index?format=json")
        .await
        .expect_err("404");
    assert!(matches!(err, EsError::NotFound(_)), "{err:?}");
    assert_eq!(err.to_api().0, 404);
}

#[tokio::test]
async fn unreachable_cluster_is_unavailable() {
    let client = ap_es::EsClient::new(
        &ap_es::EsTarget {
            base_url: "http://127.0.0.1:1".into(),
            insecure: false,
            ca_pem: None,
            client_identity: None,
        },
        ap_es::ClientOptions::default(),
    )
    .expect("client");
    let err = client.info(&any_auth()).await.expect_err("down");
    assert!(matches!(err, EsError::Unavailable(_)), "{err:?}");
    let (status, api) = err.to_api();
    assert_eq!((status, api.kind), (503, ErrorKind::Unavailable));
}

#[tokio::test]
async fn info_reports_version() {
    let mock = start_mock(10, 3, None).await;
    let info = mock.client().info(&any_auth()).await.expect("info");
    assert_eq!(info.version.number, "8.15.0");
    assert_eq!(info.cluster_name, mock.cluster.name);
}

#[tokio::test]
async fn single_flight_against_the_mock() {
    let mock = start_mock(2000, 20, None).await;
    let cache = Arc::new(ClusterCache::new(mock.client(), CacheSettings::default()));
    let mut tasks = Vec::new();
    for _ in 0..40 {
        let cache = Arc::clone(&cache);
        tasks.push(tokio::spawn(async move { cache.get(&any_auth()).await }));
    }
    for t in tasks {
        assert_eq!(t.await.expect("join").expect("snapshot").version, 1);
    }
    // 40 concurrent callers, exactly one fetch of each endpoint.
    assert_eq!(mock.hits("/_cat/indices"), 1);
    assert_eq!(mock.hits("/_cat/shards"), 1);
    assert_eq!(mock.hits("/_cat/nodes"), 1);
    assert_eq!(mock.hits("/_cluster/health"), 1);
    // Served from cache afterwards.
    cache.get(&any_auth()).await.expect("cached");
    assert_eq!(mock.hits("/_cat/indices"), 1);
}

#[tokio::test]
async fn node_capacities_and_core_counts_come_with_the_snapshot() {
    let mock = start_mock(300, 12, None).await;
    let client = mock.client();
    let snap = fetch_snapshot(&client, &any_auth())
        .await
        .expect("snapshot");
    let w = nodes_window(
        &snap,
        &WindowQuery {
            limit: Some(100),
            ..WindowQuery::default()
        },
    )
    .expect("window");
    assert_eq!(w.rows.len(), 12);
    for row in &w.rows {
        let node = mock
            .cluster
            .nodes
            .iter()
            .find(|n| n.name == row.name)
            .expect("node");
        assert_eq!(row.heap_max_bytes, Some(node.heap_max), "{}", row.name);
        assert_eq!(row.heap_used_bytes, Some(node.heap_used()));
        assert_eq!(row.ram_max_bytes, Some(node.ram_total));
        assert_eq!(row.ram_used_bytes, Some(node.ram_used()));
        assert_eq!(row.disk_total_bytes, Some(node.disk_total));
        assert_eq!(row.disk_used_bytes, Some(node.disk_used()));
        let index = mock
            .cluster
            .nodes
            .iter()
            .position(|n| n.name == row.name)
            .expect("index");
        assert_eq!(
            row.cpu_count,
            Some(ap_mockes::server::cores_of(index)),
            "{}",
            row.name
        );
    }
    // Core counts are cached: more snapshots do not ask `_nodes/os` again.
    assert_eq!(mock.hits("/_nodes/os"), 1);
    for _ in 0..3 {
        fetch_snapshot(&client, &any_auth()).await.expect("again");
    }
    assert_eq!(mock.hits("/_nodes/os"), 1);
}

#[tokio::test]
async fn a_failing_core_count_request_leaves_the_counts_null_not_the_snapshot_failed() {
    let mock = start_mock(50, 4, None).await;
    // A user without permission for `_nodes` (ReadonlyREST answers 401): only that path is refused.
    mock.state
        .faults()
        .refuse_paths_containing_with_401(Some("/_nodes/os"));
    let snap = fetch_snapshot(&mock.client(), &any_auth())
        .await
        .expect("snapshot");
    assert_eq!(snap.nodes.len(), 4);
    let w = nodes_window(&snap, &WindowQuery::default()).expect("window");
    assert!(w.rows.iter().all(|r| r.cpu_count.is_none()));
    assert!(w.rows.iter().all(|r| r.heap_max_bytes.is_some()));
}

#[tokio::test]
async fn grid_role_filter_matches_the_mock_dataset() {
    use ap_api::{GridData, GridQuery};
    let mock = start_mock(2000, 20, None).await;
    let snap = fetch_snapshot(&mock.client(), &any_auth())
        .await
        .expect("snapshot");
    let c = &*mock.cluster;
    let mut warm: Vec<&str> = c
        .nodes
        .iter()
        .filter(|n| n.roles.contains('w'))
        .map(|n| n.name.as_str())
        .collect();
    warm.sort_unstable_by_key(|n| n.to_lowercase());
    assert!(!warm.is_empty(), "the mock has warm nodes");
    let q = |show: bool| GridQuery {
        role: Some("warm".into()),
        bucket: Some(1000),
        show_empty_rows: Some(show),
        ..GridQuery::default()
    };
    let hidden = ap_es::grid(&snap, &q(false)).expect("grid");
    let full = ap_es::grid(&snap, &q(true)).expect("grid");
    // columns: the warm nodes by name plus the unassigned column, with and without hidden rows
    let expect: Vec<Option<&str>> = warm
        .iter()
        .map(|n| Some(*n))
        .chain(std::iter::once(None))
        .collect();
    for g in [&hidden, &full] {
        let got: Vec<Option<&str>> = g.cols.names.iter().map(|n| n.as_deref()).collect();
        assert_eq!(got, expect);
        assert_eq!(g.cols.total as usize, warm.len() + 1);
    }
    assert_eq!(full.matched, 2000);
    assert!(
        hidden.matched < full.matched,
        "most indices have no warm shard"
    );
    // the shards counted are the same either way: hidden rows have nothing in these columns
    let total = |g: &ap_api::GridResponse| match &g.data {
        GridData::Aggregate { tiles, .. } => tiles.chunks(7).map(|t| u64::from(t[2])).sum::<u64>(),
        GridData::Slice { .. } => panic!("aggregate expected"),
    };
    assert_eq!(total(&hidden), total(&full));
    // and equal to the shards of the mock on warm nodes (or unassigned) of open indices
    let on_warm = c
        .shards
        .iter()
        .filter(|s| {
            s.state == ShardState::Unassigned
                || warm.contains(&c.nodes[s.node as usize].name.as_str())
        })
        .count() as u64;
    assert_eq!(total(&full), on_warm);
    // every row of a slice with hidden rows has a cell
    let slice = ap_es::grid(
        &snap,
        &GridQuery {
            bucket: None,
            limit: Some(200),
            ..q(false)
        },
    )
    .expect("slice");
    match &slice.data {
        GridData::Slice { rows, cells } => {
            let mut seen = vec![false; rows.len()];
            for cell in cells.chunks(3) {
                seen[cell[0] as usize] = true;
            }
            assert!(seen.iter().all(|s| *s), "no empty row among {}", rows.len());
        }
        GridData::Aggregate { .. } => panic!("slice expected"),
    }
}

#[tokio::test]
async fn in_flight_cap_of_one_still_works() {
    let mock = start_mock(300, 6, None).await;
    let client = mock.client_with(ap_es::ClientOptions {
        max_inflight: 1,
        ..Default::default()
    });
    let snap = fetch_snapshot(&client, &any_auth())
        .await
        .expect("snapshot");
    assert_eq!(snap.indices.len(), 300);
}

#[tokio::test]
async fn background_work_leaves_a_slot_for_the_other_requests() {
    let mock = start_mock(50, 3, None).await;
    let client = mock.client_with(ap_es::ClientOptions {
        max_inflight: 2,
        ..Default::default()
    });
    let auth = any_auth();
    // Three slow requests of background work: they take one slot after the other...
    let background: Vec<_> = (0..3)
        .map(|_| {
            let client = client.for_background();
            let auth = auth.clone();
            tokio::spawn(async move { client.get_raw(&auth, "/_ap_mock/slow/1000").await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // ...so an ordinary request does not have to wait for one of them to finish.
    let started = Instant::now();
    client
        .get_raw(&auth, "/_ap_mock/slow/0")
        .await
        .expect("ordinary request");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "waited {:?} for a slot",
        started.elapsed()
    );
    for task in background {
        task.await.expect("task").expect("background request");
    }
    // The cap of two was never exceeded.
    assert!(mock.state.faults().max_in_flight() <= 2);
}

#[tokio::test]
async fn nodes_window_filters_by_role() {
    let mock = start_mock(300, 100, None).await;
    let snap = fetch_snapshot(&mock.client(), &any_auth())
        .await
        .expect("snapshot");
    let nodes = &mock.cluster.nodes;
    let ask = |role: &str, mode: &str| {
        let w = nodes_window(
            &snap,
            &WindowQuery {
                role: Some(role.into()),
                role_mode: Some(mode.into()),
                limit: Some(500),
                ..WindowQuery::default()
            },
        )
        .expect("window");
        assert_eq!(w.total, 100);
        assert_eq!(w.matched as usize, w.rows.len());
        let mut names: Vec<String> = w.rows.into_iter().map(|r| r.name).collect();
        names.sort();
        names
    };
    let expect = |f: &dyn Fn(&str) -> bool| {
        let mut names: Vec<String> = nodes
            .iter()
            .filter(|n| f(n.roles))
            .map(|n| n.name.clone())
            .collect();
        names.sort();
        names
    };
    let work = |r: &str| r.chars().any(|c| "dfhicmlstw".contains(c));

    assert_eq!(ask("hot", "or"), expect(&|r| r.contains('h')));
    assert_eq!(ask("warm", "or"), expect(&|r| r.contains('w')));
    assert_eq!(ask("cold", "or"), expect(&|r| r.contains('c')));
    assert_eq!(ask("coordinating", "or"), expect(&|r| !work(r)));
    assert_eq!(
        ask("hot,master", "or"),
        expect(&|r| r.contains('h') || r.contains('m'))
    );
    assert_eq!(
        ask("warm,cold", "and"),
        expect(&|r| r.contains('w') && r.contains('c'))
    );
    assert_eq!(ask("hot,master", "and"), Vec::<String>::new());
    assert_eq!(
        ask("remote,ingest", "and"),
        expect(&|r| r.contains('r') && r.contains('i'))
    );
    assert!(!ask("coordinating", "or").is_empty());
    assert!(!ask("remote,ingest", "and").is_empty());
}

// ---- accounts with partial rights (ARCHITECTURE 5.24) ----

#[tokio::test]
async fn a_refused_source_is_recorded_and_the_rest_is_kept() {
    let mock = start_mock(200, 6, None).await;
    mock.state
        .faults()
        .refuse_paths_containing_with_401(Some("/_cat/nodes"));
    let snap = fetch_snapshot(&mock.client(), &any_auth())
        .await
        .expect("a partial snapshot, not an error");
    assert_eq!(snap.limits.unavailable.len(), 1);
    let u = &snap.limits.unavailable[0];
    assert_eq!(
        (u.source.as_str(), u.status, u.path.as_str()),
        ("nodes", 401, "/_cat/nodes")
    );
    assert_eq!(snap.limits.derived, ["nodes"]);
    assert_eq!(snap.indices.len(), 200);
    assert!(!snap.nodes.is_empty(), "named from the shard list");
    assert_eq!(
        snap.health.number_of_nodes, 6,
        "the health is the cluster's own"
    );
}

#[tokio::test]
async fn every_source_refused_is_a_snapshot_when_get_root_works() {
    let mock = start_mock(100, 4, None).await;
    mock.state.restrict().restrict_all_cluster();
    // native: GET / is refused too, `_security/_authenticate` still works
    let snap = fetch_snapshot(&mock.client(), &any_auth())
        .await
        .expect("an account that only authenticates is valid");
    assert_eq!(snap.limits.unavailable.len(), 4);
    assert_eq!(
        (snap.indices.len(), snap.nodes.len(), snap.shards.len()),
        (0, 0, 0)
    );
    // ReadonlyREST: GET / stays allowed and names the cluster
    let mock = start_mock(100, 4, None).await;
    mock.state
        .restrict()
        .set_style(ap_mockes::server::Style::Ror159);
    mock.state.restrict().restrict_all_cluster();
    let snap = fetch_snapshot(&mock.client(), &any_auth())
        .await
        .expect("snapshot");
    assert_eq!(snap.limits.unavailable.len(), 4);
    assert!(snap.limits.unavailable.iter().all(|u| u.status == 401));
    assert!(!snap.es_version.is_empty(), "GET / answered");
}

#[tokio::test]
async fn bad_credentials_are_never_a_partial_snapshot() {
    let mock = start_mock(100, 4, Some(("elastic", "changeme"))).await;
    let err = fetch_snapshot(&mock.client(), &BasicAuth::new("elastic", "nope"))
        .await
        .expect_err("401");
    assert!(matches!(err, EsError::Unauthorized(_)), "{err:?}");
    // an account whose every request is rejected stays an error as well
    let mock = start_mock(100, 4, None).await;
    mock.state.faults().set_reject_auth(true);
    assert!(fetch_snapshot(&mock.client(), &any_auth()).await.is_err());
}

#[tokio::test]
async fn an_outage_fails_the_refresh_even_when_another_source_was_refused() {
    let mock = start_mock(100, 4, None).await;
    mock.state
        .faults()
        .refuse_paths_containing_with_401(Some("/_cat/nodes"));
    let client = ap_es::EsClient::new(
        &ap_es::EsTarget {
            base_url: "http://127.0.0.1:1".into(),
            insecure: false,
            ca_pem: None,
            client_identity: None,
        },
        ap_es::ClientOptions::default(),
    )
    .unwrap();
    let err = fetch_snapshot(&client, &any_auth())
        .await
        .expect_err("down");
    assert!(matches!(err, EsError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn the_cache_keeps_a_partial_snapshot_per_user_key() {
    let mock = start_mock(100, 4, None).await;
    mock.state
        .restrict()
        .set_cluster_privileges(Some(&["monitor"]));
    mock.state
        .restrict()
        .set_visible_prefixes(Some(&["logs-app-"]));
    let settings = CacheSettings::default();
    let alice = ClusterCache::new(mock.client(), settings.clone());
    let a = alice.get(&any_auth()).await.expect("alice");
    assert!(a.indices.len() < 100 && !a.limits.is_empty());
    // another user's cache fetches under its own identity, after the restriction is gone
    mock.state.restrict().set_cluster_privileges(None);
    mock.state.restrict().set_visible_prefixes(None);
    let bob = ClusterCache::new(mock.client(), settings);
    let b = bob.get(&any_auth()).await.expect("bob");
    assert_eq!(b.indices.len(), 100);
    assert!(b.limits.is_empty());
    assert!(alice.current().is_some_and(|s| !s.limits.is_empty()));
}
