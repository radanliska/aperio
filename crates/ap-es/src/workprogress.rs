//! Real progress of a slow read, for a bar that matches the work actually done.
//!
//! A [`Tracker`] holds the state of one run: the current phase, the work done in it, and the total
//! when it is known. The code that does the work reports only real events: a phase begins (with
//! its total once that is known, for example the number of `_cat/segments` chunks after the
//! pre-filter), and each finished unit calls [`Progress::tick`]. Nothing is timer driven and
//! nothing is estimated.
//!
//! Rules the accounting keeps (unit-tested):
//! - `done` never decreases inside a phase and never exceeds `total`;
//! - a phase with no known total (one long call) is *indeterminate*: it reports `total: None`
//!   and the UI shows the phase name and elapsed seconds, never a percentage;
//! - [`Progress::finish`] sets `done = total`, so a finished determinate phase reads 100%;
//! - a unit may carry a weight (`tick(weight)`) where it is clearly bigger than the others, for
//!   example a chunk of 40 indices against a chunk of 3; the phase total is then the sum of the
//!   weights, and the optional unit text (`37 of 120 chunks`) counts whole units.
//!
//! The state holds no names, credentials, or data rows. Concurrent identical requests share one
//! tracker through [`Registry`], so a caller that joins a run in flight sees its progress.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use tokio::sync::watch;

/// What a run reports at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Update {
    /// The current phase, for example `Reading segments`. Empty before the first phase begins.
    pub phase: String,
    /// Work done in this phase (weights summed).
    pub done: u64,
    /// The work of this phase, `None` when it is one call of unknowable duration.
    pub total: Option<u64>,
    /// Whole units done and expected, with their name (`chunks`), for the phase text.
    pub units: Option<Units>,
}

/// `37 of 120 chunks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Units {
    pub done: u64,
    pub total: u64,
    pub name: &'static str,
}

impl Update {
    /// The percentage of the phase, `None` for an indeterminate phase. Never above 100.
    pub fn percent(&self) -> Option<f64> {
        let total = self.total?;
        if total == 0 {
            return Some(100.0);
        }
        Some((self.done.min(total) as f64 / total as f64) * 100.0)
    }

    /// The detail text after the phase name: `37 of 120 chunks`, or empty.
    pub fn detail(&self) -> String {
        match &self.units {
            Some(u) => format!("{} of {} {}", u.done, u.total, u.name),
            None => String::new(),
        }
    }
}

/// The state of one run, observable by any number of readers.
pub struct Tracker {
    tx: watch::Sender<Update>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            tx: watch::channel(Update::default()).0,
        }
    }

    /// A reader of the state; `changed()` wakes on every report.
    pub fn subscribe(&self) -> watch::Receiver<Update> {
        self.tx.subscribe()
    }

    /// The state right now.
    pub fn current(&self) -> Update {
        self.tx.borrow().clone()
    }

    fn modify(&self, f: impl FnOnce(&mut Update)) {
        self.tx.send_modify(f);
    }

    /// Begins a phase. `total` is the work of the phase (`None`: indeterminate); `units` the
    /// number of whole units and their name, for the text.
    pub fn begin(&self, phase: &str, total: Option<u64>, units: Option<(u64, &'static str)>) {
        self.modify(|u| {
            *u = Update {
                phase: phase.to_owned(),
                done: 0,
                total,
                units: units.map(|(total, name)| Units {
                    done: 0,
                    total,
                    name,
                }),
            };
        });
    }

    /// One unit finished, carrying `weight` of the phase total (at least 1 unit of text).
    pub fn tick(&self, weight: u64) {
        self.modify(|u| {
            u.done = u.done.saturating_add(weight);
            if let Some(t) = u.total {
                u.done = u.done.min(t);
            }
            if let Some(units) = &mut u.units {
                units.done = (units.done + 1).min(units.total);
            }
        });
    }

    /// The phase is complete: a determinate phase reads exactly 100%.
    pub fn finish(&self) {
        self.modify(|u| {
            if let Some(t) = u.total {
                u.done = t;
            }
            if let Some(units) = &mut u.units {
                units.done = units.total;
            }
        });
    }
}

/// A handle the work code calls; does nothing when nobody asked for progress.
#[derive(Clone, Default)]
pub struct Progress(Option<Arc<Tracker>>);

impl Progress {
    pub fn none() -> Self {
        Self(None)
    }

    pub fn tracked(tracker: Arc<Tracker>) -> Self {
        Self(Some(tracker))
    }

    /// Begins a determinate phase of `total` weight in `units` whole units named `name`.
    pub fn phase(&self, name: &str, total: u64, units: u64, unit_name: &'static str) {
        if let Some(t) = &self.0 {
            t.begin(name, Some(total), Some((units, unit_name)));
        }
    }

    /// Begins a phase of one call (or a few) of unknowable duration.
    pub fn indeterminate(&self, name: &str) {
        if let Some(t) = &self.0 {
            t.begin(name, None, None);
        }
    }

    /// Begins an indeterminate phase that still counts finished calls (`3 of 7 requests`): the
    /// calls are of unequal, unknowable size, so no percentage is shown.
    pub fn indeterminate_counted(&self, name: &str, calls: u64, unit_name: &'static str) {
        if let Some(t) = &self.0 {
            t.begin(name, None, Some((calls, unit_name)));
        }
    }

    pub fn tick(&self, weight: u64) {
        if let Some(t) = &self.0 {
            t.tick(weight);
        }
    }

    pub fn finish(&self) {
        if let Some(t) = &self.0 {
            t.finish();
        }
    }
}

/// The trackers of the runs in flight, by run key, so identical concurrent requests share one.
#[derive(Default)]
pub struct Registry {
    runs: Mutex<HashMap<String, Weak<Tracker>>>,
}

impl Registry {
    /// The tracker of the run `key`: the one already in use, or a new one. The entry lives only
    /// as long as a request holds the tracker.
    pub fn acquire(&self, key: &str) -> Arc<Tracker> {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        runs.retain(|_, w| w.strong_count() > 0);
        if let Some(t) = runs.get(key).and_then(Weak::upgrade) {
            return t;
        }
        let t = Arc::new(Tracker::new());
        runs.insert(key.to_owned(), Arc::downgrade(&t));
        t
    }

    pub fn len(&self) -> usize {
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|w| w.strong_count() > 0)
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_is_monotonic_and_never_above_total() {
        let t = Tracker::new();
        t.begin("Reading segments", Some(10), Some((4, "chunks")));
        let mut last = 0;
        for w in [3, 3, 3, 3] {
            t.tick(w);
            let u = t.current();
            assert!(u.done >= last, "done went backwards");
            assert!(u.done <= 10, "done above total");
            assert!(u.percent().unwrap() <= 100.0);
            last = u.done;
        }
        assert_eq!(t.current().done, 10);
        assert_eq!(t.current().units.unwrap().done, 4);
        t.tick(5); // an extra tick cannot overshoot
        assert_eq!(t.current().done, 10);
        assert_eq!(t.current().units.unwrap().done, 4);
    }

    #[test]
    fn finish_reads_one_hundred_percent() {
        let t = Tracker::new();
        t.begin("Running the checks", Some(26), Some((26, "checks")));
        for _ in 0..20 {
            t.tick(1);
        }
        assert!(t.current().percent().unwrap() < 100.0);
        t.finish();
        let u = t.current();
        assert_eq!(u.percent(), Some(100.0));
        assert_eq!(u.detail(), "26 of 26 checks");
    }

    #[test]
    fn percent_grows_in_many_steps_not_zero_then_full() {
        let t = Tracker::new();
        t.begin("Reading shards", Some(120), Some((120, "chunks")));
        let mut seen = Vec::new();
        for _ in 0..120 {
            t.tick(1);
            seen.push(t.current().percent().unwrap());
        }
        assert!(seen.windows(2).all(|w| w[1] > w[0]));
        assert!(seen[0] < 1.0);
        assert_eq!(*seen.last().unwrap(), 100.0);
    }

    #[test]
    fn weights_count_the_bigger_units_more() {
        let t = Tracker::new();
        // a chunk of 40 indices and a chunk of 10: 50 in total, 2 units
        t.begin("Reading segments", Some(50), Some((2, "chunks")));
        t.tick(40);
        let u = t.current();
        assert_eq!(u.percent(), Some(80.0));
        assert_eq!(u.detail(), "1 of 2 chunks");
        t.tick(10);
        assert_eq!(t.current().percent(), Some(100.0));
    }

    #[test]
    fn an_indeterminate_phase_has_no_percentage() {
        let t = Tracker::new();
        t.begin("Reading the index list", None, None);
        t.tick(1);
        t.finish();
        let u = t.current();
        assert_eq!(u.total, None);
        assert_eq!(u.percent(), None);
        assert_eq!(u.detail(), "");
    }

    #[test]
    fn a_counted_indeterminate_phase_shows_calls_but_no_percentage() {
        let p = Progress::tracked(Arc::new(Tracker::new()));
        p.indeterminate_counted("Reading the cluster lists", 7, "requests");
        p.tick(1);
        p.tick(1);
        if let Progress(Some(t)) = &p {
            let u = t.current();
            assert_eq!(u.percent(), None);
            assert_eq!(u.detail(), "2 of 7 requests");
        }
    }

    #[test]
    fn a_new_phase_starts_from_zero() {
        let t = Tracker::new();
        t.begin("one", Some(2), None);
        t.tick(2);
        t.begin("two", Some(8), None);
        assert_eq!(t.current().done, 0);
        assert_eq!(t.current().phase, "two");
    }

    #[test]
    fn an_empty_total_is_complete() {
        let t = Tracker::new();
        t.begin("Reading segments", Some(0), Some((0, "chunks")));
        assert_eq!(t.current().percent(), Some(100.0));
    }

    #[test]
    fn no_progress_handle_does_nothing() {
        let p = Progress::none();
        p.phase("x", 3, 3, "units");
        p.tick(1);
        p.finish();
    }

    #[test]
    fn identical_runs_share_one_tracker_until_nobody_holds_it() {
        let r = Registry::default();
        let a = r.acquire("c\u{1}u\u{1}fm");
        let b = r.acquire("c\u{1}u\u{1}fm");
        assert!(Arc::ptr_eq(&a, &b));
        let other = r.acquire("c\u{1}u\u{1}hs");
        assert!(!Arc::ptr_eq(&a, &other));
        assert_eq!(r.len(), 2);
        drop((a, b, other));
        assert!(r.is_empty());
        let fresh = r.acquire("c\u{1}u\u{1}fm");
        assert_eq!(fresh.current(), Update::default());
    }

    #[tokio::test]
    async fn a_reader_is_woken_by_reports() {
        let t = Arc::new(Tracker::new());
        let mut rx = t.subscribe();
        let t2 = Arc::clone(&t);
        tokio::spawn(async move { t2.begin("p", Some(1), None) });
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow().phase, "p");
    }
}
