//! What the account may do, asked once through `POST _security/user/_has_privileges` (the native
//! `_security` API; ARCHITECTURE 5.25). Used to grey out controls before the user tries them.
//!
//! The answer is a map from a stable action id (the ids the UI uses) to `true`, `false`, or
//! `null` (unknown: ReadonlyREST and proxies have no such API, or the check itself failed). The
//! check never decides anything by itself: Elasticsearch still enforces every request, and a
//! refusal that arrives anyway is learned by the UI.

use std::collections::BTreeMap;
use std::time::Duration;

use ap_api::{Capabilities, IndexCapabilities};
use bytes::Bytes;
use serde_json::{Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::error::EsError;
use crate::ttlcache::TtlCache;

/// How long a cluster answer is kept per (cluster, user).
pub const CAPABILITIES_TTL: Duration = Duration::from_secs(60);

/// Action id -> the cluster privilege that grants it. The ids are shared with the UI
/// (`web/src/lib/access.svelte.ts`).
pub const CLUSTER_ACTIONS: [(&str, &str); 18] = [
    ("cluster.read", "monitor"),
    ("settings.write", "manage"),
    ("relocating.limits", "manage"),
    ("shards.relocate", "manage"),
    ("ilm.read", "read_ilm"),
    ("ilm.policy.write", "manage_ilm"),
    ("ilm.operate", "manage_ilm"),
    ("templates.read", "monitor"),
    ("templates.write", "manage_index_templates"),
    ("snapshots.read", "monitor_snapshot"),
    ("snapshots.create", "create_snapshot"),
    ("snapshots.delete", "manage"),
    ("snapshots.restore", "manage"),
    ("repositories.write", "manage"),
    ("slm.read", "read_slm"),
    ("slm.policy.write", "manage_slm"),
    ("slm.execute", "manage_slm"),
    ("slm.operate", "manage_slm"),
];

/// The index privileges that are checked for index names.
pub const INDEX_PRIVILEGES: [&str; 8] = [
    "view_index_metadata",
    "monitor",
    "read",
    "write",
    "manage",
    "create_index",
    "delete_index",
    "manage_ilm",
];

/// Most names one index check takes, and the longest one.
pub const MAX_NAMES: usize = 50;
pub const MAX_NAME_LEN: usize = 255;

const PATH: &str = "/_security/user/_has_privileges";
const TIMEOUT: Duration = Duration::from_secs(10);

/// The distinct cluster privileges of [`CLUSTER_ACTIONS`], in table order.
fn cluster_privileges() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for (_, privilege) in CLUSTER_ACTIONS {
        if !out.contains(&privilege) {
            out.push(privilege);
        }
    }
    out
}

/// The request body of the cluster check.
pub fn cluster_body() -> Value {
    json!({ "cluster": cluster_privileges() })
}

/// The action ids and what each needs, for the answer's `privileges` field.
pub fn privilege_table() -> BTreeMap<String, String> {
    CLUSTER_ACTIONS
        .iter()
        .map(|(id, privilege)| ((*id).to_owned(), format!("cluster:{privilege}")))
        .collect()
}

/// Reads the answer of the cluster check: `cluster.<privilege>` of every action. A privilege the
/// answer does not mention is unknown.
pub fn actions_from(body: &Value) -> BTreeMap<String, Option<bool>> {
    CLUSTER_ACTIONS
        .iter()
        .map(|(id, privilege)| {
            let verdict = body
                .get("cluster")
                .and_then(|c| c.get(*privilege))
                .and_then(Value::as_bool);
            ((*id).to_owned(), verdict)
        })
        .collect()
}

/// True for the answers that mean "there is no such API for you": 404, 403, and the 400, 405 and
/// 501 that Elasticsearch (or a proxy) gives unknown routes.
pub fn api_is_missing(e: &EsError) -> bool {
    match e {
        EsError::NotFound(_) | EsError::Forbidden(_) => true,
        EsError::Es(f) => matches!(f.status, 400 | 405 | 501),
        _ => false,
    }
}

async fn ask(client: &EsClient, auth: &BasicAuth, body: &Value) -> Result<Option<Value>, EsError> {
    let bytes = serde_json::to_vec(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    match client
        .send_write(
            auth,
            WriteMethod::Post,
            PATH,
            Some(Bytes::from(bytes)),
            TIMEOUT,
        )
        .await
    {
        Ok(answer) => Ok(serde_json::from_slice::<Value>(&answer).ok()),
        // No `_security` API, or the account may not ask: unknown, not an error. A 401 and a
        // transport failure are errors (never kept by the cache).
        Err(e) if api_is_missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Asks Elasticsearch what the account holds at cluster level.
pub async fn fetch_cluster(client: &EsClient, auth: &BasicAuth) -> Result<Capabilities, EsError> {
    let answer = ask(client, auth, &cluster_body()).await?;
    let (security_api, capabilities) = match &answer {
        Some(body) if body.is_object() => (true, actions_from(body)),
        _ => (
            false,
            CLUSTER_ACTIONS
                .iter()
                .map(|(id, _)| ((*id).to_owned(), None))
                .collect(),
        ),
    };
    Ok(Capabilities {
        security_api,
        capabilities,
        privileges: privilege_table(),
    })
}

/// Checks the index privileges for `names` (index names or patterns).
pub async fn fetch_indices(
    client: &EsClient,
    auth: &BasicAuth,
    names: &[String],
) -> Result<IndexCapabilities, EsError> {
    let body = json!({
        "index": [{ "names": names, "privileges": INDEX_PRIVILEGES }],
    });
    let answer = ask(client, auth, &body).await?;
    let mut out = IndexCapabilities {
        security_api: false,
        names: BTreeMap::new(),
    };
    let answered = answer
        .as_ref()
        .and_then(|b| b.get("index"))
        .and_then(Value::as_object);
    out.security_api = answered.is_some();
    for name in names {
        let row = INDEX_PRIVILEGES
            .iter()
            .map(|p| {
                let verdict = answered
                    .and_then(|m| m.get(name))
                    .and_then(|r| r.get(*p))
                    .and_then(Value::as_bool);
                ((*p).to_owned(), verdict)
            })
            .collect();
        out.names.insert(name.clone(), row);
    }
    Ok(out)
}

/// The cluster answers, one per (cluster, user), kept for [`CAPABILITIES_TTL`].
pub struct CapabilityCache {
    cluster: TtlCache<Capabilities>,
}

impl Default for CapabilityCache {
    fn default() -> Self {
        Self {
            cluster: TtlCache::new(CAPABILITIES_TTL),
        }
    }
}

impl CapabilityCache {
    pub async fn cluster(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<std::sync::Arc<Capabilities>, EsError> {
        self.cluster
            .get(cluster, user_key, || fetch_cluster(client, auth))
            .await
    }

    /// The verdict of one action, `None` when unknown or when the check failed (a failure is not
    /// kept for long: the cache shares it for a second).
    pub async fn can(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        action: &str,
    ) -> Option<bool> {
        self.cluster(client, auth, cluster, user_key)
            .await
            .ok()
            .and_then(|c| c.capabilities.get(action).copied().flatten())
    }

    pub fn sweep(&self) -> usize {
        self.cluster.sweep()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_lists_each_privilege_once() {
        let body = cluster_body();
        let list = body["cluster"].as_array().unwrap();
        let names: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
        assert_eq!(
            names,
            [
                "monitor",
                "manage",
                "read_ilm",
                "manage_ilm",
                "manage_index_templates",
                "monitor_snapshot",
                "create_snapshot",
                "read_slm",
                "manage_slm"
            ]
        );
    }

    #[test]
    fn answers_map_to_actions_and_a_missing_privilege_is_unknown() {
        let body = json!({"cluster": {"monitor": true, "manage": false, "read_ilm": true}});
        let a = actions_from(&body);
        assert_eq!(a["cluster.read"], Some(true));
        assert_eq!(a["settings.write"], Some(false));
        assert_eq!(a["relocating.limits"], Some(false));
        assert_eq!(a["ilm.read"], Some(true));
        assert_eq!(a["ilm.policy.write"], None);
        assert_eq!(a.len(), CLUSTER_ACTIONS.len());
        assert!(actions_from(&json!("nope")).values().all(Option::is_none));
    }

    #[test]
    fn an_absent_api_is_recognized_and_a_401_is_not() {
        let f = |status| crate::error::EsFailure {
            status,
            kind: None,
            reason: None,
            privilege: None,
            ..Default::default()
        };
        assert!(api_is_missing(&EsError::NotFound(f(404))));
        assert!(api_is_missing(&EsError::Forbidden(f(403))));
        assert!(api_is_missing(&EsError::Es(f(400))));
        assert!(api_is_missing(&EsError::Es(f(405))));
        assert!(!api_is_missing(&EsError::Es(f(500))));
        assert!(!api_is_missing(&EsError::Unauthorized(f(401))));
        assert!(!api_is_missing(&EsError::Unavailable("x".into())));
    }
}
