//! Bulk index operations: open, close, delete, refresh, flush, force merge, clear cache
//! (ARCHITECTURE 3.5 and 5.3).
//!
//! The caller hands over the *concrete* index names. This module
//! - refuses anything that could act as a wildcard or select-all ([`validate_name`]); names are
//!   percent-encoded into the URL and every request also carries `expand_wildcards=none`, so even
//!   a bug upstream cannot turn a name into a pattern,
//! - splits the names into batches that fit a URL of about 4 KB,
//! - runs up to [`CONCURRENCY`] batches at a time, stops starting new ones when the receiver of
//!   the progress channel is gone (the HTTP client disconnected) or the operation is aborted,
//! - reports progress and one final result over an mpsc channel of [`OpEvent`] lines.
//!
//! Failure strategy. Elasticsearch validates a multi-index request as a whole: one forbidden or
//! vanished index fails the batch before anything is applied. So a batch that fails with a
//! client error (400, 403, 404, 409, ...) and holds more than one index is split in halves and
//! each half is retried (bisection), which isolates the culprits with O(failures x log batch)
//! extra requests. The extra requests of one operation are capped by [`RETRY_BUDGET`]; when it is
//! exhausted a failing batch is reported as failed in full. A 401 aborts the operation (every
//! further request would fail the same way). Three consecutive transport or 5xx failures abort it
//! too (the cluster is down or overloaded); indices never attempted are then reported as failed
//! with status 503. Per-index failures inside an accepted request (`_shards.failures`, a close
//! that failed for one index, a response that was not acknowledged) are reported per index.
//! Names are never logged.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::time::Duration;

use ap_api::{IndexAction, OpEvent, OpFailure};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::error::EsError;

/// Most names one `names` target may hold.
pub const MAX_NAMES: usize = 1000;
/// Budget for the encoded names of one request URL (the rest of the 4 KB line holds the action).
const URL_NAMES_BUDGET: usize = 3500;
/// Batches in flight at once (the per-cluster client permit cap is shared with snapshot refreshes).
pub const CONCURRENCY: usize = 3;
/// Extra requests one operation may spend on bisecting failed batches.
pub const RETRY_BUDGET: i64 = 400;
/// Consecutive transport or 5xx failures after which the operation is aborted.
const MAX_CONSECUTIVE_UNAVAILABLE: u32 = 3;
const MAX_REASON_CHARS: usize = 300;
/// Longest accepted index name (Elasticsearch's limit is 255 bytes).
const MAX_NAME_BYTES: usize = 255;

/// Checks that `name` is a concrete index name and cannot act as a wildcard, an expression, or a
/// select-all. Stricter than Elasticsearch on purpose.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty index name".to_owned());
    }
    if name.len() > MAX_NAME_BYTES {
        return Err("index name is too long".to_owned());
    }
    if name == "." || name == ".." {
        return Err("invalid index name".to_owned());
    }
    // `_all`, `_cat`, ...: API paths and select-all; `-x` excludes in expressions, `+x` adds.
    if name.starts_with(['_', '-', '+']) {
        return Err("index name must not start with _, - or +".to_owned());
    }
    if let Some(bad) = name.chars().find(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                '*' | ',' | '?' | '/' | '\\' | '"' | '<' | '>' | '|' | '#' | ':'
            )
    }) {
        return Err(format!(
            "index name must not contain {}",
            if bad.is_control() || bad.is_whitespace() {
                "whitespace or control characters".to_owned()
            } else {
                format!("{bad:?}")
            }
        ));
    }
    Ok(())
}

/// Percent-encodes one index name for a URL path (everything but unreserved characters).
pub fn encode_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What to do with the indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open,
    Close,
    Delete,
    Refresh,
    Flush,
    Forcemerge {
        max_num_segments: Option<u32>,
        only_expunge_deletes: bool,
    },
    ClearCache,
    /// Writes `index.lifecycle.name` of every index (`PUT {names}/_settings`).
    IlmSet {
        policy: String,
    },
    /// Takes the ILM policy away (`POST {names}/_ilm/remove`).
    IlmRemove,
}

impl Action {
    /// Validates `params` for `action`; any parameter the action does not know is an error.
    pub fn parse(action: &IndexAction, params: &BTreeMap<String, Value>) -> Result<Self, String> {
        let allowed: &[&str] = match action {
            IndexAction::Forcemerge => &["max_num_segments", "only_expunge_deletes"],
            _ => &[],
        };
        if let Some(unknown) = params.keys().find(|k| !allowed.contains(&k.as_str())) {
            return Err(format!("unknown parameter {unknown:?} for this action"));
        }
        Ok(match action {
            IndexAction::Open => Self::Open,
            IndexAction::Close => Self::Close,
            IndexAction::Delete => Self::Delete,
            IndexAction::Refresh => Self::Refresh,
            IndexAction::Flush => Self::Flush,
            IndexAction::ClearCache => Self::ClearCache,
            IndexAction::Forcemerge => {
                let max_num_segments = match params.get("max_num_segments") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(
                        v.as_u64()
                            .filter(|n| (1..=u64::from(u32::MAX)).contains(n))
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or("max_num_segments must be a positive integer")?,
                    ),
                };
                let only_expunge_deletes = match params.get("only_expunge_deletes") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err("only_expunge_deletes must be a boolean".to_owned()),
                };
                Self::Forcemerge {
                    max_num_segments,
                    only_expunge_deletes,
                }
            }
        })
    }

    /// HTTP method, path suffix after the names, and query string.
    fn request(&self) -> (WriteMethod, &'static str, String) {
        // `expand_wildcards=none`: names are concrete, a pattern must never be expanded.
        let base = "expand_wildcards=none&ignore_unavailable=false";
        match self {
            Self::Open => (WriteMethod::Post, "/_open", base.to_owned()),
            Self::Close => (WriteMethod::Post, "/_close", base.to_owned()),
            Self::Delete => (WriteMethod::Delete, "", base.to_owned()),
            Self::Refresh => (WriteMethod::Post, "/_refresh", base.to_owned()),
            Self::Flush => (WriteMethod::Post, "/_flush", base.to_owned()),
            Self::ClearCache => (WriteMethod::Post, "/_cache/clear", base.to_owned()),
            Self::IlmSet { .. } => (WriteMethod::Put, "/_settings", base.to_owned()),
            Self::IlmRemove => (WriteMethod::Post, "/_ilm/remove", base.to_owned()),
            Self::Forcemerge {
                max_num_segments,
                only_expunge_deletes,
            } => {
                let mut q = base.to_owned();
                if let Some(n) = max_num_segments {
                    q.push_str(&format!("&max_num_segments={n}"));
                }
                if *only_expunge_deletes {
                    q.push_str("&only_expunge_deletes=true");
                }
                (WriteMethod::Post, "/_forcemerge", q)
            }
        }
    }

    /// The JSON body of the request, for the actions that have one.
    fn body(&self) -> Option<bytes::Bytes> {
        match self {
            Self::IlmSet { policy } => serde_json::to_vec(&serde_json::json!({
                "index.lifecycle.name": policy
            }))
            .ok()
            .map(bytes::Bytes::from),
            _ => None,
        }
    }

    fn timeout(&self) -> Duration {
        match self {
            // A merge or a close can take minutes on big indices.
            Self::Forcemerge { .. } => Duration::from_secs(900),
            Self::Close | Self::Open | Self::Flush => Duration::from_secs(180),
            _ => Duration::from_secs(120),
        }
    }

    /// True for actions answered with `acknowledged`.
    fn acknowledged(&self) -> bool {
        matches!(
            self,
            Self::Open | Self::Close | Self::Delete | Self::IlmSet { .. }
        )
    }
}

/// Splits names into batches whose encoded, comma-joined form fits the URL budget.
pub fn batches(names: &[String]) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut size = 0usize;
    for name in names {
        let len = encode_name(name).len() + 1;
        if !current.is_empty() && size + len > URL_NAMES_BUDGET {
            out.push(std::mem::take(&mut current));
            size = 0;
        }
        size += len;
        current.push(name.clone());
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn truncate(mut s: String) -> String {
    if let Some((at, _)) = s.char_indices().nth(MAX_REASON_CHARS) {
        s.truncate(at);
        s.push('\u{2026}');
    }
    s
}

fn failure(index: &str, status: u16, reason: impl Into<String>) -> OpFailure {
    OpFailure {
        index: index.to_owned(),
        status,
        reason: truncate(reason.into()),
    }
}

fn error_reason(e: &EsError) -> (u16, String) {
    let (status, api) = e.to_api();
    (status, api.message)
}

/// Per-index failures inside an accepted response.
fn partial_failures(action: &Action, body: &Value, names: &[String]) -> Vec<OpFailure> {
    let mut failures: Vec<OpFailure> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |f: OpFailure| {
        if seen.insert(f.index.clone()) {
            failures.push(f);
        }
    };
    if action.acknowledged() && body.get("acknowledged") == Some(&Value::Bool(false)) {
        for n in names {
            push(failure(
                n,
                504,
                "not acknowledged by the cluster in time; it may still complete",
            ));
        }
        return failures;
    }
    if body.get("has_failures") == Some(&Value::Bool(true)) {
        // `_ilm/remove`: the indices it could not change are named.
        let listed: Vec<&str> = body
            .get("failed_indexes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let all: Vec<&str> = if listed.is_empty() {
            names.iter().map(String::as_str).collect()
        } else {
            listed
        };
        for n in all {
            push(failure(n, 500, "the policy could not be removed"));
        }
    }
    if let Some(indices) = body.get("indices").and_then(Value::as_object) {
        for (name, v) in indices {
            if v.get("closed") == Some(&Value::Bool(false)) {
                let reason = v
                    .pointer("/exception/reason")
                    .and_then(Value::as_str)
                    .unwrap_or("close failed");
                push(failure(name, 500, reason));
            }
        }
    }
    if let Some(list) = body.pointer("/_shards/failures").and_then(Value::as_array) {
        for f in list {
            let name = f.get("index").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let reason = f
                .pointer("/reason/reason")
                .or_else(|| f.pointer("/reason/type"))
                .and_then(Value::as_str)
                .unwrap_or("shard operation failed");
            push(failure(name, 500, reason));
        }
    }
    failures
}

/// Result of one batch (after any bisection).
#[derive(Debug, Default)]
struct BatchResult {
    done: u32,
    failed: Vec<OpFailure>,
}

struct Shared {
    client: EsClient,
    auth: BasicAuth,
    action: Action,
    retry_budget: AtomicI64,
    unavailable_streak: AtomicU32,
    abort: AtomicBool,
}

impl Shared {
    /// A split costs two extra requests (one per half).
    fn take_retry(&self) -> bool {
        self.retry_budget.fetch_sub(2, Ordering::AcqRel) >= 2
    }

    /// One request for `names`; `Ok` carries the per-index failures of an accepted request.
    async fn exec(&self, names: &[String]) -> Result<Vec<OpFailure>, EsError> {
        let joined = names
            .iter()
            .map(|n| encode_name(n))
            .collect::<Vec<_>>()
            .join(",");
        let (method, suffix, query) = self.action.request();
        let path = format!("/{joined}{suffix}?{query}");
        let body = self
            .client
            .send_write(
                &self.auth,
                method,
                &path,
                self.action.body(),
                self.action.timeout(),
            )
            .await?;
        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        Ok(partial_failures(&self.action, &parsed, names))
    }

    async fn run_batch(&self, names: Vec<String>) -> BatchResult {
        let mut result = BatchResult::default();
        let mut stack = vec![names];
        while let Some(group) = stack.pop() {
            if self.abort.load(Ordering::Acquire) {
                // Aborted meanwhile: the rest of this batch is reported as not attempted.
                for n in &group {
                    result
                        .failed
                        .push(failure(n, 503, "not attempted: operation aborted"));
                }
                continue;
            }
            match self.exec(&group).await {
                Ok(failures) => {
                    self.unavailable_streak.store(0, Ordering::Release);
                    result.done += (group.len() - failures.len()) as u32;
                    result.failed.extend(failures);
                }
                Err(e) => {
                    let (status, reason) = error_reason(&e);
                    let unavailable = matches!(e, EsError::Unavailable(_) | EsError::Invalid(_))
                        || status >= 500
                        || status == 429;
                    if matches!(e, EsError::Unauthorized(_)) {
                        self.abort.store(true, Ordering::Release);
                    } else if unavailable {
                        let streak = self.unavailable_streak.fetch_add(1, Ordering::AcqRel) + 1;
                        if streak >= MAX_CONSECUTIVE_UNAVAILABLE {
                            self.abort.store(true, Ordering::Release);
                        }
                    } else {
                        self.unavailable_streak.store(0, Ordering::Release);
                        if group.len() > 1 && self.take_retry() {
                            let mid = group.len() / 2;
                            let mut left = group;
                            let right = left.split_off(mid);
                            // Right first so the left half is processed first (stack).
                            stack.push(right);
                            stack.push(left);
                            continue;
                        }
                    }
                    for n in &group {
                        result.failed.push(failure(n, status, reason.clone()));
                    }
                }
            }
        }
        result
    }
}

/// Runs `action` over `names` and reports over `tx`: an initial `progress`, one `progress` per
/// finished batch, and a final `result`. Returns when everything finished, was aborted, or the
/// receiver of `tx` is gone (then no further batch is started; started ones are awaited, and
/// whatever finished stays applied).
///
/// Names are validated again here ([`validate_name`]); invalid ones are reported as failures
/// with status 400 and never sent to Elasticsearch. Duplicates are dropped.
pub async fn run(
    client: EsClient,
    auth: BasicAuth,
    action: Action,
    names: Vec<String>,
    tx: mpsc::Sender<OpEvent>,
) {
    // A receiver whose sender is gone keeps its initial value: never asked to stop.
    let (_, never_stop) = tokio::sync::watch::channel(false);
    run_until(client, auth, action, names, tx, never_stop).await;
}

/// Like [`run`], but stops starting new batches once `stop` turns `true` (server shutdown). The
/// batches already running finish and stay applied; the indices never attempted are reported
/// in the final `result` as failed with status 503 and reason `not attempted: server is
/// shutting down`, so the client always gets a complete answer.
pub async fn run_until(
    client: EsClient,
    auth: BasicAuth,
    action: Action,
    names: Vec<String>,
    tx: mpsc::Sender<OpEvent>,
    stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut seen = std::collections::HashSet::with_capacity(names.len());
    let mut failed: Vec<OpFailure> = Vec::new();
    let mut valid: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        if !seen.insert(name.clone()) {
            continue;
        }
        match validate_name(&name) {
            Ok(()) => valid.push(name),
            Err(reason) => failed.push(failure(&name, 400, format!("refused: {reason}"))),
        }
    }
    let total = u32::try_from(valid.len() + failed.len()).unwrap_or(u32::MAX);
    let mut done = 0u32;
    let shared = Arc::new(Shared {
        client,
        auth,
        action,
        retry_budget: AtomicI64::new(RETRY_BUDGET),
        unavailable_streak: AtomicU32::new(0),
        abort: AtomicBool::new(false),
    });

    let progress = |done: u32, failed: usize| OpEvent::Progress {
        done,
        total,
        failed: u32::try_from(failed).unwrap_or(u32::MAX),
    };
    let mut gone = tx.send(progress(done, failed.len())).await.is_err();

    let queue = batches(&valid);
    let mut next = 0usize;
    let mut set: JoinSet<BatchResult> = JoinSet::new();
    loop {
        while !gone
            && set.len() < CONCURRENCY
            && next < queue.len()
            && !shared.abort.load(Ordering::Acquire)
            && !*stop.borrow()
            && !tx.is_closed()
        {
            let batch = queue[next].clone();
            next += 1;
            let shared = Arc::clone(&shared);
            set.spawn(async move { shared.run_batch(batch).await });
        }
        let Some(joined) = set.join_next().await else {
            break;
        };
        match joined {
            Ok(r) => {
                done += r.done;
                failed.extend(r.failed);
            }
            Err(e) => {
                tracing::error!(error = %e, "bulk operation batch task failed");
                // The batch's names are unknown here; surface it as one anonymous failure.
                failed.push(failure("", 500, "internal error while running a batch"));
            }
        }
        if !gone {
            gone = tx.send(progress(done, failed.len())).await.is_err();
        }
    }
    if !gone {
        // Batches that were never started.
        let reason = if shared.abort.load(Ordering::Acquire) {
            Some("not attempted: operation aborted")
        } else if *stop.borrow() {
            Some("not attempted: server is shutting down")
        } else {
            None
        };
        if let Some(reason) = reason {
            for batch in &queue[next..] {
                for n in batch {
                    failed.push(failure(n, 503, reason));
                }
            }
        }
    }
    let _ = tx.send(OpEvent::Result { done, failed }).await;
}

/// The final result of a run, for callers that only want the outcome (tests, scripts).
pub async fn run_collect(
    client: EsClient,
    auth: BasicAuth,
    action: Action,
    names: Vec<String>,
) -> (Vec<OpEvent>, u32, Vec<OpFailure>) {
    let (tx, mut rx) = mpsc::channel(64);
    let task = tokio::spawn(run(client, auth, action, names, tx));
    let mut events = Vec::new();
    let (mut done, mut failed) = (0, Vec::new());
    while let Some(ev) = rx.recv().await {
        if let OpEvent::Result { done: d, failed: f } = &ev {
            done = *d;
            failed = f.clone();
        }
        events.push(ev);
    }
    let _ = task.await;
    (events, done, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_that_could_select_more_than_one_index_are_refused() {
        for bad in [
            "", "*", "logs-*", "a,b", "_all", "_cat", "-logs", "+x", "a b", "a\tb", "?", "a?", ".",
            "..", "a/b", "a\\b", "a\"b", "a<b", "a|b", "a#b", "a:b", "logs\n",
        ] {
            assert!(validate_name(bad).is_err(), "{bad:?} must be refused");
        }
        for good in [
            "logs-2026.10.29",
            ".kibana_8.15.0_001",
            ".ds-logs-000001",
            "my_index",
            "a",
            "idx.with.dots-and_underscores",
        ] {
            assert!(validate_name(good).is_ok(), "{good:?} must be accepted");
        }
        assert!(validate_name(&"a".repeat(256)).is_err());
        assert!(validate_name(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn encoding_is_strict() {
        assert_eq!(encode_name("logs-2026.10_a~b"), "logs-2026.10_a~b");
        assert_eq!(encode_name("a b,c*d/é"), "a%20b%2Cc%2Ad%2F%C3%A9");
    }

    #[test]
    fn batches_respect_the_url_budget() {
        let names: Vec<String> = (0..1000)
            .map(|i| format!("{}-{i:05}", "x".repeat(60)))
            .collect();
        let b = batches(&names);
        assert!(b.len() > 10);
        assert_eq!(b.iter().map(Vec::len).sum::<usize>(), 1000);
        for batch in &b {
            let url: usize = batch.iter().map(|n| encode_name(n).len() + 1).sum();
            assert!(url <= URL_NAMES_BUDGET, "batch of {url} bytes");
        }
        // order is kept
        let flat: Vec<&String> = b.iter().flatten().collect();
        assert!(flat.iter().zip(&names).all(|(a, b)| *a == b));
        assert!(batches(&[]).is_empty());
        // names that would be 3x longer when encoded still fit one per batch at worst
        let wide = vec!["é".repeat(120)];
        assert_eq!(batches(&wide).len(), 1);
    }

    #[test]
    fn action_params_are_validated() {
        let none = BTreeMap::new();
        assert_eq!(
            Action::parse(&IndexAction::Delete, &none),
            Ok(Action::Delete)
        );
        let mut p = BTreeMap::new();
        p.insert("max_num_segments".to_owned(), json!(1));
        assert!(Action::parse(&IndexAction::Delete, &p).is_err());
        assert_eq!(
            Action::parse(&IndexAction::Forcemerge, &p),
            Ok(Action::Forcemerge {
                max_num_segments: Some(1),
                only_expunge_deletes: false
            })
        );
        p.insert("only_expunge_deletes".to_owned(), json!(true));
        assert_eq!(
            Action::parse(&IndexAction::Forcemerge, &p),
            Ok(Action::Forcemerge {
                max_num_segments: Some(1),
                only_expunge_deletes: true
            })
        );
        for bad in [
            json!(0),
            json!(-1),
            json!("2"),
            json!(1.5),
            json!(5_000_000_000u64),
        ] {
            let mut p = BTreeMap::new();
            p.insert("max_num_segments".to_owned(), bad);
            assert!(Action::parse(&IndexAction::Forcemerge, &p).is_err());
        }
        let mut p = BTreeMap::new();
        p.insert("only_expunge_deletes".to_owned(), json!("yes"));
        assert!(Action::parse(&IndexAction::Forcemerge, &p).is_err());
        p.clear();
        p.insert("bogus".to_owned(), json!(1));
        assert!(Action::parse(&IndexAction::Forcemerge, &p).is_err());
    }

    #[test]
    fn requests_never_expand_wildcards() {
        let (m, suffix, q) = Action::Forcemerge {
            max_num_segments: Some(2),
            only_expunge_deletes: true,
        }
        .request();
        assert_eq!(m, WriteMethod::Post);
        assert_eq!(suffix, "/_forcemerge");
        assert!(q.contains("expand_wildcards=none"));
        assert!(q.contains("max_num_segments=2") && q.contains("only_expunge_deletes=true"));
        let (m, suffix, q) = Action::Delete.request();
        assert_eq!((m, suffix), (WriteMethod::Delete, ""));
        assert!(q.contains("expand_wildcards=none"));
    }

    #[test]
    fn the_ilm_actions_write_the_setting_or_remove_the_policy() {
        let set = Action::IlmSet {
            policy: "p1".to_owned(),
        };
        let (m, suffix, q) = set.request();
        assert_eq!((m, suffix), (WriteMethod::Put, "/_settings"));
        assert!(q.contains("expand_wildcards=none") && q.contains("ignore_unavailable=false"));
        let body: Value = serde_json::from_slice(&set.body().unwrap()).unwrap();
        assert_eq!(body, json!({"index.lifecycle.name": "p1"}));
        assert!(set.acknowledged());
        let (m, suffix, q) = Action::IlmRemove.request();
        assert_eq!((m, suffix), (WriteMethod::Post, "/_ilm/remove"));
        assert!(q.contains("expand_wildcards=none"));
        assert!(Action::IlmRemove.body().is_none());
    }

    #[test]
    fn a_removal_that_has_failures_names_the_indices() {
        let names: Vec<String> = ["a", "b"].map(str::to_owned).to_vec();
        let body = json!({"has_failures": true, "failed_indexes": ["b"]});
        let f = partial_failures(&Action::IlmRemove, &body, &names);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].index, "b");
        // Failures without a list fail the whole batch rather than being lost.
        let f = partial_failures(&Action::IlmRemove, &json!({"has_failures": true}), &names);
        assert_eq!(f.len(), 2);
        let ok = json!({"has_failures": false, "failed_indexes": []});
        assert!(partial_failures(&Action::IlmRemove, &ok, &names).is_empty());
    }

    #[test]
    fn partial_failures_are_attributed_per_index() {
        let names: Vec<String> = ["a", "b", "c"].map(str::to_owned).to_vec();
        // refresh with shard failures: two shards of "b", one of "c"
        let body = json!({"_shards": {"total": 6, "successful": 3, "failed": 3, "failures": [
            {"shard": 0, "index": "b", "status": "INTERNAL_SERVER_ERROR", "reason": {"type": "x", "reason": "boom"}},
            {"shard": 1, "index": "b", "reason": {"type": "x", "reason": "boom again"}},
            {"shard": 0, "index": "c", "reason": {"type": "only_type"}},
        ]}});
        let f = partial_failures(&Action::Refresh, &body, &names);
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].index.as_str(), f[0].reason.as_str()), ("b", "boom"));
        assert_eq!(
            (f[1].index.as_str(), f[1].reason.as_str()),
            ("c", "only_type")
        );
        // close: one index failed
        let body = json!({"acknowledged": true, "shards_acknowledged": true, "indices": {
            "a": {"closed": true},
            "b": {"closed": false, "exception": {"type": "t", "reason": "cannot close"}}}});
        let f = partial_failures(&Action::Close, &body, &names);
        assert_eq!(f.len(), 1);
        assert_eq!(
            (f[0].index.as_str(), f[0].reason.as_str()),
            ("b", "cannot close")
        );
        // not acknowledged: everything in the batch
        let f = partial_failures(&Action::Delete, &json!({"acknowledged": false}), &names);
        assert_eq!(f.len(), 3);
        assert_eq!(f[0].status, 504);
        // acknowledged:false does not matter for refresh (it never says it)
        assert!(
            partial_failures(&Action::Refresh, &json!({"acknowledged": false}), &names).is_empty()
        );
        assert!(
            partial_failures(&Action::Delete, &json!({"acknowledged": true}), &names).is_empty()
        );
    }

    #[test]
    fn long_reasons_are_truncated() {
        let f = failure("x", 500, "é".repeat(1000));
        assert_eq!(f.reason.chars().count(), MAX_REASON_CHARS + 1);
        assert!(f.reason.ends_with('\u{2026}'));
    }
}
