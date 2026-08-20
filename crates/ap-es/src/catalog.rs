//! The catalog of dynamic cluster settings (ARCHITECTURE 5.9).
//!
//! Elasticsearch publishes no metadata about which cluster settings are dynamic or what type
//! they have, so the list is curated by hand in `data/cluster-settings-catalog.json` (embedded
//! into the binary). It is the single source for Elasticsearch 8 and 9; an entry that exists in
//! only one major version carries `"majors": [8]` or `[9]`. The entries come from the official
//! configuration reference (settings marked `Dynamic`) and the sample was checked on real
//! clusters. Anything not listed is not claimed to be dynamic.
//!
//! Maintenance: edit the JSON, run `cargo test -p ap-es catalog`; the tests validate the file
//! and (against the dev clusters, `real_es` tests) that every exact key exists on 8.19 and 9.3.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use ap_api::{CatalogEntry, CatalogType, SettingsCatalog};
use serde::Deserialize;

const DATA: &str = include_str!("../data/cluster-settings-catalog.json");

/// Oldest and newest major version the catalog covers.
pub const MIN_MAJOR: u32 = 8;
pub const MAX_MAJOR: u32 = 9;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    key: String,
    #[serde(rename = "type")]
    kind: CatalogType,
    #[serde(default)]
    values: Option<Vec<String>>,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    majors: Option<Vec<u32>>,
    #[serde(default)]
    doc: Option<String>,
    desc: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalog {
    version: u32,
    doc_base: String,
    #[serde(default)]
    static_exceptions: Vec<String>,
    docs: BTreeMap<String, String>,
    entries: Vec<RawEntry>,
}

/// The served form of one major version: JSON body plus a content hash for the ETag.
#[derive(Debug)]
pub struct Served {
    pub catalog: SettingsCatalog,
    pub body: Vec<u8>,
    /// FNV-1a of the body; the ETag version.
    pub hash: u64,
}

/// `*` matches one or more characters; everything else matches literally.
pub fn pattern_matches(pattern: &str, key: &str) -> bool {
    fn go(p: &[u8], k: &[u8]) -> bool {
        match p.split_first() {
            None => k.is_empty(),
            Some((b'*', rest)) => (1..=k.len()).any(|n| go(rest, &k[n..])),
            Some((c, rest)) => k.first() == Some(c) && go(rest, &k[1..]),
        }
    }
    go(pattern.as_bytes(), key.as_bytes())
}

/// The catalog entry that applies to `key`: an exact entry first, then the first pattern.
/// A key listed in `static_exceptions` is never dynamic.
pub fn lookup<'a>(catalog: &'a SettingsCatalog, key: &str) -> Option<&'a CatalogEntry> {
    if catalog.static_exceptions.iter().any(|k| k == key) {
        return None;
    }
    catalog.entries.iter().find(|e| e.key == key).or_else(|| {
        catalog
            .entries
            .iter()
            .find(|e| e.key.contains('*') && pattern_matches(&e.key, key))
    })
}

/// Checks the invariants of the data file; the error names the first problem.
pub fn validate(catalog: &SettingsCatalog) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for e in &catalog.entries {
        let key = &e.key;
        if key.is_empty() || key.len() > 256 || key.chars().any(|c| c.is_whitespace()) {
            return Err(format!("invalid key {key:?}"));
        }
        if key.contains("**") || key.starts_with('*') || key.ends_with('.') {
            return Err(format!("malformed pattern {key:?}"));
        }
        if !seen.insert(key.as_str()) {
            return Err(format!("duplicate key {key:?}"));
        }
        if e.desc.trim().is_empty() || e.desc.len() > 300 {
            return Err(format!(
                "{key}: the description must be 1 to 300 characters"
            ));
        }
        match (&e.kind, &e.values) {
            (CatalogType::Enum, Some(v)) if v.len() >= 2 => {}
            (CatalogType::Enum, _) => {
                return Err(format!("{key}: an enum needs at least 2 values"));
            }
            (_, Some(_)) => return Err(format!("{key}: only an enum has values")),
            _ => {}
        }
        if (e.min.is_some() || e.max.is_some())
            && !matches!(e.kind, CatalogType::Integer | CatalogType::Float)
        {
            return Err(format!("{key}: min and max are for numbers only"));
        }
        if let (Some(lo), Some(hi)) = (e.min, e.max)
            && lo > hi
        {
            return Err(format!("{key}: min is greater than max"));
        }
        if let Some(doc) = &e.doc
            && !catalog.docs.contains_key(doc)
        {
            return Err(format!("{key}: unknown doc {doc:?}"));
        }
    }
    for k in &catalog.static_exceptions {
        if !catalog
            .entries
            .iter()
            .any(|e| e.key.contains('*') && pattern_matches(&e.key, k))
        {
            return Err(format!("static exception {k:?} matches no pattern"));
        }
    }
    Ok(())
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Parses and validates the embedded file for one major version.
fn build(raw: &RawCatalog, major: u32) -> Result<Served, String> {
    let entries = raw
        .entries
        .iter()
        .filter(|e| e.majors.as_ref().is_none_or(|m| m.contains(&major)))
        .map(|e| CatalogEntry {
            key: e.key.clone(),
            kind: e.kind,
            values: e.values.clone(),
            min: e.min,
            max: e.max,
            doc: e.doc.clone(),
            desc: e.desc.clone(),
        })
        .collect();
    let catalog = SettingsCatalog {
        major,
        doc_base: raw.doc_base.clone(),
        docs: raw.docs.clone(),
        static_exceptions: raw.static_exceptions.clone(),
        entries,
    };
    validate(&catalog)?;
    let body = serde_json::to_vec(&catalog).map_err(|e| e.to_string())?;
    let hash = fnv1a(&body) ^ u64::from(raw.version);
    Ok(Served {
        catalog,
        body,
        hash,
    })
}

fn all() -> &'static Result<Vec<Served>, String> {
    static CELL: OnceLock<Result<Vec<Served>, String>> = OnceLock::new();
    CELL.get_or_init(|| {
        let raw: RawCatalog = serde_json::from_str(DATA).map_err(|e| e.to_string())?;
        (MIN_MAJOR..=MAX_MAJOR).map(|m| build(&raw, m)).collect()
    })
}

/// The catalog of `major` (values outside 8..=9 pick the nearest; none means the newest).
/// `Err` only if the embedded file is broken, which the tests rule out.
pub fn for_major(major: Option<u32>) -> Result<&'static Served, &'static str> {
    let major = major.unwrap_or(MAX_MAJOR).clamp(MIN_MAJOR, MAX_MAJOR);
    match all() {
        Ok(list) => Ok(&list[(major - MIN_MAJOR) as usize]),
        Err(e) => Err(e.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn served(major: u32) -> &'static Served {
        for_major(Some(major)).expect("the embedded catalog parses and validates")
    }

    #[test]
    fn embedded_file_is_valid_and_large_enough() {
        for major in [8, 9] {
            let s = served(major);
            assert!(s.catalog.entries.len() >= 150, "major {major}");
            assert_eq!(s.catalog.major, major);
            assert!(s.body.len() < 100 * 1024, "the catalog stays small");
        }
        // Newest major for no value, nearest for out of range values.
        assert_eq!(for_major(None).unwrap().catalog.major, 9);
        assert_eq!(for_major(Some(7)).unwrap().catalog.major, 8);
        assert_eq!(for_major(Some(10)).unwrap().catalog.major, 9);
    }

    #[test]
    fn version_specific_entries_are_filtered() {
        let has =
            |major: u32, key: &str| served(major).catalog.entries.iter().any(|e| e.key == key);
        assert!(has(9, "xpack.ml.results_index_rollover_max_size"));
        assert!(!has(8, "xpack.ml.results_index_rollover_max_size"));
        assert!(has(8, "cluster.max_shards_per_node") && has(9, "cluster.max_shards_per_node"));
    }

    #[test]
    fn patterns_match_one_or_more_characters() {
        assert!(pattern_matches(
            "logger.*",
            "logger.org.elasticsearch.discovery"
        ));
        assert!(pattern_matches("logger.*", "logger._root"));
        assert!(!pattern_matches("logger.*", "logger."));
        assert!(!pattern_matches("logger.*", "xlogger.a"));
        assert!(pattern_matches(
            "cluster.remote.*.seeds",
            "cluster.remote.eu1.seeds"
        ));
        assert!(!pattern_matches(
            "cluster.remote.*.seeds",
            "cluster.remote..seeds"
        ));
        assert!(!pattern_matches(
            "cluster.remote.*.seeds",
            "cluster.remote.eu1.mode"
        ));
        assert!(pattern_matches("a.*.b.*", "a.x.b.y"));
        assert!(pattern_matches("exact.key", "exact.key"));
        assert!(!pattern_matches("exact.key", "exact.keys"));
    }

    #[test]
    fn lookup_prefers_exact_then_pattern_and_honors_exceptions() {
        let c = &served(9).catalog;
        assert_eq!(
            lookup(c, "cluster.routing.allocation.enable").unwrap().kind,
            CatalogType::Enum
        );
        assert_eq!(lookup(c, "logger._root").unwrap().key, "logger.*");
        assert_eq!(
            lookup(c, "cluster.routing.allocation.require._name")
                .unwrap()
                .key,
            "cluster.routing.allocation.require.*"
        );
        assert_eq!(
            lookup(c, "cluster.remote.eu1.skip_unavailable")
                .unwrap()
                .kind,
            CatalogType::Boolean
        );
        // logger.level matches logger.* but is not dynamic (verified on ES 8.19 and 9.3).
        assert!(lookup(c, "logger.level").is_none());
        assert!(lookup(c, "node.name").is_none());
    }

    fn base() -> SettingsCatalog {
        served(9).catalog.clone()
    }

    #[test]
    fn validation_rejects_broken_catalogs() {
        let mut c = base();
        assert!(validate(&c).is_ok());

        let dup = c.entries[0].clone();
        c.entries.push(dup);
        assert!(validate(&c).unwrap_err().contains("duplicate"));

        let mut c = base();
        c.entries[0].key = "bad key".into();
        assert!(validate(&c).unwrap_err().contains("invalid key"));

        let mut c = base();
        c.entries[0].key = "a.**.b".into();
        assert!(validate(&c).unwrap_err().contains("malformed"));

        let mut c = base();
        let e = c
            .entries
            .iter_mut()
            .find(|e| e.kind == CatalogType::Enum)
            .unwrap();
        e.values = Some(vec!["only".into()]);
        assert!(validate(&c).unwrap_err().contains("enum"));

        let mut c = base();
        let e = c
            .entries
            .iter_mut()
            .find(|e| e.kind == CatalogType::Boolean)
            .unwrap();
        e.values = Some(vec!["a".into(), "b".into()]);
        assert!(validate(&c).unwrap_err().contains("only an enum"));

        let mut c = base();
        let e = c
            .entries
            .iter_mut()
            .find(|e| e.kind == CatalogType::Duration)
            .unwrap();
        e.min = Some(1.0);
        assert!(validate(&c).unwrap_err().contains("numbers only"));

        let mut c = base();
        let e = c
            .entries
            .iter_mut()
            .find(|e| e.kind == CatalogType::Integer)
            .unwrap();
        (e.min, e.max) = (Some(5.0), Some(1.0));
        assert!(validate(&c).unwrap_err().contains("greater than max"));

        let mut c = base();
        c.entries[0].doc = Some("nope".into());
        assert!(validate(&c).unwrap_err().contains("unknown doc"));

        let mut c = base();
        c.entries[0].desc = " ".into();
        assert!(validate(&c).is_err());

        let mut c = base();
        c.static_exceptions.push("no.pattern.matches.this".into());
        assert!(validate(&c).unwrap_err().contains("matches no pattern"));
    }

    #[test]
    fn raw_file_rejects_unknown_fields_and_types() {
        assert!(serde_json::from_str::<RawCatalog>(r#"{"version":1,"doc_base":"x","docs":{},"entries":[{"key":"a","type":"boolean","desc":"d","extra":1}]}"#).is_err());
        assert!(serde_json::from_str::<RawCatalog>(r#"{"version":1,"doc_base":"x","docs":{},"entries":[{"key":"a","type":"quantum","desc":"d"}]}"#).is_err());
        assert!(serde_json::from_str::<RawCatalog>(r#"{"version":1,"doc_base":"x","docs":{},"entries":[{"key":"a","type":"boolean","desc":"d"}]}"#).is_ok());
    }

    #[test]
    fn body_and_hash_are_stable_and_differ_per_major() {
        assert_eq!(served(9).hash, served(9).hash);
        assert_ne!(served(8).hash, served(9).hash);
        let v: serde_json::Value = serde_json::from_slice(&served(8).body).unwrap();
        assert_eq!(v["major"], 8);
        assert!(v["entries"][0]["type"].is_string());
        assert!(v["entries"][0].get("majors").is_none());
    }

    #[test]
    fn every_documented_pattern_example_is_found() {
        // Keys users really set; they must all resolve to an entry.
        let c = &served(8).catalog;
        for k in [
            "cluster.routing.allocation.awareness.force.zone.values",
            "cluster.routing.allocation.exclude._ip",
            "cluster.routing.allocation.include._tier",
            "cluster.metadata.display_name",
            "logger.org.elasticsearch.cluster.service",
        ] {
            assert!(lookup(c, k).is_some(), "{k}");
        }
    }
}
