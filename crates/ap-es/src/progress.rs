//! What a snapshot build is doing right now, for a loading text that tells the truth.
//!
//! The build reports only real events: which of the four required sources have answered (and
//! been parsed), and which stage it is in. Nothing is estimated; a caller that wants a bar must
//! treat the state as indeterminate. The state holds no names, credentials, or data rows.

use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

/// The required sources of a snapshot, in the order the loading text lists them.
pub const REQUIRED_SOURCES: [&str; 4] = ["indices", "shards", "nodes", "health"];

/// The stage of a build in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The four required sources are being read from Elasticsearch and parsed.
    Fetching,
    /// The required sources are in; the optional extras (node attributes, processor counts)
    /// are still being read, for at most a short grace period.
    Details,
    /// Everything is in; the tables are being joined into the snapshot.
    Assembling,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fetching => "fetching",
            Self::Details => "details",
            Self::Assembling => "assembling",
        }
    }
}

#[derive(Default)]
struct State {
    /// `Some` while a build runs.
    started: Option<Instant>,
    done: [bool; 4],
    required_in: bool,
    assembling: bool,
}

/// Live state of the snapshot build of one cache. Cheap: a short mutex held for a few stores.
#[derive(Default)]
pub struct BuildProgress {
    state: Mutex<State>,
}

/// Marks the end of a build (success, error, or cancellation) when dropped.
pub struct BuildGuard<'a>(&'a BuildProgress);

impl Drop for BuildGuard<'_> {
    fn drop(&mut self) {
        self.0.finish();
    }
}

/// A copy of the state, for answering a status request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressView {
    /// `None` when no build is running.
    pub phase: Option<Phase>,
    pub elapsed: Duration,
    /// Required sources that have answered (successfully or not).
    pub done: Vec<&'static str>,
    /// Required sources still awaited.
    pub pending: Vec<&'static str>,
}

impl BuildProgress {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A build begins: everything is pending again. It ends when the guard is dropped.
    pub fn begin(&self) -> BuildGuard<'_> {
        self.start();
        BuildGuard(self)
    }

    fn start(&self) {
        *self.lock() = State {
            started: Some(Instant::now()),
            ..State::default()
        };
    }

    /// A required source answered (or failed); unknown names are ignored.
    pub fn source_done(&self, source: &str) {
        let Some(i) = REQUIRED_SOURCES.iter().position(|s| *s == source) else {
            return;
        };
        let mut s = self.lock();
        if s.started.is_none() {
            return;
        }
        s.done[i] = true;
        s.required_in = s.done.iter().all(|d| *d);
    }

    /// The tables are being joined.
    pub fn assembling(&self) {
        let mut s = self.lock();
        if s.started.is_some() {
            s.required_in = true;
            s.assembling = true;
        }
    }

    fn finish(&self) {
        *self.lock() = State::default();
    }

    pub fn view(&self) -> ProgressView {
        let s = self.lock();
        let Some(started) = s.started else {
            return ProgressView {
                phase: None,
                elapsed: Duration::ZERO,
                done: Vec::new(),
                pending: Vec::new(),
            };
        };
        let phase = if s.assembling {
            Phase::Assembling
        } else if s.required_in {
            Phase::Details
        } else {
            Phase::Fetching
        };
        let pick = |want: bool| {
            REQUIRED_SOURCES
                .iter()
                .zip(s.done)
                .filter(|(_, d)| *d == want)
                .map(|(n, _)| *n)
                .collect()
        };
        ProgressView {
            phase: Some(phase),
            elapsed: started.elapsed(),
            done: pick(true),
            pending: pick(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_until_started_and_reset_when_finished() {
        let p = BuildProgress::default();
        assert_eq!(p.view().phase, None);
        p.source_done("indices"); // ignored: no build runs
        let build = p.begin();
        let v = p.view();
        assert_eq!(v.phase, Some(Phase::Fetching));
        assert!(v.done.is_empty());
        assert_eq!(v.pending, REQUIRED_SOURCES);
        drop(build); // also what a cancelled build does
        assert_eq!(p.view().phase, None);
    }

    #[test]
    fn phases_follow_the_real_events() {
        let p = BuildProgress::default();
        let _build = p.begin();
        p.source_done("nodes");
        p.source_done("attrs"); // optional: not tracked
        let v = p.view();
        assert_eq!(v.phase, Some(Phase::Fetching));
        assert_eq!(v.done, ["nodes"]);
        assert_eq!(v.pending, ["indices", "shards", "health"]);
        for s in ["indices", "shards", "health"] {
            p.source_done(s);
        }
        let v = p.view();
        assert_eq!(v.phase, Some(Phase::Details));
        assert!(v.pending.is_empty());
        p.assembling();
        assert_eq!(p.view().phase, Some(Phase::Assembling));
        p.start(); // a new build starts from scratch (the guard of the old one is still alive)
        assert_eq!(p.view().phase, Some(Phase::Fetching));
        assert!(p.view().done.is_empty());
    }
}
