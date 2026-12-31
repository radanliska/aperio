//! Measures the shard grid (slice and aggregate) and the snapshot diff on the synthetic
//! 50k-index / 200-node cluster, with an in-process mock.
//!
//! ```text
//! cargo run --release -p ap-es --example bench_stage35
//! ```

use std::io::Write as _;
use std::time::{Duration, Instant};

use ap_api::{GridQuery, OverviewQuery};
use ap_es::diff::diff;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget, fetch_snapshot};
use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState, app};

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map_or(f64::NAN, |kb| kb / 1024.0)
}

fn ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1000.0)
}

fn median(n: usize, mut f: impl FnMut()) -> Duration {
    let mut v: Vec<Duration> = (0..n)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    v.sort();
    v[v.len() / 2]
}

fn gzip_len(bytes: &[u8]) -> usize {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(bytes).expect("gzip");
    e.finish().expect("gzip").len()
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[tokio::main]
async fn main() {
    println!("rss at start {:.1} MB", rss_mb());
    let started = Instant::now();
    let cluster = tokio::task::spawn_blocking(|| {
        generate(&GenOptions {
            indices: env_usize("APERIO_BENCH_INDICES", 50_000),
            nodes: env_usize("APERIO_BENCH_NODES", 200),
            seed: 42,
            es_version: "8.15.0".to_owned(),
            shard_factor: 1,
        })
    })
    .await
    .expect("generate");
    println!(
        "generated {} indices, {} shards, {} nodes in {:.1} s",
        cluster.indices.len(),
        cluster.shards.len(),
        cluster.nodes.len(),
        started.elapsed().as_secs_f64()
    );
    let state = AppState::new(cluster, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn({
        let router = app(std::sync::Arc::clone(&state));
        async move {
            let _ = axum::serve(listener, router).await;
        }
    });
    let client = EsClient::new(
        &EsTarget {
            base_url: url,
            insecure: true,
            ca_pem: None,
            client_identity: None,
        },
        ClientOptions::default(),
    )
    .expect("client");
    let auth = BasicAuth::new("elastic", "changeme");

    let t = Instant::now();
    let a = fetch_snapshot(&client, &auth).await.expect("snapshot A");
    println!(
        "snapshot A: {} indices, {} shards, fetched and parsed in {}, ~{:.1} MB",
        a.indices.len(),
        a.shards.len(),
        ms(t.elapsed()),
        a.approx_bytes() as f64 / 1e6
    );

    // ---- grid
    println!("\n== grid (median of 15 runs, JSON bytes / gzip bytes)");
    let first = GridQuery {
        limit: Some(100),
        ..GridQuery::default()
    };
    let t = Instant::now();
    let _ = ap_es::grid(&a, &first).expect("grid");
    println!(
        "first call (builds the per-index shard lists): {}",
        ms(t.elapsed())
    );
    let cases: Vec<(&str, GridQuery)> = vec![
        ("slice 100 rows x 201 cols", first.clone()),
        (
            "slice 200 rows x 201 cols",
            GridQuery {
                limit: Some(200),
                offset: Some(20_000),
                ..GridQuery::default()
            },
        ),
        (
            "slice 200 rows, node_bucket 10 (21 cols)",
            GridQuery {
                limit: Some(200),
                node_bucket: Some(10),
                ..GridQuery::default()
            },
        ),
        (
            "slice 200 rows, filter q=logs, sort store desc",
            GridQuery {
                limit: Some(200),
                q: Some("logs".into()),
                sort: Some("store".into()),
                dir: Some("desc".into()),
                ..GridQuery::default()
            },
        ),
        (
            "aggregate K=100 (500 tiles rows) x 201 cols",
            GridQuery {
                bucket: Some(100),
                limit: Some(500),
                ..GridQuery::default()
            },
        ),
        (
            "aggregate K=250 (200 rows) x 201 cols",
            GridQuery {
                bucket: Some(250),
                ..GridQuery::default()
            },
        ),
        (
            "aggregate K=500 (100 rows), node_bucket 10 (21 cols)",
            GridQuery {
                bucket: Some(500),
                node_bucket: Some(10),
                ..GridQuery::default()
            },
        ),
        (
            "aggregate K=1000 (50 rows), node_bucket 20 (11 cols)",
            GridQuery {
                bucket: Some(1000),
                node_bucket: Some(20),
                ..GridQuery::default()
            },
        ),
        (
            "aggregate K=2000 (25 rows), node_bucket 50 (5 cols)",
            GridQuery {
                bucket: Some(2000),
                node_bucket: Some(50),
                ..GridQuery::default()
            },
        ),
    ];
    for (label, q) in cases {
        let answer = ap_es::grid(&a, &q).expect("grid");
        let json = serde_json::to_vec(&answer).expect("json");
        let compute = median(15, || {
            let _ = ap_es::grid(&a, &q).expect("grid");
        });
        let total = median(15, || {
            let g = ap_es::grid(&a, &q).expect("grid");
            let _ = serde_json::to_vec(&g).expect("json");
        });
        println!(
            "{label:<58} compute {:>9}  +serialize {:>9}  {:>8} B / {:>7} B gz",
            ms(compute),
            ms(total),
            json.len(),
            gzip_len(&json)
        );
    }

    // ---- overview (Cerebro-style page)
    println!("\n== overview (median of 15 runs, JSON bytes / gzip bytes)");
    let page = |limit, offset, q: Option<&str>, sort: Option<&str>| OverviewQuery {
        limit: Some(limit),
        offset: Some(offset),
        q: q.map(str::to_owned),
        sort: sort.map(str::to_owned),
        dir: sort.map(|_| "desc".to_owned()),
        ..OverviewQuery::default()
    };
    let cases = vec![
        ("page of 20 indices, first page", page(20, 0, None, None)),
        (
            "page of 40 indices, offset 20000",
            page(40, 20_000, None, None),
        ),
        (
            "page of 60 indices, offset 40000",
            page(60, 40_000, None, None),
        ),
        (
            "page of 40, filter q=logs, sort store desc",
            page(40, 0, Some("logs"), Some("store")),
        ),
        (
            "page of 40, sort docs desc",
            page(40, 0, None, Some("docs")),
        ),
    ];
    for (label, q) in cases {
        let answer = ap_es::overview(&a, &q).expect("overview");
        let json = serde_json::to_vec(&answer).expect("json");
        let compute = median(15, || {
            let _ = ap_es::overview(&a, &q).expect("overview");
        });
        let total = median(15, || {
            let g = ap_es::overview(&a, &q).expect("overview");
            let _ = serde_json::to_vec(&g).expect("json");
        });
        println!(
            "{label:<46} compute {:>9}  +serialize {:>9}  {:>8} B / {:>7} B gz  ({} shards)",
            ms(compute),
            ms(total),
            json.len(),
            gzip_len(&json),
            answer.shards.len()
        );
    }

    // ---- diff
    println!("\n== diff");
    let rss_before = rss_mb();
    // A snapshot of the unchanged cluster: the steady state of a quiet cluster.
    let quiet = fetch_snapshot(&client, &auth).await.expect("quiet");
    let t = Instant::now();
    let d = diff(&a, &quiet, 500);
    println!(
        "quiet cluster, cold (signatures of both snapshots computed): {} -> {} events, changed {:?}",
        ms(t.elapsed()),
        d.events.len(),
        d.changed
    );
    let steady = median(15, || {
        let _ = diff(&quiet, &quiet, 500);
    });
    println!(
        "quiet cluster, steady state (signatures cached):        {}",
        ms(steady)
    );

    // A busy period: 2000 indices deleted, 2000 created, 500 primaries lost, 150 relocations
    // started, one node gone.
    let t = Instant::now();
    state.mutate(|c| {
        let mut mask = vec![false; c.indices.len()];
        for i in (0..c.indices.len()).step_by(25) {
            mask[i] = true;
        }
        c.delete_indices(&mask);
        for i in 0..2000 {
            c.add_index(&format!("storm-{i:05}"), 2, 1);
        }
        let names: Vec<String> = c
            .indices
            .iter()
            .enumerate()
            .filter(|(i, x)| i % 97 == 3 && !x.closed && x.health.is_some())
            .map(|(_, x)| x.name.clone())
            .take(500)
            .collect();
        for n in &names {
            let _ = c.unassign_shard(n, 0, true);
        }
        let mut started = 0;
        for i in (0..c.indices.len() as u32).step_by(331) {
            let r = c.index_shards(i);
            if r.is_empty() {
                continue;
            }
            let s = c.shards[r.start];
            if s.node == u32::MAX {
                continue;
            }
            let from = c.nodes[s.node as usize].name.clone();
            let name = c.indices[i as usize].name.clone();
            let free = (0..c.nodes.len() as u32).find(|&n| {
                c.nodes[n as usize].is_data() && c.index_shards(i).all(|p| c.shards[p].node != n)
            });
            if let Some(n) = free {
                let to = c.nodes[n as usize].name.clone();
                if c.start_relocation(&name, s.shard, &from, &to).is_ok() {
                    started += 1;
                }
            }
        }
        let victim = c.nodes[17].name.clone();
        c.remove_node(&victim).expect("remove");
        println!(
            "mutated the mock ({started} relocations started) in {}",
            ms(t.elapsed())
        );
    });
    let b = fetch_snapshot(&client, &auth).await.expect("snapshot B");
    let t = Instant::now();
    let d = diff(&a, &b, 500);
    let cold = t.elapsed();
    println!(
        "busy: {} -> {} events (+ omitted {:?}), changed {:?}",
        ms(cold),
        d.events.len(),
        d.omitted
            .iter()
            .map(|o| format!("{}:{}", o.kind, o.count))
            .collect::<Vec<_>>(),
        d.changed
    );
    let warm = median(9, || {
        let _ = diff(&a, &b, 500);
    });
    println!("busy, signatures cached: {}", ms(warm));
    let json = serde_json::to_vec(&d.events).expect("json");
    println!(
        "serialized events of that diff: {} B ({} B gz)",
        json.len(),
        gzip_len(&json)
    );
    println!(
        "\nrss before diffs {:.1} MB, now {:.1} MB (two snapshots of ~{:.0} MB each plus the mock dataset)",
        rss_before,
        rss_mb(),
        a.approx_bytes() as f64 / 1e6
    );
}
