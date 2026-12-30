//! Rolling over and deleting one data stream (ARCHITECTURE 5.28). Both act on a literal stream
//! name: a wildcard or a list is refused before anything is sent. The calls are built and
//! validated here, so the UI can show exactly what is sent.

use ap_api::{
    DataStreamDeleteResponse, DataStreamRolloverCondition, DataStreamRolloverConditions,
    DataStreamRolloverRequest, DataStreamRolloverResponse,
};
use serde_json::{Map, Value, json};

use crate::client::WriteMethod;
use crate::detail::validate_index_name;
use crate::error::EsError;
use crate::ilm::WriteCall;
use crate::query::QueryError;

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

/// A data stream name for a write: the rules of an index name (no wildcard, no comma, no slash).
pub fn validate_stream_name(name: &str) -> Result<(), QueryError> {
    validate_index_name(name).map_err(|_| {
        bad("a data stream name must be exact: no wildcards, lists, or special characters")
    })
}

/// `5d`, `12h`, `30m`, `10s`, `500ms`, `2micros`, `1nanos`: digits and an Elasticsearch unit.
fn valid_time(v: &str) -> bool {
    let digits = v.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && digits <= 12
        && matches!(
            &v[digits..],
            "d" | "h" | "m" | "s" | "ms" | "micros" | "nanos"
        )
}

/// `50gb`, `1.5tb`, `100mb`: a number and a byte unit.
fn valid_size(v: &str) -> bool {
    let end = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(v.len());
    let (num, unit) = v.split_at(end);
    !num.is_empty()
        && num.len() <= 12
        && num.matches('.').count() <= 1
        && !num.starts_with('.')
        && !num.ends_with('.')
        && matches!(unit, "b" | "kb" | "mb" | "gb" | "tb" | "pb")
}

fn conditions_body(c: &DataStreamRolloverConditions) -> Result<Option<Value>, QueryError> {
    let mut map = Map::new();
    if let Some(age) = c.max_age.as_deref().filter(|s| !s.is_empty()) {
        if !valid_time(age) {
            return Err(bad("max_age must be a time value such as 7d or 12h"));
        }
        map.insert("max_age".into(), json!(age));
    }
    if let Some(docs) = c.max_docs {
        if docs == 0 {
            return Err(bad("max_docs must be at least 1"));
        }
        map.insert("max_docs".into(), json!(docs));
    }
    if let Some(size) = c
        .max_primary_shard_size
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        if !valid_size(size) {
            return Err(bad(
                "max_primary_shard_size must be a size such as 50gb or 500mb",
            ));
        }
        map.insert("max_primary_shard_size".into(), json!(size));
    }
    Ok((!map.is_empty()).then(|| json!({ "conditions": map })))
}

/// `POST {stream}/_rollover[?dry_run=true]`.
pub fn rollover_call(
    stream: &str,
    request: &DataStreamRolloverRequest,
) -> Result<WriteCall, QueryError> {
    validate_stream_name(stream)?;
    let body = match &request.conditions {
        Some(c) => conditions_body(c)?,
        None => None,
    };
    Ok(WriteCall {
        method: WriteMethod::Post,
        path: format!(
            "/{}/_rollover{}",
            crate::detail::path_segment(stream),
            if request.dry_run { "?dry_run=true" } else { "" }
        ),
        body,
    })
}

/// `DELETE _data_stream/{stream}`: the stream and all its backing indices.
pub fn delete_call(stream: &str) -> Result<WriteCall, QueryError> {
    validate_stream_name(stream)?;
    Ok(WriteCall {
        method: WriteMethod::Delete,
        path: format!("/_data_stream/{}", crate::detail::path_segment(stream)),
        body: None,
    })
}

/// Reads the answer of a rollover: `{acknowledged, old_index, new_index, rolled_over, dry_run,
/// conditions: {"[max_age: 7d]": true}}`.
pub fn parse_rollover(
    stream: &str,
    request_dry_run: bool,
    answer: &Value,
) -> Result<DataStreamRolloverResponse, EsError> {
    let Some(obj) = answer.as_object() else {
        return Err(EsError::Invalid(
            "the rollover answer is not an object".into(),
        ));
    };
    let text = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_owned);
    let flag = |k: &str| obj.get(k).and_then(Value::as_bool);
    let mut conditions: Vec<DataStreamRolloverCondition> = obj
        .get("conditions")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| DataStreamRolloverCondition {
                    condition: k
                        .strip_prefix('[')
                        .and_then(|s| s.strip_suffix(']'))
                        .unwrap_or(k)
                        .to_owned(),
                    met: v.as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    conditions.sort_by(|a, b| a.condition.cmp(&b.condition));
    Ok(DataStreamRolloverResponse {
        stream: stream.to_owned(),
        dry_run: flag("dry_run").unwrap_or(request_dry_run),
        rolled_over: flag("rolled_over").unwrap_or(false),
        acknowledged: flag("acknowledged").unwrap_or(false),
        old_index: text("old_index"),
        new_index: text("new_index"),
        conditions,
    })
}

pub fn parse_delete(stream: &str, answer: &Value) -> DataStreamDeleteResponse {
    DataStreamDeleteResponse {
        stream: stream.to_owned(),
        acknowledged: answer.get("acknowledged") != Some(&Value::Bool(false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(dry: bool, c: Option<DataStreamRolloverConditions>) -> DataStreamRolloverRequest {
        DataStreamRolloverRequest {
            dry_run: dry,
            conditions: c,
        }
    }

    #[test]
    fn rollover_is_built_for_a_literal_name_only() {
        let call = rollover_call("logs-app", &req(false, None)).unwrap();
        assert_eq!(call.path, "/logs-app/_rollover");
        assert!(call.body.is_none());
        let dry = rollover_call("logs-app", &req(true, None)).unwrap();
        assert_eq!(dry.path, "/logs-app/_rollover?dry_run=true");
        for name in ["logs-*", "a,b", "_all", "a/b", ""] {
            assert!(rollover_call(name, &req(false, None)).is_err(), "{name}");
            assert!(delete_call(name).is_err(), "{name}");
        }
    }

    #[test]
    fn conditions_are_validated_and_sent() {
        let c = DataStreamRolloverConditions {
            max_age: Some("7d".into()),
            max_docs: Some(1000),
            max_primary_shard_size: Some("50gb".into()),
        };
        let call = rollover_call("s", &req(false, Some(c))).unwrap();
        assert_eq!(
            call.body.unwrap(),
            json!({"conditions": {"max_age": "7d", "max_docs": 1000, "max_primary_shard_size": "50gb"}})
        );
        for bad_age in ["7", "d", "7days", "-1d", "1.5d"] {
            let c = DataStreamRolloverConditions {
                max_age: Some(bad_age.into()),
                ..Default::default()
            };
            assert!(
                rollover_call("s", &req(false, Some(c))).is_err(),
                "{bad_age}"
            );
        }
        for bad_size in ["gb", "50", "50GB", "1..5gb", "50 gb"] {
            let c = DataStreamRolloverConditions {
                max_primary_shard_size: Some(bad_size.into()),
                ..Default::default()
            };
            assert!(
                rollover_call("s", &req(false, Some(c))).is_err(),
                "{bad_size}"
            );
        }
        let zero = DataStreamRolloverConditions {
            max_docs: Some(0),
            ..Default::default()
        };
        assert!(rollover_call("s", &req(false, Some(zero))).is_err());
        // Empty conditions mean an unconditional rollover.
        let call = rollover_call("s", &req(false, Some(Default::default()))).unwrap();
        assert!(call.body.is_none());
    }

    #[test]
    fn delete_targets_the_stream_endpoint() {
        let call = delete_call(".logs-x").unwrap();
        assert_eq!(call.method, WriteMethod::Delete);
        assert_eq!(call.path, "/_data_stream/.logs-x");
    }

    #[test]
    fn the_rollover_answer_is_read() {
        let a = json!({"acknowledged": true, "shards_acknowledged": true, "old_index": ".ds-s-2026.01.01-000001",
            "new_index": ".ds-s-2026.01.02-000002", "rolled_over": true, "dry_run": false,
            "lazy": false, "conditions": {"[max_docs: 5]": true, "[max_age: 7d]": false}});
        let r = parse_rollover("s", false, &a).unwrap();
        assert!(r.rolled_over && r.acknowledged && !r.dry_run);
        assert_eq!(r.old_index.as_deref(), Some(".ds-s-2026.01.01-000001"));
        assert_eq!(r.new_index.as_deref(), Some(".ds-s-2026.01.02-000002"));
        assert_eq!(
            r.conditions,
            vec![
                DataStreamRolloverCondition {
                    condition: "max_age: 7d".into(),
                    met: false
                },
                DataStreamRolloverCondition {
                    condition: "max_docs: 5".into(),
                    met: true
                },
            ]
        );
        let dry = parse_rollover("s", true, &json!({"acknowledged": false, "rolled_over": false, "dry_run": true, "old_index": "a", "new_index": "b", "conditions": {}})).unwrap();
        assert!(dry.dry_run && !dry.rolled_over);
        assert!(parse_rollover("s", false, &json!([])).is_err());
    }
}
