//! Tests against real Elasticsearch 8 (https://localhost:9201) and 9 (https://localhost:9202),
//! user `elastic` / `changeme`, self-signed certificates. Skipped when nothing listens there.

use std::time::Duration;

use ap_api::WindowQuery;
use ap_es::{
    BasicAuth, ClientOptions, EsClient, EsError, EsTarget, fetch_snapshot, indices_window,
    nodes_window, summary,
};

async fn reachable(port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await,
        Ok(Ok(_))
    )
}

fn client(port: u16, insecure: bool) -> EsClient {
    EsClient::new(
        &EsTarget {
            base_url: format!("https://localhost:{port}"),
            insecure,
            ca_pem: None,
            client_identity: None,
        },
        ClientOptions::default(),
    )
    .expect("client")
}

async fn check(port: u16, major: &str) {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let auth = BasicAuth::new("elastic", "changeme");
    let c = client(port, true);
    let mut snap = match fetch_snapshot(&c, &auth).await {
        Ok(s) => s,
        Err(EsError::Unauthorized(_)) => {
            eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
            return;
        }
        Err(e) => panic!("snapshot from localhost:{port}: {e}"),
    };
    // Right after a node (re)start `_cat/nodes` can report empty capacity columns for a few
    // seconds; wait for them instead of failing on the first, still incomplete answer.
    for _ in 0..15 {
        let complete = (0..snap.nodes.len()).all(|i| {
            let r = snap.nodes.row(i);
            r.heap_max_bytes.is_some_and(|b| b > 0)
                && r.ram_max_bytes.is_some_and(|b| b > 0)
                && r.disk_total_bytes.is_some_and(|b| b > 0)
        });
        if complete {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        snap = fetch_snapshot(&c, &auth)
            .await
            .unwrap_or_else(|e| panic!("snapshot from localhost:{port}: {e}"));
    }
    assert!(snap.insecure);
    assert!(!snap.cluster_name.is_empty());
    assert!(
        snap.es_version.starts_with(major),
        "version {}",
        snap.es_version
    );
    assert!(!snap.nodes.is_empty());
    // Capacities come from `_cat/nodes`, the processor count from `GET _nodes/os`.
    for i in 0..snap.nodes.len() {
        let r = snap.nodes.row(i);
        let name = &r.name;
        assert!(r.heap_max_bytes.is_some_and(|b| b > 0), "{name}: heap max");
        assert!(r.heap_used_bytes.is_some(), "{name}: heap used");
        assert!(r.ram_max_bytes.is_some_and(|b| b > 0), "{name}: ram max");
        assert!(r.ram_used_bytes.is_some(), "{name}: ram used");
        assert!(
            r.disk_total_bytes.is_some_and(|b| b > 0),
            "{name}: disk total"
        );
        assert!(r.disk_used_bytes <= r.disk_total_bytes, "{name}: disk used");
        assert!(r.cpu_count.is_some_and(|c| c > 0), "{name}: processors");
    }
    // `_cat/indices` must list the hidden indices that `_cat/shards` shows.
    assert!(
        snap.shards
            .index
            .iter()
            .all(|&i| i != ap_es::tables::NONE_ID)
    );
    assert!(["green", "yellow", "red"].contains(&snap.health.status.as_str()));
    let sum = summary(&snap, 10_000);
    assert_eq!(sum.counts.nodes as usize, snap.nodes.len());
    assert_eq!(sum.counts.indices as usize, snap.indices.len());
    // Data sizes: the sums of the per-index sizes (closed indices have none), replicas included in
    // the total, so the total can never be smaller than the primaries.
    let (mut pri_sum, mut tot_sum) = (0u64, 0u64);
    for i in 0..snap.indices.len() {
        pri_sum += snap.indices.pri_store_of(i).unwrap_or(0);
        tot_sum += snap.indices.store_of(i).unwrap_or(0);
    }
    assert_eq!(
        (sum.store_bytes_primaries, sum.store_bytes_total),
        (pri_sum, tot_sum)
    );
    assert!(sum.store_bytes_total >= sum.store_bytes_primaries);
    let w = indices_window(&snap, &WindowQuery::default()).expect("indices");
    assert_eq!(w.total as usize, snap.indices.len());
    let n = nodes_window(&snap, &WindowQuery::default()).expect("nodes");
    assert!(n.rows.iter().any(|r| r.master));
    // Role filter: every row of the answer has the role letters it was asked for.
    let by_role = |role: &str, mode: &str| {
        nodes_window(
            &snap,
            &WindowQuery {
                role: Some(role.into()),
                role_mode: Some(mode.into()),
                ..WindowQuery::default()
            },
        )
        .expect("role window")
    };
    let master = by_role("master", "or");
    assert!(master.matched >= 1 && master.rows.iter().all(|r| r.roles.contains('m')));
    let all = by_role(
        "master,data,ingest,coordinating,hot,warm,cold,frozen,content",
        "or",
    );
    assert!(all.matched <= n.total);
    let both = by_role("master,data", "and");
    assert!(
        both.rows
            .iter()
            .all(|r| r.roles.contains('m') && r.roles.contains('d'))
    );
    eprintln!(
        "ES {} cluster {:?}: {} indices, {} shards, {} nodes",
        snap.es_version,
        snap.cluster_name,
        snap.indices.len(),
        snap.shards.len(),
        snap.nodes.len()
    );

    // `_cat/recovery?active_only=true` is accepted by this version: the answer has no finished
    // recoveries (an idle cluster gives no rows, and then no columns either).
    let all = ap_es::cat::fetch_cat_with(&c, &auth, "recovery", None, None)
        .await
        .expect("recovery");
    let active = ap_es::cat::fetch_cat_with(&c, &auth, "recovery", Some("index,stage"), Some(true))
        .await
        .expect("recovery active_only");
    assert!(all.len() + 100 >= active.len()); // recoveries may start between the two calls
    let window = active
        .window("recovery", &ap_api::CatQuery::default())
        .expect("window");
    assert!(window.rows.iter().all(|r| r.iter().all(|c| c != "done")));
    assert_eq!(window.rows.is_empty(), window.columns.is_empty());
    // Any other API refuses the flag before a request is made.
    assert!(
        ap_es::cat::fetch_cat_with(&c, &auth, "nodes", None, Some(true))
            .await
            .is_err()
    );

    // wrong password
    let err = fetch_snapshot(&c, &BasicAuth::new("elastic", "definitely-wrong"))
        .await
        .expect_err("bad password");
    // X-Pack answers 401; ReadonlyREST 1.59 too, 1.72 answers 403 `forbidden_response` to unknown credentials.
    let rejected = match &err {
        EsError::Unauthorized(_) => true,
        EsError::Forbidden(f) => f.kind.as_deref() == Some("forbidden_response"),
        _ => false,
    };
    assert!(rejected, "{err:?}");
    assert!(!format!("{err:?}{err}").contains("definitely-wrong"));

    // certificate verification on: the self-signed cert must be rejected
    let strict = client(port, false);
    let err = strict.info(&auth).await.expect_err("self-signed must fail");
    assert!(matches!(err, EsError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn es8_snapshot_and_errors() {
    check(9201, "8.").await;
}

#[tokio::test]
async fn es9_snapshot_and_errors() {
    check(9202, "9.").await;
}

/// The ES 9 dev cluster has hot, warm, and cold tiers (es9-hot-1..4, es9-warm-1..2, es9-cold-1..2).
#[tokio::test]
async fn es9_role_filter_by_tier() {
    if !reachable(9202).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:9202");
        return;
    }
    let snap =
        match fetch_snapshot(&client(9202, true), &BasicAuth::new("elastic", "changeme")).await {
            Ok(s) => s,
            Err(_) => {
                eprintln!("SKIPPED: localhost:9202 is not usable");
                return;
            }
        };
    if snap.nodes.len() != 8 || !snap.nodes.names.get(0).starts_with("es9-") {
        eprintln!("SKIPPED: not the tiered dev cluster");
        return;
    }
    let ask = |role: &str, mode: &str| {
        let w = nodes_window(
            &snap,
            &WindowQuery {
                role: Some(role.into()),
                role_mode: Some(mode.into()),
                ..WindowQuery::default()
            },
        )
        .expect("window");
        assert_eq!(w.total, 8);
        w.rows.into_iter().map(|r| r.name).collect::<Vec<_>>()
    };
    assert_eq!(ask("warm", "or"), ["es9-warm-1", "es9-warm-2"]);
    assert_eq!(ask("cold", "or"), ["es9-cold-1", "es9-cold-2"]);
    assert_eq!(ask("hot", "or").len(), 4);
    assert_eq!(ask("hot,master", "and").len(), 4);
    assert_eq!(ask("hot,warm", "or").len(), 6);
    assert!(ask("hot,warm", "and").is_empty());
    assert!(ask("coordinating", "or").is_empty());
}

/// The density map narrowed to a tier on the ES 9 dev cluster (read-only).
#[tokio::test]
async fn es9_grid_role_filter() {
    use ap_api::{GridData, GridQuery};
    if !reachable(9202).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:9202");
        return;
    }
    let snap =
        match fetch_snapshot(&client(9202, true), &BasicAuth::new("elastic", "changeme")).await {
            Ok(s) => s,
            Err(_) => {
                eprintln!("SKIPPED: localhost:9202 is not usable");
                return;
            }
        };
    if snap.nodes.len() != 8 || !snap.nodes.names.get(0).starts_with("es9-") {
        eprintln!("SKIPPED: not the tiered dev cluster");
        return;
    }
    let q = |role: &str, show: bool| GridQuery {
        role: Some(role.into()),
        show_empty_rows: Some(show),
        ..GridQuery::default()
    };
    let cols = |g: &ap_api::GridResponse| {
        g.cols
            .names
            .iter()
            .map(|n| n.clone().unwrap_or_else(|| "<unassigned>".into()))
            .collect::<Vec<_>>()
    };
    let warm = ap_es::grid(&snap, &q("warm", false)).expect("warm");
    assert_eq!(cols(&warm), ["es9-warm-1", "es9-warm-2", "<unassigned>"]);
    let all_rows = ap_es::grid(&snap, &q("warm", true)).expect("warm, all rows");
    assert_eq!(cols(&all_rows), cols(&warm));
    // all rows stay with the switch; without it only indices with a shard there (or unassigned)
    assert_eq!(all_rows.matched, all_rows.total);
    assert!(warm.matched <= all_rows.matched);
    let GridData::Slice { rows, cells } = &warm.data else {
        panic!("slice expected")
    };
    assert_eq!(rows.len() as u32, warm.matched.min(100));
    let mut seen = vec![false; rows.len()];
    for c in cells.chunks(3) {
        seen[c[0] as usize] = true;
    }
    assert!(seen.iter().all(|s| *s), "every kept row has a cell");
    // the hot tier: four columns, bucketing applies to the narrowed list
    let hot = ap_es::grid(&snap, &q("hot", true)).expect("hot");
    assert_eq!(hot.cols.total, 5);
    let hot2 = ap_es::grid(
        &snap,
        &GridQuery {
            node_bucket: Some(2),
            ..q("hot", true)
        },
    )
    .expect("hot, 2 per column");
    assert_eq!(
        cols(&hot2),
        ["es9-hot-1", "es9-hot-3", "<unassigned>"],
        "hot-1..4 in two groups"
    );
    // nothing matches: just the unassigned column
    let none = ap_es::grid(&snap, &q("transform,frozen", false)).expect("none");
    assert_eq!(cols(&none), ["<unassigned>"]);
}
