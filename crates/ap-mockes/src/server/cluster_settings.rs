//! The known cluster settings of the mock: about 900 keys with realistic default values (taken
//! from a real ES 9.3 `include_defaults` answer, node specific values scrubbed) and a flag for
//! each telling whether Elasticsearch accepts it in `PUT _cluster/settings` (dynamic) or not.
//! Writes are checked the way ES checks them (its error texts), so the settings editor can be
//! exercised against a list of realistic size, including its refusals.

use std::sync::OnceLock;

use axum::http::StatusCode;
use serde_json::Value;

use super::ApiError;

const DATA: &str = include_str!("../../data/cluster-defaults.json");

pub struct Known {
    pub key: String,
    pub default: Value,
    pub dynamic: bool,
}

pub fn known() -> &'static [Known] {
    static CELL: OnceLock<Vec<Known>> = OnceLock::new();
    CELL.get_or_init(|| {
        let rows: Vec<(String, Value, bool)> =
            serde_json::from_str(DATA).expect("cluster-defaults.json is valid");
        rows.into_iter()
            .map(|(key, default, dynamic)| Known {
                key,
                default,
                dynamic,
            })
            .collect()
    })
}

/// Prefixes of dynamic settings with free-form keys (not in the defaults list).
const OPEN_PREFIXES: &[&str] = &[
    "logger.",
    "cluster.remote.",
    "cluster.metadata.",
    "cluster.routing.allocation.include.",
    "cluster.routing.allocation.exclude.",
    "cluster.routing.allocation.require.",
    "cluster.routing.allocation.awareness.force.",
    "xpack.security.audit.logfile.events.ignore_filters.",
];

fn bad(reason: String) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "illegal_argument_exception",
        reason,
    )
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Checks one update of `scope` (`persistent` or `transient`) the way ES does. `null` (a reset)
/// is checked for the key only.
pub fn check(scope: &str, key: &str, value: &Value) -> Result<(), ApiError> {
    let Some(known) = known().iter().find(|k| k.key == key) else {
        if OPEN_PREFIXES.iter().any(|p| key.starts_with(p)) {
            return Ok(());
        }
        return Err(bad(format!("{scope} setting [{key}], not recognized")));
    };
    if !known.dynamic {
        return Err(bad(format!(
            "{scope} setting [{key}], not dynamically updateable"
        )));
    }
    if value.is_null() {
        return Ok(());
    }
    let new = text(value);
    match known.default.as_str() {
        Some("true" | "false") if new != "true" && new != "false" => Err(bad(format!(
            "Failed to parse value [{new}] as only [true] or [false] are allowed."
        ))),
        Some(d) if !d.is_empty() && d.parse::<i64>().is_ok() && new.parse::<i64>().is_err() => Err(
            bad(format!("failed to parse value [{new}] for setting [{key}]")),
        ),
        _ => Ok(()),
    }
}
