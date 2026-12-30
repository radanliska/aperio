//! Measures snapshot refresh and window queries against a running mock (or any ES).
//!
//! ```text
//! cargo run --release -p ap-mockes -- --listen 127.0.0.1:9200        # 50k indices, 200 nodes
//! cargo build --release -p ap-es --example bench
//! /usr/bin/time -l target/release/examples/bench [http://127.0.0.1:9200] [runs] [hold-secs]
//! ```
//!
//! The runtime is single-threaded on purpose: any CPU work on it shows up as a gap of the ticker.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_api::WindowQuery;
use ap_es::{
    BasicAuth, ClientOptions, EsClient, EsTarget, IndexSort, NodeSort, SortDir, fetch_snapshot,
    indices_window, nodes_window, summary,
};

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map_or(f64::NAN, |kb| kb / 1024.0)
}

fn time<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let t = Instant::now();
    let v = f();
    (v, t.elapsed())
}

fn ms(d: Duration) -> String {
    format!("{:.3} ms", d.as_secs_f64() * 1000.0)
}

/// Median of `n` runs.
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

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let url = args
        .next()
        .unwrap_or_else(|| "http://127.0.0.1:9200".to_owned());
    let runs: usize = args.next().and_then(|r| r.parse().ok()).unwrap_or(5);
    let client = EsClient::new(
        &EsTarget {
            base_url: url.clone(),
            insecure: true,
            ca_pem: None,
            client_identity: None,
        },
        ClientOptions::default(),
    )
    .expect("client");
    let auth = BasicAuth::new("elastic", "changeme");

    println!("target {url}, rss at start {:.1} MB", rss_mb());

    // A ticker that wants to run every millisecond; its worst gap shows runtime stalls.
    let max_gap_us = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ticker = {
        let (gap, stop) = (Arc::clone(&max_gap_us), Arc::clone(&stop));
        tokio::spawn(async move {
            let mut last = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(1)).await;
                let now = Instant::now();
                gap.fetch_max((now - last).as_micros() as u64, Ordering::Relaxed);
                last = now;
            }
        })
    };

    // ---- refresh
    let mut snap = None;
    let mut times = Vec::new();
    for i in 0..runs {
        max_gap_us.store(0, Ordering::Relaxed);
        let t = Instant::now();
        let s = fetch_snapshot(&client, &auth).await.expect("snapshot");
        let d = t.elapsed();
        println!(
            "refresh #{i}: {}  (ticker max gap {:.1} ms, rss {:.1} MB)",
            ms(d),
            max_gap_us.load(Ordering::Relaxed) as f64 / 1000.0,
            rss_mb()
        );
        times.push(d);
        snap = Some(s); // the previous snapshot is dropped here, like a cache swap
    }
    let snap = snap.expect("at least one run");
    times.sort();
    println!(
        "refresh median {} min {} max {}",
        ms(times[times.len() / 2]),
        ms(times[0]),
        ms(times[times.len() - 1])
    );
    stop.store(true, Ordering::Relaxed);
    let _ = ticker.await;

    // ---- size
    let (i, n, s) = (
        snap.indices.heap_bytes(),
        snap.nodes.heap_bytes(),
        snap.shards.heap_bytes(),
    );
    println!(
        "snapshot: {} indices, {} shards, {} nodes; approx {:.1} MB (indices {:.1}, shards {:.1}, nodes {:.2}); rss now {:.1} MB",
        snap.indices.len(),
        snap.shards.len(),
        snap.nodes.len(),
        snap.approx_bytes() as f64 / 1e6,
        i as f64 / 1e6,
        s as f64 / 1e6,
        n as f64 / 1e6,
        rss_mb()
    );

    println!(
        "text filter strings: indices {:.1} MB ({} rows), nodes {:.3} MB ({} rows)",
        snap.indices.search_text().heap_bytes() as f64 / 1e6,
        snap.indices.search_text().len(),
        snap.nodes.search_text().heap_bytes() as f64 / 1e6,
        snap.nodes.search_text().len()
    );

    // ---- CPU cost of decoding and parsing alone (bodies fetched once, parsed on this thread)
    {
        use ap_es::snapshot::{HEALTH_PATH, INDICES_PATH, NODES_PATH, SHARDS_PATH};
        let get = |p: &'static str| client.get_bytes(&auth, p);
        let (i, s, n, h) = (
            get(INDICES_PATH).await.expect("indices"),
            get(SHARDS_PATH).await.expect("shards"),
            get(NODES_PATH).await.expect("nodes"),
            get(HEALTH_PATH).await.expect("health"),
        );
        println!(
            "bodies: indices {:.1} MB, shards {:.1} MB, nodes {:.2} MB",
            i.len() as f64 / 1e6,
            s.len() as f64 / 1e6,
            n.len() as f64 / 1e6
        );
        let d = median(3, || {
            let _ = ap_es::ClusterSnapshot::from_bodies(&i, &s, &n, &h, false, 0).expect("parse");
        });
        println!("parse + assemble, one thread    {}", ms(d));
    }

    // ---- queries
    let q = WindowQuery::default;
    let (_, d) = time(|| summary(&snap, 10_000));
    println!("summary                         {}", ms(d));
    let (w, d) = time(|| indices_window(&snap, &q()).expect("w"));
    println!(
        "indices first page, name asc    {} (cold, {} rows of {})",
        ms(d),
        w.rows.len(),
        w.total
    );
    println!(
        "indices first page, name asc    {} (warm median)",
        ms(median(50, || {
            let _ = indices_window(&snap, &q());
        }))
    );

    let store_desc = WindowQuery {
        sort: Some("store".into()),
        dir: Some("desc".into()),
        ..q()
    };
    let (_, d) = time(|| indices_window(&snap, &store_desc).expect("w"));
    println!(
        "indices sort store desc         {} (cold: builds the permutation)",
        ms(d)
    );
    println!(
        "indices sort store desc         {} (warm median)",
        ms(median(50, || {
            let _ = indices_window(&snap, &store_desc);
        }))
    );
    let deep = WindowQuery {
        offset: Some(40_000),
        ..store_desc.clone()
    };
    println!(
        "indices store desc offset 40k   {} (warm median)",
        ms(median(50, || {
            let _ = indices_window(&snap, &deep);
        }))
    );

    let sub = WindowQuery {
        q: Some("NGINX".into()),
        ..q()
    };
    let (w, d) = time(|| indices_window(&snap, &sub).expect("w"));
    println!(
        "indices q=NGINX (substring)     {} (first call, matched {})",
        ms(d),
        w.matched
    );
    println!(
        "indices q=NGINX (substring)     {} (median)",
        ms(median(50, || {
            let _ = indices_window(&snap, &sub);
        }))
    );
    let glob = WindowQuery {
        q: Some("logs-*-2026.10.*".into()),
        ..q()
    };
    let (w, d) = time(|| indices_window(&snap, &glob).expect("w"));
    println!(
        "indices q=logs-*-2026.10.* glob {} (first call, matched {})",
        ms(d),
        w.matched
    );
    println!(
        "indices q=logs-*-2026.10.* glob {} (median)",
        ms(median(50, || {
            let _ = indices_window(&snap, &glob);
        }))
    );
    let combo = WindowQuery {
        q: Some("metrics".into()),
        health: Some("red,yellow".into()),
        status: Some("open".into()),
        sort: Some("docs".into()),
        dir: Some("desc".into()),
        ..q()
    };
    let (w, d) = time(|| indices_window(&snap, &combo).expect("w"));
    println!(
        "indices q+health+status+sort    {} (first call, matched {})",
        ms(d),
        w.matched
    );
    println!(
        "indices q+health+status+sort    {} (median)",
        ms(median(50, || {
            let _ = indices_window(&snap, &combo);
        }))
    );

    let (nw, d) = time(|| nodes_window(&snap, &q()).expect("w"));
    println!(
        "nodes first page                {} (cold, {} rows of {})",
        ms(d),
        nw.rows.len(),
        nw.total
    );
    println!(
        "nodes first page                {} (warm median)",
        ms(median(50, || {
            let _ = nodes_window(&snap, &q());
        }))
    );
    let nheap = WindowQuery {
        sort: Some("heap".into()),
        dir: Some("desc".into()),
        ..q()
    };
    println!(
        "nodes sort heap desc            {} (warm median)",
        ms(median(50, || {
            let _ = nodes_window(&snap, &nheap);
        }))
    );
    let wm = ap_es::watermarks::defaults(None);
    let nmark = WindowQuery {
        sort: Some("watermark".into()),
        dir: Some("asc".into()),
        ..q()
    };
    println!(
        "nodes sort watermark + marks    {} (median, rows carry disk_marks)",
        ms(median(50, || {
            let _ = ap_es::nodes_window_with(&snap, &nmark, Some(&wm));
        }))
    );

    // Cold cost of every permutation of a fresh snapshot (what a lazy design defers).
    let fresh = fetch_snapshot(&client, &auth).await.expect("snapshot");
    let (_, all) = time(|| {
        for f in IndexSort::ALL {
            for d in [SortDir::Asc, SortDir::Desc] {
                let _ = fresh.indices.sorted(f, d);
            }
        }
        for f in NodeSort::ALL {
            for d in [SortDir::Asc, SortDir::Desc] {
                let _ = fresh.nodes.sorted(f, d);
            }
        }
    });
    println!(
        "all index+node permutations cold {} ; snapshot with them {:.1} MB",
        ms(all),
        fresh.approx_bytes() as f64 / 1e6
    );
    println!("rss at end {:.1} MB", rss_mb());
    if let Some(secs) = args.next().and_then(|s| s.parse::<u64>().ok()) {
        println!("holding for {secs} s (pid {})", std::process::id());
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
}
