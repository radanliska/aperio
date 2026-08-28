//! `GET /c/{c}/capabilities` and `GET /c/{c}/capabilities/indices` (ARCHITECTURE 5.25): what the
//! account may do, asked of Elasticsearch's `_security` API. Read-only; the answers only pre-fill
//! the UI, Elasticsearch still decides every request.

use std::sync::Arc;

use ap_api::{Capabilities, IndexCapabilities};
use ap_es::capabilities::{MAX_NAME_LEN, MAX_NAMES, fetch_indices};
use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::detail::es_context;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// `GET /c/{c}/capabilities`.
pub async fn cluster(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Json<Capabilities>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let answer = state
        .capability_cache
        .cluster(&client, &auth, &creds.cluster, &creds.cache_key)
        .await?;
    note_capabilities(&answer);
    Ok(Json((*answer).clone()))
}

/// Debug event: what the account may do (the verdict per action id; restricted accounts are
/// the ones with `false`). Action ids and counts only.
fn note_capabilities(answer: &ap_api::Capabilities) {
    ap_debug::emit(ap_debug::Level::Debug, "capabilities", "cluster", |f| {
        let denied: Vec<&str> = answer
            .capabilities
            .iter()
            .filter(|(_, v)| **v == Some(false))
            .map(|(k, _)| k.as_str())
            .collect();
        f.b("security_api", answer.security_api)
            .u(
                "granted",
                answer
                    .capabilities
                    .values()
                    .filter(|v| **v == Some(true))
                    .count() as u64,
            )
            .u("denied", denied.len() as u64)
            .u(
                "unknown",
                answer.capabilities.values().filter(|v| v.is_none()).count() as u64,
            )
            .value("denied_actions", serde_json::json!(denied));
    });
}

#[derive(Deserialize)]
pub struct IndicesQuery {
    /// Comma-separated index names or patterns.
    names: Option<String>,
}

/// Splits and validates `names`: 1 to [`MAX_NAMES`] entries of at most [`MAX_NAME_LEN`] bytes,
/// no control characters.
fn parse_names(raw: Option<&str>) -> Result<Vec<String>, ApiErr> {
    let mut names: Vec<String> = Vec::new();
    for name in raw.unwrap_or("").split(',').map(str::trim) {
        if name.is_empty() || names.iter().any(|n| n == name) {
            continue;
        }
        if name.len() > MAX_NAME_LEN || name.chars().any(char::is_control) {
            return Err(ApiErr::bad_request("invalid index name in `names`"));
        }
        names.push(name.to_owned());
    }
    if names.is_empty() {
        return Err(ApiErr::bad_request("`names` needs at least one index name"));
    }
    if names.len() > MAX_NAMES {
        return Err(ApiErr::bad_request(format!(
            "`names` takes at most {MAX_NAMES} names"
        )));
    }
    Ok(names)
}

/// `GET /c/{c}/capabilities/indices?names=a,b`.
pub async fn indices(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<IndicesQuery>,
) -> Result<Json<IndexCapabilities>, ApiErr> {
    let names = parse_names(query.names.as_deref())?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(fetch_indices(&client, &auth, &names).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_split_trimmed_and_deduplicated() {
        assert_eq!(
            parse_names(Some("a, b,a,,logs-*")).unwrap(),
            ["a", "b", "logs-*"]
        );
    }

    #[test]
    fn empty_too_many_and_odd_names_are_refused() {
        assert!(parse_names(None).is_err());
        assert!(parse_names(Some(" , ")).is_err());
        assert!(parse_names(Some("a\nb")).is_err());
        assert!(parse_names(Some(&"x".repeat(MAX_NAME_LEN + 1))).is_err());
        let many: Vec<String> = (0..=MAX_NAMES).map(|i| format!("i{i}")).collect();
        assert!(parse_names(Some(&many.join(","))).is_err());
    }
}
