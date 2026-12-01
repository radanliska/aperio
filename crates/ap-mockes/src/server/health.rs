//! What the Health check reads besides the cluster data: the license, snapshot lifecycle
//! policies, index blocks (`GET {index}/_settings/{names}`), and the `--broken` switch that
//! makes the whole cluster unhealthy (see [`AppState::set_broken`]).

use axum::routing::get;

use super::detail::{base_settings_for, resolve};
use super::insight::wall_ms;
use super::*;
use crate::filter::glob_match;
use crate::generator::iso_millis;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_license", get(license))
        .route("/_migration/deprecations", get(deprecations))
        .route("/_slm/policy", get(slm_policies))
        .route("/_slm/policy/{name}", get(slm_policy))
        .route("/_slm/status", get(slm_status))
        .route("/{index}/_settings/{names}", get(settings_named))
}

impl AppState {
    /// Turns on the deliberately unhealthy cluster (`--broken`): status red with a few hundred
    /// unassigned shards, allocation disabled, a node over the flood-stage watermark, heap above
    /// 90 % on a few nodes, an even number of master-eligible nodes, a trial license that ends in
    /// five days, an SLM policy whose last run failed, and worse thread pool, pressure, breaker,
    /// file descriptor, and master queue figures.
    pub fn set_broken(&self) {
        self.insight.set_broken();
        self.mutate(Cluster::make_broken);
        let mut settings = self.settings.lock().expect("settings lock poisoned");
        settings.persistent.insert(
            "cluster.routing.allocation.enable".to_owned(),
            json!("none"),
        );
    }
}

/// Indices that carry `index.blocks.read_only_allow_delete: true`, as ES sets it on a node over
/// the flood-stage watermark: a few on the big preset, one on a small cluster.
pub(super) fn read_only_blocked(position: usize) -> bool {
    position % 9973 == 17 || position % 12_011 == 5
}

// ---- upgrade deprecations ----------------------------------------------------------------

fn deprecation(level: &str, message: &str) -> Value {
    json!({
        "level": level,
        "message": message,
        "url": "https://www.elastic.co/guide/en/elasticsearch/reference/current/breaking-changes.html",
        "details": "Mock entry for the Health check.",
    })
}

/// `GET _migration/deprecations`: a few entries for cluster, node, and index settings. The index
/// entries name existing indices (the 2nd and the 4th). With `--broken` the entries are critical.
async fn deprecations(State(st): Shared, q: Params) -> Response {
    let c = st.snapshot_full();
    let broken = st.insight.broken();
    let name = |i: usize| c.indices.get(i).map(|x| x.name.clone());
    let mut index_settings = serde_json::Map::new();
    if let Some(n) = name(1) {
        index_settings.insert(
            n,
            json!([deprecation(
                "warning",
                "Setting [index.translog.retention.size] is deprecated and will be removed"
            )]),
        );
    }
    if let Some(n) = name(3) {
        let mut list = vec![deprecation(
            "critical",
            "Index created before 7.0 must be reindexed before the upgrade",
        )];
        if broken {
            list.push(deprecation(
                "critical",
                "Index uses the removed setting [index.store.type: simplefs]",
            ));
        }
        index_settings.insert(n, Value::Array(list));
    }
    if broken && let Some(n) = name(5) {
        index_settings.insert(
            n,
            json!([deprecation(
                "critical",
                "Index uses the removed mapping parameter [_all]"
            )]),
        );
    }
    let level = if broken { "critical" } else { "warning" };
    let mut node_settings = vec![deprecation(
        level,
        "Setting [node.ml] is deprecated, use [node.roles] instead",
    )];
    if broken {
        node_settings.push(deprecation(
            "critical",
            "Setting [xpack.monitoring.collection.enabled] is no longer supported",
        ));
    }
    let body = json!({
        "cluster_settings": [deprecation(
            level,
            "The [cluster.routing.allocation.disk.watermark.enable_for_single_data_node] setting is deprecated",
        )],
        "node_settings": node_settings,
        "index_settings": index_settings,
        "data_streams": {},
        "ilm_policies": {},
        "templates": {},
    });
    ok_json(body, &q)
}

// ---- license ------------------------------------------------------------------------------

async fn license(State(st): Shared, q: Params) -> Response {
    let now = wall_ms();
    let uid = "6a1c7a52-3f0c-4a1b-8f4e-1d6b2f3c9e01";
    let mut lic = json!({
        "status": "active",
        "uid": uid,
        "type": "basic",
        "issue_date": iso_millis(now - 400 * 86_400_000),
        "issue_date_in_millis": now - 400 * 86_400_000,
        "max_nodes": 1000,
        "max_resource_units": null,
        "issued_to": "aperio-mock",
        "issuer": "elasticsearch",
        "start_date_in_millis": -1,
    });
    if st.insight.broken() {
        let expiry = now + 5 * 86_400_000;
        lic["type"] = json!("trial");
        lic["issue_date_in_millis"] = json!(now - 25 * 86_400_000);
        lic["issue_date"] = json!(iso_millis(now - 25 * 86_400_000));
        lic["start_date_in_millis"] = json!(now - 25 * 86_400_000);
        lic["expiry_date_in_millis"] = json!(expiry);
        lic["expiry_date"] = json!(iso_millis(expiry));
        lic["max_nodes"] = json!(1000);
    }
    ok_json(json!({"license": lic}), &q)
}

// ---- snapshot lifecycle ---------------------------------------------------------------------

/// The one policy. By default its last run succeeded (a failure is in its history, a day ago);
/// broken, the last run failed an hour ago and the success before it is more than a day old.
fn slm_policy_value(broken: bool) -> Value {
    let now = wall_ms();
    let hour = 3_600_000;
    let (success, failure) = if broken {
        (now - 30 * hour, now - hour)
    } else {
        (now - 2 * hour, now - 20 * hour)
    };
    let next = now + 6 * hour;
    json!({
        "version": 3,
        "modified_date_millis": now - 90 * 24 * hour,
        "policy": {
            "name": "<nightly-{now/d}>",
            "schedule": "0 30 1 * * ?",
            "repository": "ap-fs",
            "config": {"indices": ["*"], "include_global_state": false},
            "retention": {"expire_after": "30d", "min_count": 5, "max_count": 50},
        },
        "last_success": {
            "snapshot_name": "nightly-2026.10.28-ab12cd",
            "start_time": success - 120_000,
            "time": success,
        },
        "last_failure": {
            "snapshot_name": "nightly-2026.10.27-ef34gh",
            "time": failure,
            "details": "{\"type\":\"snapshot_exception\",\"reason\":\"[ap-fs:nightly-2026.10.27-ef34gh] failed to create snapshot: repository is read-only\"}",
        },
        "next_execution_millis": next,
        "next_execution": iso_millis(next),
        "stats": {
            "policy": "nightly",
            "snapshots_taken": 118,
            "snapshots_failed": 2,
            "snapshots_deleted": 88,
            "snapshot_deletion_failures": 0,
        },
    })
}

async fn slm_policies(State(st): Shared, q: Params) -> Response {
    ok_json(
        json!({"nightly": slm_policy_value(st.insight.broken())}),
        &q,
    )
}

async fn slm_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    if name != "nightly" {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "resource_not_found_exception",
            format!("snapshot lifecycle policy or policies [{name}] not found"),
        ));
    }
    Ok(ok_json(
        json!({"nightly": slm_policy_value(st.insight.broken())}),
        &q,
    ))
}

async fn slm_status(q: Params) -> Response {
    ok_json(json!({"operation_mode": "RUNNING"}), &q)
}

// ---- index settings by name -----------------------------------------------------------------

/// `GET {index}/_settings/{names}`: only the settings that match one of the comma-separated
/// names (with `*`); an index with none of them is left out, as ES does.
async fn settings_named(
    State(st): Shared,
    Path((expr, names)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    let flat = flag(&q, "flat_settings");
    let patterns: Vec<String> = names
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| {
            if n.starts_with("index.") || n.starts_with('*') {
                n.to_owned()
            } else {
                format!("index.{n}")
            }
        })
        .collect();
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot();
        let ids = resolve(&c, &expr)?;
        let mut out = serde_json::Map::new();
        for i in ids {
            let idx = &c.indices[i];
            let mut settings = base_settings_for(&st, i, idx);
            settings.retain(|k, _| patterns.iter().any(|p| glob_match(p, k)));
            if !settings.is_empty() {
                out.insert(
                    idx.name.clone(),
                    json!({"settings": render_settings(&settings, flat)}),
                );
            }
        }
        Ok(Value::Object(out))
    })
    .await??;
    Ok(ok_json(value, &q))
}
