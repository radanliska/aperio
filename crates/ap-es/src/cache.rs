//! Per-(cluster, user) snapshot cache with single-flight, adaptive refresh.
//!
//! A snapshot is built under the identity of the user whose request triggered the refresh and is
//! cached under that user's key, so users never see each other's data (ARCHITECTURE 3.3).
//!
//! Rules:
//! - A snapshot younger than the effective interval is returned without any lock (`ArcSwap`).
//! - Otherwise exactly one caller refreshes; concurrent callers wait for that attempt and share
//!   its outcome (also when it failed, so a dead cluster costs one timeout, not one per caller).
//! - The effective interval is `max(refresh_interval, 2 x duration of the last refresh)`, measured
//!   start to start: ES is busy on our behalf at most half of the time.
//! - When ES fails (down, overloaded) the previous snapshot keeps being served for up to
//!   `stale_factor` intervals. A 401/403 never serves stale data and drops the snapshot.
//! - A snapshot nobody asked for during `idle_intervals` intervals is released.
//! - Stale-while-revalidate ([`ClusterCache::get_swr`]): a snapshot past its interval but younger
//!   than `max_stale` is served at once while ONE background task refreshes it (single-flight, run
//!   by a reader, so an idle cache never refreshes on its own). A mutation ([`ClusterCache::invalidate`])
//!   makes the snapshot unservable, stale or not: the next read waits for a snapshot fetched after
//!   the change. A failed refresh keeps the stale snapshot until `max_stale`, is counted, and
//!   marks the data as coming from an unreachable cluster.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use tokio::time::Instant;

use crate::client::{BasicAuth, EsClient};
use crate::diff::{DEFAULT_MAX_EVENTS, diff};
use crate::error::EsError;
use crate::events::{EventHub, SubscribeError, Subscription};
use crate::progress::{BuildProgress, ProgressView};
use crate::snapshot::{ClusterSnapshot, fetch_snapshot, fetch_snapshot_tracked};

/// Where snapshots come from. [`EsClient`] is the real source; tests plug in fakes.
pub trait SnapshotSource: Send + Sync + 'static {
    fn fetch<'a>(
        &'a self,
        auth: &'a BasicAuth,
    ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>>;

    /// [`SnapshotSource::fetch`] that reports its stages to `progress`. A source that has no
    /// stages to report just fetches.
    fn fetch_tracked<'a>(
        &'a self,
        auth: &'a BasicAuth,
        _progress: &'a BuildProgress,
    ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>> {
        self.fetch(auth)
    }
}

impl SnapshotSource for EsClient {
    fn fetch<'a>(
        &'a self,
        auth: &'a BasicAuth,
    ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>> {
        Box::pin(async move { fetch_snapshot(&self.for_background(), auth).await })
    }

    fn fetch_tracked<'a>(
        &'a self,
        auth: &'a BasicAuth,
        progress: &'a BuildProgress,
    ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>> {
        // A refresh is background work: it may not take every in-flight slot of the cluster.
        Box::pin(
            async move { fetch_snapshot_tracked(&self.for_background(), auth, progress).await },
        )
    }
}

/// Cache tunables.
#[derive(Debug, Clone)]
pub struct CacheSettings {
    /// Target age of a snapshot (default 10 s).
    pub refresh_interval: Duration,
    /// A stale snapshot is served after a failed refresh while younger than this many intervals.
    pub stale_factor: u32,
    /// A snapshot is released after this many intervals without a request.
    pub idle_intervals: u32,
    /// Hard limit on the age of a snapshot that is served while a refresh runs or fails
    /// (`cache.max_stale_secs`). Zero turns stale-while-revalidate off: a read past the interval
    /// waits for the refresh, and a failed refresh is covered for `stale_factor` intervals only.
    pub max_stale: Duration,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            refresh_interval: Duration::from_secs(10),
            stale_factor: 3,
            idle_intervals: 6,
            max_stale: Duration::ZERO,
        }
    }
}

impl CacheSettings {
    pub fn from_config(cache: &ap_config::CacheConfig) -> Self {
        Self {
            refresh_interval: cache.refresh_interval,
            max_stale: Duration::from_secs(u64::from(cache.max_stale_secs)),
            ..Self::default()
        }
    }

    /// A snapshot is kept at least as long as it may be served stale, so the first visit after a
    /// pause is answered from memory.
    fn idle_after(&self) -> Duration {
        (self.refresh_interval * self.idle_intervals.max(1)).max(self.max_stale)
    }

    /// How old a snapshot may be and still be served after a failed refresh.
    fn stale_limit(&self) -> Duration {
        (self.refresh_interval * self.stale_factor.max(1)).max(self.max_stale)
    }

    fn swr(&self) -> bool {
        !self.max_stale.is_zero()
    }
}

/// How current the data of an answer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataState {
    /// Within its interval, or fetched for this request.
    Fresh,
    /// An older snapshot, served while a background refresh runs.
    Refreshing,
    /// An older snapshot, and the last refresh failed: the cluster cannot be reached (or answers
    /// with errors). Kept until `max_stale`.
    Unreachable,
}

impl DataState {
    /// The value of the `X-Aperio-Data-State` header.
    pub fn as_str(self) -> &'static str {
        match self {
            DataState::Fresh => "fresh",
            DataState::Refreshing => "refreshing",
            DataState::Unreachable => "unreachable",
        }
    }
}

/// A snapshot and how current it is.
pub struct Served {
    pub snapshot: Arc<ClusterSnapshot>,
    pub state: DataState,
}

/// The last failed refresh (what Diagnostics shows; no message text, which may name hosts).
#[derive(Debug, Clone)]
pub struct RefreshFailure {
    /// Short class of the error (`timeout`, `connection`, `http_5xx`, ...), see
    /// [`crate::debug::error_category`].
    pub category: String,
    /// Seconds since it happened.
    pub age_secs: u64,
}

/// Counters of the stale-while-revalidate path of one cache (Diagnostics).
#[derive(Debug, Clone, Default)]
pub struct SwrCounters {
    /// Answers given from a snapshot past its interval.
    pub stale_served: u64,
    /// Refreshes started in the background.
    pub background_refreshes: u64,
    /// Refresh attempts that failed (background or not), since the cache was created.
    pub refresh_failures: u64,
    /// Reads that had to wait for a refresh (nothing servable: first load, a mutation, hard limit).
    pub waited: u64,
    /// The last failure while it is still the latest outcome.
    pub last_failure: Option<RefreshFailure>,
}

struct FailureNote {
    category: String,
    at: Instant,
}

/// Clears `bg_running` when the background task ends, also when it is aborted or panics.
struct BackgroundGuard(Arc<ClusterCache>);

impl Drop for BackgroundGuard {
    fn drop(&mut self) {
        self.0.bg_running.store(false, Ordering::Release);
    }
}

/// Short class of a failed refresh for Diagnostics: the transport category, else `http_<status>`.
pub(crate) fn failure_category(error: &EsError) -> String {
    if let Some(category) = crate::debug::error_category(error) {
        return category.to_owned();
    }
    match error.failure() {
        Some(failure) => format!("http_{}", failure.status),
        None => "error".to_owned(),
    }
}

/// A background refresh that takes longer than this is abandoned (the old snapshot then ages out
/// at `max_stale`).
const BACKGROUND_CAP: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Gate {
    /// Start of the last refresh attempt (successful or not).
    last_start: Option<Instant>,
    last_duration: Duration,
    /// Start of the attempt that produced the current snapshot.
    snapshot_start: Option<Instant>,
    /// Error of the last attempt, if it failed.
    last_error: Option<EsError>,
}

/// Cache of one (cluster, cache key).
pub struct ClusterCache {
    source: Arc<dyn SnapshotSource>,
    settings: CacheSettings,
    epoch: Instant,
    current: ArcSwapOption<ClusterSnapshot>,
    /// Milliseconds since `epoch` until which `current` is served without asking ES.
    fresh_until_ms: AtomicU64,
    last_access_ms: AtomicU64,
    /// Last version handed out; survives release so versions only go up while the cache lives.
    version: AtomicU64,
    /// Number of finished refresh attempts.
    attempts: AtomicU64,
    gate: tokio::sync::Mutex<Gate>,
    /// Set by [`ClusterCache::invalidate`]: the next refresh ignores the adaptive interval.
    force: AtomicBool,
    hub: Arc<EventHub>,
    /// What the build in flight is doing (read by the loading text, see [`BuildProgress`]).
    progress: BuildProgress,
    /// Bumped by [`ClusterCache::invalidate`]. A snapshot is current (fresh or servable stale)
    /// only while `snapshot_gen` equals it: the snapshot was fetched after the last change.
    inv_gen: AtomicU64,
    /// `inv_gen` at the start of the fetch that produced `current` (stored after the swap).
    snapshot_gen: AtomicU64,
    /// Milliseconds since `epoch` at which the fetch that produced `current` started.
    snapshot_at_ms: AtomicU64,
    /// A background refresh is queued or running (single-flight of the background path).
    bg_running: AtomicBool,
    stale_served: AtomicU64,
    background_refreshes: AtomicU64,
    refresh_failures: AtomicU64,
    waited: AtomicU64,
    /// The last refresh failed and none has succeeded since.
    failure: Mutex<Option<FailureNote>>,
}

impl ClusterCache {
    pub fn new(client: EsClient, settings: CacheSettings) -> Self {
        Self::with_source(Arc::new(client), settings)
    }

    pub fn with_source(source: Arc<dyn SnapshotSource>, settings: CacheSettings) -> Self {
        let hub = EventHub::new(settings.refresh_interval);
        Self {
            source,
            settings,
            epoch: Instant::now(),
            current: ArcSwapOption::empty(),
            fresh_until_ms: AtomicU64::new(0),
            last_access_ms: AtomicU64::new(0),
            version: AtomicU64::new(0),
            attempts: AtomicU64::new(0),
            gate: tokio::sync::Mutex::new(Gate::default()),
            force: AtomicBool::new(false),
            hub,
            progress: BuildProgress::default(),
            inv_gen: AtomicU64::new(0),
            snapshot_gen: AtomicU64::new(0),
            snapshot_at_ms: AtomicU64::new(0),
            bg_running: AtomicBool::new(false),
            stale_served: AtomicU64::new(0),
            background_refreshes: AtomicU64::new(0),
            refresh_failures: AtomicU64::new(0),
            waited: AtomicU64::new(0),
            failure: Mutex::new(None),
        }
    }

    fn ms(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }

    fn now_ms(&self) -> u64 {
        self.ms(Instant::now())
    }

    /// `max(interval, 2 x last duration)`.
    fn ttl(&self, last_duration: Duration) -> Duration {
        self.settings.refresh_interval.max(last_duration * 2)
    }

    /// The snapshot without refreshing and without counting as an access.
    pub fn current(&self) -> Option<Arc<ClusterSnapshot>> {
        self.current.load_full()
    }

    /// What the build in flight is doing; `phase` is `None` when no build runs. Never starts one.
    pub fn progress(&self) -> ProgressView {
        self.progress.view()
    }

    pub fn has_snapshot(&self) -> bool {
        self.current.load().is_some()
    }

    /// Time since the last [`ClusterCache::get`].
    pub fn idle_for(&self) -> Duration {
        let last = self.last_access_ms.load(Ordering::Relaxed);
        Duration::from_millis(self.now_ms().saturating_sub(last))
    }

    /// The snapshot, refreshed when older than the effective interval. A refresh runs under
    /// `auth`, the identity of the caller that triggered it.
    pub async fn get(&self, auth: &BasicAuth) -> Result<Arc<ClusterSnapshot>, EsError> {
        self.last_access_ms.store(self.now_ms(), Ordering::Relaxed);
        if let Some(s) = self.fresh() {
            ap_debug::note_cache("hit");
            return Ok(s);
        }
        self.refresh(auth).await
    }

    /// Like [`ClusterCache::get`], but a snapshot past its interval and younger than `max_stale`
    /// is answered at once while one background task refreshes it under `auth` (the identity of
    /// this caller; the task owns a copy and stores nothing else). Waits for a refresh only when
    /// nothing servable is held: the first load, after a mutation, past `max_stale`, or with
    /// `max_stale` off. The state says whether the answer is current, being refreshed, or old
    /// because the cluster cannot be reached.
    pub async fn get_swr(self: &Arc<Self>, auth: &BasicAuth) -> Result<Served, EsError> {
        self.last_access_ms.store(self.now_ms(), Ordering::Relaxed);
        if let Some(snapshot) = self.fresh() {
            ap_debug::note_cache("hit");
            return Ok(Served {
                snapshot,
                state: self.state_of_current(),
            });
        }
        if let Some(snapshot) = self.servable_stale() {
            self.stale_served.fetch_add(1, Ordering::Relaxed);
            ap_debug::note_cache("stale");
            self.start_background(auth);
            return Ok(Served {
                snapshot,
                state: self.state_of_current(),
            });
        }
        self.waited.fetch_add(1, Ordering::Relaxed);
        let snapshot = self.refresh(auth).await?;
        Ok(Served {
            snapshot,
            state: self.state_of_current(),
        })
    }

    /// `Unreachable` while the last refresh failed, else `Fresh`.
    fn state_of_current(&self) -> DataState {
        if self.failing() {
            DataState::Unreachable
        } else if self.fresh_until_ms.load(Ordering::Acquire) > self.now_ms() {
            DataState::Fresh
        } else {
            DataState::Refreshing
        }
    }

    fn failing(&self) -> bool {
        self.failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// The snapshot, when it was fetched after the last change and is younger than `max_stale`.
    fn servable_stale(&self) -> Option<Arc<ClusterSnapshot>> {
        if !self.settings.swr() || !self.current_generation() {
            return None;
        }
        let age_ms = self
            .now_ms()
            .saturating_sub(self.snapshot_at_ms.load(Ordering::Acquire));
        if Duration::from_millis(age_ms) >= self.settings.max_stale {
            return None;
        }
        self.current.load_full()
    }

    /// True while `current` was fetched after the last [`ClusterCache::invalidate`].
    fn current_generation(&self) -> bool {
        self.snapshot_gen.load(Ordering::Acquire) == self.inv_gen.load(Ordering::Acquire)
    }

    /// Starts the one background refresh, unless one runs already.
    fn start_background(self: &Arc<Self>, auth: &BasicAuth) {
        if self.bg_running.swap(true, Ordering::AcqRel) {
            return;
        }
        self.background_refreshes.fetch_add(1, Ordering::Relaxed);
        let guard = BackgroundGuard(Arc::clone(self));
        let cache = Arc::clone(self);
        let auth = auth.clone();
        tokio::spawn(ap_debug::with_current(async move {
            let _guard = guard;
            if cache.fresh().is_some() {
                return;
            }
            if tokio::time::timeout(BACKGROUND_CAP, cache.refresh(&auth))
                .await
                .is_err()
            {
                cache.note_failure("timeout");
                tracing::warn!("background snapshot refresh abandoned after the cap");
            }
        }));
    }

    fn note_failure(&self, category: &str) {
        self.refresh_failures.fetch_add(1, Ordering::Relaxed);
        *self.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(FailureNote {
            category: category.to_owned(),
            at: Instant::now(),
        });
    }

    /// What the stale-while-revalidate path did so far (Diagnostics).
    pub fn counters(&self) -> SwrCounters {
        let last_failure = self
            .failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|f| RefreshFailure {
                category: f.category.clone(),
                age_secs: f.at.elapsed().as_secs(),
            });
        SwrCounters {
            stale_served: self.stale_served.load(Ordering::Relaxed),
            background_refreshes: self.background_refreshes.load(Ordering::Relaxed),
            refresh_failures: self.refresh_failures.load(Ordering::Relaxed),
            waited: self.waited.load(Ordering::Relaxed),
            last_failure,
        }
    }

    /// Refreshes under the single-flight gate (or shares the outcome of the attempt that was
    /// running), whether or not the snapshot is stale.
    async fn refresh(&self, auth: &BasicAuth) -> Result<Arc<ClusterSnapshot>, EsError> {
        let seen = self.attempts.load(Ordering::Acquire);
        let waited = ap_debug::on().then(std::time::Instant::now);
        let mut gate = self.gate.lock().await;
        // Somebody refreshed while we waited for the lock: share the outcome, unless a change
        // happened after that fetch started (then its data predates the change: fetch again).
        if self.attempts.load(Ordering::Acquire) != seen
            && (gate.last_error.is_some() || self.current_generation())
        {
            ap_debug::note_cache("coalesced");
            if let Some(waited) = waited {
                ap_debug::emit(ap_debug::Level::Debug, "snapshot", "coalesced", |f| {
                    f.ms("waited_ms", waited.elapsed())
                        .b("ok", gate.last_error.is_none());
                });
            }
            return self.outcome(&gate);
        }
        // An invalidation (a mutation just happened) overrides the adaptive interval once.
        let forced = self.force.swap(false, Ordering::AcqRel);
        if !forced && let Some(start) = gate.last_start {
            let ttl = if gate.last_error.is_some() {
                self.settings.refresh_interval
            } else {
                self.ttl(gate.last_duration)
            };
            if Instant::now() < start + ttl {
                // Too soon after the previous attempt (adaptive interval, or error back-off).
                ap_debug::note_cache("too_soon");
                ap_debug::emit(ap_debug::Level::Trace, "snapshot", "too_soon", |f| {
                    f.ms("since_last_start_ms", start.elapsed())
                        .ms("interval_ms", ttl)
                        .b("last_failed", gate.last_error.is_some());
                });
                return self.outcome(&gate);
            }
        }

        let start = Instant::now();
        // A change after this point makes the result unservable (see `inv_gen`).
        let generation = self.inv_gen.load(Ordering::Acquire);
        // Ends the progress also when this future is dropped (the caller went away).
        let build = self.progress.begin();
        let result = self.source.fetch_tracked(auth, &self.progress).await;
        drop(build);
        let duration = start.elapsed();
        gate.last_start = Some(start);
        gate.last_duration = duration;
        match result {
            Ok(mut snapshot) => {
                snapshot.version = self.version.fetch_add(1, Ordering::AcqRel) + 1;
                let snapshot = Arc::new(snapshot);
                gate.last_error = None;
                gate.snapshot_start = Some(start);
                let previous = self.current.swap(Some(Arc::clone(&snapshot)));
                self.snapshot_at_ms.store(self.ms(start), Ordering::Release);
                self.fresh_until_ms
                    .store(self.ms(start + self.ttl(duration)), Ordering::Release);
                // After the swap: a reader that sees this generation sees (at least) this snapshot.
                self.snapshot_gen.store(generation, Ordering::Release);
                *self.failure.lock().unwrap_or_else(|e| e.into_inner()) = None;
                tracing::debug!(
                    version = snapshot.version,
                    duration_ms = duration.as_millis() as u64,
                    "snapshot refreshed"
                );
                ap_debug::note_cache("refreshed");
                ap_debug::emit(ap_debug::Level::Debug, "snapshot", "refresh", |f| {
                    f.b("ok", true)
                        .u("version", snapshot.version)
                        .ms("ms", duration)
                        .b("forced", forced)
                        .b("first", previous.is_none())
                        .u("subscribers", self.hub.subscriber_count() as u64);
                });
                self.publish_change(previous, &snapshot).await;
                self.attempts.fetch_add(1, Ordering::Release);
                Ok(snapshot)
            }
            Err(error) => {
                tracing::warn!(duration_ms = duration.as_millis() as u64, %error, "snapshot refresh failed");
                ap_debug::emit(ap_debug::Level::Debug, "snapshot", "refresh", |f| {
                    f.b("ok", false)
                        .ms("ms", duration)
                        .b("forced", forced)
                        .b("stale_available", self.current.load().is_some())
                        .b("allows_stale", error.allows_stale())
                        .text("error", &error.to_string(), 500);
                    if let Some(category) = crate::debug::error_category(&error) {
                        f.str("category", category);
                    }
                    if let Some(failure) = error.failure() {
                        f.u("status", u64::from(failure.status));
                    }
                });
                self.note_failure(&failure_category(&error));
                gate.last_error = Some(error);
                self.attempts.fetch_add(1, Ordering::Release);
                self.outcome(&gate)
            }
        }
    }

    /// Diffs `snapshot` against its predecessor and publishes the result to the event hub. Runs
    /// the diff on the blocking pool, and only while somebody listens (or listened recently);
    /// otherwise the hub just records that continuity is lost.
    async fn publish_change(
        &self,
        previous: Option<Arc<ClusterSnapshot>>,
        snapshot: &Arc<ClusterSnapshot>,
    ) {
        let version = snapshot.version;
        let Some(previous) = previous else {
            self.hub
                .mark_gap(version, "no previous snapshot to compare with");
            return;
        };
        if !self.hub.wants_events(self.settings.idle_after()) {
            self.hub.mark_gap(version, "nobody was listening");
            return;
        }
        let new = Arc::clone(snapshot);
        let started = Instant::now();
        let result =
            tokio::task::spawn_blocking(move || diff(&previous, &new, DEFAULT_MAX_EVENTS)).await;
        match result {
            Ok(d) => {
                tracing::debug!(
                    version,
                    events = d.events.len(),
                    diff_ms = started.elapsed().as_millis() as u64,
                    "snapshot diff"
                );
                ap_debug::emit(ap_debug::Level::Debug, "snapshot", "diff", |f| {
                    f.u("version", version)
                        .u("events", d.events.len() as u64)
                        .ms("ms", started.elapsed());
                });
                self.hub.publish(version, snapshot.taken_at, d);
            }
            Err(e) => {
                tracing::error!(error = %e, "snapshot diff failed");
                self.hub.mark_gap(version, "diff failed");
            }
        }
    }

    /// The event hub of this cache.
    pub fn hub(&self) -> &Arc<EventHub> {
        &self.hub
    }

    /// Marks the snapshot stale after a mutation: the next [`ClusterCache::get`] refreshes
    /// regardless of the adaptive interval, and a running event driver refreshes right away.
    pub fn invalidate(&self) {
        // First, so no reader sees `force` or a zeroed `fresh_until_ms` and an old generation.
        self.inv_gen.fetch_add(1, Ordering::AcqRel);
        self.force.store(true, Ordering::Release);
        self.fresh_until_ms.store(0, Ordering::Release);
        self.hub.wake();
    }

    /// Time until the cached snapshot counts as stale (zero when stale or absent).
    pub fn time_until_stale(&self) -> Duration {
        let until = self.fresh_until_ms.load(Ordering::Acquire);
        Duration::from_millis(until.saturating_sub(self.now_ms()))
    }

    /// Registers an event subscriber of the user whose credentials are `auth`. The first
    /// subscriber starts the refresh driver, which keeps the snapshot fresh (and so diffs and
    /// publishes changes) for as long as somebody listens; it stops by itself afterwards.
    pub fn subscribe(
        self: &Arc<Self>,
        auth: &BasicAuth,
        last_event_id: Option<&str>,
    ) -> Result<Subscription, SubscribeError> {
        let subscription = self.hub.subscribe(last_event_id)?;
        if subscription.start_driver {
            tokio::spawn(ap_debug::with_current(drive(
                Arc::clone(self),
                auth.clone(),
            )));
        }
        Ok(subscription)
    }

    fn fresh(&self) -> Option<Arc<ClusterSnapshot>> {
        if self.now_ms() < self.fresh_until_ms.load(Ordering::Acquire) && self.current_generation()
        {
            self.current.load_full()
        } else {
            None
        }
    }

    /// What a caller gets given the state after the last attempt. Called with the gate held.
    fn outcome(&self, gate: &Gate) -> Result<Arc<ClusterSnapshot>, EsError> {
        let Some(error) = &gate.last_error else {
            return self
                .current
                .load_full()
                .ok_or_else(|| EsError::Unavailable("no snapshot available".to_owned()));
        };
        if error.allows_stale() {
            let young = gate
                .snapshot_start
                .is_some_and(|t| t.elapsed() < self.settings.stale_limit());
            // Never after a change we made: that snapshot predates it (read-your-writes).
            if young
                && self.current_generation()
                && let Some(stale) = self.current.load_full()
            {
                // Keep serving it without hammering ES, but never past the stale limit.
                if let (Some(t), Some(last)) = (gate.snapshot_start, gate.last_start) {
                    let until = (last + self.settings.refresh_interval)
                        .min(t + self.settings.stale_limit());
                    self.fresh_until_ms.store(self.ms(until), Ordering::Release);
                }
                return Ok(stale);
            }
        }
        // Too old, or ES refused this user: drop what we hold.
        self.current.store(None);
        self.fresh_until_ms.store(0, Ordering::Release);
        Err(error.clone())
    }

    /// Releases the snapshot when nobody asked for it for `idle_intervals` intervals. Returns true
    /// when something was released. Cheap; meant for a periodic sweeper.
    pub fn release_if_idle(&self) -> bool {
        if self.idle_for() < self.settings.idle_after() || !self.has_snapshot() {
            return false;
        }
        // A refresh in flight holds the gate: not idle after all.
        let Ok(mut gate) = self.gate.try_lock() else {
            return false;
        };
        self.current.store(None);
        self.fresh_until_ms.store(0, Ordering::Release);
        *gate = Gate::default();
        true
    }
}

/// Keeps the snapshot of `cache` fresh while it has subscribers; ends the streams when the
/// credentials stop working.
async fn drive(cache: Arc<ClusterCache>, auth: BasicAuth) {
    const MIN_WAIT: Duration = Duration::from_millis(100);
    loop {
        let result = cache.get(&auth).await;
        let wait = match &result {
            Ok(_) => cache.time_until_stale().max(MIN_WAIT),
            Err(EsError::Unauthorized(_)) => {
                cache
                    .hub
                    .end("unauthorized", "Elasticsearch rejected the credentials");
                return;
            }
            Err(EsError::Forbidden(_)) => {
                cache.hub.end("forbidden", "insufficient permissions");
                return;
            }
            // ES is down or failing: try again at the normal pace.
            Err(_) => cache.settings.refresh_interval,
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = cache.hub.woken() => {}
        }
        if !cache.hub.driver_should_continue() {
            return;
        }
    }
}

/// What a [`CacheRegistry::sweep`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepStats {
    /// Snapshots released.
    pub released: usize,
    /// Cache entries dropped from the registry.
    pub removed: usize,
}

/// Upper bound on cache entries (cluster x user). Entries are tiny until a snapshot is loaded
/// (and a snapshot is released when idle), but the number of distinct keys is influenced by
/// clients (manual cluster tokens), so it is capped; the most idle entry without subscribers
/// goes first.
pub const MAX_CACHES: usize = 2048;

/// What [`CacheRegistry::describe`] reports for one cluster.
#[derive(Debug, Clone)]
pub struct ClusterCacheInfo {
    pub cluster: String,
    pub entries: usize,
    pub with_snapshot: usize,
    pub subscribers: usize,
    pub snapshot: Option<SnapshotFacts>,
    /// The stale-while-revalidate counters of all users of the cluster, added up; the failure is
    /// the most recent one that is still the latest outcome of its cache.
    pub swr: SwrCounters,
}

/// Facts of one snapshot, without any row of it.
#[derive(Debug, Clone)]
pub struct SnapshotFacts {
    pub version: u64,
    pub taken_at: i64,
    pub es_version: String,
    pub indices: usize,
    pub shards: usize,
    pub nodes: usize,
    pub insecure: bool,
    /// `source (path, status)` of every source refused for the account.
    pub unavailable: Vec<String>,
    pub derived: Vec<String>,
    /// Whether `_cat/nodeattrs` gave any attribute.
    pub nodeattrs_read: bool,
}

/// All caches, keyed by `(cluster_id, user_key)`; the server decides what the user key is.
pub struct CacheRegistry {
    settings: CacheSettings,
    caches: Mutex<HashMap<String, HashMap<String, Arc<ClusterCache>>>>,
}

impl CacheRegistry {
    pub fn new(settings: CacheSettings) -> Self {
        Self {
            settings,
            caches: Mutex::new(HashMap::new()),
        }
    }

    /// The cache of `(cluster_id, user_key)`, created on demand with `client` as its source.
    /// Pass the same [`EsClient`] for every user of a cluster so the in-flight cap is per cluster.
    pub fn get_or_create(
        &self,
        cluster_id: &str,
        user_key: &str,
        client: &EsClient,
    ) -> Arc<ClusterCache> {
        self.get_or_create_with(cluster_id, user_key, || {
            Arc::new(client.with_own_core_cache())
        })
    }

    /// Like [`CacheRegistry::get_or_create`] with a custom source (tests).
    pub fn get_or_create_with(
        &self,
        cluster_id: &str,
        user_key: &str,
        source: impl FnOnce() -> Arc<dyn SnapshotSource>,
    ) -> Arc<ClusterCache> {
        let mut map = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = map.get(cluster_id).and_then(|users| users.get(user_key)) {
            return Arc::clone(cache);
        }
        if map.values().map(HashMap::len).sum::<usize>() >= MAX_CACHES {
            Self::evict_one(&mut map);
        }
        let cache = Arc::new(ClusterCache::with_source(source(), self.settings.clone()));
        map.entry(cluster_id.to_owned())
            .or_default()
            .insert(user_key.to_owned(), Arc::clone(&cache));
        cache
    }

    /// Drops the entry nobody listens to that was used least recently, preferring one without a
    /// snapshot. Entries with live event subscribers are never dropped.
    fn evict_one(map: &mut HashMap<String, HashMap<String, Arc<ClusterCache>>>) {
        let victim = map
            .iter()
            .flat_map(|(cluster, users)| users.iter().map(move |(user, c)| (cluster, user, c)))
            .filter(|(_, _, c)| c.hub.subscriber_count() == 0)
            .max_by_key(|(_, _, c)| (!c.has_snapshot(), c.idle_for()))
            .map(|(cluster, user, _)| (cluster.clone(), user.clone()));
        if let Some((cluster, user)) = victim
            && let Some(users) = map.get_mut(&cluster)
        {
            users.remove(&user);
            if users.is_empty() {
                map.remove(&cluster);
            }
        }
    }

    /// Releases idle snapshots and drops entries that have been idle for twice the idle time.
    pub fn sweep(&self) -> SweepStats {
        let mut stats = SweepStats::default();
        let mut map = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        let forget_after = self.settings.idle_after() * 2;
        for users in map.values_mut() {
            users.retain(|_, cache| {
                if cache.release_if_idle() {
                    stats.released += 1;
                }
                let drop_it = !cache.has_snapshot() && cache.idle_for() >= forget_after;
                if drop_it {
                    stats.removed += 1;
                }
                !drop_it
            });
        }
        map.retain(|_, users| !users.is_empty());
        stats
    }

    /// Marks every cached snapshot of `cluster_id` (all users) stale; call after a mutation.
    pub fn invalidate_cluster(&self, cluster_id: &str) {
        let map = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(users) = map.get(cluster_id) {
            for cache in users.values() {
                cache.invalidate();
            }
        }
    }

    /// Event subscribers across all caches (for tests and diagnostics).
    pub fn subscriber_total(&self) -> usize {
        let map = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        map.values()
            .flat_map(HashMap::values)
            .map(|c| c.hub.subscriber_count())
            .sum()
    }

    /// What the caches know about each cluster, for the diagnostic bundle: per cluster id the
    /// number of cache entries (users), how many hold a snapshot, the event subscribers, and the
    /// facts of the freshest snapshot (Elasticsearch version, table sizes, what was refused).
    /// Holds no user names, credentials, or index names.
    pub fn describe(&self) -> Vec<ClusterCacheInfo> {
        let map = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<ClusterCacheInfo> = map
            .iter()
            .map(|(cluster, users)| {
                let freshest = users
                    .values()
                    .filter_map(|c| c.current())
                    .max_by_key(|s| s.taken_at);
                let mut swr = SwrCounters::default();
                for c in users.values() {
                    let one = c.counters();
                    swr.stale_served += one.stale_served;
                    swr.background_refreshes += one.background_refreshes;
                    swr.refresh_failures += one.refresh_failures;
                    swr.waited += one.waited;
                    if let Some(f) = one.last_failure
                        && swr
                            .last_failure
                            .as_ref()
                            .is_none_or(|prev| f.age_secs < prev.age_secs)
                    {
                        swr.last_failure = Some(f);
                    }
                }
                ClusterCacheInfo {
                    cluster: cluster.clone(),
                    swr,
                    entries: users.len(),
                    with_snapshot: users.values().filter(|c| c.has_snapshot()).count(),
                    subscribers: users.values().map(|c| c.hub.subscriber_count()).sum(),
                    snapshot: freshest.map(|s| SnapshotFacts {
                        version: s.version,
                        taken_at: s.taken_at,
                        es_version: s.es_version.clone(),
                        indices: s.indices.len(),
                        shards: s.shards.len(),
                        nodes: s.nodes.len(),
                        insecure: s.insecure,
                        unavailable: s
                            .limits
                            .unavailable
                            .iter()
                            .map(|u| format!("{} ({}, {})", u.source, u.path, u.status))
                            .collect(),
                        derived: s.limits.derived.clone(),
                        nodeattrs_read: !s.nodes.attrs.is_empty(),
                    }),
                }
            })
            .collect();
        out.sort_by(|a, b| a.cluster.cmp(&b.cluster));
        out
    }

    /// Number of cache entries.
    pub fn len(&self) -> usize {
        let map = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        map.values().map(HashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::snapshot::testdata::snapshot;

    /// Fake source: counts fetches, takes `delay` of (virtual) time, can be told to fail.
    struct Fake {
        calls: AtomicUsize,
        delay: Duration,
        fail: Mutex<Option<EsError>>,
        /// The user names the fetches ran under, in order.
        users: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                delay,
                fail: Mutex::new(None),
                users: Mutex::new(Vec::new()),
            })
        }

        fn users(&self) -> Vec<String> {
            self.users.lock().expect("lock").clone()
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        fn set_fail(&self, e: Option<EsError>) {
            *self.fail.lock().expect("lock") = e;
        }
    }

    impl SnapshotSource for Fake {
        fn fetch<'a>(
            &'a self,
            auth: &'a BasicAuth,
        ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.users.lock().expect("lock").push(auth.username.clone());
                tokio::time::sleep(self.delay).await;
                match self.fail.lock().expect("lock").clone() {
                    Some(e) => Err(e),
                    None => Ok(snapshot()),
                }
            })
        }
    }

    fn auth() -> BasicAuth {
        BasicAuth::new("u", "p")
    }

    fn settings(secs: u64) -> CacheSettings {
        CacheSettings {
            refresh_interval: Duration::from_secs(secs),
            ..CacheSettings::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn single_flight_one_fetch_for_many_callers() {
        let fake = Fake::new(Duration::from_millis(200));
        let cache = Arc::new(ClusterCache::with_source(fake.clone(), settings(10)));
        let mut tasks = Vec::new();
        for _ in 0..50 {
            let cache = Arc::clone(&cache);
            tasks.push(tokio::spawn(async move { cache.get(&auth()).await }));
        }
        let mut versions = Vec::new();
        for t in tasks {
            versions.push(t.await.expect("join").expect("snapshot").version);
        }
        assert_eq!(fake.calls(), 1);
        assert!(versions.iter().all(|v| *v == 1));
    }

    #[tokio::test(start_paused = true)]
    async fn progress_shows_a_running_build_and_is_idle_otherwise() {
        use crate::progress::Phase;
        let fake = Fake::new(Duration::from_secs(5));
        let cache = Arc::new(ClusterCache::with_source(fake, settings(10)));
        assert_eq!(cache.progress().phase, None);
        let task = {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move { cache.get(&auth()).await })
        };
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(2)).await;
        let view = cache.progress();
        assert_eq!(view.phase, Some(Phase::Fetching));
        assert!(view.elapsed >= Duration::from_secs(2));
        assert_eq!(view.pending.len(), 4);
        // reading the progress never starts or joins a build
        assert!(!cache.has_snapshot());
        task.await.expect("join").expect("snapshot");
        assert_eq!(cache.progress().phase, None);
        // a caller that goes away mid-build does not leave a build behind
        cache.invalidate();
        let gone = {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move { cache.get(&auth()).await })
        };
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(cache.progress().phase.is_some());
        gone.abort();
        let _ = gone.await;
        assert_eq!(cache.progress().phase, None);
    }

    #[tokio::test(start_paused = true)]
    async fn refreshes_after_interval_and_versions_increase() {
        let fake = Fake::new(Duration::from_millis(100));
        let cache = ClusterCache::with_source(fake.clone(), settings(10));
        assert_eq!(cache.get(&auth()).await.expect("1").version, 1);
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(cache.get(&auth()).await.expect("same").version, 1);
        assert_eq!(fake.calls(), 1);
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(cache.get(&auth()).await.expect("2").version, 2);
        assert_eq!(fake.calls(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn adaptive_interval_follows_refresh_duration() {
        // A 15 s refresh with a 10 s interval: next start no sooner than 30 s after the start.
        let fake = Fake::new(Duration::from_secs(15));
        let cache = ClusterCache::with_source(fake.clone(), settings(10));
        cache.get(&auth()).await.expect("first");
        let calls = fake.calls();
        tokio::time::advance(Duration::from_secs(14)).await; // 29 s after start
        assert_eq!(cache.get(&auth()).await.expect("still fresh").version, 1);
        assert_eq!(fake.calls(), calls);
        tokio::time::advance(Duration::from_secs(2)).await; // 31 s after start
        assert_eq!(cache.get(&auth()).await.expect("refreshed").version, 2);
        assert_eq!(fake.calls(), calls + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn stale_served_when_es_fails_then_error() {
        let fake = Fake::new(Duration::from_millis(10));
        let cache = ClusterCache::with_source(fake.clone(), settings(10));
        cache.get(&auth()).await.expect("first");
        fake.set_fail(Some(EsError::Unavailable("down".into())));
        tokio::time::advance(Duration::from_secs(11)).await;
        // refresh fails, snapshot is 11 s old (< 30 s): stale is served
        assert_eq!(cache.get(&auth()).await.expect("stale").version, 1);
        tokio::time::advance(Duration::from_secs(25)).await; // 36 s old
        let err = cache.get(&auth()).await.expect_err("too old");
        assert!(matches!(err, EsError::Unavailable(_)));
        assert!(!cache.has_snapshot());
        // ES recovers
        fake.set_fail(None);
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(cache.get(&auth()).await.expect("recovered").version, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn forbidden_never_serves_stale() {
        let fake = Fake::new(Duration::from_millis(10));
        let cache = ClusterCache::with_source(fake.clone(), settings(10));
        cache.get(&auth()).await.expect("first");
        fake.set_fail(Some(EsError::from_response(403, b"{}")));
        tokio::time::advance(Duration::from_secs(11)).await;
        assert!(matches!(
            cache.get(&auth()).await,
            Err(EsError::Forbidden(_))
        ));
        assert!(!cache.has_snapshot());
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_callers_share_one_failure() {
        let fake = Fake::new(Duration::from_secs(5));
        fake.set_fail(Some(EsError::Unavailable("down".into())));
        let cache = Arc::new(ClusterCache::with_source(fake.clone(), settings(10)));
        let mut tasks = Vec::new();
        for _ in 0..20 {
            let cache = Arc::clone(&cache);
            tasks.push(tokio::spawn(async move { cache.get(&auth()).await }));
        }
        for t in tasks {
            assert!(t.await.expect("join").is_err());
        }
        assert_eq!(fake.calls(), 1);
        // Back-off: an immediate retry does not hit ES again.
        assert!(cache.get(&auth()).await.is_err());
        assert_eq!(fake.calls(), 1);
        tokio::time::advance(Duration::from_secs(11)).await;
        assert!(cache.get(&auth()).await.is_err());
        assert_eq!(fake.calls(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn idle_snapshot_is_released_and_rebuilt() {
        let fake = Fake::new(Duration::from_millis(10));
        let cache = ClusterCache::with_source(fake.clone(), settings(10));
        cache.get(&auth()).await.expect("first");
        assert!(!cache.release_if_idle());
        tokio::time::advance(Duration::from_secs(61)).await; // > 6 intervals
        assert!(cache.release_if_idle());
        assert!(!cache.has_snapshot());
        // versions keep counting after a release
        assert_eq!(cache.get(&auth()).await.expect("again").version, 2);
    }

    /// A source whose n-th fetch returns the n-th prepared snapshot (the last one repeats).
    struct Seq {
        calls: AtomicUsize,
        steps: Vec<(String, String)>,
        fail: Mutex<Option<EsError>>,
    }

    impl Seq {
        fn new(steps: Vec<(&str, &str)>) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                steps: steps
                    .into_iter()
                    .map(|(i, s)| (i.to_owned(), s.to_owned()))
                    .collect(),
                fail: Mutex::new(None),
            })
        }
    }

    impl SnapshotSource for Seq {
        fn fetch<'a>(
            &'a self,
            _auth: &'a BasicAuth,
        ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if let Some(e) = self.fail.lock().expect("lock").clone() {
                    return Err(e);
                }
                let (indices, shards) = &self.steps[n.min(self.steps.len() - 1)];
                ClusterSnapshot::from_bodies(
                    indices.as_bytes(),
                    shards.as_bytes(),
                    crate::snapshot::testdata::NODES.as_bytes(),
                    crate::snapshot::testdata::HEALTH.as_bytes(),
                    false,
                    1,
                )
            })
        }
    }

    const ONE_INDEX: &str = r#"[{"index":"a","uuid":"u","health":"green","status":"open","pri":"1","rep":"0","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"}]"#;
    const TWO_INDICES: &str = r#"[{"index":"a","uuid":"u","health":"green","status":"open","pri":"1","rep":"0","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"},{"index":"b","uuid":"u","health":"green","status":"open","pri":"1","rep":"0","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"}]"#;

    #[tokio::test(start_paused = true)]
    async fn invalidate_forces_a_refresh_despite_the_adaptive_interval() {
        let fake = Fake::new(Duration::from_millis(100));
        let cache = ClusterCache::with_source(fake.clone(), settings(10));
        assert_eq!(cache.get(&auth()).await.expect("1").version, 1);
        cache.invalidate();
        // 100 ms later, far inside the 10 s interval, the next read still refreshes once
        assert_eq!(cache.get(&auth()).await.expect("2").version, 2);
        assert_eq!(cache.get(&auth()).await.expect("same").version, 2);
        assert_eq!(fake.calls(), 2);
        // the registry invalidates every user of the cluster
        let registry = CacheRegistry::new(settings(10));
        let mk = || -> Arc<dyn SnapshotSource> { fake.clone() };
        let a = registry.get_or_create_with("c1", "alice", mk);
        let b = registry.get_or_create_with("c1", "bob", mk);
        let other = registry.get_or_create_with("c2", "alice", mk);
        for c in [&a, &b, &other] {
            c.get(&auth()).await.expect("first");
        }
        registry.invalidate_cluster("c1");
        for c in [&a, &b, &other] {
            c.get(&auth()).await.expect("again");
        }
        assert_eq!(a.current().expect("a").version, 2);
        assert_eq!(b.current().expect("b").version, 2);
        assert_eq!(other.current().expect("other").version, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn subscribers_keep_refreshing_and_receive_diffs() {
        use crate::events::Frame;
        let seq = Seq::new(vec![(ONE_INDEX, "[]"), (TWO_INDICES, "[]")]);
        let cache = Arc::new(ClusterCache::with_source(seq.clone(), settings(10)));
        cache.get(&auth()).await.expect("first");
        let mut sub = cache.subscribe(&auth(), None).expect("subscribe");
        // nobody asks for data: the driver alone refreshes after the interval
        let mut got = Vec::new();
        for _ in 0..2 {
            match tokio::time::timeout(Duration::from_secs(30), sub.rx.recv()).await {
                Ok(Ok(Frame::Message(m))) => got.push((m.event, m.id)),
                other => panic!("no frame: {other:?}"),
            }
        }
        assert_eq!(got, [("invalidate", Some(2)), ("change", Some(2))]);
        assert_eq!(seq.calls.load(Ordering::SeqCst), 2);

        // an invalidation wakes the driver at once
        cache.invalidate();
        match tokio::time::timeout(Duration::from_secs(1), sub.rx.recv()).await {
            Ok(Ok(Frame::Message(m))) => assert_eq!((m.event, m.id), ("invalidate", Some(3))),
            other => panic!("no frame after invalidate: {other:?}"),
        }

        // when the last subscriber leaves the driver stops refreshing
        drop(sub);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let calls = seq.calls.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(seq.calls.load(Ordering::SeqCst), calls);
        assert_eq!(cache.hub().subscriber_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn no_diff_is_computed_for_pure_polling() {
        let seq = Seq::new(vec![(ONE_INDEX, "[]"), (TWO_INDICES, "[]")]);
        let cache = Arc::new(ClusterCache::with_source(seq.clone(), settings(10)));
        cache.get(&auth()).await.expect("first");
        tokio::time::advance(Duration::from_secs(11)).await;
        cache.get(&auth()).await.expect("second");
        // a subscriber arriving now has no history, and a reconnect from before is a reset
        let sub = cache.subscribe(&auth(), Some("1")).expect("subscribe");
        let events: Vec<_> = sub.initial.iter().map(|m| m.event).collect();
        assert_eq!(events, ["hello", "reset"]);
    }

    #[tokio::test(start_paused = true)]
    async fn rejected_credentials_end_the_streams() {
        use crate::events::Frame;
        let seq = Seq::new(vec![(ONE_INDEX, "[]")]);
        let cache = Arc::new(ClusterCache::with_source(seq.clone(), settings(10)));
        cache.get(&auth()).await.expect("first");
        let mut sub = cache.subscribe(&auth(), None).expect("subscribe");
        *seq.fail.lock().expect("lock") = Some(EsError::from_response(401, b"{}"));
        loop {
            match tokio::time::timeout(Duration::from_secs(60), sub.rx.recv()).await {
                Ok(Ok(Frame::End(m))) => {
                    assert_eq!(m.event, "error");
                    assert!(m.data.contains("unauthorized"));
                    break;
                }
                Ok(Ok(_)) => {}
                other => panic!("stream did not end: {other:?}"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn registry_keys_sweep_and_forget() {
        let registry = CacheRegistry::new(settings(10));
        let fake = Fake::new(Duration::from_millis(10));
        let mk = || -> Arc<dyn SnapshotSource> { fake.clone() };
        let a = registry.get_or_create_with("c1", "alice", mk);
        let a2 = registry.get_or_create_with("c1", "alice", mk);
        let b = registry.get_or_create_with("c1", "bob", mk);
        let c = registry.get_or_create_with("c2", "alice", mk);
        assert!(Arc::ptr_eq(&a, &a2));
        assert!(!Arc::ptr_eq(&a, &b) && !Arc::ptr_eq(&a, &c));
        assert_eq!(registry.len(), 3);
        // per-user caches fetch separately
        a.get(&auth()).await.expect("a");
        b.get(&auth()).await.expect("b");
        assert_eq!(fake.calls(), 2);
        tokio::time::advance(Duration::from_secs(61)).await;
        let stats = registry.sweep();
        assert_eq!(stats.released, 2);
        assert!(!a.has_snapshot());
        tokio::time::advance(Duration::from_secs(70)).await;
        let stats = registry.sweep();
        assert_eq!(stats.removed, 3);
        assert!(registry.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn registry_is_capped_and_keeps_entries_with_subscribers() {
        let registry = CacheRegistry::new(settings(10));
        let fake = Fake::new(Duration::from_millis(10));
        let mk = || -> Arc<dyn SnapshotSource> { fake.clone() };
        // One entry has a live subscriber and must survive any amount of churn.
        let kept = registry.get_or_create_with("c", "kept", mk);
        let _sub = kept.hub().subscribe(None).expect("subscribe");
        for i in 0..MAX_CACHES + 100 {
            registry.get_or_create_with(&format!("m.{i}"), "u", mk);
            tokio::time::advance(Duration::from_millis(1)).await;
            assert!(registry.len() <= MAX_CACHES);
        }
        assert_eq!(registry.len(), MAX_CACHES);
        let again = registry.get_or_create_with("c", "kept", mk);
        assert!(
            Arc::ptr_eq(&kept, &again),
            "the subscribed entry was evicted"
        );
    }

    // ---- stale-while-revalidate ----

    fn swr_settings(interval_secs: u64, max_stale_secs: u64) -> CacheSettings {
        CacheSettings {
            refresh_interval: Duration::from_secs(interval_secs),
            max_stale: Duration::from_secs(max_stale_secs),
            ..CacheSettings::default()
        }
    }

    /// Lets spawned tasks run and the paused clock move by `by`.
    async fn settle(by: Duration) {
        tokio::task::yield_now().await;
        tokio::time::advance(by).await;
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }

    #[tokio::test(start_paused = true)]
    async fn stale_snapshot_is_served_at_once_and_refreshed_once_in_the_background() {
        let fake = Fake::new(Duration::from_millis(200));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 60),
        ));
        // The first load has nothing to serve: it waits.
        let first = cache.get_swr(&auth()).await.expect("first");
        assert_eq!((first.snapshot.version, first.state), (1, DataState::Fresh));
        tokio::time::advance(Duration::from_secs(15)).await;

        // A burst of readers past the interval: all answered at once from the old snapshot.
        let started = Instant::now();
        let mut tasks = Vec::new();
        for _ in 0..30 {
            let cache = Arc::clone(&cache);
            tasks.push(tokio::spawn(async move { cache.get_swr(&auth()).await }));
        }
        for t in tasks {
            let served = t.await.expect("join").expect("served");
            assert_eq!(served.snapshot.version, 1, "the old snapshot");
            assert_eq!(served.state, DataState::Refreshing);
        }
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "readers did not wait for the refresh"
        );
        // ONE refresh runs; when it lands the next read has the new snapshot.
        settle(Duration::from_millis(300)).await;
        assert_eq!(fake.calls(), 2, "never two refreshes at once");
        let next = cache.get_swr(&auth()).await.expect("next");
        assert_eq!((next.snapshot.version, next.state), (2, DataState::Fresh));
        let c = cache.counters();
        assert_eq!(
            (c.stale_served, c.background_refreshes, c.waited),
            (30, 1, 1)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reader_holds_one_snapshot_while_the_refresh_swaps_in_another() {
        let fake = Fake::new(Duration::from_millis(100));
        let cache = Arc::new(ClusterCache::with_source(fake, swr_settings(10, 60)));
        let held = cache.get_swr(&auth()).await.expect("first").snapshot;
        tokio::time::advance(Duration::from_secs(15)).await;
        let stale = cache.get_swr(&auth()).await.expect("stale").snapshot;
        assert!(Arc::ptr_eq(&held, &stale));
        settle(Duration::from_millis(200)).await;
        // The window being built from `held` is unaffected, the new reads see the new version.
        assert_eq!(held.version, 1);
        let fresh = cache.get_swr(&auth()).await.expect("fresh").snapshot;
        assert_eq!(fresh.version, 2);
        // No second copy stays behind: once the readers let go, the old snapshot is freed.
        let weak = Arc::downgrade(&held);
        drop((held, stale));
        assert!(weak.upgrade().is_none(), "the cache kept the old snapshot");
    }

    #[tokio::test(start_paused = true)]
    async fn a_snapshot_older_than_the_hard_limit_is_never_served() {
        let fake = Fake::new(Duration::from_millis(200));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 60),
        ));
        cache.get_swr(&auth()).await.expect("first");
        tokio::time::advance(Duration::from_secs(61)).await;
        let started = Instant::now();
        let served = cache.get_swr(&auth()).await.expect("waited");
        assert_eq!(served.snapshot.version, 2);
        assert_eq!(served.state, DataState::Fresh);
        assert!(started.elapsed() >= Duration::from_millis(200), "it waited");
        assert_eq!(cache.counters().waited, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn swr_off_waits_as_before() {
        let fake = Fake::new(Duration::from_millis(200));
        let cache = Arc::new(ClusterCache::with_source(fake.clone(), swr_settings(10, 0)));
        cache.get_swr(&auth()).await.expect("first");
        tokio::time::advance(Duration::from_secs(15)).await;
        let started = Instant::now();
        let served = cache.get_swr(&auth()).await.expect("waited");
        assert_eq!(served.snapshot.version, 2);
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert_eq!(cache.counters().stale_served, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_refresh_keeps_the_stale_snapshot_counts_and_marks_it_unreachable() {
        let fake = Fake::new(Duration::from_millis(50));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 120),
        ));
        cache.get_swr(&auth()).await.expect("first");
        fake.set_fail(Some(EsError::Unavailable("connection refused".to_owned())));
        tokio::time::advance(Duration::from_secs(15)).await;

        // The reader is not failed by the broken refresh: the old data, and the refresh runs.
        let served = cache.get_swr(&auth()).await.expect("stale");
        assert_eq!(served.snapshot.version, 1);
        settle(Duration::from_millis(100)).await;
        let c = cache.counters();
        assert_eq!(c.refresh_failures, 1);
        assert!(c.last_failure.is_some(), "the failure is on record");

        // Still served, now marked: the cluster cannot be reached.
        let again = cache.get_swr(&auth()).await.expect("still stale");
        assert_eq!(again.snapshot.version, 1);
        assert_eq!(again.state, DataState::Unreachable);

        // The cluster is back: the next refresh clears the mark and the data is new.
        fake.set_fail(None);
        tokio::time::advance(Duration::from_secs(12)).await;
        cache.get_swr(&auth()).await.expect("stale once more");
        settle(Duration::from_millis(100)).await;
        let healed = cache.get_swr(&auth()).await.expect("healed");
        assert_eq!(
            (healed.snapshot.version, healed.state),
            (2, DataState::Fresh)
        );
        assert!(cache.counters().last_failure.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_unreachable_cluster_is_served_until_the_hard_limit_then_fails() {
        let fake = Fake::new(Duration::from_millis(50));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 90),
        ));
        cache.get_swr(&auth()).await.expect("first");
        fake.set_fail(Some(EsError::Unavailable("timed out".to_owned())));
        // Readers every 12 s keep getting the old data (and each retry fails) ...
        for _ in 0..6 {
            tokio::time::advance(Duration::from_secs(12)).await;
            let served = cache.get_swr(&auth()).await.expect("stale");
            assert_eq!(served.snapshot.version, 1);
            settle(Duration::from_millis(100)).await;
        }
        // ... 72 s in; at 90 s nothing is servable and the error reaches the reader.
        tokio::time::advance(Duration::from_secs(20)).await;
        let result = cache.get_swr(&auth()).await;
        assert!(result.is_err(), "past the hard limit the failure is shown");
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_in_the_background_drops_the_old_snapshot() {
        let fake = Fake::new(Duration::from_millis(50));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 120),
        ));
        cache.get_swr(&auth()).await.expect("first");
        fake.set_fail(Some(EsError::Forbidden(Default::default())));
        tokio::time::advance(Duration::from_secs(15)).await;
        cache.get_swr(&auth()).await.expect("stale one last time");
        settle(Duration::from_millis(100)).await;
        // The account lost its privileges: nothing is served from what it could read before.
        assert!(!cache.has_snapshot());
        assert!(cache.get_swr(&auth()).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn after_our_own_change_a_stale_snapshot_is_not_served() {
        let fake = Fake::new(Duration::from_millis(200));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 120),
        ));
        cache.get_swr(&auth()).await.expect("first");
        tokio::time::advance(Duration::from_secs(15)).await;
        // Without a change the snapshot would be served stale; after one it must be refetched.
        cache.invalidate();
        let started = Instant::now();
        let served = cache.get_swr(&auth()).await.expect("after the change");
        assert_eq!(served.snapshot.version, 2, "fetched after the change");
        assert!(started.elapsed() >= Duration::from_millis(200), "it waited");
        assert_eq!(served.state, DataState::Fresh);
    }

    #[tokio::test(start_paused = true)]
    async fn after_our_own_change_a_failing_cluster_does_not_fall_back_to_the_old_snapshot() {
        let fake = Fake::new(Duration::from_millis(50));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 120),
        ));
        cache.get_swr(&auth()).await.expect("first");
        cache.invalidate();
        fake.set_fail(Some(EsError::Unavailable("down".to_owned())));
        // The old snapshot predates the change: an error, never a stale answer.
        assert!(cache.get_swr(&auth()).await.is_err());
        assert!(cache.get(&auth()).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_that_started_before_a_change_does_not_count_as_current() {
        let fake = Fake::new(Duration::from_secs(2));
        let cache = Arc::new(ClusterCache::with_source(
            fake.clone(),
            swr_settings(10, 120),
        ));
        cache.get_swr(&auth()).await.expect("first");
        tokio::time::advance(Duration::from_secs(15)).await;
        // A background refresh starts ...
        cache.get_swr(&auth()).await.expect("stale");
        tokio::task::yield_now().await;
        // ... the user changes something while it runs, and reads right after.
        tokio::time::advance(Duration::from_millis(500)).await;
        cache.invalidate();
        let reader = {
            let cache = Arc::clone(&cache);
            tokio::spawn(async move { cache.get_swr(&auth()).await })
        };
        tokio::time::advance(Duration::from_secs(5)).await;
        let served = reader.await.expect("join").expect("served");
        // Not the snapshot of the refresh that began before the change (version 2): a newer one.
        assert!(
            served.snapshot.version >= 3,
            "got {}",
            served.snapshot.version
        );
        assert_eq!(fake.calls(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn background_refreshes_run_under_the_account_of_the_reader_and_never_loop() {
        let registry = CacheRegistry::new(swr_settings(10, 120));
        let alice_source = Fake::new(Duration::from_millis(50));
        let bob_source = Fake::new(Duration::from_millis(50));
        let alice = registry.get_or_create_with("c", "alice-key", || alice_source.clone());
        let bob = registry.get_or_create_with("c", "bob-key", || bob_source.clone());
        let a = BasicAuth::new("alice", "pa");
        let b = BasicAuth::new("bob", "pb");
        alice.get_swr(&a).await.expect("alice");
        bob.get_swr(&b).await.expect("bob");
        tokio::time::advance(Duration::from_secs(15)).await;
        alice.get_swr(&a).await.expect("alice stale");
        settle(Duration::from_millis(100)).await;
        // Alice's refresh used Alice's account only; Bob's cache was not touched by it.
        assert_eq!(alice_source.users(), vec!["alice", "alice"]);
        assert_eq!(bob_source.users(), vec!["bob"]);
        // Nobody reads for a long time: nothing refreshes by itself.
        let (ca, cb) = (alice_source.calls(), bob_source.calls());
        for _ in 0..20 {
            settle(Duration::from_secs(30)).await;
        }
        assert_eq!((alice_source.calls(), bob_source.calls()), (ca, cb));
    }

    #[tokio::test(start_paused = true)]
    async fn data_of_one_account_is_never_served_to_another() {
        let registry = CacheRegistry::new(swr_settings(10, 120));
        let privileged = Fake::new(Duration::from_millis(10));
        let restricted = Fake::new(Duration::from_millis(10));
        let p = registry.get_or_create_with("c", "privileged", || privileged.clone());
        let r = registry.get_or_create_with("c", "restricted", || restricted.clone());
        p.get_swr(&BasicAuth::new("admin", "x"))
            .await
            .expect("admin");
        // The restricted account has no data of its own and the cluster refuses it: no fallback
        // to what the privileged account fetched, stale or not.
        restricted.set_fail(Some(EsError::Forbidden(Default::default())));
        assert!(r.get_swr(&BasicAuth::new("guest", "y")).await.is_err());
        assert!(!r.has_snapshot());
        tokio::time::advance(Duration::from_secs(15)).await;
        assert!(r.get_swr(&BasicAuth::new("guest", "y")).await.is_err());
        // Registry level: the key is (cluster, user key); a different key is a different cache.
        assert!(!Arc::ptr_eq(&p, &r));
    }

    #[tokio::test(start_paused = true)]
    async fn the_idle_time_of_a_snapshot_is_at_least_the_stale_limit() {
        let fake = Fake::new(Duration::from_millis(10));
        let cache = Arc::new(ClusterCache::with_source(fake, swr_settings(10, 300)));
        cache.get_swr(&auth()).await.expect("first");
        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(!cache.release_if_idle(), "still within the stale limit");
        tokio::time::advance(Duration::from_secs(200)).await;
        assert!(cache.release_if_idle(), "released after the stale limit");
    }
}
