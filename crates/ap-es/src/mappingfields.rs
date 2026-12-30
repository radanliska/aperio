//! Field names of a target for the console's autocomplete (ARCHITECTURE 5.17, "Autocomplete"):
//! a flat, bounded list of dotted field names with their mapping types.
//!
//! A pattern is first resolved (`_resolve/index`, names only) so a wide pattern such as `*` never
//! pulls every mapping: over [`MAX_INDICES`] matched indices nothing is fetched and the answer
//! says so. Parsing runs on the blocking pool once the mapping is over `INLINE_PARSE_LIMIT`.
//! Field names are not logged.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ap_api::{MappingField, MappingFields, MappingFieldsRefusal};
use serde_json::Value;

use crate::client::{BasicAuth, EsClient};
use crate::docs::{DocsError, INLINE_PARSE_LIMIT, target_path, validate_target};
use crate::error::EsError;
use crate::ttlcache::TtlCache;

/// Indices of a target the completion reads.
pub const MAX_INDICES: usize = 50;
/// Fields listed.
pub const MAX_FIELDS: usize = 3000;
/// Deepest object nesting that is walked.
const MAX_DEPTH: usize = 12;
/// Fresh for this long per (cluster, user, target).
pub const FIELDS_TTL: Duration = Duration::from_secs(30);

pub type MappingFieldsCache = TtlCache<MappingFields>;

pub fn new_cache() -> MappingFieldsCache {
    TtlCache::new(FIELDS_TTL)
}

/// Distinct concrete indices named by a `_resolve/index` answer: indices, the indices behind
/// aliases, and the backing indices of data streams.
pub fn count_resolved(resolve: &Value) -> usize {
    let mut names: BTreeSet<&str> = BTreeSet::new();
    fn strings(v: Option<&Value>) -> Vec<&str> {
        v.and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }
    if let Some(list) = resolve.get("indices").and_then(Value::as_array) {
        names.extend(
            list.iter()
                .filter_map(|i| i.get("name").and_then(Value::as_str)),
        );
    }
    if let Some(list) = resolve.get("aliases").and_then(Value::as_array) {
        for a in list {
            names.extend(strings(a.get("indices")));
        }
    }
    if let Some(list) = resolve.get("data_streams").and_then(Value::as_array) {
        for d in list {
            names.extend(strings(d.get("backing_indices")));
        }
    }
    names.len()
}

fn walk(props: &Value, prefix: &str, depth: usize, out: &mut BTreeMap<String, String>) {
    let Some(map) = props.as_object() else {
        return;
    };
    for (name, def) in map {
        if out.len() > MAX_FIELDS * 2 {
            return;
        }
        let full = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let kind = def
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("object")
            .to_owned();
        merge(out, &full, &kind);
        if let Some(fields) = def.get("fields") {
            walk(fields, &full, depth + 1, out);
        }
        if depth < MAX_DEPTH {
            if let Some(sub) = def.get("properties") {
                walk(sub, &full, depth + 1, out);
            }
        }
    }
}

fn merge(out: &mut BTreeMap<String, String>, name: &str, kind: &str) {
    match out.get_mut(name) {
        Some(have) if have != kind => *have = "mixed".to_owned(),
        Some(_) => {}
        None => {
            out.insert(name.to_owned(), kind.to_owned());
        }
    }
}

/// The flat field list of a `_mapping?filter_path=*.mappings.properties` answer, sorted by name
/// and cut at [`MAX_FIELDS`] (the flag says whether it was cut). Pure CPU.
pub fn parse_fields(mapping: &[u8]) -> Result<(Vec<MappingField>, bool), EsError> {
    let root: Value =
        serde_json::from_slice(mapping).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut flat: BTreeMap<String, String> = BTreeMap::new();
    if let Some(indices) = root.as_object() {
        for entry in indices.values() {
            if let Some(props) = entry.get("mappings").and_then(|m| m.get("properties")) {
                walk(props, "", 0, &mut flat);
            }
        }
    }
    let truncated = flat.len() > MAX_FIELDS;
    let fields = flat
        .into_iter()
        .take(MAX_FIELDS)
        .map(|(name, kind)| MappingField { name, kind })
        .collect();
    Ok((fields, truncated))
}

fn refusal(target: &str, indices_total: usize, why: MappingFieldsRefusal) -> MappingFields {
    MappingFields {
        target: target.to_owned(),
        indices_total: u32::try_from(indices_total).unwrap_or(u32::MAX),
        max_indices: MAX_INDICES as u32,
        fields: Vec::new(),
        max_fields: MAX_FIELDS as u32,
        truncated: false,
        refused: Some(why),
    }
}

/// Fetches the field names of `target` (no caching: wrap it in the [`MappingFieldsCache`]).
pub async fn load_fields(
    client: &EsClient,
    auth: &BasicAuth,
    target: &str,
) -> Result<MappingFields, EsError> {
    let path = target_path(target);
    let wide = target.contains(['*', ',']) || target == "_all";
    let resolved = match client
        .get_bytes(auth, &format!("/_resolve/index/{path}"))
        .await
    {
        Ok(b) => serde_json::from_slice::<Value>(&b).ok(),
        Err(e @ EsError::Unauthorized(_)) => return Err(e),
        Err(_) => None,
    };
    let matched = resolved.as_ref().map(count_resolved);
    match matched {
        Some(n) if n > MAX_INDICES => {
            return Ok(refusal(target, n, MappingFieldsRefusal::TooManyIndices));
        }
        None if wide => return Ok(refusal(target, 0, MappingFieldsRefusal::WidthUnknown)),
        _ => {}
    }
    let bytes = client
        .get_bytes(
            auth,
            &format!("/{path}/_mapping?filter_path=*.mappings.properties"),
        )
        .await?;
    let (fields, truncated) = if bytes.len() > INLINE_PARSE_LIMIT {
        tokio::task::spawn_blocking(move || parse_fields(&bytes))
            .await
            .map_err(|e| EsError::Invalid(format!("parse task failed: {e}")))??
    } else {
        parse_fields(&bytes)?
    };
    Ok(MappingFields {
        target: target.to_owned(),
        indices_total: u32::try_from(matched.unwrap_or(1)).unwrap_or(u32::MAX),
        max_indices: MAX_INDICES as u32,
        fields,
        max_fields: MAX_FIELDS as u32,
        truncated,
        refused: None,
    })
}

/// The target rules of the Data explorer apply here too.
pub fn check_target(target: &str) -> Result<(), DocsError> {
    validate_target(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flattens_objects_nested_and_multi_fields() {
        let m = json!({
            "logs-1": {"mappings": {"properties": {
                "@timestamp": {"type": "date"},
                "message": {"type": "text", "fields": {"keyword": {"type": "keyword"}}},
                "user": {"properties": {"name": {"type": "keyword"}, "id": {"type": "long"}}},
                "tags": {"type": "nested", "properties": {"k": {"type": "keyword"}}}
            }}}
        });
        let (fields, truncated) = parse_fields(m.to_string().as_bytes()).unwrap();
        assert!(!truncated);
        let got: Vec<(&str, &str)> = fields
            .iter()
            .map(|f| (f.name.as_str(), f.kind.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("@timestamp", "date"),
                ("message", "text"),
                ("message.keyword", "keyword"),
                ("tags", "nested"),
                ("tags.k", "keyword"),
                ("user", "object"),
                ("user.id", "long"),
                ("user.name", "keyword"),
            ]
        );
    }

    #[test]
    fn different_types_across_indices_are_mixed_and_missing_mappings_are_skipped() {
        let m = json!({
            "a": {"mappings": {"properties": {"x": {"type": "long"}, "y": {"type": "keyword"}}}},
            "b": {"mappings": {"properties": {"x": {"type": "keyword"}}}},
            "c": {"mappings": {}}
        });
        let (fields, _) = parse_fields(m.to_string().as_bytes()).unwrap();
        let x = fields.iter().find(|f| f.name == "x").unwrap();
        assert_eq!(x.kind, "mixed");
        assert_eq!(fields.len(), 2);
    }

    #[test]
    fn the_field_list_is_cut_at_the_bound() {
        let mut props = serde_json::Map::new();
        for i in 0..(MAX_FIELDS + 10) {
            props.insert(format!("f{i:05}"), json!({"type": "keyword"}));
        }
        let m = json!({"a": {"mappings": {"properties": props}}});
        let (fields, truncated) = parse_fields(m.to_string().as_bytes()).unwrap();
        assert!(truncated);
        assert_eq!(fields.len(), MAX_FIELDS);
        assert_eq!(fields[0].name, "f00000");
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(parse_fields(b"not json").is_err());
        let (fields, _) = parse_fields(b"[]").unwrap();
        assert!(fields.is_empty());
    }

    #[test]
    fn resolved_indices_are_counted_once_across_aliases_and_streams() {
        let r = json!({
            "indices": [{"name": "a"}, {"name": "b"}],
            "aliases": [{"name": "al", "indices": ["a", "c"]}],
            "data_streams": [{"name": "ds", "backing_indices": [".ds-1", "b"]}]
        });
        assert_eq!(count_resolved(&r), 4);
        assert_eq!(count_resolved(&json!({})), 0);
    }
}
