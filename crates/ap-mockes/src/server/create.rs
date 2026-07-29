//! Index creation of the mock: `PUT /{index}` with settings, mappings, and aliases (kept in
//! memory next to the generated cluster). The template endpoints live in `templates.rs`.
//!
//! The mock answers like Elasticsearch where the app depends on it: an index that exists is a
//! 400 `resource_already_exists_exception`, an invalid name is a 400
//! `invalid_index_name_exception`, a bad shard count is a 400 `illegal_argument_exception`, and
//! the alias rules of `_aliases` apply (all or nothing).

use std::collections::HashMap;

use super::*;
use crate::generator::uuid_string;

/// Created definitions, by index name.
#[derive(Default)]
pub struct Created {
    mappings: Mutex<HashMap<String, Value>>,
}

impl Created {
    /// The mappings given at creation (None for generated indices).
    pub(super) fn mappings_of(&self, name: &str) -> Option<Value> {
        self.mappings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }
}

fn invalid_name(name: &str, why: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_index_name_exception",
        format!("Invalid index name [{name}], {why}"),
    )
}

fn check_name(name: &str) -> Result<(), ApiError> {
    if name.chars().any(|c| c.is_uppercase()) {
        return Err(invalid_name(name, "must be lowercase"));
    }
    if name.starts_with(['_', '-', '+']) {
        return Err(invalid_name(name, "must not start with '_', '-', or '+'"));
    }
    if name.chars().any(|c| " \"*\\<|,>/?#:".contains(c)) {
        return Err(invalid_name(name, "must not contain invalid characters"));
    }
    if name == "." || name == ".." {
        return Err(invalid_name(name, "must not be '.' or '..'"));
    }
    Ok(())
}

fn parse_count(
    flat: &BTreeMap<String, Value>,
    key: &str,
    min: i64,
) -> Result<Option<i64>, ApiError> {
    let Some(value) = flat.get(key) else {
        return Ok(None);
    };
    let text = value.as_str().unwrap_or_default();
    let n: i64 = text.parse().map_err(|_| {
        ApiError::bad_request(format!(
            "Failed to parse value [{text}] for setting [{key}] must be >= {min}"
        ))
    })?;
    if n < min {
        return Err(ApiError::bad_request(format!(
            "Failed to parse value [{n}] for setting [{key}] must be >= {min}"
        )));
    }
    Ok(Some(n))
}

pub(super) async fn put_index(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "x_content_parse_exception",
                format!("[1:1] failed to parse: {e}"),
            )
        })?
    };
    let Some(root) = parsed.as_object() else {
        return Err(ApiError::bad_request("request body must be an object"));
    };
    if let Some(key) = root
        .keys()
        .find(|k| !["settings", "mappings", "aliases"].contains(&k.as_str()))
    {
        return Err(ApiError::bad_request(format!(
            "unknown key [{key}] in the create index request"
        )));
    }
    check_name(&name)?;
    let mut flat = BTreeMap::new();
    if let Some(settings) = root.get("settings") {
        flatten("", settings, &mut flat);
    }
    let flat: BTreeMap<String, Value> = flat
        .into_iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| {
            let key = if k.starts_with("index.") {
                k
            } else {
                format!("index.{k}")
            };
            (key, v)
        })
        .collect();
    let pri = parse_count(&flat, "index.number_of_shards", 1)?.unwrap_or(1);
    let rep = parse_count(&flat, "index.number_of_replicas", 0)?.unwrap_or(1);
    let (pri, rep) = (
        u16::try_from(pri).map_err(|_| ApiError::bad_request("too many shards"))?,
        u8::try_from(rep).map_err(|_| ApiError::bad_request("too many replicas"))?,
    );
    let mappings = root.get("mappings").cloned();
    let aliases = root.get("aliases").cloned();
    let actions: Vec<Value> = match &aliases {
        None => Vec::new(),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(alias, def)| {
                let mut add = def.as_object().cloned().unwrap_or_default();
                add.insert("index".into(), json!(name));
                add.insert("alias".into(), json!(alias));
                json!({"add": add})
            })
            .collect(),
        Some(_) => return Err(ApiError::bad_request("[aliases] must be an object")),
    };
    let index = name.clone();
    blocking(move || -> Result<(), ApiError> {
        st.update(|c| -> Result<(), ApiError> {
            if c.indices.iter().any(|i| i.name == index) {
                let uuid = c
                    .indices
                    .iter()
                    .find(|i| i.name == index)
                    .map_or(0, |i| i.uuid);
                let mut e = ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "resource_already_exists_exception",
                    format!("index [{index}/{}] already exists", uuid_string(uuid)),
                );
                e.extra = vec![
                    ("index_uuid", json!(uuid_string(uuid))),
                    ("index", json!(index)),
                ];
                return Err(e);
            }
            if !actions.is_empty() {
                let mut map = st.aliases.map.lock().unwrap_or_else(|e| e.into_inner());
                let mut copy = map.clone();
                // The index must exist for the alias rules: check against a copy.
                let mut probe = c.clone();
                probe.add_index(&index, pri, rep);
                aliases::apply(&probe, &mut copy, &actions)?;
                *map = copy;
            }
            c.add_index(&index, pri, rep);
            Ok(())
        })?;
        let extra: BTreeMap<String, Value> = flat
            .into_iter()
            .filter(|(k, _)| k != "index.number_of_shards" && k != "index.number_of_replicas")
            .collect();
        st.extra.set_overrides(&index, extra);
        let mut stored = st
            .created
            .mappings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match mappings {
            Some(m) => {
                stored.insert(index, m);
            }
            None => {
                stored.remove(&index);
            }
        }
        Ok(())
    })
    .await??;
    Ok(ok_json(
        json!({"acknowledged": true, "shards_acknowledged": true, "index": name}),
        &q,
    ))
}
