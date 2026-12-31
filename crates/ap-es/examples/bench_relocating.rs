//! Measures the Relocating tab's data path against a running mock or cluster: download, decode,
//! and parse of the desired balance and of the active recoveries, and the window cut.
//!
//! ```text
//! cargo run --release -p ap-mockes -- --relocating 3000 --planned 4000 --user elastic --password changeme &
//! cargo run --release -p ap-es --example bench_relocating -- http://127.0.0.1:9200 elastic changeme
//! ```

use std::time::{Duration, Instant};

use ap_api::{PlannedQuery, RelocationQuery};
use ap_es::relocating::{
    ActiveQuery, PlannedWindowQuery, ShardSizes, SnapshotSizes, active_window, fetch_active,
    fetch_planned, parse_active, parse_balance, planned_from_balance, planned_window,
    relocation_set,
};
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget, fetch_snapshot};

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let url = args
        .next()
        .unwrap_or_else(|| "http://127.0.0.1:9200".to_owned());
    let (user, pass) = (args.next(), args.next());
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
    let auth = match (user, pass) {
        (Some(u), Some(p)) => BasicAuth::new(u, p),
        _ => BasicAuth::anonymous(),
    };

    let snapshot = std::sync::Arc::new(fetch_snapshot(&client, &auth).await.expect("snapshot"));

    // The desired balance, step by step (3 rounds).
    let path = "/_internal/desired_balance?filter_path=stats,cluster_info.nodes.*.node_name,routing_table.*.*.current.state,routing_table.*.*.current.primary,routing_table.*.*.current.node,routing_table.*.*.current.relocating_node,routing_table.*.*.desired.node_ids";
    for round in 1..=3 {
        let t = Instant::now();
        let raw = client.get_raw(&auth, path).await.expect("desired balance");
        let download = t.elapsed();
        let wire = raw.bytes.len();
        let gzip = raw.gzip;
        let t = Instant::now();
        let max = client.max_body_bytes();
        let body = tokio::task::spawn_blocking(move || raw.decode(max))
            .await
            .unwrap()
            .expect("decode");
        let decode = t.elapsed();
        let t = Instant::now();
        let body2 = body.clone();
        let balance = tokio::task::spawn_blocking(move || parse_balance(&body2))
            .await
            .unwrap()
            .expect("parse");
        let parse = t.elapsed();
        println!(
            "desired balance #{round}: download {} ({:.1} MB on the wire{}), decode {} ({:.1} MB), parse {} ({} shards, {} moves)",
            ms(download),
            wire as f64 / 1e6,
            if gzip { ", gzip" } else { "" },
            ms(decode),
            body.len() as f64 / 1e6,
            ms(parse),
            balance.shards,
            balance.total_moves
        );
        // The size estimate over all moves (item 14): lookup tables of the snapshot, then
        // every move's copy, then the summary per target node.
        let snap = std::sync::Arc::clone(&snapshot);
        let t = Instant::now();
        let data = tokio::task::spawn_blocking(move || {
            let sizes = SnapshotSizes::new(&snap);
            let built = t.elapsed();
            let t2 = Instant::now();
            let d = planned_from_balance(
                balance,
                &Default::default(),
                Some(&sizes as &dyn ShardSizes),
            );
            (d, built, t2.elapsed())
        })
        .await
        .unwrap();
        println!(
            "  sizing #{round}: lookups built in {}, {} moves sized and summarized in {} -> {:.2} GB, {} unknown, {} target nodes",
            ms(data.1),
            data.0.total_moves,
            ms(data.2),
            data.0.moves_bytes_total as f64 / 1e9,
            data.0.moves_unknown_size,
            data.0.target_nodes.len()
        );
    }
    let t = Instant::now();
    let data = fetch_planned(&client, &auth, Some(std::sync::Arc::clone(&snapshot)))
        .await
        .expect("planned");
    println!(
        "fetch_planned (everything, with names and sizes): {} -> {} moves of {}, {:.2} GB",
        ms(t.elapsed()),
        data.moves.len(),
        data.total_moves,
        data.moves_bytes_total as f64 / 1e9
    );
    let q = PlannedWindowQuery::parse(&PlannedQuery {
        limit: Some(100),
        sort: Some("to".to_owned()),
        ..Default::default()
    })
    .unwrap();
    let t = Instant::now();
    let w = planned_window(&data, &q);
    let json = serde_json::to_vec(&w).unwrap();
    println!(
        "planned page of 100 (sort by node): cut + serialize {}, {:.1} KB JSON",
        ms(t.elapsed()),
        json.len() as f64 / 1024.0
    );

    // Active recoveries.
    let path = "/_cat/recovery?active_only=true&format=json&bytes=b&time=ms&h=index,shard,type,stage,source_node,target_node,bytes_percent,bytes_recovered,bytes,files_percent,files_recovered,files,translog_ops_percent,time";
    let raw = client.get_raw(&auth, path).await.expect("recovery");
    let wire = raw.bytes.len();
    let body = raw.decode(client.max_body_bytes()).expect("decode");
    let t = Instant::now();
    let parsed = parse_active(&body, 0).expect("parse");
    println!(
        "recovery parse: {} ({} rows, {:.2} MB, {:.1} KB on the wire)",
        ms(t.elapsed()),
        parsed.rows.len(),
        body.len() as f64 / 1e6,
        wire as f64 / 1024.0
    );
    let active = fetch_active(&client, &auth).await.expect("active");
    let t = Instant::now();
    let set = relocation_set(&snapshot);
    println!(
        "relocation set from the snapshot: {} ({} entries)",
        ms(t.elapsed()),
        set.len()
    );
    for (label, q) in [
        ("default page", RelocationQuery::default()),
        (
            "sort by progress desc, filter",
            RelocationQuery {
                sort: Some("progress".to_owned()),
                dir: Some("desc".to_owned()),
                q: Some("logs".to_owned()),
                ..Default::default()
            },
        ),
    ] {
        let q = ActiveQuery::parse(&q).unwrap();
        let t = Instant::now();
        let w = active_window(&active, &set, &q);
        let json = serde_json::to_vec(&w).unwrap();
        println!(
            "active window ({label}): classify + sort + serialize {}, {:.1} KB JSON ({} rows, {} nodes of {})",
            ms(t.elapsed()),
            json.len() as f64 / 1024.0,
            w.rows.len(),
            w.nodes.len(),
            w.nodes_total
        );
    }
}
