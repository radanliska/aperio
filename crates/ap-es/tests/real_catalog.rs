//! Sanity of the cluster settings catalog (`data/cluster-settings-catalog.json`) against real
//! Elasticsearch 8.19 (https://localhost:9201) and 9.3 (https://localhost:9202), user
//! `elastic` / `changeme`: every exact catalog key must be known to the cluster, that is listed in
//! `_cluster/settings?include_defaults=true` or set explicitly (an explicit key leaves the
//! defaults list). Read only. Skipped when nothing listens there.
//!
//! The same check runs offline against a recorded ES 9.3 defaults list (the data of the mock),
//! see `catalog_keys_exist_in_the_recorded_defaults`.

use std::collections::BTreeSet;
use std::time::Duration;

use ap_es::catalog::{self, lookup};
use ap_es::detail::cluster_settings;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};

/// Exact catalog keys a cluster may legitimately not list, with the reason. Keep it empty
/// unless a key exists only in some minor versions of a major.
const NOT_LISTED: &[(&str, &str)] = &[];

fn missing(major: u32, known: &BTreeSet<String>) -> Vec<String> {
    let served = catalog::for_major(Some(major)).expect("catalog");
    served
        .catalog
        .entries
        .iter()
        .filter(|e| !e.key.contains('*'))
        .filter(|e| !known.contains(&e.key))
        .filter(|e| !NOT_LISTED.iter().any(|(k, _)| *k == e.key))
        .map(|e| e.key.clone())
        .collect()
}

#[test]
fn catalog_keys_exist_in_the_recorded_defaults() {
    // The mock's list is an ES 9.3 answer with a dynamic flag computed from this catalog.
    let rows: Vec<(String, serde_json::Value, bool)> =
        serde_json::from_str(include_str!("../../ap-mockes/data/cluster-defaults.json")).unwrap();
    let known: BTreeSet<String> = rows.iter().map(|r| r.0.clone()).collect();
    assert!(known.len() > 800);
    let gone = missing(9, &known);
    assert!(gone.is_empty(), "catalog keys unknown to ES 9.3: {gone:?}");
    // The flag in the data of the mock is the catalog verdict: keep the two in step.
    let served = catalog::for_major(Some(9)).unwrap();
    for (key, _, dynamic) in &rows {
        assert_eq!(
            lookup(&served.catalog, key).is_some(),
            *dynamic,
            "{key}: regenerate crates/ap-mockes/data/cluster-defaults.json after a catalog change"
        );
    }
}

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

async fn check(port: u16, major: u32) {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let client = EsClient::new(
        &EsTarget {
            base_url: format!("https://localhost:{port}"),
            insecure: true,
            ca_pem: None,
            client_identity: None,
        },
        ClientOptions::default(),
    )
    .unwrap();
    let auth = BasicAuth::new("elastic", "changeme");
    // The catalog lists the keys of the versions it was recorded on (ES 8.19, 9.3). An older minor
    // (the ReadonlyREST stack runs ES 8.15) does not know the keys added since: nothing to compare.
    if let Ok(info) = client.info(&auth).await {
        let mut parts = info.version.number.split('.');
        let (maj, min) = (
            parts.next().and_then(|p| p.parse::<u32>().ok()),
            parts.next().and_then(|p| p.parse::<u32>().ok()),
        );
        let recorded_minor = if maj == Some(9) { 3 } else { 19 };
        if min.is_some_and(|m| m < recorded_minor) {
            eprintln!(
                "SKIPPED: Elasticsearch {} is older than the recorded {}.{} (newer keys are not known to it)",
                info.version.number,
                maj.unwrap_or(0),
                recorded_minor
            );
            return;
        }
    }
    let Ok(s) = cluster_settings(&client, &auth, true).await else {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    };
    let known: BTreeSet<String> = s
        .defaults
        .unwrap()
        .into_keys()
        .chain(s.persistent.into_keys())
        .chain(s.transient.into_keys())
        .collect();
    assert!(known.len() > 700, "{} keys on ES {major}", known.len());
    let gone = missing(major, &known);
    assert!(
        gone.is_empty(),
        "catalog keys unknown to ES {major}: {gone:?}"
    );

    // Coverage report (not an assertion): how many of the listed keys the catalog calls dynamic.
    let served = catalog::for_major(Some(major)).unwrap();
    let dynamic = known
        .iter()
        .filter(|k| lookup(&served.catalog, k).is_some())
        .count();
    eprintln!(
        "ES {major}: {} keys known, {dynamic} dynamic by the catalog ({} entries)",
        known.len(),
        served.catalog.entries.len()
    );
}

#[tokio::test]
async fn es8_catalog_keys_exist() {
    check(9201, 8).await;
}

#[tokio::test]
async fn es9_catalog_keys_exist() {
    check(9202, 9).await;
}
