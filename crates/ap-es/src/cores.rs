//! Processor counts of the nodes (`NodeRow::cpu_count`).
//!
//! `_cat/nodes` has no core count, so one small extra request is made:
//! `GET _nodes/os?filter_path=nodes.*.name,nodes.*.os.allocated_processors`. Core counts change
//! only when a node is replaced, so the answer is cached in the client for a few minutes (it is
//! not part of every snapshot refresh) and fetched again early when a node of a snapshot is
//! missing from it. A failed or partial answer never fails the snapshot: the count is then null.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// Request path; `os` limits what ES assembles, `filter_path` what it sends.
pub(crate) const CORES_PATH: &str =
    "/_nodes/os?filter_path=nodes.*.name,nodes.*.os.allocated_processors";

/// How long a complete answer is used.
const TTL: Duration = Duration::from_secs(300);
/// Minimum time before the request is repeated after a failure or an incomplete answer.
const RETRY: Duration = Duration::from_secs(60);

/// Node name to allocated processors.
pub(crate) type Cores = HashMap<String, u32>;

#[derive(Default)]
struct State {
    cores: Arc<Cores>,
    /// When the request was last made (successful or not).
    tried: Option<Instant>,
    /// The last request failed, or a node is missing from its answer.
    incomplete: bool,
}

/// The cached processor counts of one cluster.
#[derive(Default)]
pub(crate) struct CoreCache {
    state: Mutex<State>,
}

#[derive(Deserialize)]
struct Root {
    #[serde(default)]
    nodes: HashMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: Option<String>,
    os: Option<Os>,
}

#[derive(Deserialize)]
struct Os {
    allocated_processors: Option<u32>,
}

/// Parses the answer of [`CORES_PATH`]. Nodes without a name or a count are left out.
pub(crate) fn parse(body: &[u8]) -> Result<Cores, serde_json::Error> {
    let root: Root = serde_json::from_slice(body)?;
    Ok(root
        .nodes
        .into_values()
        .filter_map(|e| {
            let cores = e.os?.allocated_processors.filter(|&c| c > 0)?;
            Some((e.name?, cores))
        })
        .collect())
}

impl CoreCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// True when the request should be made now.
    pub(crate) fn due(&self) -> bool {
        self.due_at(Instant::now())
    }

    fn due_at(&self, now: Instant) -> bool {
        let s = self.lock();
        match s.tried {
            None => true,
            Some(t) => {
                let age = now.saturating_duration_since(t);
                age >= TTL || (s.incomplete && age >= RETRY)
            }
        }
    }

    /// Records an answer (`None` = the request failed; the previous counts stay).
    pub(crate) fn store(&self, answer: Option<Cores>) {
        let mut s = self.lock();
        s.tried = Some(Instant::now());
        match answer {
            Some(c) => s.cores = Arc::new(c),
            None => s.incomplete = true,
        }
    }

    /// The counts known so far.
    pub(crate) fn get(&self) -> Arc<Cores> {
        Arc::clone(&self.lock().cores)
    }

    /// Notes whether some node of the newest snapshot has no count (fetched again after
    /// [`RETRY`], so a node that joined is picked up without waiting for the full TTL).
    pub(crate) fn note_missing(&self, missing: bool) {
        self.lock().incomplete = missing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_and_counts_and_skips_incomplete_entries() {
        let body = br#"{"nodes":{
            "a":{"name":"n1","os":{"allocated_processors":4}},
            "b":{"name":"n2","os":{"allocated_processors":16}},
            "c":{"name":"n3","os":{}},
            "d":{"name":"n4"},
            "e":{"os":{"allocated_processors":2}},
            "f":{"name":"n6","os":{"allocated_processors":0}}
        }}"#;
        let c = parse(body).expect("parse");
        assert_eq!(c.len(), 2);
        assert_eq!((c["n1"], c["n2"]), (4, 16));
        assert!(parse(b"{}").expect("empty").is_empty());
        assert!(parse(b"not json").is_err());
    }

    #[test]
    fn refetch_rules() {
        let cache = CoreCache::default();
        let t0 = Instant::now();
        assert!(cache.due_at(t0), "never asked");
        cache.store(Some(Cores::from([("n1".to_owned(), 4)])));
        let now = Instant::now();
        assert!(!cache.due_at(now));
        assert!(!cache.due_at(now + Duration::from_secs(299)));
        assert!(cache.due_at(now + Duration::from_secs(301)));
        // a node is missing from the answer: again after the retry delay, not at once
        cache.note_missing(true);
        assert!(!cache.due_at(now + Duration::from_secs(30)));
        assert!(cache.due_at(now + Duration::from_secs(61)));
        // a failure keeps the old counts and also retries after the delay
        cache.store(None);
        assert_eq!(cache.get()["n1"], 4);
        assert!(cache.due_at(Instant::now() + Duration::from_secs(61)));
    }
}
