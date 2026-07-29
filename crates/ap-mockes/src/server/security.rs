//! The mock's security side: the permission pre-check `POST _security/user/_has_privileges`
//! (answering like an account with or without the `manage` cluster privilege, like a cluster
//! without the API, or failing) and a marker setting that `PUT _cluster/settings` refuses with a
//! 403, the way Elasticsearch refuses a user who lacks the privilege. Used by the editable limits
//! of the Relocating tab (backlog item 12).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};

use super::{ApiError, Params, Shared, Style, ok_json};

/// How `POST _security/user/_has_privileges` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privileges {
    /// 200, `has_all_requested: true`: the account may change cluster settings (the default).
    Granted,
    /// 200, `has_all_requested: false`: it may not.
    Denied,
    /// 400 `no handler found`, like an Elasticsearch (or a proxy) that has no `_security` API.
    NoSecurity,
    /// 404.
    NotFound,
    /// 500: the check itself fails.
    Broken,
}

#[derive(Default)]
pub struct Security {
    mode: Mutex<Option<Privileges>>,
    refused_setting: Mutex<Option<String>>,
    checks: AtomicU64,
}

impl Security {
    /// Chooses how the permission pre-check answers.
    pub fn set_privileges(&self, mode: Privileges) {
        *self.mode.lock().unwrap_or_else(|e| e.into_inner()) = Some(mode);
    }

    fn privileges(&self) -> Privileges {
        self.mode
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(Privileges::Granted)
    }

    /// `PUT _cluster/settings` answers 403 when its body sets (or resets) a key containing
    /// `marker`, in persistent or transient.
    pub fn refuse_setting_containing(&self, marker: Option<&str>) {
        *self
            .refused_setting
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = marker.map(str::to_owned);
    }

    /// How many permission checks reached the mock.
    pub fn privilege_checks(&self) -> u64 {
        self.checks.load(Ordering::Relaxed)
    }

    /// The 403 for a setting write that touches the refused marker.
    pub(super) fn refuse(&self, key: &str) -> Result<(), ApiError> {
        let guard = self
            .refused_setting
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match guard.as_deref() {
            Some(marker) if key.contains(marker) => Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "security_exception",
                "action [cluster:admin/settings/update] is unauthorized for user [mock] with effective roles [], this action is granted by the cluster privileges [manage,all]",
            )),
            _ => Ok(()),
        }
    }
}

/// `POST /_security/user/_has_privileges` with `{"cluster": ["manage"], "index": [{"names":
/// [...], "privileges": [...]}]}`. Cluster answers follow the mode (and the granted privileges of
/// `restrict()`), index answers the visible prefixes. A body without `cluster` and `index` is
/// answered with the single `manage` entry.
pub(super) async fn has_privileges(
    State(st): Shared,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    st.security.checks.fetch_add(1, Ordering::Relaxed);
    let granted = match st.security.privileges() {
        Privileges::Granted => true,
        Privileges::Denied => false,
        Privileges::NoSecurity => return Err(no_handler()),
        Privileges::NotFound => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "resource_not_found_exception",
                "no such API",
            ));
        }
        Privileges::Broken => return Err(ApiError::internal("the privilege check failed")),
    };
    let restrict = st.restrict();
    // ReadonlyREST (and a mock started with --no-security-api) has no `_security` API.
    if restrict.is_active() && (restrict.style() != Style::Native || st.faults.security_disabled())
    {
        return Err(no_handler());
    }
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let cluster_req: Vec<&str> = parsed["cluster"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let index_req = parsed["index"].as_array();
    if cluster_req.is_empty() && index_req.is_none() {
        let all = granted && restrict.has_cluster_privilege("manage");
        return Ok(ok_json(
            json!({
                "username": "mock",
                "has_all_requested": all,
                "cluster": {"manage": all},
                "index": {},
                "application": {},
            }),
            &q,
        ));
    }
    let mut all = true;
    let mut cluster = serde_json::Map::new();
    for p in cluster_req {
        let has = granted && restrict.has_cluster_privilege(p);
        all &= has;
        cluster.insert(p.to_owned(), json!(has));
    }
    let mut index = serde_json::Map::new();
    for entry in index_req.into_iter().flatten() {
        let names = entry["names"].as_array().into_iter().flatten();
        let privileges: Vec<&str> = entry["privileges"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for name in names.filter_map(Value::as_str) {
            let visible = restrict.is_visible(name);
            all &= visible || privileges.is_empty();
            let slot = index
                .entry(name.to_owned())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("object");
            for p in &privileges {
                slot.insert((*p).to_owned(), json!(visible));
            }
        }
    }
    Ok(ok_json(
        json!({
            "username": "mock",
            "has_all_requested": all,
            "cluster": cluster,
            "index": index,
            "application": {},
        }),
        &q,
    ))
}

fn no_handler() -> ApiError {
    ApiError::bad_request(
        "no handler found for uri [/_security/user/_has_privileges] and method [POST]",
    )
}
