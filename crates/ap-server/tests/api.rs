//! Data endpoints against an in-process ap-mockes (2000 indices, 20 nodes).

mod common;

use ap_api::{ClustersResponse, IndexWindow, NodeWindow, Summary};
use axum::http::StatusCode;
use common::{Harness, start_mock};
use serde_json::json;

async fn logged_in(extra: &str) -> Harness {
    let url = start_mock(2000, 20, None).await;
    let mut h = Harness::dev(&url, extra);
    h.login("elastic", "changeme").await;
    h
}

#[tokio::test]
async fn data_endpoints_require_a_session() {
    // A hidden cluster list: the application login is in front of everything.
    let url = start_mock(50, 3, None).await;
    let h = Harness::dev(&url, "[ui]\npublic_cluster_list = false");
    for path in [
        "/api/clusters",
        "/api/c/mock/summary",
        "/api/c/mock/indices",
        "/api/c/mock/nodes",
        "/api/c/mock/indices?offset=abc",
        "/api/c/nope/summary",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "unauthorized");
    }
    let r = h
        .post(
            "/api/connect",
            &json!({"url": "https://es.example.com:9200"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn public_cluster_list_shows_names_and_gates_login_clusters() {
    // The default: the names are public (no URLs, no CA bundle names), a `login` cluster still
    // needs the application session, an unknown cluster is a 404, the manual connection needs it.
    let url = start_mock(50, 3, None).await;
    let h = Harness::dev(&url, "");
    let r = h.get("/api/clusters").await;
    assert_eq!(r.status, StatusCode::OK);
    let body: ClustersResponse = r.json();
    assert_eq!(body.clusters.len(), 1);
    assert_eq!(body.clusters[0].name, "Mock");
    assert!(body.login_required);
    assert!(body.safeguards.ca_bundles.is_empty());
    assert!(!String::from_utf8_lossy(&r.body).contains("127.0.0.1"));
    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices",
        "/api/c/mock/events",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "unauthorized");
    }
    let r = h.get("/api/c/nope/summary").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h
        .post(
            "/api/connect",
            &json!({"url": "https://es.example.com:9200"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn clusters_list() {
    let h = logged_in("").await;
    let r = h.get("/api/clusters").await;
    assert_eq!(r.status, StatusCode::OK);
    let body: ClustersResponse = r.json();
    assert_eq!(body.clusters.len(), 1);
    assert_eq!(body.clusters[0].id, "mock");
    assert_eq!(body.clusters[0].name, "Mock");
    assert!(!body.clusters[0].insecure);
    assert!(body.safeguards.allow_custom_urls && body.safeguards.allow_insecure);
    assert!(body.safeguards.ca_bundles.is_empty());
    // No secrets: the URL is not part of the answer.
    assert!(!String::from_utf8_lossy(&r.body).contains("127.0.0.1"));

    let h = logged_in("[safeguards]\nallow_custom_urls = false\nallow_insecure = false").await;
    let body: ClustersResponse = h.get("/api/clusters").await.json();
    assert!(!body.safeguards.allow_custom_urls && !body.safeguards.allow_insecure);
}

#[tokio::test]
async fn summary_happy_path() {
    let h = logged_in("[cache]\nrefresh_interval = \"7s\"").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.header("cache-control"), Some("private, no-cache"));
    assert!(r.header("etag").unwrap().starts_with("W/\""));
    let s: Summary = r.json();
    assert_eq!(s.counts.indices, 2000);
    assert_eq!(s.counts.nodes, 20);
    assert_eq!(s.refresh_interval_ms, 7000);
    assert_eq!(s.es_version, "8.15.0");
    assert!(!s.insecure);
    assert!(["green", "yellow", "red"].contains(&s.health.status.as_str()));
    assert!(s.version >= 1);
    assert!(s.counts.shards > 0);
    assert!(s.store_bytes_primaries > 0);
    assert!(s.store_bytes_total >= s.store_bytes_primaries);
}

#[tokio::test]
async fn indices_window_params() {
    let h = logged_in("").await;
    let default: IndexWindow = h.get("/api/c/mock/indices").await.json();
    assert_eq!(default.total, 2000);
    assert_eq!(default.matched, 2000);
    assert_eq!(default.offset, 0);
    assert_eq!(default.rows.len(), 200);
    assert!(default.rows.windows(2).all(|p| p[0].name <= p[1].name));

    // Paging.
    let page: IndexWindow = h
        .get("/api/c/mock/indices?offset=200&limit=50")
        .await
        .json();
    assert_eq!(page.offset, 200);
    assert_eq!(page.rows.len(), 50);
    assert!(page.rows[0].name > default.rows[199].name);

    // The limit is capped at 500.
    let big: IndexWindow = h.get("/api/c/mock/indices?limit=100000").await.json();
    assert_eq!(big.rows.len(), 500);

    // Sorting by size, descending, nulls (closed indices) last.
    let by_store: IndexWindow = h
        .get("/api/c/mock/indices?sort=store&dir=desc&limit=100")
        .await
        .json();
    let sizes: Vec<u64> = by_store.rows.iter().filter_map(|r| r.store_bytes).collect();
    assert!(sizes.len() > 1 && sizes.windows(2).all(|p| p[0] >= p[1]));

    // q is a case-insensitive substring; the matched count reflects the filter.
    let name = default.rows[10].name.clone();
    let needle = name[1..name.len().min(8)].to_uppercase();
    let q: IndexWindow = h
        .get(&format!("/api/c/mock/indices?q={needle}&limit=500"))
        .await
        .json();
    assert!(q.matched >= 1 && q.matched <= 2000);
    assert!(
        q.rows
            .iter()
            .all(|r| r.name.to_lowercase().contains(&needle.to_lowercase()))
    );
    assert!(q.rows.iter().any(|r| r.name == name));

    // Glob over the whole name, health and status filters.
    let glob: IndexWindow = h.get("/api/c/mock/indices?q=*&limit=1").await.json();
    assert_eq!(glob.matched, 2000);
    let open: IndexWindow = h
        .get("/api/c/mock/indices?status=open&limit=500")
        .await
        .json();
    assert!(open.rows.iter().all(|r| r.status == "open"));
    let closed: IndexWindow = h
        .get("/api/c/mock/indices?status=close&limit=500")
        .await
        .json();
    assert_eq!(open.matched + closed.matched, 2000);
    let red: IndexWindow = h
        .get("/api/c/mock/indices?health=red,yellow&limit=500")
        .await
        .json();
    assert!(
        red.rows
            .iter()
            .all(|r| matches!(r.health.as_deref(), Some("red" | "yellow")))
    );

    // Unknown parameters are ignored.
    let r = h.get("/api/c/mock/indices?limit=5&frobnicate=1").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json::<IndexWindow>().rows.len(), 5);
}

#[tokio::test]
async fn bad_window_params_use_the_error_envelope() {
    let h = logged_in("").await;
    for path in [
        "/api/c/mock/indices?sort=bogus",
        "/api/c/mock/indices?dir=sideways",
        "/api/c/mock/indices?offset=abc",
        "/api/c/mock/indices?limit=-1",
        "/api/c/mock/indices?offset=99999999999",
        "/api/c/mock/nodes?sort=store",
        "/api/c/mock/nodes?limit=x",
        "/api/c/mock/nodes?role=hot,bogus",
        "/api/c/mock/nodes?role=hot&role_mode=xor",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(r.error_kind(), "bad_request", "{path}");
        assert!(
            r.value()["error"]["message"]
                .as_str()
                .is_some_and(|m| !m.is_empty())
        );
        assert_eq!(r.header("content-type"), Some("application/json"), "{path}");
        assert_eq!(r.header("cache-control"), Some("no-store"), "{path}");
        assert!(r.header("etag").is_none());
    }
}

#[tokio::test]
async fn nodes_window() {
    let h = logged_in("").await;
    let w: NodeWindow = h.get("/api/c/mock/nodes").await.json();
    assert_eq!(w.total, 20);
    assert_eq!(w.rows.len(), 20);
    assert!(w.rows.iter().any(|n| n.master));
    let w: NodeWindow = h
        .get("/api/c/mock/nodes?sort=heap&dir=desc&limit=5&offset=2")
        .await
        .json();
    assert_eq!(w.rows.len(), 5);
    assert_eq!(w.offset, 2);
    let heaps: Vec<f64> = w.rows.iter().filter_map(|n| n.heap_pct).collect();
    assert!(heaps.windows(2).all(|p| p[0] >= p[1]));
    let w: NodeWindow = h.get("/api/c/mock/nodes?sort=shards&dir=desc").await.json();
    let counts: Vec<u32> = w.rows.iter().map(|n| n.shards).collect();
    assert!(counts.windows(2).all(|p| p[0] >= p[1]));
    assert!(counts[0] > 0);
    assert!(w.rows.iter().all(|n| n.shards_primary <= n.shards));
    let first = &w.rows[0].name;
    let q: NodeWindow = h
        .get(&format!("/api/c/mock/nodes?q={}", first.to_uppercase()))
        .await
        .json();
    assert!(q.rows.iter().any(|n| &n.name == first));
}

#[tokio::test]
async fn the_text_filter_searches_every_column_of_the_tables() {
    let h = logged_in("").await;
    let all: NodeWindow = h.get("/api/c/mock/nodes?limit=500").await.json();
    assert_eq!(all.total, 20);
    // The version, an address, a zone, a role word, and two words that both have to match.
    let by_version: NodeWindow = h.get("/api/c/mock/nodes?q=8.15.0&limit=500").await.json();
    assert_eq!(by_version.matched, 20);
    let target = &all.rows[7];
    let ip: NodeWindow = h
        .get(&format!("/api/c/mock/nodes?q={}&limit=500", target.ip))
        .await
        .json();
    assert!(ip.rows.iter().any(|n| n.name == target.name));
    assert!(ip.matched < 20);
    let zone = target.zone.clone().expect("the mock nodes have a zone");
    let by_zone: NodeWindow = h
        .get(&format!("/api/c/mock/nodes?q={zone}&limit=500"))
        .await
        .json();
    let in_zone = all
        .rows
        .iter()
        .filter(|n| n.zone.as_deref() == Some(zone.as_str()))
        .count();
    assert_eq!(by_zone.matched as usize, in_zone);
    let both: NodeWindow = h
        .get(&format!(
            "/api/c/mock/nodes?q={zone}%20{}&limit=500",
            target.ip
        ))
        .await
        .json();
    assert_eq!(
        both.rows
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        [target.name.as_str()]
    );
    let hot: NodeWindow = h.get("/api/c/mock/nodes?q=data_hot&limit=500").await.json();
    let with_hot_role = all.rows.iter().filter(|n| n.roles.contains('h')).count();
    assert_eq!(hot.matched as usize, with_hot_role);
    let none: NodeWindow = h.get("/api/c/mock/nodes?q=zzzz-no-such-value").await.json();
    assert_eq!(none.matched, 0);
    // The sampled columns are searched only when the screen names them.
    let named: NodeWindow = h
        .get("/api/c/mock/nodes?q=zzzz-no-such-value&with=rates,net,fill")
        .await
        .json();
    assert_eq!(named.matched, 0);

    // Indices: the health word, the status word, and a figure of the row.
    let all: IndexWindow = h.get("/api/c/mock/indices?limit=500").await.json();
    let yellow = all
        .rows
        .iter()
        .filter(|r| r.health.as_deref() == Some("yellow"))
        .count();
    let by_health: IndexWindow = h.get("/api/c/mock/indices?q=yellow&limit=500").await.json();
    assert!(by_health.matched as usize >= yellow);
    assert!(
        by_health
            .rows
            .iter()
            .all(|r| r.health.as_deref() == Some("yellow")
                || r.name.contains("yellow")
                || r.uuid.contains("yellow"))
    );
    let row = &all.rows[3];
    let by_uuid: IndexWindow = h
        .get(&format!("/api/c/mock/indices?q={}", row.uuid))
        .await
        .json();
    assert_eq!(
        by_uuid
            .rows
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        [row.name.as_str()]
    );
    let words: IndexWindow = h
        .get(&format!(
            "/api/c/mock/indices?q={}%20{}",
            row.name.to_uppercase(),
            row.uuid
        ))
        .await
        .json();
    assert_eq!(words.matched, 1);
    let miss: IndexWindow = h
        .get(&format!(
            "/api/c/mock/indices?q={}%20zzzz-no-such-value",
            row.uuid
        ))
        .await
        .json();
    assert_eq!(miss.matched, 0);
}

#[tokio::test]
async fn nodes_carry_the_disk_marks_and_sort_by_the_distance_to_them() {
    let h = logged_in("").await;
    let w: NodeWindow = h.get("/api/c/mock/nodes?sort=watermark").await.json();
    let wm = w.watermarks.as_ref().expect("watermarks in a node window");
    assert_eq!(
        (wm.source.as_str(), wm.low.raw.as_str()),
        ("cluster", "85%")
    );
    assert!(wm.enabled);
    let with_marks: Vec<_> = w
        .rows
        .iter()
        .filter_map(|n| n.disk_marks.as_ref().map(|m| (n, m)))
        .collect();
    assert!(!with_marks.is_empty());
    for (n, m) in &with_marks {
        assert!(m.low <= m.high && m.high <= m.flood, "{}", n.name);
        assert!(m.flood <= n.disk_total_bytes.unwrap());
    }
    let dist = |n: &ap_api::NodeRow| -> Option<i64> {
        let (m, used) = (n.disk_marks.as_ref()?, n.disk_used_bytes?);
        let next = [m.low, m.high, m.flood]
            .into_iter()
            .find(|&t| used < t)
            .unwrap_or(m.flood);
        Some(next as i64 - used as i64)
    };
    let d: Vec<i64> = w.rows.iter().filter_map(dist).collect();
    assert!(d.windows(2).all(|p| p[0] <= p[1]), "ascending: {d:?}");
    let w: NodeWindow = h
        .get("/api/c/mock/nodes?sort=watermark&dir=desc")
        .await
        .json();
    let d: Vec<i64> = w.rows.iter().filter_map(dist).collect();
    assert!(d.windows(2).all(|p| p[0] >= p[1]), "descending: {d:?}");
    // The other windows do not carry watermarks.
    let i: ap_api::IndexWindow = h.get("/api/c/mock/indices?limit=1").await.json();
    assert!(i.watermarks.is_none());
}

#[tokio::test]
async fn nodes_rows_carry_capacities_and_the_core_count() {
    let h = logged_in("").await;
    let r = h.get("/api/c/mock/nodes?limit=5").await;
    let v = r.value();
    for row in v["rows"].as_array().expect("rows") {
        for key in [
            "heap_max_bytes",
            "heap_used_bytes",
            "ram_max_bytes",
            "ram_used_bytes",
            "disk_total_bytes",
            "disk_used_bytes",
            "cpu_count",
        ] {
            assert!(
                row[key]
                    .as_u64()
                    .is_some_and(|n| n > 0 || key.ends_with("used_bytes")),
                "{key} of {}: {row}",
                row["name"]
            );
        }
        let (max, used) = (
            row["heap_max_bytes"].as_u64().unwrap_or(0),
            row["heap_used_bytes"].as_u64().unwrap_or(u64::MAX),
        );
        assert!(used <= max);
        assert!(row["disk_used_bytes"].as_u64() <= row["disk_total_bytes"].as_u64());
    }
}

#[tokio::test]
async fn nodes_role_filter() {
    let h = logged_in("").await;
    // The 20-node mock: 3 masters ("m"), 6 hot ("hs" or "hirs"), 4 warm ("w"), 2 cold, 5 generic.
    let get = |path: &'static str| {
        let h = &h;
        async move { h.get(path).await }
    };
    let all: NodeWindow = get("/api/c/mock/nodes").await.json();
    let hot: NodeWindow = get("/api/c/mock/nodes?role=hot").await.json();
    assert_eq!((hot.total, hot.matched, hot.rows.len()), (20, 6, 6));
    assert!(hot.rows.iter().all(|n| n.roles.contains('h')));
    let masters: NodeWindow = get("/api/c/mock/nodes?role=master").await.json();
    assert_eq!(masters.matched, 3);
    let or: NodeWindow = get("/api/c/mock/nodes?role=hot,master").await.json();
    assert_eq!(or.matched, 9);
    let and: NodeWindow = get("/api/c/mock/nodes?role=hot,master&role_mode=and")
        .await
        .json();
    assert_eq!((and.matched, and.total), (0, 20));
    assert!(and.rows.is_empty());
    let none: NodeWindow = get("/api/c/mock/nodes?role=").await.json();
    assert_eq!(none.matched, all.matched);

    // The role is part of the ETag.
    let a = get("/api/c/mock/nodes?role=hot").await;
    let b = get("/api/c/mock/nodes?role=warm").await;
    assert_ne!(a.header("etag"), b.header("etag"));
}

#[tokio::test]
async fn etag_roundtrip() {
    let h = logged_in("").await;
    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices?limit=10&sort=docs",
        "/api/c/mock/nodes",
    ] {
        let first = h.get(path).await;
        assert_eq!(first.status, StatusCode::OK, "{path}");
        let etag = first.header("etag").unwrap().to_owned();

        let again = h.get_with(path, &[("if-none-match", &etag)]).await;
        assert_eq!(again.status, StatusCode::NOT_MODIFIED, "{path}");
        assert!(again.body.is_empty());
        assert_eq!(again.header("etag"), Some(etag.as_str()));
        assert_eq!(again.header("cache-control"), Some("private, no-cache"));

        // Lists, weak/strong spelling and `*` all match.
        let listed = format!("\"nope\", {etag}");
        assert_eq!(
            h.get_with(path, &[("if-none-match", &listed)]).await.status,
            StatusCode::NOT_MODIFIED
        );
        assert_eq!(
            h.get_with(path, &[("if-none-match", "*")]).await.status,
            StatusCode::NOT_MODIFIED
        );
        assert_eq!(
            h.get_with(path, &[("if-none-match", "W/\"1-0000000000000000\"")])
                .await
                .status,
            StatusCode::OK
        );
    }
    // The ETag depends on the query: another window never matches the first one's tag.
    let a = h.get("/api/c/mock/indices?limit=10").await;
    let tag = a.header("etag").unwrap().to_owned();
    let b = h
        .get_with("/api/c/mock/indices?limit=11", &[("if-none-match", &tag)])
        .await;
    assert_eq!(b.status, StatusCode::OK);
    assert_ne!(b.header("etag"), Some(tag.as_str()));
}

#[tokio::test]
async fn unknown_cluster_is_404() {
    let h = logged_in("").await;
    let r = h.get("/api/c/nope/summary").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.error_kind(), "not_found");
}

#[tokio::test]
async fn compression_is_negotiated() {
    let h = logged_in("").await;
    let plain = h.get("/api/c/mock/indices?limit=200").await;
    assert!(plain.header("content-encoding").is_none());
    let gz = h
        .get_with(
            "/api/c/mock/indices?limit=200",
            &[("accept-encoding", "gzip")],
        )
        .await;
    assert_eq!(gz.header("content-encoding"), Some("gzip"));
    assert!(gz.body.len() < plain.body.len() / 2);
}

#[tokio::test]
async fn concurrent_requests_share_one_snapshot() {
    let h = logged_in("").await;
    let (a, b, c) = tokio::join!(
        h.get("/api/c/mock/summary"),
        h.get("/api/c/mock/indices"),
        h.get("/api/c/mock/nodes")
    );
    let va = a.json::<Summary>().version;
    let vb = b.json::<IndexWindow>().version;
    let vc = c.json::<NodeWindow>().version;
    assert_eq!(va, vb);
    assert_eq!(vb, vc);
}
