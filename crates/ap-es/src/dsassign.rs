//! Adding existing indices to a data stream (`POST _data_stream/_modify`) and the picker behind
//! it (ARCHITECTURE 5.28). The write is confirmed in the UI with the exact list of indices.
//!
//! Each index is its own `add_backing_index` request, so one refusal (an index that does not
//! exist, one that is not eligible, a missing privilege) never undoes the others and the answer
//! says what happened to every index. When asked, the stream's ILM policy is written to each added
//! index in a second request; a failure of that step is recorded on the index, never hidden.

use ap_api::{
    DataStreamAssignError, DataStreamAssignRequest, DataStreamAssignResponse,
    DataStreamAssignResult, DataStreamCandidatesQuery, IndexRow, Window,
};
use serde_json::{Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::datastreams::DataStreamTable;
use crate::detail::validate_index_name;
use crate::error::EsError;
use crate::ilm::{WriteCall, assign_call, send};
use crate::query::{NameMatcher, QueryError};
use crate::snapshot::ClusterSnapshot;
use crate::sort::{IndexSort, SortDir};

/// Most indices one request may add.
pub const MAX_ASSIGN: usize = 100;
const CANDIDATES_DEFAULT: u32 = 20;
const CANDIDATES_MAX: u32 = 100;
const MAX_REASON_CHARS: usize = 400;

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

/// A validated assign request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignPlan {
    pub stream: String,
    pub indices: Vec<String>,
    /// The stream's ILM policy to write to each added index.
    pub policy: Option<String>,
}

/// Checks an assign request against the stream table (read fresh by the caller): the stream
/// exists, 1 to [`MAX_ASSIGN`] distinct valid names, none hidden and none already a backing
/// index, and a policy to apply only when the stream has one. `Ok(None)`: no such stream.
pub fn plan_assign(
    table: &DataStreamTable,
    stream: &str,
    request: &DataStreamAssignRequest,
) -> Result<Option<AssignPlan>, QueryError> {
    let Some(policy) = table.stream_policy(stream) else {
        return Ok(None);
    };
    let names = &request.indices;
    if names.is_empty() {
        return Err(bad("name at least one index to add"));
    }
    if names.len() > MAX_ASSIGN {
        return Err(bad(format!(
            "at most {MAX_ASSIGN} indices can be added in one request"
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for name in names {
        validate_index_name(name)?;
        if name.starts_with('.') {
            return Err(bad(format!(
                "{name:?} is a hidden or system index and cannot be added to a data stream"
            )));
        }
        if name.contains(['*', ',']) {
            return Err(bad("index names must be exact: no wildcards or commas"));
        }
        if !seen.insert(name.as_str()) {
            return Err(bad(format!("{name:?} is listed twice")));
        }
        if let Some(owner) = table.stream_of(name) {
            return Err(bad(format!(
                "{name:?} is already a backing index of the data stream {owner:?}"
            )));
        }
    }
    let policy = match (request.apply_policy, policy) {
        (false, _) => None,
        (true, Some(p)) => Some(p.to_owned()),
        (true, None) => {
            return Err(bad(
                "the data stream has no ILM policy to apply (its policy comes from its index template)",
            ));
        }
    };
    Ok(Some(AssignPlan {
        stream: stream.to_owned(),
        indices: names.clone(),
        policy,
    }))
}

/// `POST _data_stream/_modify` with one `add_backing_index` action.
pub fn modify_call(stream: &str, index: &str) -> WriteCall {
    WriteCall {
        method: WriteMethod::Post,
        path: "/_data_stream/_modify".to_owned(),
        body: Some(json!({
            "actions": [{"add_backing_index": {"data_stream": stream, "index": index}}]
        })),
    }
}

fn truncate(mut s: String) -> String {
    if let Some((at, _)) = s.char_indices().nth(MAX_REASON_CHARS) {
        s.truncate(at);
        s.push('\u{2026}');
    }
    s
}

fn error_of(e: &EsError) -> DataStreamAssignError {
    let (status, api) = e.to_api();
    // The reason Elasticsearch gave says more than the generic message of a 4xx.
    let reason = api
        .es
        .as_ref()
        .and_then(|i| i.reason.clone())
        .map_or(api.message, |r| match &api.es {
            Some(i) if i.privilege.is_some() => {
                format!(
                    "{r} (required privilege: {})",
                    i.privilege.as_deref().unwrap_or("")
                )
            }
            _ => r,
        });
    DataStreamAssignError {
        status,
        reason: truncate(reason),
    }
}

fn acknowledged(answer: &Value) -> bool {
    answer.get("acknowledged") != Some(&Value::Bool(false))
}

/// Carries out a validated plan. `Err` only when Elasticsearch rejects the credentials on the
/// very first request (nothing was changed); every other failure is recorded per index.
pub async fn run_assign(
    client: &EsClient,
    auth: &BasicAuth,
    plan: &AssignPlan,
) -> Result<DataStreamAssignResponse, EsError> {
    let mut results = Vec::with_capacity(plan.indices.len());
    for index in &plan.indices {
        let mut result = DataStreamAssignResult {
            index: index.clone(),
            added: false,
            add_error: None,
            policy_applied: false,
            policy_error: None,
        };
        match send(client, auth, &modify_call(&plan.stream, index)).await {
            Ok(answer) if acknowledged(&answer) => result.added = true,
            Ok(_) => {
                result.add_error = Some(DataStreamAssignError {
                    status: 504,
                    reason: "not acknowledged by the cluster in time; it may still complete"
                        .to_owned(),
                });
            }
            Err(e @ EsError::Unauthorized(_)) if results.is_empty() => return Err(e),
            Err(e) => result.add_error = Some(error_of(&e)),
        }
        if result.added
            && let Some(policy) = &plan.policy
        {
            let call = assign_call(
                index,
                &ap_api::IlmAssignRequest {
                    policy: policy.clone(),
                    rollover_alias: None,
                },
            );
            match call {
                Ok(call) => match send(client, auth, &call).await {
                    Ok(_) => result.policy_applied = true,
                    Err(e) => result.policy_error = Some(error_of(&e)),
                },
                Err(e) => {
                    result.policy_error = Some(DataStreamAssignError {
                        status: 400,
                        reason: e.to_string(),
                    });
                }
            }
        }
        results.push(result);
    }
    let added = results.iter().filter(|r| r.added).count();
    let policy_failed = results.iter().filter(|r| r.policy_error.is_some()).count();
    Ok(DataStreamAssignResponse {
        stream: plan.stream.clone(),
        policy: plan.policy.clone(),
        added: u32::try_from(added).unwrap_or(u32::MAX),
        failed: u32::try_from(results.len() - added).unwrap_or(u32::MAX),
        policy_failed: u32::try_from(policy_failed).unwrap_or(u32::MAX),
        results,
    })
}

/// A window of the indices of the snapshot that may be added to a stream, sorted by name:
/// not hidden (no dot prefix), not already a backing index of any stream, and matching `q`.
/// `total` counts the eligible indices, `matched` those matching `q`. `Ok(None)`: no such stream.
pub fn candidates(
    table: &DataStreamTable,
    snapshot: &ClusterSnapshot,
    stream: &str,
    query: &DataStreamCandidatesQuery,
) -> Result<Option<Window<IndexRow>>, QueryError> {
    if !table.contains(stream) {
        return Ok(None);
    }
    let q = query.q.as_deref().unwrap_or("");
    if q.bytes().any(|b| b.is_ascii_control()) {
        return Err(bad("q must not contain control characters"));
    }
    let matcher = NameMatcher::new(Some(q));
    let offset = query.offset.unwrap_or(0) as usize;
    let limit = query
        .limit
        .unwrap_or(CANDIDATES_DEFAULT)
        .clamp(1, CANDIDATES_MAX) as usize;
    let t = &snapshot.indices;
    let (mut total, mut matched) = (0usize, 0usize);
    let mut rows = Vec::with_capacity(limit);
    for &i in t.sorted(IndexSort::Name, SortDir::Asc) {
        let i = i as usize;
        let name = t.name(i);
        if name.starts_with('.') || table.stream_of(name).is_some() {
            continue;
        }
        total += 1;
        if !matcher.matches(t.names_lc.get(i)) {
            continue;
        }
        if matched >= offset && rows.len() < limit {
            rows.push(t.row(i));
        }
        matched += 1;
    }
    let clamp = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    Ok(Some(Window {
        version: snapshot.version,
        taken_at: snapshot.taken_at,
        total: clamp(total),
        matched: clamp(matched),
        offset: clamp(offset),
        rows,
        limits: None,
        watermarks: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datastreams::parse_table;

    fn table() -> DataStreamTable {
        let body = serde_json::to_vec(&json!({"data_streams": [
            {"name": "logs-a", "status": "GREEN", "generation": 2, "ilm_policy": "p30",
             "indices": [{"index_name": ".ds-logs-a-2026.10.01-000001"},
                         {"index_name": "adopted-1"}]},
            {"name": "plain", "status": "GREEN", "generation": 1,
             "indices": [{"index_name": ".ds-plain-2026.10.01-000001"}]},
        ]}))
        .unwrap();
        parse_table(&body, 1).unwrap()
    }

    fn snapshot() -> ClusterSnapshot {
        let row = |name: &str| {
            format!(
                r#"{{"index":"{name}","uuid":"u","health":"green","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"}}"#
            )
        };
        let names = [
            ".ds-logs-a-2026.10.01-000001",
            "adopted-1",
            ".hidden",
            "Zeta",
            "alpha-2",
            "alpha-1",
        ];
        let indices = format!("[{}]", names.map(row).join(","));
        ClusterSnapshot::from_bodies(
            indices.as_bytes(),
            b"[]",
            b"[]",
            br#"{"status":"green"}"#,
            false,
            1,
        )
        .expect("snapshot")
    }

    fn request(names: &[&str], apply: bool) -> DataStreamAssignRequest {
        DataStreamAssignRequest {
            indices: names.iter().map(|s| (*s).to_owned()).collect(),
            apply_policy: apply,
        }
    }

    #[test]
    fn a_valid_request_becomes_a_plan_with_the_policy_of_the_stream() {
        let t = table();
        let plan = plan_assign(&t, "logs-a", &request(&["alpha-1", "alpha-2"], true))
            .unwrap()
            .unwrap();
        assert_eq!(plan.indices, ["alpha-1", "alpha-2"]);
        assert_eq!(plan.policy.as_deref(), Some("p30"));
        let plan = plan_assign(&t, "logs-a", &request(&["alpha-1"], false))
            .unwrap()
            .unwrap();
        assert_eq!(plan.policy, None);
        // No policy on the stream: fine without the option, refused with it.
        assert!(
            plan_assign(&t, "plain", &request(&["alpha-1"], false))
                .unwrap()
                .is_some()
        );
        assert!(plan_assign(&t, "plain", &request(&["alpha-1"], true)).is_err());
        assert!(
            plan_assign(&t, "nope", &request(&["alpha-1"], false))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn refuses_what_cannot_be_added() {
        let t = table();
        for names in [
            vec![],
            vec![".hidden"],
            vec!["adopted-1"],
            vec![".ds-plain-2026.10.01-000001"],
            vec!["a", "a"],
            vec!["al*"],
            vec!["a,b"],
            vec!["_x"],
        ] {
            assert!(
                plan_assign(&t, "logs-a", &request(&names, false)).is_err(),
                "{names:?}"
            );
        }
        let many: Vec<String> = (0..=MAX_ASSIGN).map(|i| format!("i{i}")).collect();
        let req = DataStreamAssignRequest {
            indices: many,
            apply_policy: false,
        };
        assert!(plan_assign(&t, "logs-a", &req).is_err());
    }

    #[test]
    fn stream_of_follows_the_membership_not_the_name() {
        let t = table();
        assert_eq!(t.stream_of("adopted-1"), Some("logs-a"));
        assert_eq!(t.stream_of(".ds-plain-2026.10.01-000001"), Some("plain"));
        assert_eq!(t.stream_of("alpha-1"), None);
    }

    #[test]
    fn candidates_skip_hidden_and_backing_indices_and_page() {
        let (t, s) = (table(), snapshot());
        let q = DataStreamCandidatesQuery::default();
        let w = candidates(&t, &s, "logs-a", &q).unwrap().unwrap();
        let names: Vec<&str> = w.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["alpha-1", "alpha-2", "Zeta"]);
        assert_eq!((w.total, w.matched), (3, 3));
        let q = DataStreamCandidatesQuery {
            q: Some("ALPHA".into()),
            limit: Some(1),
            offset: Some(1),
            ..Default::default()
        };
        let w = candidates(&t, &s, "logs-a", &q).unwrap().unwrap();
        assert_eq!((w.total, w.matched, w.offset), (3, 2, 1));
        assert_eq!(w.rows[0].name, "alpha-2");
        assert!(
            candidates(&t, &s, "nope", &DataStreamCandidatesQuery::default())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_modify_call_names_the_stream_and_the_index() {
        let c = modify_call("logs-a", "alpha-1");
        assert_eq!(c.path, "/_data_stream/_modify");
        assert_eq!(
            c.body.unwrap(),
            json!({"actions": [{"add_backing_index": {"data_stream": "logs-a", "index": "alpha-1"}}]})
        );
    }
}
