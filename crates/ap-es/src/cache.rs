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
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            refresh_interval: Duration::from_secs(10),
            stale_factor: 3,
            idle_intervals: 6,
        }
    }
}

impl CacheSettings {
    pub fn from_config(cache: &ap_config::CacheConfig) -> Self {
        Self {
            refresh_interval: cache.refresh_interval,
            ..Self::default()
        }
    }

    fn idle_after(&self) -> Duration {
        self.refresh_interval * self.idle_intervals.max(1)
    }

    fn stale_limit(&self) -> Duration {
        self.refresh_interval * self.stale_factor.max(1)
    }
}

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
        let seen = self.attempts.load(Ordering::Acquire);
        let waited = ap_debug::on().then(std::time::Instant::now);
        let mut gate = self.gate.lock().await;
        if self.attempts.load(Ordering::Acquire) != seen {
            // Somebody refreshed while we waited for the lock: share the outcome.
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
                self.fresh_until_ms
                    .store(self.ms(start + self.ttl(duration)), Ordering::Release);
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
        if self.now_ms() < self.fresh_until_ms.load(Ordering::Acquire) {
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
            if young && let Some(stale) = self.current.load_full() {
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
                ClusterCacheInfo {
                    cluster: cluster.clone(),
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
    }

    impl Fake {
        fn new(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                delay,
                fail: Mutex::new(None),
            })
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
            _auth: &'a BasicAuth,
        ) -> Pin<Box<dyn Future<Output = Result<ClusterSnapshot, EsError>> + Send + 'a>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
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
}
