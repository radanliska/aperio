//! Measures the policy list with the size of the indices that use each policy against a running
//! mock or cluster: the fetch and parse of the list (with the index names kept as hashes), the
//! one-off join with the cluster snapshot, and a window cut with and without the sizes.
//!
//! ```text
//! cargo run --release -p ap-mockes -- --ilm-managed 20000 &
//! cargo run --release -p ap-es --example bench_ilm_usage -- http://127.0.0.1:9200
//! ```

use std::time::{Duration, Instant};

use ap_api::IlmPolicyQuery;
use ap_es::ilm::fetch_policies;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget, fetch_snapshot};

fn ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1000.0)
}

#[tokio::main]
async fn main() {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:9200".to_owned());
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
    let snap = fetch_snapshot(&client, &auth).await.expect("snapshot");
    println!(
        "snapshot: {} indices, {}",
        snap.indices.len(),
        ms(t.elapsed())
    );

    let t = Instant::now();
    let table = fetch_policies(&client, &auth).await.expect("policies");
    let in_use: u64 = table
        .rows()
        .iter()
        .map(|r| u64::from(r.in_use_indices))
        .sum();
    println!(
        "fetch_policies: {} policies, {} indices in use, {}",
        table.len(),
        in_use,
        ms(t.elapsed())
    );

    let t = Instant::now();
    let sizes = table.data_bytes(&snap);
    let first = t.elapsed();
    let total: u64 = sizes.iter().sum();
    println!(
        "data_bytes, first call (hash join): {} ({} bytes in all)",
        ms(first),
        total
    );
    let t = Instant::now();
    let _ = table.data_bytes(&snap);
    println!("data_bytes, again: {}", ms(t.elapsed()));

    let plain = IlmPolicyQuery::default();
    let sorted = IlmPolicyQuery {
        sort: Some("data".into()),
        dir: Some("desc".into()),
        ..Default::default()
    };
    let median = |f: &dyn Fn()| {
        let mut v: Vec<Duration> = (0..50)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed()
            })
            .collect();
        v.sort();
        v[25]
    };
    println!(
        "window without sizes (median of 50): {}",
        ms(median(&|| {
            let _ = table.window(&plain);
        }))
    );
    println!(
        "window sorted by data (median of 50): {}",
        ms(median(&|| {
            let _ = table.window_with(&sorted, Some(sizes));
        }))
    );
}
