//! The Create index screen (ARCHITECTURE 5.20): validation of the name and the body, `PUT
//! /{index}`, the definition of an existing index (settings and mappings without the keys that
//! cannot be set at creation), and the index template preview.
//!
//! Bodies are never logged. Elasticsearch has the last word on everything that is not a plain
//! shape error.

use std::collections::BTreeMap;

use ap_api::{CreateIndexAck, IndexDefinition, TemplatePreview, TemplateRef};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::{
    index_mappings, index_settings, parse_sized, path_segment, validate_index_name,
};
use crate::error::EsError;
use crate::query::QueryError;

/// Settings that Elasticsearch fills in or refuses at creation: exact keys. The definition of an
/// existing index leaves them out. One list, used by [`strip_read_only`] only.
pub const READ_ONLY_SETTING_KEYS: &[&str] = &[
    "index.uuid",
    "index.creation_date",
    "index.provided_name",
    "index.version.created",
    "index.version.upgraded",
    "index.version.created_string",
    "index.version.upgraded_string",
    "index.verified_before_close",
    "index.history.uuid",
];

/// Settings that Elasticsearch fills in or refuses at creation: key prefixes (resize and
/// shrink bookkeeping, the recovery source, searchable snapshot internals).
pub const READ_ONLY_SETTING_PREFIXES: &[&str] = &[
    "index.resize.source.",
    "index.shrink.source.",
    "index.routing.allocation.initial_recovery.",
    "index.store.snapshot.",
];

/// True for a setting that cannot be copied into a new index.
pub fn is_read_only_setting(key: &str) -> bool {
    READ_ONLY_SETTING_KEYS.contains(&key)
        || READ_ONLY_SETTING_PREFIXES
            .iter()
            .any(|p| key.starts_with(p))
}

/// Splits flat settings into the ones that can be set and the keys that were removed.
pub fn strip_read_only(settings: Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
    let mut kept = Map::new();
    let mut removed = Vec::new();
    for (key, value) in settings {
        if is_read_only_setting(&key) {
            removed.push(key);
        } else {
            kept.insert(key, value);
        }
    }
    (kept, removed)
}

/// The name of an index to create: the rules of reading routes plus lowercase.
pub fn validate_new_index_name(name: &str) -> Result<(), QueryError> {
    validate_index_name(name)?;
    if name.chars().any(char::is_uppercase) {
        return Err(QueryError::BadRequest(
            "invalid index name: must be lowercase".to_owned(),
        ));
    }
    Ok(())
}

/// The validated body of `PUT /indices/{name}`: each part is a JSON object when present.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateBody {
    pub settings: Option<Map<String, Value>>,
    pub mappings: Option<Map<String, Value>>,
    pub aliases: Option<Map<String, Value>>,
}

impl CreateBody {
    /// The body forwarded to Elasticsearch: only the parts that were given.
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        for (key, part) in [
            ("settings", &self.settings),
            ("mappings", &self.mappings),
            ("aliases", &self.aliases),
        ] {
            if let Some(map) = part {
                out.insert(key.to_owned(), Value::Object(map.clone()));
            }
        }
        Value::Object(out)
    }
}

/// Checks the shape of the body: an object with the optional `settings`, `mappings`, and
/// `aliases`, each an object (`null` counts as absent). Other keys are refused.
pub fn parse_create_body(body: Value) -> Result<CreateBody, QueryError> {
    let bad = |m: String| Err(QueryError::BadRequest(m));
    let Value::Object(mut root) = body else {
        return bad("the body must be a JSON object".to_owned());
    };
    if let Some(other) = root
        .keys()
        .find(|k| !matches!(k.as_str(), "settings" | "mappings" | "aliases"))
    {
        return bad(format!(
            "unexpected field {other:?}; the body has only \"settings\", \"mappings\", and \"aliases\""
        ));
    }
    let mut take = |key: &str| -> Result<Option<Map<String, Value>>, QueryError> {
        match root.remove(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Object(map)) => Ok(Some(map)),
            Some(_) => Err(QueryError::BadRequest(format!(
                "{key:?} must be a JSON object"
            ))),
        }
    };
    Ok(CreateBody {
        settings: take("settings")?,
        mappings: take("mappings")?,
        aliases: take("aliases")?,
    })
}

/// `PUT /{name}` with the parts given. Returns the acknowledgement of Elasticsearch; its errors
/// (an existing index, a shard limit, a bad mapping) come back as [`EsError`] unchanged.
pub async fn put_index(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
    body: &CreateBody,
) -> Result<CreateIndexAck, EsError> {
    #[derive(Deserialize)]
    struct Ack {
        #[serde(default)]
        acknowledged: bool,
        #[serde(default)]
        shards_acknowledged: bool,
        index: Option<String>,
    }
    let bytes =
        serde_json::to_vec(&body.to_value()).map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .send_write(
            auth,
            WriteMethod::Put,
            &format!("/{}", path_segment(name)),
            Some(Bytes::from(bytes)),
            // Creating an index waits for the shards to start (up to 30 s by default).
            std::time::Duration::from_secs(60),
        )
        .await?;
    let ack: Ack = parse_sized(out).await?;
    Ok(CreateIndexAck {
        acknowledged: ack.acknowledged,
        shards_acknowledged: ack.shards_acknowledged,
        index: ack.index.unwrap_or_else(|| name.to_owned()),
    })
}

/// Settings and mappings of an existing index for "copy from existing".
pub async fn index_definition(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<IndexDefinition, EsError> {
    let (settings, mappings) = tokio::join!(
        index_settings(client, auth, name, false),
        index_mappings(client, auth, name)
    );
    let settings = settings?;
    let mappings = mappings?;
    let Some(mappings) = mappings.mappings else {
        return Err(EsError::Invalid(
            "the mappings of this index are too large to copy".to_owned(),
        ));
    };
    let (settings, removed_keys) = strip_read_only(settings.settings.into_iter().collect());
    Ok(IndexDefinition {
        name: name.to_owned(),
        settings,
        mappings,
        removed_keys,
    })
}

// ---- template preview ----

/// Which templates to ask for: names, patterns, and priority only.
const TEMPLATE_LIST_PATH: &str = "/_index_template?filter_path=index_templates.name,index_templates.index_template.index_patterns,index_templates.index_template.priority";

/// `*` wildcards only (what index patterns of templates use).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Flattens nested settings (`{"index": {"number_of_shards": "1"}}`) into dotted keys; a key
/// that already is flat stays as it is, and every key gets the `index.` prefix like
/// Elasticsearch reports index settings.
pub fn flatten_settings(settings: &Value) -> Map<String, Value> {
    fn walk(prefix: &str, value: &Value, out: &mut Map<String, Value>) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                for (k, v) in map {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(&key, v, out);
                }
            }
            Value::Object(_) => {}
            other => {
                out.insert(prefix.to_owned(), other.clone());
            }
        }
    }
    let mut flat = Map::new();
    walk("", settings, &mut flat);
    flat.into_iter()
        .map(|(k, v)| {
            if k.starts_with("index.") {
                (k, v)
            } else {
                (format!("index.{k}"), v)
            }
        })
        .collect()
}

#[derive(Deserialize, Default)]
struct Simulated {
    #[serde(default)]
    template: SimulatedTemplate,
    #[serde(default)]
    overlapping: Vec<SimulatedOverlap>,
}

#[derive(Deserialize, Default)]
struct SimulatedTemplate {
    #[serde(default)]
    settings: Value,
    #[serde(default)]
    mappings: Value,
    #[serde(default)]
    aliases: Value,
}

#[derive(Deserialize)]
struct SimulatedOverlap {
    name: String,
    #[serde(default)]
    index_patterns: Vec<String>,
}

#[derive(Deserialize, Default)]
struct TemplateList {
    #[serde(default)]
    index_templates: Vec<ListedTemplate>,
}

#[derive(Deserialize)]
struct ListedTemplate {
    name: String,
    #[serde(default)]
    index_template: ListedBody,
}

#[derive(Deserialize, Default)]
struct ListedBody {
    #[serde(default)]
    index_patterns: Vec<String>,
    priority: Option<i64>,
}

/// The template with the highest priority among those whose patterns match `name` (a template
/// without a priority counts as 0). `None` when no listed template matches.
pub fn winning_template(
    list: &[(String, Vec<String>, Option<i64>)],
    name: &str,
) -> Option<TemplateRef> {
    list.iter()
        .filter(|(_, patterns, _)| patterns.iter().any(|p| glob_match(p, name)))
        .max_by_key(|(_, _, priority)| priority.unwrap_or(0))
        .map(|(n, patterns, priority)| TemplateRef {
            name: n.clone(),
            index_patterns: patterns.clone(),
            priority: Some(priority.unwrap_or(0)),
        })
}

/// `POST _index_template/_simulate_index/{name}`: what a new index of that name would get.
/// Elasticsearch does not say which template wins, so the template list (names, patterns, and
/// priorities only) is read as well to find it; when that read fails (for example without the
/// privilege), the winner stays unknown (`template: null`) and the rest is still answered.
pub async fn template_preview(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<TemplatePreview, EsError> {
    let simulate_path = format!("/_index_template/_simulate_index/{}", path_segment(name));
    let simulate = client.send_write(
        auth,
        WriteMethod::Post,
        &simulate_path,
        None,
        std::time::Duration::from_secs(30),
    );
    let list = client.get_bytes(auth, TEMPLATE_LIST_PATH);
    let (simulated, list) = tokio::join!(simulate, list);
    let simulated: Simulated = parse_sized(simulated?).await?;
    let listed: Vec<(String, Vec<String>, Option<i64>)> = match list {
        Ok(bytes) => parse_sized::<TemplateList>(bytes)
            .await
            .map(|l| {
                l.index_templates
                    .into_iter()
                    .map(|t| {
                        (
                            t.name,
                            t.index_template.index_patterns,
                            t.index_template.priority,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let template = winning_template(&listed, name);
    let priorities: BTreeMap<&str, Option<i64>> =
        listed.iter().map(|(n, _, p)| (n.as_str(), *p)).collect();
    let overlapping: Vec<TemplateRef> = simulated
        .overlapping
        .into_iter()
        .map(|o| TemplateRef {
            priority: priorities
                .get(o.name.as_str())
                .copied()
                .map(|p| p.unwrap_or(0)),
            name: o.name,
            index_patterns: o.index_patterns,
        })
        .collect();
    let settings = flatten_settings(&simulated.template.settings);
    let object = |v: Value| {
        if v.is_object() {
            v
        } else {
            Value::Object(Map::new())
        }
    };
    let mappings = object(simulated.template.mappings);
    let aliases = object(simulated.template.aliases);
    let empty = |v: &Value| v.as_object().is_none_or(Map::is_empty);
    let matched =
        template.is_some() || !settings.is_empty() || !empty(&mappings) || !empty(&aliases);
    Ok(TemplatePreview {
        name: name.to_owned(),
        matched,
        template,
        settings,
        mappings,
        aliases,
        overlapping,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn name_error(name: &str) -> String {
        let QueryError::BadRequest(m) = validate_new_index_name(name).expect_err("refused");
        m
    }

    #[test]
    fn accepts_plain_names() {
        for name in ["a", "logs-2026.11.05", "my_index", "a-b_c.d", "ünï"] {
            assert!(validate_new_index_name(name).is_ok(), "{name}");
        }
        assert!(validate_new_index_name(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn refuses_the_rules_of_elasticsearch() {
        assert!(name_error("").contains("empty"));
        assert!(name_error(&"a".repeat(256)).contains("255"));
        assert!(name_error("Upper").contains("lowercase"));
        assert!(name_error(".").contains(". or .."));
        assert!(name_error("..").contains(". or .."));
        for name in ["_a", "-a", "+a"] {
            assert!(name_error(name).contains("must not start"), "{name}");
        }
        for ch in ['\\', '/', '*', '?', '"', '<', '>', '|', ' ', ',', '#', ':'] {
            assert!(validate_new_index_name(&format!("a{ch}b")).is_err(), "{ch}");
        }
    }

    #[test]
    fn counts_bytes_not_characters() {
        // 128 two-byte characters are 256 bytes.
        assert!(name_error(&"é".repeat(128)).contains("255"));
    }

    #[test]
    fn body_shape() {
        let ok = parse_create_body(json!({"settings": {"a": 1}, "mappings": null})).expect("ok");
        assert!(ok.settings.is_some() && ok.mappings.is_none() && ok.aliases.is_none());
        assert_eq!(ok.to_value(), json!({"settings": {"a": 1}}));
        assert_eq!(
            parse_create_body(json!({})).expect("ok"),
            CreateBody::default()
        );
        for bad in [
            json!([]),
            json!("x"),
            json!({"settings": []}),
            json!({"mappings": "x"}),
            json!({"aliases": 3}),
            json!({"extra": {}}),
        ] {
            assert!(parse_create_body(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn strips_read_only_settings() {
        let settings = json!({
            "index.uuid": "u", "index.creation_date": "1", "index.provided_name": "n",
            "index.version.created": "8", "index.version.upgraded": "9",
            "index.resize.source.name": "x", "index.resize.source.uuid": "y",
            "index.routing.allocation.initial_recovery._id": "n1",
            "index.number_of_shards": "3", "index.refresh_interval": "5s",
            "index.routing.allocation.include._tier_preference": "data_hot",
        });
        let Value::Object(map) = settings else {
            unreachable!()
        };
        let (kept, removed) = strip_read_only(map);
        assert_eq!(
            kept.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "index.number_of_shards",
                "index.refresh_interval",
                "index.routing.allocation.include._tier_preference"
            ]
        );
        assert_eq!(removed.len(), 8);
        assert!(removed.contains(&"index.resize.source.uuid".to_owned()));
    }

    #[test]
    fn globs() {
        assert!(glob_match("logs-*", "logs-a"));
        assert!(glob_match("logs-*", "logs-"));
        assert!(!glob_match("logs-*", "log"));
        assert!(glob_match("*", "x"));
        assert!(glob_match("a*c*e", "abcde"));
        assert!(!glob_match("a*c*e", "abcdf"));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exactly"));
    }

    #[test]
    fn flattens_template_settings() {
        let flat = flatten_settings(&json!({"index": {"number_of_shards": "2",
            "routing": {"allocation": {"include": {"_tier": "hot"}}}}, "refresh_interval": "5s"}));
        assert_eq!(flat["index.number_of_shards"], "2");
        assert_eq!(flat["index.routing.allocation.include._tier"], "hot");
        assert_eq!(flat["index.refresh_interval"], "5s");
        assert!(flatten_settings(&json!({})).is_empty());
    }

    #[test]
    fn the_highest_priority_wins() {
        let list = vec![
            ("low".to_owned(), vec!["logs-*".to_owned()], Some(10)),
            ("high".to_owned(), vec!["lo*".to_owned()], Some(200)),
            ("other".to_owned(), vec!["m*".to_owned()], Some(500)),
        ];
        assert_eq!(winning_template(&list, "logs-a").expect("hit").name, "high");
        assert_eq!(winning_template(&list, "m1").expect("hit").name, "other");
        assert!(winning_template(&list, "zzz").is_none());
    }
}
