//! A small in-memory history of counters, shared by every view that needs rates or trends
//! (thread pools, indexing pressure; later index and search rates, hot nodes, hot shards).
//!
//! Sampling is REQUEST-DRIVEN: the server never keeps credentials, so a sample is stored only
//! when a client request for the data arrives ([`Sampler::record`]); there is no background
//! task. One [`Ring`] exists per (cluster, user key, series). Samples are at least
//! [`MIN_SPACING_MS`] apart, at most [`MAX_SAMPLES`] are kept, a ring nobody asked for during
//! [`IDLE_DROP`] is dropped, and the number of rings is capped.
//!
//! A sample is a set of named `u64` values (counters or gauges). Names are interned per ring and
//! a sample stores a dense vector, so a ring of 15,000 names costs about 1 MB per 10 samples.
//! The rate helpers are pure functions ([`rate_between`], [`rate_with_reset`],
//! [`approx_queue_wait_ms`]) so they are easy to unit-test.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Samples kept per ring.
pub const MAX_SAMPLES: usize = 90;
/// A sample closer than this to the previous stored one is not stored.
pub const MIN_SPACING_MS: i64 = 2_000;
/// A ring without requests for this long is dropped.
pub const IDLE_DROP: Duration = Duration::from_secs(15 * 60);
/// Rings kept in total (the least recently used one is evicted).
pub const MAX_RINGS: usize = 24;
/// Names per ring; further new names are ignored.
pub const MAX_KEYS: usize = 20_000;
/// Shortest span a rate is computed over.
pub const MIN_RATE_ELAPSED_MS: i64 = 1_000;
/// Longest queue wait that is reported (one hour).
const MAX_WAIT_MS: f64 = 3_600_000.0;
/// A completion rate below this is "about zero".
const MIN_COMPLETION_RATE: f64 = 0.05;

const ABSENT: u64 = u64::MAX;

// ---------------------------------------------------------------- pure helpers

/// Rate of a counter between two readings, per second. None when the counter decreased (the
/// node restarted or the counter was reset) or the span is shorter than [`MIN_RATE_ELAPSED_MS`].
pub fn rate_between(old: u64, new: u64, elapsed_ms: i64) -> Option<f64> {
    if new < old || elapsed_ms < MIN_RATE_ELAPSED_MS {
        return None;
    }
    Some((new - old) as f64 * 1000.0 / elapsed_ms as f64)
}

/// Rate over a series of `(epoch ms, value)` points, oldest first. A decrease anywhere restarts
/// the series after it: the rate then covers only the points since the last reset, and is None
/// while fewer than two points (or too short a span) are left. Never negative.
pub fn rate_with_reset(points: &[(i64, u64)]) -> Option<f64> {
    let mut start = 0;
    for i in 1..points.len() {
        if points[i].1 < points[i - 1].1 {
            start = i;
        }
    }
    let tail = &points[start..];
    let (first, last) = (tail.first()?, tail.last()?);
    rate_between(first.1, last.1, last.0 - first.0)
}

/// Approximate time an item waits in a queue: `queue / completion rate`. Zero for an empty
/// queue, None when the rate is unknown or about zero, capped at one hour.
pub fn approx_queue_wait_ms(queue: u64, completed_per_s: Option<f64>) -> Option<u64> {
    if queue == 0 {
        return Some(0);
    }
    let rate = completed_per_s?;
    if !rate.is_finite() || rate < MIN_COMPLETION_RATE {
        return None;
    }
    Some((queue as f64 / rate * 1000.0).min(MAX_WAIT_MS) as u64)
}

// ---------------------------------------------------------------- ring

struct Sample {
    at_ms: i64,
    /// Indexed by key id; shorter than the key table when keys were added later.
    values: Vec<u64>,
}

/// How a gauge moved over a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GaugeWindow {
    pub elapsed_ms: i64,
    pub first: u64,
    pub last: u64,
}

/// The samples of one series.
#[derive(Default)]
pub struct Ring {
    ids: HashMap<Arc<str>, u32>,
    names: Vec<Arc<str>>,
    samples: VecDeque<Sample>,
}

impl Ring {
    /// Stores a sample unless it is not newer than the last one by [`MIN_SPACING_MS`].
    /// Returns whether it was stored.
    pub fn push(&mut self, at_ms: i64, values: Vec<(String, u64)>) -> bool {
        if let Some(last) = self.samples.back()
            && at_ms - last.at_ms < MIN_SPACING_MS
        {
            return false;
        }
        let mut dense = vec![ABSENT; self.names.len()];
        for (name, value) in values {
            let id = match self.ids.get(name.as_str()) {
                Some(&id) => id as usize,
                None => {
                    if self.names.len() >= MAX_KEYS {
                        continue;
                    }
                    let name: Arc<str> = Arc::from(name);
                    let id = self.names.len();
                    self.names.push(Arc::clone(&name));
                    self.ids.insert(name, id as u32);
                    dense.push(ABSENT);
                    id
                }
            };
            // A stored ABSENT would read as missing: clamp.
            dense[id] = value.min(ABSENT - 1);
        }
        if self.samples.len() >= MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample {
            at_ms,
            values: dense,
        });
        true
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Milliseconds between the oldest and the newest sample.
    pub fn span_ms(&self) -> i64 {
        match (self.samples.front(), self.samples.back()) {
            (Some(a), Some(b)) => b.at_ms - a.at_ms,
            _ => 0,
        }
    }

    fn value(sample: &Sample, id: usize) -> Option<u64> {
        sample.values.get(id).copied().filter(|v| *v != ABSENT)
    }

    /// The `(at_ms, value)` points of one name, oldest first.
    pub fn points(&self, key: &str) -> Vec<(i64, u64)> {
        let Some(&id) = self.ids.get(key) else {
            return Vec::new();
        };
        self.samples
            .iter()
            .filter_map(|s| Self::value(s, id as usize).map(|v| (s.at_ms, v)))
            .collect()
    }

    /// The points of `key` no older than `window_ms` before its newest point.
    fn windowed(&self, key: &str, window_ms: i64) -> Vec<(i64, u64)> {
        let points = self.points(key);
        let Some(newest) = points.last().map(|p| p.0) else {
            return points;
        };
        points
            .into_iter()
            .filter(|p| newest - p.0 <= window_ms)
            .collect()
    }

    /// Rate per second of a counter over the last `window_ms`, with reset handling.
    pub fn counter_rate(&self, key: &str, window_ms: i64) -> Option<f64> {
        rate_with_reset(&self.windowed(key, window_ms))
    }

    /// First and last value of a gauge within the last `window_ms`; None with fewer than two
    /// points or a span shorter than [`MIN_RATE_ELAPSED_MS`].
    pub fn gauge_window(&self, key: &str, window_ms: i64) -> Option<GaugeWindow> {
        let points = self.windowed(key, window_ms);
        let (first, last) = (points.first()?, points.last()?);
        let elapsed_ms = last.0 - first.0;
        (elapsed_ms >= MIN_RATE_ELAPSED_MS).then_some(GaugeWindow {
            elapsed_ms,
            first: first.1,
            last: last.1,
        })
    }

    /// Times of the last `last_n` samples, oldest first.
    pub fn times(&self, last_n: usize) -> Vec<i64> {
        let start = self.samples.len().saturating_sub(last_n);
        self.samples.iter().skip(start).map(|s| s.at_ms).collect()
    }

    /// Per group, the sum of the names mapped to it by `classify` (None skips a name), at each of
    /// the last `last_n` samples (a name missing from a sample adds nothing).
    pub fn grouped_gauge_sums(
        &self,
        classify: impl Fn(&str) -> Option<usize>,
        groups: usize,
        last_n: usize,
    ) -> Vec<Vec<u64>> {
        let map = self.classify_all(classify);
        let start = self.samples.len().saturating_sub(last_n);
        let mut out = vec![Vec::with_capacity(self.samples.len() - start); groups];
        for sample in self.samples.iter().skip(start) {
            let mut sums = vec![0_u64; groups];
            for (id, group) in &map {
                if let Some(v) = Self::value(sample, *id) {
                    sums[*group] = sums[*group].saturating_add(v);
                }
            }
            for (g, sum) in sums.into_iter().enumerate() {
                out[g].push(sum);
            }
        }
        out
    }

    /// Per group, the rate per second of the summed counters at each of the last `last_n`
    /// samples, from the step before it. A name whose counter decreased in a step, or that is
    /// missing from one side, adds nothing to that step; a step where no name qualified is None.
    pub fn grouped_rate_sums(
        &self,
        classify: impl Fn(&str) -> Option<usize>,
        groups: usize,
        last_n: usize,
    ) -> Vec<Vec<Option<f64>>> {
        let map = self.classify_all(classify);
        let start = self.samples.len().saturating_sub(last_n);
        let mut out = vec![Vec::with_capacity(self.samples.len() - start); groups];
        for i in start..self.samples.len() {
            let mut sums = vec![0_u64; groups];
            let mut any = vec![false; groups];
            let dt = if i > 0 {
                self.samples[i].at_ms - self.samples[i - 1].at_ms
            } else {
                0
            };
            if i > 0 && dt >= MIN_RATE_ELAPSED_MS {
                for (id, group) in &map {
                    if let (Some(old), Some(new)) = (
                        Self::value(&self.samples[i - 1], *id),
                        Self::value(&self.samples[i], *id),
                    ) && new >= old
                    {
                        sums[*group] = sums[*group].saturating_add(new - old);
                        any[*group] = true;
                    }
                }
            }
            for g in 0..groups {
                out[g].push(any[g].then(|| sums[g] as f64 * 1000.0 / dt as f64));
            }
        }
        out
    }

    fn classify_all(&self, classify: impl Fn(&str) -> Option<usize>) -> Vec<(usize, usize)> {
        self.names
            .iter()
            .enumerate()
            .filter_map(|(id, name)| classify(name).map(|g| (id, g)))
            .collect()
    }
}

// ---------------------------------------------------------------- sampler

struct Slot {
    ring: Mutex<Ring>,
    last_used_ms: AtomicU64,
}

/// A shared handle to one ring.
#[derive(Clone)]
pub struct RingHandle(Arc<Slot>);

impl RingHandle {
    /// Runs `f` on the ring. Keep it short: the lock is held meanwhile (use it inside
    /// `spawn_blocking` for big rings).
    pub fn read<R>(&self, f: impl FnOnce(&Ring) -> R) -> R {
        f(&self.0.ring.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// (cluster, user key, series).
type Key = (String, String, &'static str);

/// The rings of all users, with idle cleanup and a cap.
pub struct Sampler {
    epoch: Instant,
    /// Test-only extra elapsed time, so the idle drop can be tested without waiting.
    #[cfg(test)]
    skew_ms: AtomicU64,
    rings: Mutex<HashMap<Key, Arc<Slot>>>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            #[cfg(test)]
            skew_ms: AtomicU64::new(0),
            rings: Mutex::new(HashMap::new()),
        }
    }
}

impl Sampler {
    fn now_ms(&self) -> u64 {
        let ms = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        #[cfg(test)]
        let ms = ms.saturating_add(self.skew_ms.load(Ordering::Relaxed));
        ms
    }

    /// Notes a request for (`cluster`, `user_key`, `series`) and stores a sample taken at
    /// `at_ms` (epoch ms) unless one was stored less than [`MIN_SPACING_MS`] ago. `values` is
    /// only called when the sample is stored. `user_key` must separate users.
    pub fn record(
        &self,
        cluster: &str,
        user_key: &str,
        series: &'static str,
        at_ms: i64,
        values: impl FnOnce() -> Vec<(String, u64)>,
    ) -> RingHandle {
        let now = self.now_ms();
        let slot = {
            let mut map = self.rings.lock().unwrap_or_else(|e| e.into_inner());
            Self::evict(&mut map, now);
            let slot = map
                .entry((cluster.to_owned(), user_key.to_owned(), series))
                .or_insert_with(|| {
                    Arc::new(Slot {
                        ring: Mutex::new(Ring::default()),
                        last_used_ms: AtomicU64::new(now),
                    })
                });
            slot.last_used_ms.store(now, Ordering::Relaxed);
            Arc::clone(slot)
        };
        {
            let mut ring = slot.ring.lock().unwrap_or_else(|e| e.into_inner());
            let due = ring
                .samples
                .back()
                .is_none_or(|l| at_ms - l.at_ms >= MIN_SPACING_MS);
            if due {
                ring.push(at_ms, values());
            }
        }
        RingHandle(slot)
    }

    fn evict(map: &mut HashMap<Key, Arc<Slot>>, now_ms: u64) {
        let idle = IDLE_DROP.as_millis() as u64;
        map.retain(|_, s| now_ms.saturating_sub(s.last_used_ms.load(Ordering::Relaxed)) < idle);
        while map.len() >= MAX_RINGS {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.last_used_ms.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
    }

    /// Drops idle rings (for the periodic sweeper); returns how many were dropped.
    pub fn sweep(&self) -> usize {
        let now = self.now_ms();
        let mut map = self.rings.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        let idle = IDLE_DROP.as_millis() as u64;
        map.retain(|_, s| now.saturating_sub(s.last_used_ms.load(Ordering::Relaxed)) < idle);
        before - map.len()
    }

    pub fn len(&self) -> usize {
        self.rings.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------- pair store

/// Longest span a [`PairStore`] reference sample may lag behind the newest one before it moves
/// forward (rates then cover between that span and about twice it, depending on the refresh).
pub const PAIR_WINDOW_MS: i64 = 30_000;

/// A value with the epoch ms it was taken at.
#[derive(Debug)]
pub struct Stamped<T> {
    pub at_ms: i64,
    pub value: T,
}

/// The reference (older) and the latest sample of one series.
pub struct Pair<T> {
    /// None until a second sample was stored.
    pub base: Option<Arc<Stamped<T>>>,
    pub cur: Arc<Stamped<T>>,
}

struct PairSlot<T> {
    base: Option<Arc<Stamped<T>>>,
    cur: Arc<Stamped<T>>,
    last_used_ms: u64,
}

/// For series too big for a [`Ring`] (a counter per index of a 50,000-index cluster): only TWO
/// samples are kept per (cluster, user key, series), the latest and a reference up to about
/// [`PAIR_WINDOW_MS`] older, so a rate is a two-point difference. Like the rings it is
/// request-driven, drops a series nobody asked for during [`IDLE_DROP`], and caps the series.
pub struct PairStore<T> {
    epoch: Instant,
    /// Test-only extra elapsed time, so the idle drop can be tested without waiting.
    #[cfg(test)]
    skew_ms: AtomicU64,
    max_slots: usize,
    slots: Mutex<HashMap<(String, String, String), PairSlot<T>>>,
}

impl<T> PairStore<T> {
    pub fn new(max_slots: usize) -> Self {
        Self {
            epoch: Instant::now(),
            #[cfg(test)]
            skew_ms: AtomicU64::new(0),
            max_slots,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn now_ms(&self) -> u64 {
        let ms = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        #[cfg(test)]
        let ms = ms.saturating_add(self.skew_ms.load(Ordering::Relaxed));
        ms
    }

    /// Offers `new` as the latest sample. It replaces the stored latest one only when it is at
    /// least [`MIN_SPACING_MS`] newer; the old latest then becomes the reference when there is no
    /// reference yet or the reference is older than [`PAIR_WINDOW_MS`]. Returns what is stored.
    pub fn advance(
        &self,
        cluster: &str,
        user_key: &str,
        series: &str,
        new: Arc<Stamped<T>>,
    ) -> Pair<T> {
        let now = self.now_ms();
        let idle = IDLE_DROP.as_millis() as u64;
        let key = (cluster.to_owned(), user_key.to_owned(), series.to_owned());
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.saturating_sub(s.last_used_ms) < idle);
        if !map.contains_key(&key) {
            while map.len() >= self.max_slots {
                let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, s)| s.last_used_ms)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                map.remove(&oldest);
            }
            map.insert(
                key,
                PairSlot {
                    base: None,
                    cur: Arc::clone(&new),
                    last_used_ms: now,
                },
            );
            return Pair {
                base: None,
                cur: new,
            };
        }
        let Some(slot) = map.get_mut(&key) else {
            return Pair {
                base: None,
                cur: new,
            };
        };
        slot.last_used_ms = now;
        if new.at_ms - slot.cur.at_ms >= MIN_SPACING_MS {
            let old = std::mem::replace(&mut slot.cur, new);
            if slot
                .base
                .as_ref()
                .is_none_or(|b| slot.cur.at_ms - b.at_ms > PAIR_WINDOW_MS)
            {
                slot.base = Some(old);
            }
        }
        Pair {
            base: slot.base.clone(),
            cur: Arc::clone(&slot.cur),
        }
    }

    /// The stored pair of a series without offering a sample and without refreshing its idle
    /// timer (a read that must never keep a series alive on its own). None when the series is
    /// unknown or was dropped as idle.
    pub fn peek(&self, cluster: &str, user_key: &str, series: &str) -> Option<Pair<T>> {
        let now = self.now_ms();
        let idle = IDLE_DROP.as_millis() as u64;
        let key = (cluster.to_owned(), user_key.to_owned(), series.to_owned());
        let map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = map.get(&key)?;
        (now.saturating_sub(slot.last_used_ms) < idle).then(|| Pair {
            base: slot.base.clone(),
            cur: Arc::clone(&slot.cur),
        })
    }

    /// Drops idle series; returns how many were dropped.
    pub fn sweep(&self) -> usize {
        let now = self.now_ms();
        let idle = IDLE_DROP.as_millis() as u64;
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, s| now.saturating_sub(s.last_used_ms) < idle);
        before - map.len()
    }

    pub fn len(&self) -> usize {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(v: u64) -> Vec<(String, u64)> {
        vec![("a".to_owned(), v)]
    }

    #[test]
    fn rate_between_normal_and_edge_cases() {
        assert_eq!(rate_between(100, 300, 2_000), Some(100.0));
        assert_eq!(rate_between(5, 5, 1_000), Some(0.0));
        // Counter went down: no rate, never negative.
        assert_eq!(rate_between(300, 100, 2_000), None);
        // Zero, negative, and too short spans.
        assert_eq!(rate_between(1, 2, 0), None);
        assert_eq!(rate_between(1, 2, -5_000), None);
        assert_eq!(rate_between(1, 2, MIN_RATE_ELAPSED_MS - 1), None);
        // Extreme values stay finite.
        let r = rate_between(0, u64::MAX, 1_000).unwrap();
        assert!(r.is_finite() && r > 0.0);
    }

    #[test]
    fn rate_with_reset_restarts_after_the_reset() {
        assert_eq!(rate_with_reset(&[]), None);
        assert_eq!(rate_with_reset(&[(0, 1)]), None);
        assert_eq!(rate_with_reset(&[(0, 0), (10_000, 100)]), Some(10.0));
        // Reset at the last point: nothing to compute a rate from.
        assert_eq!(
            rate_with_reset(&[(0, 100), (5_000, 200), (10_000, 3)]),
            None
        );
        // After the reset only the later points count: 10 -> 60 over 5 s.
        let pts = [(0, 1_000), (5_000, 2_000), (10_000, 10), (15_000, 60)];
        assert_eq!(rate_with_reset(&pts), Some(10.0));
        // Two resets: the last one wins.
        let pts = [
            (0, 50),
            (5_000, 5),
            (10_000, 100),
            (15_000, 1),
            (20_000, 21),
        ];
        assert_eq!(rate_with_reset(&pts), Some(4.0));
        // Too short a span after the reset.
        assert_eq!(rate_with_reset(&[(0, 100), (5_000, 1), (5_500, 9)]), None);
        // Equal timestamps (zero elapsed).
        assert_eq!(rate_with_reset(&[(1_000, 1), (1_000, 9)]), None);
    }

    #[test]
    fn queue_wait_estimates() {
        assert_eq!(approx_queue_wait_ms(0, None), Some(0));
        assert_eq!(approx_queue_wait_ms(0, Some(0.0)), Some(0));
        assert_eq!(approx_queue_wait_ms(10, None), None);
        assert_eq!(approx_queue_wait_ms(10, Some(0.01)), None);
        assert_eq!(approx_queue_wait_ms(10, Some(f64::NAN)), None);
        assert_eq!(approx_queue_wait_ms(10, Some(f64::INFINITY)), None);
        assert_eq!(approx_queue_wait_ms(10, Some(-5.0)), None);
        assert_eq!(approx_queue_wait_ms(10, Some(5.0)), Some(2_000));
        // Capped at one hour.
        assert_eq!(approx_queue_wait_ms(u64::MAX, Some(0.05)), Some(3_600_000));
        assert_eq!(approx_queue_wait_ms(1_000_000, Some(0.1)), Some(3_600_000));
    }

    #[test]
    fn ring_enforces_min_spacing() {
        let mut ring = Ring::default();
        assert!(ring.is_empty());
        assert!(ring.push(10_000, vals(1)));
        assert!(!ring.push(10_000 + MIN_SPACING_MS - 1, vals(2)));
        assert_eq!(ring.len(), 1);
        assert!(ring.push(10_000 + MIN_SPACING_MS, vals(3)));
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.points("a"), vec![(10_000, 1), (12_000, 3)]);
        assert_eq!(ring.span_ms(), 2_000);
        assert!(ring.points("missing").is_empty());
    }

    #[test]
    fn ring_keeps_at_most_max_samples() {
        let mut ring = Ring::default();
        for i in 0..(MAX_SAMPLES as i64 + 10) {
            assert!(ring.push(i * MIN_SPACING_MS, vals(i as u64)));
        }
        assert_eq!(ring.len(), 90);
        let points = ring.points("a");
        // The oldest ten were dropped.
        assert_eq!(points.first().unwrap().1, 10);
        assert_eq!(points.last().unwrap().1, 99);
        assert_eq!(ring.times(3).len(), 3);
    }

    #[test]
    fn ring_handles_late_keys_and_counter_rate() {
        let mut ring = Ring::default();
        ring.push(0, vals(0));
        ring.push(10_000, vec![("a".to_owned(), 100), ("b".to_owned(), 7)]);
        // "b" has one point only, so no rate; "a" does.
        assert_eq!(ring.counter_rate("a", 60_000), Some(10.0));
        assert_eq!(ring.counter_rate("b", 60_000), None);
        assert_eq!(ring.points("b"), vec![(10_000, 7)]);
    }

    #[test]
    fn sampler_records_spaced_samples_and_calls_values_lazily() {
        let s = Sampler::default();
        assert!(s.is_empty());
        let h = s.record("c", "u", "x", 0, || vals(1));
        let mut called = false;
        s.record("c", "u", "x", 500, || {
            called = true;
            vals(2)
        });
        assert!(!called, "values must not be built for a skipped sample");
        let h2 = s.record("c", "u", "x", 3_000, || vals(3));
        assert_eq!(h.read(Ring::len), 2);
        assert_eq!(h2.read(|r| r.points("a")), vec![(0, 1), (3_000, 3)]);
        // Another user gets its own ring.
        s.record("c", "other", "x", 0, || vals(1));
        assert_eq!(s.len(), 2);
        assert_eq!(s.sweep(), 0);
    }

    #[test]
    fn sampler_caps_the_number_of_rings() {
        let s = Sampler::default();
        for i in 0..(MAX_RINGS + 5) {
            s.record("c", &format!("u{i}"), "x", 0, || vals(1));
        }
        assert!(s.len() <= MAX_RINGS);
    }

    fn stamped(at_ms: i64, v: u32) -> Arc<Stamped<u32>> {
        Arc::new(Stamped { at_ms, value: v })
    }

    #[test]
    fn pair_store_first_sample_has_no_reference() {
        let p = PairStore::new(4);
        let pair = p.advance("c", "u", "s", stamped(0, 1));
        assert!(pair.base.is_none());
        assert_eq!(pair.cur.value, 1);
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn pair_store_keeps_latest_and_moves_reference_after_window() {
        let p = PairStore::new(4);
        p.advance("c", "u", "s", stamped(0, 1));
        // Too close to the latest: ignored.
        let pair = p.advance("c", "u", "s", stamped(MIN_SPACING_MS - 1, 9));
        assert_eq!(pair.cur.value, 1);
        assert!(pair.base.is_none());
        // Second sample: the old latest becomes the reference.
        let pair = p.advance("c", "u", "s", stamped(5_000, 2));
        assert_eq!((pair.base.unwrap().value, pair.cur.value), (1, 2));
        // Within the window the reference stays, the latest moves.
        let pair = p.advance("c", "u", "s", stamped(20_000, 3));
        assert_eq!((pair.base.unwrap().value, pair.cur.value), (1, 3));
        let pair = p.advance("c", "u", "s", stamped(30_000, 4));
        assert_eq!((pair.base.unwrap().value, pair.cur.value), (1, 4));
        // Past 30 s from the reference: the previous latest becomes the reference.
        let pair = p.advance("c", "u", "s", stamped(35_000, 5));
        let base = pair.base.unwrap();
        assert_eq!((base.at_ms, base.value, pair.cur.value), (30_000, 4, 5));
    }

    #[test]
    fn pair_store_peek_reads_without_storing_or_refreshing() {
        let p = PairStore::new(4);
        assert!(p.peek("c", "u", "s").is_none());
        assert!(p.is_empty(), "a peek never creates a series");
        p.advance("c", "u", "s", stamped(0, 1));
        p.advance("c", "u", "s", stamped(5_000, 2));
        let pair = p.peek("c", "u", "s").expect("stored");
        assert_eq!((pair.base.unwrap().value, pair.cur.value), (1, 2));
        assert!(p.peek("c", "other", "s").is_none());
        // a peek does not keep an idle series alive
        p.skew_ms.store(IDLE_MS - 1_000, Ordering::Relaxed);
        assert!(p.peek("c", "u", "s").is_some());
        p.skew_ms.store(IDLE_MS, Ordering::Relaxed);
        assert!(p.peek("c", "u", "s").is_none());
    }

    #[test]
    fn pair_store_separates_series_and_caps_slots() {
        let p = PairStore::new(2);
        p.advance("c", "u", "a", stamped(0, 1));
        p.advance("c", "u", "b", stamped(0, 2));
        p.advance("c", "u", "c", stamped(0, 3));
        assert!(p.len() <= 2);
        assert_eq!(p.sweep(), 0);
    }

    const IDLE_MS: u64 = IDLE_DROP.as_millis() as u64;

    #[test]
    fn sampler_drops_idle_rings_and_a_request_refreshes_the_timer() {
        let s = Sampler::default();
        s.record("c", "u", "x", 0, || vals(1));
        s.skew_ms.store(IDLE_MS - 1_000, Ordering::Relaxed);
        assert_eq!(s.sweep(), 0, "kept just before the idle limit");
        // A request refreshes the timer.
        s.record("c", "u", "x", 5_000, || vals(2));
        s.skew_ms.store(2 * IDLE_MS - 2_000, Ordering::Relaxed);
        assert_eq!(s.sweep(), 0, "the refresh restarted the idle timer");
        s.skew_ms.store(2 * IDLE_MS, Ordering::Relaxed);
        assert_eq!(s.sweep(), 1);
        assert!(s.is_empty());
    }

    #[test]
    fn sampler_evicts_idle_rings_on_record() {
        let s = Sampler::default();
        s.record("c", "old", "x", 0, || vals(1));
        s.skew_ms.store(IDLE_MS, Ordering::Relaxed);
        s.record("c", "new", "x", 0, || vals(1));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn sampler_total_cap_evicts_the_least_recently_used_ring() {
        let s = Sampler::default();
        for i in 0..MAX_RINGS {
            s.skew_ms.store(i as u64, Ordering::Relaxed);
            s.record("c", &format!("u{i}"), "x", 0, || vals(1));
        }
        assert_eq!(s.len(), MAX_RINGS);
        s.skew_ms.store(MAX_RINGS as u64, Ordering::Relaxed);
        s.record("c", "extra", "x", 0, || vals(1));
        assert_eq!(s.len(), MAX_RINGS);
        let map = s.rings.lock().unwrap();
        assert!(!map.contains_key(&("c".to_owned(), "u0".to_owned(), "x")));
        assert!(map.contains_key(&("c".to_owned(), "extra".to_owned(), "x")));
    }

    #[test]
    fn pair_store_drops_idle_series_and_a_request_refreshes_the_timer() {
        let p = PairStore::new(4);
        p.advance("c", "u", "s", stamped(0, 1));
        p.skew_ms.store(IDLE_MS - 1_000, Ordering::Relaxed);
        assert_eq!(p.sweep(), 0, "kept just before the idle limit");
        p.advance("c", "u", "s", stamped(5_000, 2));
        p.skew_ms.store(2 * IDLE_MS - 2_000, Ordering::Relaxed);
        assert_eq!(p.sweep(), 0, "the refresh restarted the idle timer");
        p.skew_ms.store(2 * IDLE_MS, Ordering::Relaxed);
        assert_eq!(p.sweep(), 1);
        assert!(p.is_empty());
        // An idle series restarts without a reference.
        p.advance("c", "u", "s", stamped(0, 1));
        p.skew_ms.store(4 * IDLE_MS, Ordering::Relaxed);
        let pair = p.advance("c", "u", "s", stamped(10_000, 2));
        assert!(pair.base.is_none());
        assert_eq!(pair.cur.value, 2);
    }
}
