//! Shard relocation (`_cluster/reroute` command `move`) and the allocation switch
//! (`cluster.routing.allocation.enable`), ARCHITECTURE 5.3.

use std::time::Duration;

use ap_api::{AllocationState, RelocateRequest};
use bytes::Bytes;
use serde_json::{Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::error::EsError;

const SETTING: &str = "cluster.routing.allocation.enable";
const TIMEOUT: Duration = Duration::from_secs(60);

/// Values `cluster.routing.allocation.enable` accepts.
pub const ALLOCATION_VALUES: [&str; 4] = ["all", "primaries", "new_primaries", "none"];

fn body(value: &Value) -> Bytes {
    Bytes::from(serde_json::to_vec(value).unwrap_or_default())
}

/// Checks a relocation request before it is sent (the ES answer for nonsense is correct but
/// cryptic).
pub fn validate_relocate(req: &RelocateRequest) -> Result<(), String> {
    for (what, value) in [
        ("index", &req.index),
        ("from_node", &req.from_node),
        ("to_node", &req.to_node),
    ] {
        if value.trim().is_empty() {
            return Err(format!("{what} must not be empty"));
        }
        if value.len() > 512 || value.chars().any(char::is_control) {
            return Err(format!("{what} is invalid"));
        }
    }
    if req.shard > u32::from(u16::MAX) {
        return Err("shard number is out of range".to_owned());
    }
    if req.from_node == req.to_node {
        return Err("from_node and to_node must differ".to_owned());
    }
    crate::ops::validate_name(&req.index)
}

/// The request body of the `move` command.
pub fn relocate_body(req: &RelocateRequest) -> Value {
    json!({"commands": [{"move": {
        "index": req.index,
        "shard": req.shard,
        "from_node": req.from_node,
        "to_node": req.to_node,
    }}]})
}

/// Moves one shard copy. Returns Elasticsearch's `acknowledged`; a refused move (no such shard,
/// target not allowed by a decider, ...) is an `Err` with ES's reason.
pub async fn relocate(
    client: &EsClient,
    auth: &BasicAuth,
    req: &RelocateRequest,
) -> Result<bool, EsError> {
    let resp = client
        .send_write(
            auth,
            WriteMethod::Post,
            "/_cluster/reroute?filter_path=acknowledged&timeout=30s&master_timeout=30s",
            Some(body(&relocate_body(req))),
            TIMEOUT,
        )
        .await?;
    let v: Value = serde_json::from_slice(&resp).map_err(|e| EsError::Invalid(e.to_string()))?;
    Ok(v.get("acknowledged")
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

fn setting_of(root: &Value, scope: &str) -> Option<String> {
    // Non-flat output nests the dotted key; a flat answer would carry it as is.
    root.pointer(&format!("/{scope}/cluster/routing/allocation/enable"))
        .or_else(|| root.get(scope)?.get(SETTING))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Combines the three layers into the effective value (transient, then persistent, then the
/// default, then `all`).
pub fn allocation_from(root: &Value) -> AllocationState {
    let persistent = setting_of(root, "persistent");
    let transient = setting_of(root, "transient");
    let default = setting_of(root, "defaults");
    let effective = transient
        .clone()
        .or_else(|| persistent.clone())
        .or_else(|| default.clone())
        .unwrap_or_else(|| "all".to_owned());
    AllocationState {
        persistent,
        transient,
        default,
        effective,
    }
}

/// Reads the allocation switch.
pub async fn get_allocation(
    client: &EsClient,
    auth: &BasicAuth,
) -> Result<AllocationState, EsError> {
    let path = "/_cluster/settings?include_defaults=true&filter_path=\
persistent.cluster.routing.allocation.enable,\
transient.cluster.routing.allocation.enable,\
defaults.cluster.routing.allocation.enable";
    let root: Value = client.get_json(auth, path).await?;
    Ok(allocation_from(&root))
}

/// Sets the persistent allocation switch; `None` resets it to the default.
pub async fn set_allocation(
    client: &EsClient,
    auth: &BasicAuth,
    value: Option<&str>,
) -> Result<(), EsError> {
    let payload = json!({"persistent": {SETTING: value}});
    client
        .send_write(
            auth,
            WriteMethod::Put,
            "/_cluster/settings?filter_path=acknowledged",
            Some(body(&payload)),
            TIMEOUT,
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> RelocateRequest {
        RelocateRequest {
            index: "logs-1".into(),
            shard: 2,
            from_node: "n1".into(),
            to_node: "n2".into(),
        }
    }

    #[test]
    fn relocate_body_shape() {
        assert_eq!(
            relocate_body(&req()),
            json!({"commands": [{"move": {"index": "logs-1", "shard": 2, "from_node": "n1", "to_node": "n2"}}]})
        );
    }

    #[test]
    fn relocate_validation() {
        assert!(validate_relocate(&req()).is_ok());
        for bad in [
            RelocateRequest {
                index: "".into(),
                ..req()
            },
            RelocateRequest {
                index: "logs-*".into(),
                ..req()
            },
            RelocateRequest {
                index: "_all".into(),
                ..req()
            },
            RelocateRequest {
                from_node: " ".into(),
                ..req()
            },
            RelocateRequest {
                to_node: "n1".into(),
                ..req()
            },
            RelocateRequest {
                shard: 70_000,
                ..req()
            },
        ] {
            assert!(validate_relocate(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn allocation_layers() {
        let a = allocation_from(&json!({}));
        assert_eq!(a.effective, "all");
        assert_eq!((a.persistent, a.transient, a.default), (None, None, None));
        let a = allocation_from(&json!({
            "persistent": {"cluster": {"routing": {"allocation": {"enable": "primaries"}}}},
            "transient": {},
            "defaults": {"cluster": {"routing": {"allocation": {"enable": "all"}}}}}));
        assert_eq!(a.effective, "primaries");
        assert_eq!(a.persistent.as_deref(), Some("primaries"));
        assert_eq!(a.default.as_deref(), Some("all"));
        let a = allocation_from(&json!({
            "persistent": {"cluster.routing.allocation.enable": "primaries"},
            "transient": {"cluster.routing.allocation.enable": "none"}}));
        assert_eq!(a.effective, "none");
        let a = allocation_from(
            &json!({"defaults": {"cluster": {"routing": {"allocation": {"enable": "new_primaries"}}}}}),
        );
        assert_eq!(a.effective, "new_primaries");
    }
}
