//! A restricted account: what the user may do on the cluster level and which indices it may
//! see, with the refusals of native Elasticsearch security (403 `security_exception`) or of
//! ReadonlyREST (401 or 403 `forbidden_response`).
//!
//! Nothing is restricted by default. Once [`Restrict::set_cluster_privileges`] or
//! [`Restrict::set_visible_prefixes`] is used, the layer [`restrict_layer`] (placed after the
//! authentication) maps every request to the cluster privilege it needs and to the index names it
//! names, and refuses what the account may not do. Wildcards and `_all` never fail: they only
//! cover the visible indices, because [`AppState::snapshot`] hands out a view of the cluster that
//! holds the visible indices only (the full data stay available as `snapshot_full` for the
//! cluster-wide APIs). The unrestricted path costs one atomic load per request.

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::faults::percent_decode;
use super::{ApiError, AppState, Params, Shared, blocking, ok_json};
use crate::filter::glob_match;
use crate::generator::{Cluster, Shard};

/// How a refused action is answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// Native security: 403 `security_exception` with the action and the privileges that grant it.
    #[default]
    Native,
    /// ReadonlyREST 1.59: 401 `forbidden_response`.
    Ror159,
    /// ReadonlyREST 1.72: 403 `forbidden_response`.
    Ror172,
}

impl Style {
    /// ReadonlyREST has no `_security` API and answers `GET /` for every account.
    fn is_ror(self) -> bool {
        self != Style::Native
    }
}

#[derive(Default)]
struct Rights {
    /// Granted cluster privileges as given; `None`: no restriction.
    cluster: Option<BTreeSet<String>>,
    /// An index is visible when its name starts with one of these; `None`: no restriction.
    prefixes: Option<Vec<String>>,
    style: Style,
}

struct View {
    source: Arc<Cluster>,
    view: Arc<Cluster>,
}

/// The rights of the mock's account (tests, `--restrict-cluster`, `--grant-cluster`,
/// `--visible-prefixes`, `--restrict-style`).
#[derive(Default)]
pub struct Restrict {
    active: AtomicBool,
    rights: Mutex<Rights>,
    view: Mutex<Option<View>>,
}

/// Privileges `manage` does not include.
const SECURITY_PRIVILEGES: &[&str] = &[
    "all",
    "manage_security",
    "read_security",
    "manage_api_key",
    "manage_own_api_key",
    "manage_token",
    "manage_service_account",
    "manage_user_profile",
];

/// Whether holding `granted` also gives `needed`.
fn implies(granted: &str, needed: &str) -> bool {
    if granted == needed {
        return true;
    }
    match granted {
        "all" => true,
        "manage" => !SECURITY_PRIVILEGES.contains(&needed),
        "manage_ilm" => needed == "read_ilm",
        "create_snapshot" => needed == "monitor_snapshot",
        _ => false,
    }
}

fn name_visible(prefixes: &[String], name: &str) -> bool {
    prefixes.iter().any(|p| name.starts_with(p.as_str()))
}

fn clean(names: &[&str]) -> Vec<String> {
    names
        .iter()
        .map(|n| n.trim())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect()
}

impl Restrict {
    fn rights(&self) -> std::sync::MutexGuard<'_, Rights> {
        self.rights.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets the cluster privileges the account holds (`Some(&[])`: none at all), or lifts the
    /// restriction (`None`). `manage` and `all` give everything but the security privileges,
    /// `manage_ilm` gives `read_ilm`, `create_snapshot` gives `monitor_snapshot`.
    pub fn set_cluster_privileges(&self, names: Option<&[&str]>) {
        let mut r = self.rights();
        r.cluster = names.map(|n| clean(n).into_iter().collect());
        self.active.store(
            r.cluster.is_some() || r.prefixes.is_some(),
            Ordering::Relaxed,
        );
    }

    /// The account holds no cluster privilege.
    pub fn restrict_all_cluster(&self) {
        self.set_cluster_privileges(Some(&[]));
    }

    /// Sets the index name prefixes the account may see (`Some(&[])`: no index), or lifts the
    /// restriction (`None`).
    pub fn set_visible_prefixes(&self, prefixes: Option<&[&str]>) {
        {
            let mut r = self.rights();
            r.prefixes = prefixes.map(clean);
            self.active.store(
                r.cluster.is_some() || r.prefixes.is_some(),
                Ordering::Relaxed,
            );
        }
        *self.view.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// How refusals are answered (default: [`Style::Native`]).
    pub fn set_style(&self, style: Style) {
        self.rights().style = style;
    }

    pub fn style(&self) -> Style {
        self.rights().style
    }

    /// Whether any restriction is set; the unrestricted mock never takes a lock for this.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// The granted cluster privileges, `None` when unrestricted.
    pub fn cluster_privileges(&self) -> Option<Vec<String>> {
        self.rights()
            .cluster
            .as_ref()
            .map(|s| s.iter().cloned().collect())
    }

    /// The visible prefixes, `None` when unrestricted.
    pub fn visible_prefixes(&self) -> Option<Vec<String>> {
        self.rights().prefixes.clone()
    }

    /// Whether the account holds `privilege` (also through a stronger one).
    pub fn has_cluster_privilege(&self, privilege: &str) -> bool {
        match &self.rights().cluster {
            None => true,
            Some(granted) => granted.iter().any(|g| implies(g, privilege)),
        }
    }

    /// Whether the account may see the index `name`; a wildcard pattern counts as visible when
    /// it starts with a visible prefix.
    pub fn is_visible(&self, name: &str) -> bool {
        match &self.rights().prefixes {
            None => true,
            Some(p) => name_visible(p, name),
        }
    }

    /// Clears the entries of `mask` (one per index of `c`) that the account may not see.
    pub(super) fn narrow_mask(&self, c: &Cluster, mask: &mut [bool]) {
        if !self.is_active() {
            return;
        }
        let Some(prefixes) = self.visible_prefixes() else {
            return;
        };
        for (m, idx) in mask.iter_mut().zip(&c.indices) {
            *m = *m && name_visible(&prefixes, &idx.name);
        }
    }

    /// Drops the positions in `ids` of indices the account may not see.
    pub(super) fn retain_visible(&self, c: &Cluster, ids: &mut Vec<usize>) {
        if !self.is_active() {
            return;
        }
        if let Some(prefixes) = self.visible_prefixes() {
            ids.retain(|&i| name_visible(&prefixes, &c.indices[i].name));
        }
    }

    /// The cluster as the account sees it: only the visible indices and their shards. Cached
    /// until the data or the prefixes change. Returns `full` itself when nothing is hidden.
    pub(super) fn view(&self, full: Arc<Cluster>) -> Arc<Cluster> {
        if !self.is_active() {
            return full;
        }
        let mut cache = self.view.lock().unwrap_or_else(|e| e.into_inner());
        let Some(prefixes) = self.visible_prefixes() else {
            return full;
        };
        if let Some(v) = cache.as_ref()
            && Arc::ptr_eq(&v.source, &full)
        {
            return Arc::clone(&v.view);
        }
        let mut remap = vec![u32::MAX; full.indices.len()];
        let mut indices = Vec::new();
        for (i, idx) in full.indices.iter().enumerate() {
            if name_visible(&prefixes, &idx.name) {
                remap[i] = indices.len() as u32;
                indices.push(idx.clone());
            }
        }
        let shards: Vec<Shard> = full
            .shards
            .iter()
            .filter(|s| remap[s.index as usize] != u32::MAX)
            .map(|s| Shard {
                index: remap[s.index as usize],
                ..*s
            })
            .collect();
        let view = Arc::new(Cluster {
            name: full.name.clone(),
            uuid: full.uuid.clone(),
            version: full.version.clone(),
            seed: full.seed,
            nodes: full.nodes.clone(),
            indices,
            shards,
        });
        *cache = Some(View {
            source: full,
            view: Arc::clone(&view),
        });
        view
    }

    /// The error for an action the account is not allowed in the current style.
    fn refusal(&self, native: ApiError) -> ApiError {
        match self.style() {
            Style::Native => native,
            Style::Ror159 => ApiError::forbidden_response(false),
            Style::Ror172 => ApiError::forbidden_response(true),
        }
    }
}

// ---- what a request needs ---------------------------------------------------------------

/// A cluster privilege requirement: any of `any_of` (each also satisfied by a stronger one).
#[derive(Clone, Copy)]
struct Rule {
    any_of: &'static [&'static str],
    action: &'static str,
}

const fn rule(any_of: &'static [&'static str], action: &'static str) -> Option<Rule> {
    Some(Rule { any_of, action })
}

#[derive(Default)]
struct Plan {
    rule: Option<Rule>,
    /// `GET /`: ReadonlyREST answers it for every account.
    root: bool,
    /// Index expressions (comma lists) the request names.
    indices: Vec<String>,
    /// The indices are in the body (`POST _aliases`).
    body_indices: bool,
}

fn classify(method: &Method, segs: &[&str]) -> Plan {
    let read = method == Method::GET || method == Method::HEAD;
    let seg = |i: usize| segs.get(i).copied().unwrap_or("");
    let (first, second, third) = (seg(0), seg(1), seg(2));
    let mut plan = Plan::default();
    match first {
        "" => {
            if read {
                plan.root = true;
                plan.rule = rule(&["monitor"], "cluster:monitor/main");
            }
        }
        "_cluster" => {
            plan.rule = if second == "allocation" && third == "explain" {
                rule(&["monitor"], "cluster:monitor/allocation/explain")
            } else if read {
                match second {
                    "health" => rule(&["monitor"], "cluster:monitor/health"),
                    _ => rule(&["monitor"], "cluster:monitor/state"),
                }
            } else {
                match second {
                    "settings" => rule(&["manage"], "cluster:admin/settings/update"),
                    "reroute" => rule(&["manage"], "cluster:admin/reroute"),
                    _ => rule(&["manage"], "cluster:admin/mock"),
                }
            };
        }
        "_tasks" | "_license" | "_slm" => {
            plan.rule = if read {
                rule(&["monitor"], "cluster:monitor/tasks/lists")
            } else {
                rule(&["manage"], "cluster:admin/tasks/cancel")
            };
        }
        "_internal" => {
            plan.rule = if read {
                rule(&["monitor"], "cluster:monitor/desired_balance")
            } else {
                rule(&["manage"], "cluster:admin/mock")
            };
        }
        "_nodes" => {
            plan.rule = if read {
                rule(&["monitor"], "cluster:monitor/nodes/stats")
            } else {
                rule(&["manage"], "cluster:admin/mock")
            };
        }
        "_cat" => {
            plan.rule = rule(&["monitor"], "cluster:monitor/state");
            if matches!(
                second,
                "indices" | "shards" | "recovery" | "segments" | "count"
            ) && !third.is_empty()
            {
                plan.indices.push(third.to_owned());
            }
        }
        "_ilm" => {
            plan.rule = if read && matches!(second, "status" | "policy") {
                rule(&["read_ilm"], "cluster:admin/ilm/get")
            } else {
                rule(&["manage_ilm"], "cluster:admin/ilm/put")
            };
            if second == "move" && !third.is_empty() {
                plan.indices.push(third.to_owned());
            }
        }
        "_index_template" | "_component_template" | "_template" => {
            plan.rule = if read {
                rule(
                    &["monitor", "manage_index_templates"],
                    "cluster:admin/index_template/get",
                )
            } else {
                rule(
                    &["manage_index_templates"],
                    "cluster:admin/index_template/put",
                )
            };
        }
        "_data_stream" => {
            // Data stream names follow the same prefixes as index names.
            if !second.is_empty() && second != "_stats" && second != "_modify" {
                plan.indices.push(second.to_owned());
            }
        }
        "_snapshot" => {
            let last = segs.last().copied().unwrap_or("");
            plan.rule = if read {
                if second == "_status" {
                    rule(&["monitor_snapshot"], "cluster:admin/snapshot/status")
                } else {
                    rule(&["monitor_snapshot"], "cluster:admin/snapshot/get")
                }
            } else if matches!(last, "_verify" | "_cleanup" | "_restore") {
                rule(&["manage"], "cluster:admin/snapshot/restore")
            } else if segs.len() == 3 && (method == Method::PUT || method == Method::POST) {
                rule(&["create_snapshot"], "cluster:admin/snapshot/create")
            } else if segs.len() == 3 {
                rule(&["manage"], "cluster:admin/snapshot/delete")
            } else {
                rule(&["manage"], "cluster:admin/repository/put")
            };
        }
        "_resolve" => {
            if second == "index" && !third.is_empty() {
                plan.indices.push(third.to_owned());
            }
        }
        "_aliases" => plan.body_indices = method == Method::POST,
        "_all" => plan.indices.push(first.to_owned()),
        f if f.starts_with('_') => {}
        _ => {
            plan.indices.push(first.to_owned());
            if !read && matches!(second, "_doc" | "_create") {
                // Document writes: a restricted account is read-only.
                plan.rule = if method == Method::DELETE {
                    rule(&["manage"], "indices:data/write/delete")
                } else {
                    rule(&["manage"], "indices:data/write/index")
                };
            }
            if second == "_ilm" {
                plan.rule = match (read, third) {
                    (true, "explain") => rule(&["read_ilm"], "cluster:admin/ilm/get"),
                    (false, "retry" | "remove") => rule(&["manage_ilm"], "cluster:admin/ilm/put"),
                    _ => None,
                };
            }
        }
    }
    plan
}

/// The index privileges that grant `action`, for the text of the refusal.
fn index_action(method: &Method, segs: &[&str]) -> (&'static str, &'static str) {
    let read = method == Method::GET || method == Method::HEAD;
    let last = segs.last().copied().unwrap_or("");
    let action = if read {
        "indices:admin/get"
    } else if method == Method::DELETE {
        "indices:admin/delete"
    } else {
        match last {
            "_close" => "indices:admin/close",
            "_open" => "indices:admin/open",
            "_settings" => "indices:admin/settings/update",
            "_refresh" => "indices:admin/refresh",
            "_flush" => "indices:admin/flush",
            "_forcemerge" => "indices:admin/forcemerge",
            "_clear" => "indices:admin/cache/clear",
            "_aliases" => "indices:admin/aliases",
            _ if segs.len() == 1 => "indices:admin/create",
            _ => "indices:admin/get",
        }
    };
    let granted = if read {
        "view_index_metadata,manage,read,all"
    } else {
        "manage,all"
    };
    (action, granted)
}

fn granted_by(any_of: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for p in any_of {
        out.push(p);
        match *p {
            "read_ilm" => out.push("manage_ilm"),
            "monitor_snapshot" => out.push("create_snapshot"),
            _ => {}
        }
    }
    for p in ["manage", "all"] {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out.join(",")
}

/// The explicit (no wildcard, no exclusion) names in the comma lists `exprs` that are hidden.
fn hidden_names(prefixes: &[String], exprs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for token in exprs.iter().flat_map(|e| e.split(',')) {
        let token = token.trim();
        if token.is_empty() || token == "_all" || token.contains('*') || token.starts_with('-') {
            continue;
        }
        if !name_visible(prefixes, token) && !out.iter().any(|o| o == token) {
            out.push(token.to_owned());
        }
    }
    out
}

fn body_indices(bytes: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for action in value["actions"].as_array().into_iter().flatten() {
        for body in action.as_object().into_iter().flat_map(|o| o.values()) {
            if let Some(s) = body["index"].as_str() {
                out.push(s.to_owned());
            }
            out.extend(
                body["indices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned)),
            );
        }
    }
    out
}

pub async fn restrict_layer(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let restrict = st.restrict();
    if !restrict.is_active() {
        return next.run(req).await;
    }
    let path = percent_decode(req.uri().path());
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut plan = classify(req.method(), &segs);
    let (cluster, prefixes, ror) = {
        let r = restrict.rights();
        (r.cluster.clone(), r.prefixes.clone(), r.style.is_ror())
    };
    if let (Some(granted), Some(rule)) = (&cluster, plan.rule)
        && !(plan.root && ror)
        && !rule
            .any_of
            .iter()
            .any(|need| granted.iter().any(|g| implies(g, need)))
    {
        let reason = format!(
            "action [{}] is unauthorized for user [mock] with effective roles [restricted], this action is granted by the cluster privileges [{}]",
            rule.action,
            granted_by(rule.any_of)
        );
        return restrict
            .refusal(ApiError::new(
                StatusCode::FORBIDDEN,
                "security_exception",
                reason,
            ))
            .into_response();
    }
    let Some(prefixes) = prefixes else {
        return next.run(req).await;
    };
    let mut req = req;
    if plan.body_indices {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = to_bytes(body, 16 << 20).await else {
            return ApiError::bad_request("failed to read the request body").into_response();
        };
        plan.indices.extend(body_indices(&bytes));
        req = Request::from_parts(parts, Body::from(bytes));
    }
    let hidden = hidden_names(&prefixes, &plan.indices);
    if !hidden.is_empty() {
        let (action, granted) = index_action(req.method(), &segs);
        let reason = format!(
            "action [{action}] is unauthorized for user [mock] with effective roles [restricted] on indices [{}], this action is granted by the index privileges [{granted}]",
            hidden.join(",")
        );
        return restrict
            .refusal(ApiError::new(
                StatusCode::FORBIDDEN,
                "security_exception",
                reason,
            ))
            .into_response();
    }
    next.run(req).await
}

// ---- GET _resolve/index ---------------------------------------------------------------------

/// `GET /_resolve/index[/{expr}]`: the indices and aliases that match, as the account sees them.
pub(super) async fn resolve_all(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    resolve(st, "*".to_owned(), q.0).await
}

pub(super) async fn resolve_named(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    resolve(st, expr, q.0).await
}

async fn resolve(
    st: Arc<AppState>,
    expr: String,
    q: std::collections::HashMap<String, String>,
) -> Result<Response, ApiError> {
    let value = blocking(move || {
        let c = st.snapshot();
        let tokens: Vec<&str> = expr
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        let matches = |name: &str| {
            let mut hit = false;
            for (n, t) in tokens.iter().enumerate() {
                if let Some(pat) = t.strip_prefix('-').filter(|_| n > 0) {
                    if glob_match(pat, name) {
                        hit = false;
                    }
                } else if *t == "_all" || glob_match(t, name) {
                    hit = true;
                }
            }
            hit
        };
        let prefixes = st.restrict.visible_prefixes();
        let visible = |n: &str| prefixes.as_ref().is_none_or(|p| name_visible(p, n));
        let aliases: Vec<(String, String)> = st
            .aliases
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let shown: HashSet<&str> = c.indices.iter().map(|i| i.name.as_str()).collect();
        let mut names: Vec<(&str, bool)> = c
            .indices
            .iter()
            .filter(|i| matches(&i.name))
            .map(|i| (i.name.as_str(), i.closed))
            .collect();
        names.sort_unstable();
        let mut by_index: std::collections::HashMap<&str, Vec<&str>> = Default::default();
        let mut by_alias: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
        for (alias, index) in &aliases {
            if !shown.contains(index.as_str()) {
                continue;
            }
            by_index.entry(index).or_default().push(alias);
            if matches(alias) {
                by_alias.entry(alias).or_default().push(index);
            }
        }
        let explorer = st.docs.resolve_entries(|n| matches(n) && visible(n));
        let indices: Vec<Value> = names
            .iter()
            .map(|(name, closed)| {
                let mut e =
                    json!({"name": name, "attributes": [if *closed { "closed" } else { "open" }]});
                if let Some(a) = by_index.get(name) {
                    e["aliases"] = json!(a);
                }
                e
            })
            .chain(explorer)
            .collect();
        let aliases: Vec<Value> = by_alias
            .iter()
            .map(|(name, idx)| json!({"name": name, "indices": idx}))
            .collect();
        json!({"indices": indices, "aliases": aliases, "data_streams": []})
    })
    .await?;
    Ok(ok_json(value, &q))
}
