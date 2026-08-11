//! Index detail (settings, mappings, stats) and index and cluster settings
//! (`docs/ARCHITECTURE.md` 5.7 to 5.9).
//!
//! Everything here is a thin, typed pass-through over a few ES calls. Large bodies (mappings with
//! thousands of fields) are parsed on the blocking pool, never on the async runtime.

use std::collections::BTreeMap;

use ap_api::{
    ClusterSettings, ClusterSettingsAck, IndexMappings, IndexSettings, IndexSettingsAck,
    IndexStats, StatsGroup,
};
use bytes::Bytes;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::client::{BasicAuth, EsClient};
use crate::error::EsError;
use crate::query::QueryError;

/// Mappings JSON beyond this many bytes is not sent to the browser (`truncated: true`).
pub const MAPPINGS_CAP_BYTES: usize = 8 * 1024 * 1024;
/// Largest accepted body of a settings update.
pub const MAX_SETTINGS_BODY: usize = 256 * 1024;
/// Bodies at or below this size are parsed inline; larger ones go to the blocking pool.
const INLINE_PARSE_LIMIT: usize = 64 * 1024;

/// The ES `_stats` metrics shown in the detail view.
const STATS_PATH_SUFFIX: &str = "/_stats/docs,store,indexing,search,get,merge,refresh,flush,segments?filter_path=_all.primaries,_all.total";

// ---- name validation and path encoding ----

/// Percent-encodes one path segment (everything except unreserved characters).
pub fn path_segment(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// A concrete index (or alias) name: no wildcards, no lists, no `_all`, nothing that could change
/// the meaning of the URL. Follows the Elasticsearch naming rules.
pub fn validate_index_name(name: &str) -> Result<(), QueryError> {
    let bad = |m: &str| Err(QueryError::BadRequest(format!("invalid index name: {m}")));
    if name.is_empty() {
        return bad("empty");
    }
    if name.len() > 255 {
        return bad("longer than 255 bytes");
    }
    if name == "." || name == ".." {
        return bad("must not be . or ..");
    }
    if name.starts_with(['_', '-', '+']) {
        return bad("must not start with _, - or +");
    }
    if name
        .chars()
        .any(|c| c.is_control() || " \"*\\<|,>/?#:".contains(c))
    {
        return bad("wildcards, lists and special characters are not allowed");
    }
    Ok(())
}

/// A concrete setting key: no whitespace or control characters, 1 to 256 characters.
fn validate_setting_key(key: &str) -> Result<(), QueryError> {
    if key.is_empty() || key.len() > 256 {
        return Err(QueryError::BadRequest(
            "setting keys must be 1 to 256 characters".to_owned(),
        ));
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(QueryError::BadRequest(format!(
            "invalid setting key {key:?}: whitespace and control characters are not allowed"
        )));
    }
    Ok(())
}

/// Validates `{flat key: scalar | [scalars] | null}`. Nested objects are rejected: the contract
/// is flat keys, so a client cannot accidentally replace a whole group.
pub fn validate_flat_settings(map: &Map<String, Value>) -> Result<(), QueryError> {
    if map.is_empty() {
        return Err(QueryError::BadRequest("no settings given".to_owned()));
    }
    for (key, value) in map {
        validate_setting_key(key)?;
        let scalar = |v: &Value| {
            matches!(
                v,
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
            )
        };
        let ok = match value {
            Value::Array(items) => items.iter().all(|v| scalar(v) && !v.is_null()),
            v => scalar(v),
        };
        if !ok {
            return Err(QueryError::BadRequest(format!(
                "the value of {key:?} must be a string, number, boolean, null, or an array of those (use flat keys instead of nested objects)"
            )));
        }
    }
    Ok(())
}

/// True when the update can change what the cluster snapshot shows (`rep` and health).
pub fn settings_affect_snapshot(keys: impl IntoIterator<Item: AsRef<str>>) -> bool {
    keys.into_iter().any(|k| {
        let k = k.as_ref();
        let k = k.strip_prefix("index.").unwrap_or(k);
        k == "number_of_replicas" || k == "auto_expand_replicas"
    })
}

// ---- parsing helpers ----

/// Parses `bytes`, on the blocking pool when large.
pub(crate) async fn parse_sized<T: DeserializeOwned + Send + 'static>(
    bytes: Bytes,
) -> Result<T, EsError> {
    if bytes.len() <= INLINE_PARSE_LIMIT {
        return serde_json::from_slice(&bytes)
            .map_err(|e| EsError::Invalid(format!("cannot parse response: {e}")));
    }
    tokio::task::spawn_blocking(move || {
        serde_json::from_slice(&bytes)
            .map_err(|e| EsError::Invalid(format!("cannot parse response: {e}")))
    })
    .await
    .map_err(|e| EsError::Invalid(format!("parse task failed: {e}")))?
}

/// The entry of an ES response keyed by index name: the one called `name`, else the only one.
pub(crate) fn pick_entry<T>(mut map: BTreeMap<String, T>, name: &str) -> Result<T, EsError> {
    if let Some(v) = map.remove(name) {
        return Ok(v);
    }
    if map.len() == 1 {
        return Ok(map.into_values().next().expect("one entry"));
    }
    if map.is_empty() {
        return Err(EsError::Invalid("empty response".to_owned()));
    }
    Err(EsError::Invalid(format!(
        "{name} resolves to {} indices; use a concrete index name",
        map.len()
    )))
}

fn flat_map(v: Value) -> BTreeMap<String, Value> {
    match v {
        Value::Object(m) => m.into_iter().collect(),
        _ => BTreeMap::new(),
    }
}

// ---- index detail ----

/// True for the 400 ES answers when asking for the stats of a closed index.
pub fn is_index_closed(error: &EsError) -> bool {
    error
        .failure()
        .and_then(|f| f.kind.as_deref())
        .is_some_and(|k| k == "index_closed_exception")
}

/// `GET {idx}/_settings` (flat). With `defaults`, also the defaults (about 300 keys).
pub async fn index_settings(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
    defaults: bool,
) -> Result<IndexSettings, EsError> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(default)]
        settings: Value,
        #[serde(default)]
        defaults: Option<Value>,
    }
    let path = format!(
        "/{}/_settings?flat_settings=true{}",
        path_segment(name),
        if defaults {
            "&include_defaults=true"
        } else {
            ""
        }
    );
    let bytes = client.get_bytes(auth, &path).await?;
    let entry = pick_entry(parse_sized::<BTreeMap<String, Entry>>(bytes).await?, name)?;
    Ok(IndexSettings {
        settings: flat_map(entry.settings),
        defaults: entry.defaults.map(flat_map),
    })
}

/// Counts fields in a `mappings` object: every entry under `properties` (recursively), every
/// multi-field under `fields`, and runtime fields.
pub fn count_fields(mappings: &Value) -> u32 {
    fn walk(node: &Value, count: &mut u64) {
        let Some(obj) = node.as_object() else { return };
        for key in ["properties", "fields"] {
            if let Some(Value::Object(children)) = obj.get(key) {
                *count += children.len() as u64;
                for child in children.values() {
                    walk(child, count);
                }
            }
        }
    }
    let mut count = 0u64;
    walk(mappings, &mut count);
    if let Some(Value::Object(runtime)) = mappings.get("runtime") {
        count += runtime.len() as u64;
    }
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// `GET {idx}/_mapping`, capped at [`MAPPINGS_CAP_BYTES`].
pub async fn index_mappings(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<IndexMappings, EsError> {
    index_mappings_capped(client, auth, name, MAPPINGS_CAP_BYTES).await
}

pub async fn index_mappings_capped(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
    cap: usize,
) -> Result<IndexMappings, EsError> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(default)]
        mappings: Value,
    }
    let bytes = client
        .get_bytes(auth, &format!("/{}/_mapping", path_segment(name)))
        .await?;
    let size = bytes.len();
    let entry = pick_entry(parse_sized::<BTreeMap<String, Entry>>(bytes).await?, name)?;
    let mappings = entry.mappings;
    // Counting walks the whole tree: off the runtime when the mappings are big.
    let (field_count, mappings) = if size <= INLINE_PARSE_LIMIT {
        (count_fields(&mappings), mappings)
    } else {
        tokio::task::spawn_blocking(move || (count_fields(&mappings), mappings))
            .await
            .map_err(|e| EsError::Invalid(format!("count task failed: {e}")))?
    };
    let truncated = size > cap;
    Ok(IndexMappings {
        mappings: (!truncated).then_some(mappings),
        field_count,
        size_bytes: size as u64,
        truncated,
    })
}

/// `GET {idx}/_stats/...` reduced with `filter_path` to primaries and total.
pub async fn index_stats(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<IndexStats, EsError> {
    #[derive(Deserialize)]
    struct All {
        #[serde(default)]
        primaries: StatsGroup,
        #[serde(default)]
        total: StatsGroup,
    }
    #[derive(Deserialize)]
    struct Root {
        #[serde(rename = "_all")]
        all: Option<All>,
    }
    let path = format!("/{}{STATS_PATH_SUFFIX}", path_segment(name));
    let bytes = client.get_bytes(auth, &path).await?;
    let root: Root = parse_sized(bytes).await?;
    let all = root
        .all
        .ok_or_else(|| EsError::Invalid("stats response has no _all".to_owned()))?;
    Ok(IndexStats {
        primaries: all.primaries,
        total: all.total,
    })
}

/// `PUT {idx}/_settings`. The (validated, flat) settings are passed through; ES decides what is
/// dynamic. The body is never logged.
pub async fn put_index_settings(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
    settings: &Map<String, Value>,
) -> Result<IndexSettingsAck, EsError> {
    #[derive(Deserialize)]
    struct Ack {
        #[serde(default)]
        acknowledged: bool,
    }
    let body = serde_json::to_vec(&serde_json::json!({ "settings": settings }))
        .map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .put_json(
            auth,
            &format!("/{}/_settings", path_segment(name)),
            Bytes::from(body),
        )
        .await?;
    let ack: Ack = parse_sized(out).await?;
    Ok(IndexSettingsAck {
        acknowledged: ack.acknowledged,
    })
}

// ---- cluster settings ----

/// `GET _cluster/settings?flat_settings=true`, with `include_defaults` on request.
pub async fn cluster_settings(
    client: &EsClient,
    auth: &BasicAuth,
    defaults: bool,
) -> Result<ClusterSettings, EsError> {
    #[derive(Deserialize)]
    struct Root {
        #[serde(default)]
        persistent: Value,
        #[serde(default)]
        transient: Value,
        #[serde(default)]
        defaults: Option<Value>,
    }
    let path = format!(
        "/_cluster/settings?flat_settings=true{}",
        if defaults {
            "&include_defaults=true"
        } else {
            ""
        }
    );
    let bytes = client.get_bytes(auth, &path).await?;
    let root: Root = parse_sized(bytes).await?;
    Ok(ClusterSettings {
        persistent: flat_map(root.persistent),
        transient: flat_map(root.transient),
        defaults: root.defaults.map(flat_map),
    })
}

/// `PUT _cluster/settings` with persistent and/or transient settings (at least one is given;
/// the caller validated them). ES applies both in one cluster state update.
pub async fn put_cluster_settings(
    client: &EsClient,
    auth: &BasicAuth,
    persistent: Option<&Map<String, Value>>,
    transient: Option<&Map<String, Value>>,
) -> Result<ClusterSettingsAck, EsError> {
    #[derive(Deserialize)]
    struct Root {
        #[serde(default)]
        acknowledged: bool,
        #[serde(default)]
        persistent: Value,
        #[serde(default)]
        transient: Value,
    }
    let mut request = Map::new();
    if let Some(p) = persistent {
        request.insert("persistent".to_owned(), Value::Object(p.clone()));
    }
    if let Some(t) = transient {
        request.insert("transient".to_owned(), Value::Object(t.clone()));
    }
    let body =
        serde_json::to_vec(&Value::Object(request)).map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .put_json(
            auth,
            "/_cluster/settings?flat_settings=true",
            Bytes::from(body),
        )
        .await?;
    let root: Root = parse_sized(out).await?;
    Ok(ClusterSettingsAck {
        acknowledged: root.acknowledged,
        persistent: flat_map(root.persistent),
        transient: flat_map(root.transient),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn index_names() {
        for ok in ["logs-2026.10.29", ".ds-logs-000001", "a", "Ünï", "my%20idx"] {
            assert!(validate_index_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "_all", "_x", "-x", "+x", ".", "..", "a*", "a,b", "a b", "a/b", "a\\b", "a?b",
            "a#b", "a:b", "a\"b", "a<b", "a|b", "a\nb", "*",
        ] {
            assert!(validate_index_name(bad).is_err(), "{bad:?}");
        }
        assert!(validate_index_name(&"a".repeat(256)).is_err());
        assert!(validate_index_name(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn segment_encoding() {
        assert_eq!(path_segment("logs-1.x_y~z"), "logs-1.x_y~z");
        assert_eq!(path_segment("a b/é"), "a%20b%2F%C3%A9");
    }

    #[test]
    fn flat_settings_validation() {
        let ok = json!({"index.refresh_interval":"5s","index.number_of_replicas":null,"a.b":[1,"x"],"c":true});
        assert!(validate_flat_settings(ok.as_object().unwrap()).is_ok());
        for bad in [
            json!({}),
            json!({"a":{"b":1}}),
            json!({"":1}),
            json!({"a b":1}),
            json!({"a":[null]}),
            json!({"a":[{"x":1}]}),
        ] {
            assert!(
                validate_flat_settings(bad.as_object().unwrap()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn affects_snapshot() {
        assert!(settings_affect_snapshot(["index.number_of_replicas"]));
        assert!(settings_affect_snapshot(["number_of_replicas"]));
        assert!(settings_affect_snapshot([
            "x",
            "index.auto_expand_replicas"
        ]));
        assert!(!settings_affect_snapshot(["index.refresh_interval"]));
    }

    #[test]
    fn field_counting() {
        let m = json!({
            "properties": {
                "a": {"type": "keyword", "fields": {"t": {"type": "text"}, "s": {"type": "keyword"}}},
                "o": {"properties": {"x": {"type": "long"}, "y": {"properties": {"z": {"type": "long"}}}}}
            },
            "runtime": {"r1": {"type": "keyword"}},
            "dynamic": "strict",
        });
        // a, a.t, a.s, o, o.x, o.y, o.y.z, runtime r1
        assert_eq!(count_fields(&m), 8);
        assert_eq!(count_fields(&json!({})), 0);
        assert_eq!(count_fields(&Value::Null), 0);
    }
}
