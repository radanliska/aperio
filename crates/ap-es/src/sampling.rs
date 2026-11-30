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
    rings: Mutex<HashMap<Key, Arc<Slot>>>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            rings: Mutex::new(HashMap::new()),
        }
    }
}

impl Sampler {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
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
    max_slots: usize,
    slots: Mutex<HashMap<(String, String, String), PairSlot<T>>>,
}

impl<T> PairStore<T> {
    pub fn new(max_slots: usize) -> Self {
        Self {
            epoch: Instant::now(),
            max_slots,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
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
