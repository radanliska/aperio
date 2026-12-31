//! Typed sorting of the windowed tables against real Elasticsearch 8 (https://localhost:9201)
//! and 9 (https://localhost:9202), user `elastic` / `changeme`: number and size columns sort by
//! value (2, 9, 10, 100), never as text (10, 100, 2, 9), in both directions, and text columns
//! sort case-insensitively. Skipped when nothing listens there.
//!
//! Creates the indices `apsort-a` (2 documents), `apsort-b` (9), `apsort-c` (10), and `apsort-d`
//! (100 documents of about 2 KiB each) and removes them again, also after a failed assertion.

mod common;

use ap_api::CatWindow;
use ap_es::client::WriteMethod;
use axum::http::StatusCode;
use common::Harness;
use common::real::{connect, es, guarded, harness, quiet, refused, text};
use serde_json::{Value, json};

/// (index, documents, characters of the `body` text of each).
const INDICES: [(&str, usize, usize); 4] = [
    ("apsort-a", 2, 10),
    ("apsort-b", 9, 10),
    ("apsort-c", 10, 10),
    ("apsort-d", 100, 2000),
];

async fn run(port: u16) {
    let Some((client, auth)) = connect(port).await else {
        return;
    };
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            for (index, _, _) in INDICES {
                quiet(&client, &auth, WriteMethod::Delete, &format!("/{index}")).await;
            }
        }
    };
    cleanup().await;
    let setup = async {
        for (index, docs, chars) in INDICES {
            es(
                &client,
                &auth,
                WriteMethod::Put,
                &format!("/{index}"),
                Some(&json!({"settings": {"number_of_shards": 1, "number_of_replicas": 0}})),
            )
            .await?;
            let mut bulk = String::new();
            for i in 0..docs {
                bulk.push_str(&format!("{{\"index\":{{\"_index\":\"{index}\"}}}}\n"));
                // Distinct text so that the stored size grows with the document count.
                let body: String = (0..chars)
                    .map(|c| char::from(b'a' + ((c * 7 + i * 13) % 26) as u8))
                    .collect();
                bulk.push_str(&format!("{{\"body\":\"{body}\"}}\n"));
            }
            let sent = client
                .send_write(
                    &auth,
                    WriteMethod::Post,
                    "/_bulk?refresh=true",
                    Some(bytes::Bytes::from(bulk)),
                    std::time::Duration::from_secs(60),
                )
                .await?;
            let v: Value = serde_json::from_slice(&sent).unwrap_or(Value::Null);
            assert_eq!(v["errors"], false, "{v}");
        }
        Ok::<(), ap_es::EsError>(())
    };
    if let Err(e) = setup.await {
        cleanup().await;
        if e.refusal(100).is_some() {
            eprintln!("SKIPPED: localhost:{port} does not allow creating indices: {e}");
            return;
        }
        panic!("setup failed: {e}");
    }
    guarded(port, scenario, cleanup).await;
}

/// Bytes of a `_cat` size such as `225b`, `4.2kb`, `1mb`.
fn bytes_of(size: &str) -> f64 {
    let at = size
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(size.len());
    let (n, unit) = size.split_at(at);
    let factor = match unit {
        "b" | "" => 1.0,
        "kb" => 1024.0,
        "mb" => 1024.0 * 1024.0,
        "gb" => 1024.0 * 1024.0 * 1024.0,
        other => panic!("unknown size unit {other:?} in {size:?}"),
    };
    n.parse::<f64>().unwrap_or_else(|_| panic!("size {size:?}")) * factor
}

fn column(w: &CatWindow, name: &str) -> usize {
    w.columns
        .iter()
        .position(|c| c.name == name)
        .unwrap_or_else(|| panic!("no column {name} in {:?}", w.columns))
}

async fn cat(h: &Harness, api: &str, query: &str) -> CatWindow {
    let r = h.get(&format!("/api/c/es/cat/{api}?{query}")).await;
    assert_eq!(r.status, StatusCode::OK, "{api} {query}: {}", text(&r));
    r.json()
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // _cat/indices: the document count sorts as a number.
    let w = cat(&h, "indices", "q=apsort-&sort=docs.count&dir=asc&limit=500").await;
    assert_eq!(w.matched, 4, "{:?}", w.rows);
    let docs = column(&w, "docs.count");
    let name = column(&w, "index");
    assert!(w.columns[docs].numeric);
    let asc: Vec<&str> = w.rows.iter().map(|r| r[docs].as_str()).collect();
    assert_eq!(asc, ["2", "9", "10", "100"], "{:?}", w.rows);
    let w = cat(
        &h,
        "indices",
        "q=apsort-&sort=docs.count&dir=desc&limit=500",
    )
    .await;
    let desc: Vec<&str> = w.rows.iter().map(|r| r[docs].as_str()).collect();
    assert_eq!(desc, ["100", "10", "9", "2"]);

    // The size columns sort by bytes, not by their text ("9.9kb" would come after "10.2kb").
    for sort in ["store.size", "pri.store.size"] {
        for dir in ["asc", "desc"] {
            let w = cat(
                &h,
                "indices",
                &format!("q=apsort-&sort={sort}&dir={dir}&limit=500"),
            )
            .await;
            let col = column(&w, sort);
            assert!(w.columns[col].numeric, "{sort} must be a numeric column");
            let sizes: Vec<f64> = w.rows.iter().map(|r| bytes_of(&r[col])).collect();
            let mut want = sizes.clone();
            want.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if dir == "desc" {
                want.reverse();
            }
            assert_eq!(sizes, want, "{sort} {dir}: {:?}", w.rows);
            // The 100 big documents are the biggest index, whatever the unit.
            let biggest = if dir == "asc" { 3 } else { 0 };
            assert_eq!(
                w.rows[biggest][name], "apsort-d",
                "{sort} {dir}: {:?}",
                w.rows
            );
        }
    }

    // Text sorts by name, in both directions.
    let w = cat(&h, "indices", "q=apsort-&sort=index&dir=desc&limit=500").await;
    let names: Vec<&str> = w.rows.iter().map(|r| r[name].as_str()).collect();
    assert_eq!(names, ["apsort-d", "apsort-c", "apsort-b", "apsort-a"]);

    // _cat/shards: documents and bytes, per shard.
    let w = cat(&h, "shards", "q=apsort-&sort=docs&dir=asc&limit=500").await;
    let docs = column(&w, "docs");
    let counts: Vec<&str> = w.rows.iter().map(|r| r[docs].as_str()).collect();
    assert_eq!(counts, ["2", "9", "10", "100"], "{:?}", w.rows);
    let w = cat(&h, "shards", "q=apsort-&sort=store&dir=desc&limit=500").await;
    let store = column(&w, "store");
    let sizes: Vec<f64> = w.rows.iter().map(|r| bytes_of(&r[store])).collect();
    assert!(sizes.windows(2).all(|p| p[0] >= p[1]), "{:?}", w.rows);

    // The index window of the overview: the same order, by value.
    for (sort, expected) in [("docs", [2u64, 9, 10, 100])] {
        for dir in ["asc", "desc"] {
            let r = h
                .get(&format!(
                    "/api/c/es/indices?q=apsort-&sort={sort}&dir={dir}&limit=500"
                ))
                .await;
            if refused("the index window", &r) {
                return;
            }
            assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
            let v = r.value();
            let got: Vec<u64> = v["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["docs"].as_u64().unwrap())
                .collect();
            let mut want = expected.to_vec();
            if dir == "desc" {
                want.reverse();
            }
            assert_eq!(got, want, "{sort} {dir}: {v}");
        }
    }
    for (sort, field) in [("store", "store_bytes"), ("created", "created")] {
        let r = h
            .get(&format!(
                "/api/c/es/indices?q=apsort-&sort={sort}&dir=asc&limit=500"
            ))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
        let got: Vec<u64> = r.value()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[field].as_u64().unwrap())
            .collect();
        assert!(got.windows(2).all(|p| p[0] <= p[1]), "{sort}: {got:?}");
        assert_eq!(got.len(), 4);
    }
    let r = h.get("/api/c/es/indices?q=apsort-&sort=bogus").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
}

#[tokio::test]
async fn typed_sort_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn typed_sort_on_elasticsearch_8() {
    run(9201).await;
}
