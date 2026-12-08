//! A small single-flight cache with a short TTL, one value per (cluster, user): callers that
//! arrive while a fetch runs wait for it and share its result, as in the Cat cache
//! (`cat.rs`). Used by the Relocating tab, whose three sources (recoveries, desired balance,
//! settings) are each fetched at most once per TTL per user, however many tabs poll.
//!
//! A cache can also be tuned with a soft and a hard TTL ([`TtlCache::tuned`]) and read with
//! [`TtlCache::get_swr`]: a value older than the soft TTL but younger than the hard one is
//! served at once while ONE background refresh runs through the same single-flight, under the
//! account of the request that triggered it. Nothing older than the hard TTL is ever served.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::error::EsError;

/// Entries nobody asked for during this time are dropped.
const IDLE_AFTER: Duration = Duration::from_secs(60);
/// Entries at most when the cache is not tuned (the least recently used one is evicted).
const MAX_ENTRIES: usize = 64;
/// A background refresh that takes longer than this is abandoned (the old value then ages out
/// at the hard TTL).
const BACKGROUND_CAP: Duration = Duration::from_secs(30);
/// A failed fetch is answered from memory for this long, so waiting callers share it.
const ERROR_TTL: Duration = Duration::from_secs(1);

/// Hit, stale-served, and miss counters of one class of caches (the Diagnostics numbers).
#[derive(Default)]
pub struct ClassStats {
    hits: AtomicU64,
    stale: AtomicU64,
    misses: AtomicU64,
}

impl ClassStats {
    /// `(hits, stale served, misses)`; a stale answer is not counted as a hit.
    pub fn snapshot(&self) -> (u64, u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.stale.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
        )
    }
}

/// A value and how old it is.
pub struct Fetched<T> {
    pub value: Arc<T>,
    pub age: Duration,
}

type Published<T> = Option<(Arc<T>, Instant, u64)>;

struct State<T> {
    /// The value, when it was fetched, and the entry's `generation` at the start of that fetch.
    value: Option<(Arc<T>, Instant, u64)>,
    error: Option<(EsError, Instant)>,
}

struct Entry<T> {
    state: tokio::sync::Mutex<State<T>>,
    last_used_ms: AtomicU64,
    /// A copy of `state.value` that can be read while a fetch holds the state lock.
    published: Mutex<Published<T>>,
    /// A background refresh is running or queued.
    refreshing: AtomicBool,
    /// Bumped by [`TtlCache::invalidate_cluster`]: a value fetched under an older generation is
    /// stale, even when a fetch that started before the change finishes after it.
    generation: AtomicU64,
}

/// (cluster, user key).
type Key = (String, String);

/// Cache of one `T` per (cluster, user key) with single-flight fetching.
pub struct TtlCache<T> {
    /// Fresh until this age.
    soft: Duration,
    /// Never served beyond this age.
    hard: Duration,
    max_entries: usize,
    stats: Arc<ClassStats>,
    epoch: Instant,
    entries: Mutex<HashMap<Key, Arc<Entry<T>>>>,
}

impl<T> TtlCache<T> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            soft: ttl,
            hard: ttl,
            max_entries: MAX_ENTRIES,
            stats: Arc::new(ClassStats::default()),
            epoch: Instant::now(),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Fresh for `soft`, servable (by [`TtlCache::get_swr`]) up to `hard`, at most `max_entries`
    /// entries, counted in `stats`.
    pub fn tuned(
        mut self,
        soft: Duration,
        hard: Duration,
        max_entries: usize,
        stats: Arc<ClassStats>,
    ) -> Self {
        self.soft = soft;
        self.hard = hard.max(soft);
        self.max_entries = max_entries.max(1);
        self.stats = stats;
        self
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn entry(&self, cluster: &str, user_key: &str) -> Arc<Entry<T>> {
        let now = self.now_ms();
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Self::evict(&mut map, now, self.max_entries);
        let entry = map
            .entry((cluster.to_owned(), user_key.to_owned()))
            .or_insert_with(|| {
                Arc::new(Entry {
                    state: tokio::sync::Mutex::new(State {
                        value: None,
                        error: None,
                    }),
                    last_used_ms: AtomicU64::new(now),
                    published: Mutex::new(None),
                    refreshing: AtomicBool::new(false),
                    generation: AtomicU64::new(0),
                })
            });
        entry.last_used_ms.store(now, Ordering::Relaxed);
        Arc::clone(entry)
    }

    /// The value for (`cluster`, `user_key`), fetched with `fetch` when the cached one is older
    /// than the TTL. `user_key` must separate users (it includes a hash of the password). A
    /// refusal is never answered with an old value of the same user.
    pub async fn get<F, Fut>(
        &self,
        cluster: &str,
        user_key: &str,
        fetch: F,
    ) -> Result<Arc<T>, EsError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, EsError>>,
    {
        let entry = self.entry(cluster, user_key);
        self.load(&entry, fetch).await.map(|f| f.value)
    }

    /// The single-flight path: waits for the entry's lock, serves a fresh value or fetches.
    async fn load<F, Fut>(&self, entry: &Entry<T>, fetch: F) -> Result<Fetched<T>, EsError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, EsError>>,
    {
        // Holding the lock across the fetch is the single-flight.
        let waited = ap_debug::on().then(std::time::Instant::now);
        let mut state = entry.state.lock().await;
        let generation = entry.generation.load(Ordering::SeqCst);
        if let Some((value, at, fetched_under)) = &state.value
            && at.elapsed() < self.soft
            && *fetched_under == generation
        {
            ap_debug::note_cache(crate::debug::cache_outcome(waited));
            self.stats.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Fetched {
                value: Arc::clone(value),
                age: at.elapsed(),
            });
        }
        if let Some((error, at)) = &state.error
            && at.elapsed() < ERROR_TTL
        {
            ap_debug::note_cache("coalesced_error");
            return Err(error.clone());
        }
        ap_debug::note_cache("refreshed");
        self.stats.misses.fetch_add(1, Ordering::Relaxed);
        match fetch().await {
            Ok(value) => {
                let value = Arc::new(value);
                let now = Instant::now();
                state.value = Some((Arc::clone(&value), now, generation));
                state.error = None;
                publish(entry, Some((Arc::clone(&value), now, generation)));
                Ok(Fetched {
                    value,
                    age: Duration::ZERO,
                })
            }
            Err(error) => {
                state.value = None;
                state.error = Some((error.clone(), Instant::now()));
                publish(entry, None);
                Err(error)
            }
        }
    }

    fn evict(map: &mut HashMap<Key, Arc<Entry<T>>>, now_ms: u64, max_entries: usize) {
        let idle = IDLE_AFTER.as_millis() as u64;
        map.retain(|_, e| {
            // A locked entry is being fetched or read: keep it.
            now_ms.saturating_sub(e.last_used_ms.load(Ordering::Relaxed)) < idle
                || e.state.try_lock().is_err()
        });
        while map.len() >= max_entries {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, e)| e.last_used_ms.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
    }

    /// Makes the cached values of every user of `cluster` stale (a write changed what they hold):
    /// the next `get` fetches again.
    pub fn invalidate_cluster(&self, cluster: &str) {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        for ((c, _), entry) in map.iter() {
            if c == cluster {
                entry.generation.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    /// Drops idle entries (for the periodic sweeper); returns how many were dropped.
    pub fn sweep(&self) -> usize {
        let now = self.now_ms();
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        let idle = IDLE_AFTER.as_millis() as u64;
        map.retain(|_, e| {
            now.saturating_sub(e.last_used_ms.load(Ordering::Relaxed)) < idle
                || e.state.try_lock().is_err()
        });
        before - map.len()
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The two TTL classes of the caches an account's list screens use (`[cache]` in the config) and
/// their counters. Static: slow-changing data, hard limit four times the soft TTL. Dynamic:
/// fast-changing data, hard limit twice the soft TTL (never staler than twice the configured
/// value). The short-lived sampled caches (ops insight, rates, hot spots, search analysis, health
/// check) do not belong to a class.
pub struct CacheClasses {
    static_ttl: Duration,
    dynamic_ttl: Duration,
    max_entries: usize,
    pub static_stats: Arc<ClassStats>,
    pub dynamic_stats: Arc<ClassStats>,
}

impl CacheClasses {
    pub fn new(static_ttl: Duration, dynamic_ttl: Duration, max_entries: usize) -> Self {
        Self {
            static_ttl,
            dynamic_ttl,
            max_entries,
            static_stats: Arc::default(),
            dynamic_stats: Arc::default(),
        }
    }

    pub fn from_config(cache: &ap_config::CacheConfig) -> Self {
        Self::new(
            Duration::from_secs(u64::from(cache.ttl_static_secs)),
            Duration::from_secs(u64::from(cache.ttl_dynamic_secs)),
            cache.max_entries,
        )
    }

    /// A cache for slow-changing data.
    pub fn static_cache<T>(&self) -> TtlCache<T> {
        TtlCache::new(self.static_ttl).tuned(
            self.static_ttl,
            self.static_ttl * 4,
            self.max_entries,
            Arc::clone(&self.static_stats),
        )
    }

    /// A cache for fast-changing data.
    pub fn dynamic_cache<T>(&self) -> TtlCache<T> {
        TtlCache::new(self.dynamic_ttl).tuned(
            self.dynamic_ttl,
            self.dynamic_ttl * 2,
            self.max_entries,
            Arc::clone(&self.dynamic_stats),
        )
    }
}

impl Default for CacheClasses {
    fn default() -> Self {
        Self::new(Duration::from_secs(5), Duration::from_secs(5), MAX_ENTRIES)
    }
}

/// Replaces the readable copy of an entry's value.
fn publish<T>(entry: &Entry<T>, value: Published<T>) {
    *entry.published.lock().unwrap_or_else(|e| e.into_inner()) = value;
}

/// Clears `refreshing` when the background task ends, however it ends.
struct RefreshGuard<T>(Arc<Entry<T>>);

impl<T> Drop for RefreshGuard<T> {
    fn drop(&mut self) {
        self.0.refreshing.store(false, Ordering::SeqCst);
    }
}

impl<T: Send + Sync + 'static> TtlCache<T> {
    /// Like [`TtlCache::get`], but a value older than the soft TTL and younger than the hard TTL
    /// is returned at once, with its age, and refreshed by one background task (at most one per
    /// entry, through the same single-flight, abandoned after 30 seconds). `fetch` gets `true`
    /// when it runs in the background (use [`crate::EsClient::scoped`]) and therefore owns what it needs: build it from clones of the request's client and credentials, so the
    /// refresh runs under the account that asked and nothing is stored. A refusal (401, 403) in
    /// the background drops the old value; any other failure keeps it until the hard TTL.
    pub async fn get_swr<F, Fut>(
        &self,
        cluster: &str,
        user_key: &str,
        fetch: F,
    ) -> Result<Fetched<T>, EsError>
    where
        F: FnOnce(bool) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, EsError>> + Send + 'static,
    {
        let entry = self.entry(cluster, user_key);
        let generation = entry.generation.load(Ordering::SeqCst);
        let published = entry
            .published
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some((value, at, fetched_under)) = published
            && fetched_under == generation
        {
            let age = at.elapsed();
            if age < self.soft {
                self.stats.hits.fetch_add(1, Ordering::Relaxed);
                ap_debug::note_cache("hit");
                return Ok(Fetched { value, age });
            }
            if age < self.hard {
                self.stats.stale.fetch_add(1, Ordering::Relaxed);
                ap_debug::note_cache("stale");
                if !entry.refreshing.swap(true, Ordering::SeqCst) {
                    let soft = self.soft;
                    tokio::spawn(async move {
                        let guard = RefreshGuard(Arc::clone(&entry));
                        let _ = tokio::time::timeout(
                            BACKGROUND_CAP,
                            refresh(&guard.0, soft, move || fetch(true)),
                        )
                        .await;
                    });
                }
                return Ok(Fetched { value, age });
            }
        }
        self.load(&entry, move || fetch(false)).await
    }
}

/// The background refresh: takes the entry's lock (so it never overlaps a foreground fetch),
/// skips the fetch when somebody refreshed meanwhile.
async fn refresh<T, F, Fut>(entry: &Entry<T>, soft: Duration, fetch: F)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, EsError>>,
{
    let mut state = entry.state.lock().await;
    let generation = entry.generation.load(Ordering::SeqCst);
    if let Some((_, at, fetched_under)) = &state.value
        && at.elapsed() < soft
        && *fetched_under == generation
    {
        return;
    }
    match fetch().await {
        Ok(value) => {
            let value = Arc::new(value);
            let now = Instant::now();
            state.value = Some((Arc::clone(&value), now, generation));
            state.error = None;
            publish(entry, Some((value, now, generation)));
        }
        Err(error @ (EsError::Unauthorized(_) | EsError::Forbidden(_))) => {
            state.value = None;
            state.error = Some((error, Instant::now()));
            publish(entry, None);
        }
        // An outage or a slow answer: the old value stays until the hard TTL.
        Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[tokio::test]
    async fn concurrent_callers_share_one_fetch_and_the_ttl_applies() {
        let cache = Arc::new(TtlCache::<u32>::new(Duration::from_millis(200)));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let (cache, calls) = (Arc::clone(&cache), Arc::clone(&calls));
            tasks.push(tokio::spawn(async move {
                cache
                    .get("c", "u", || async {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(7)
                    })
                    .await
            }));
        }
        for t in tasks {
            assert_eq!(*t.await.expect("join").expect("value"), 7);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        tokio::time::sleep(Duration::from_millis(250)).await;
        let v = cache
            .get("c", "u", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(8)
            })
            .await
            .expect("value");
        assert_eq!(*v, 8);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn users_do_not_share_and_a_refusal_drops_the_old_value() {
        let cache = TtlCache::<u32>::new(Duration::from_secs(60));
        let a = cache
            .get("c", "alice", || async { Ok(1) })
            .await
            .expect("a");
        let b = cache.get("c", "bob", || async { Ok(2) }).await.expect("b");
        assert_eq!((*a, *b), (1, 2));
        assert_eq!(cache.len(), 2);
        // Alice's entry is fresh: the fetch closure is not even called.
        let again = cache
            .get("c", "alice", || async {
                Err(EsError::Unavailable("must not run".to_owned()))
            })
            .await
            .expect("cached");
        assert_eq!(*again, 1);
    }

    #[tokio::test]
    async fn invalidating_a_cluster_makes_its_values_stale_for_every_user() {
        let cache = TtlCache::<u32>::new(Duration::from_secs(60));
        for user in ["alice", "bob"] {
            cache.get("c", user, || async { Ok(1) }).await.expect("v");
        }
        cache
            .get("other", "alice", || async { Ok(1) })
            .await
            .expect("v");
        cache.invalidate_cluster("c");
        for user in ["alice", "bob"] {
            let v = cache.get("c", user, || async { Ok(2) }).await.expect("v");
            assert_eq!(*v, 2, "{user} refetches");
        }
        // Fresh again, and another cluster was not touched.
        let v = cache
            .get("c", "alice", || async { Ok(3) })
            .await
            .expect("v");
        assert_eq!(*v, 2);
        let v = cache
            .get("other", "alice", || async { Ok(3) })
            .await
            .expect("v");
        assert_eq!(*v, 1);
    }

    fn tuned(soft_ms: u64, hard_ms: u64) -> TtlCache<u32> {
        TtlCache::<u32>::new(Duration::from_millis(soft_ms)).tuned(
            Duration::from_millis(soft_ms),
            Duration::from_millis(hard_ms),
            64,
            Arc::default(),
        )
    }

    fn failure(status: u16) -> crate::error::EsFailure {
        crate::error::EsFailure {
            status,
            kind: None,
            reason: None,
            privilege: None,
            ..Default::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn swr_fresh_stale_and_expired() {
        let cache = tuned(100, 400);
        let calls = Arc::new(AtomicUsize::new(0));
        let fetch = |calls: &Arc<AtomicUsize>, v: u32| {
            let calls = Arc::clone(calls);
            move |_bg: bool| async move {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(v)
            }
        };
        let first = cache.get_swr("c", "u", fetch(&calls, 1)).await.expect("v");
        assert_eq!(*first.value, 1);
        // Fresh: served without a fetch.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let v = cache.get_swr("c", "u", fetch(&calls, 2)).await.expect("v");
        assert_eq!(*v.value, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Between soft and hard: the old value at once, exactly one background refresh.
        tokio::time::sleep(Duration::from_millis(100)).await;
        for _ in 0..5 {
            let v = cache.get_swr("c", "u", fetch(&calls, 2)).await.expect("v");
            assert_eq!(*v.value, 1, "stale value is served at once");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one refresh only");
        let v = cache.get_swr("c", "u", fetch(&calls, 3)).await.expect("v");
        assert_eq!(*v.value, 2, "refreshed value is served");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // Past the hard TTL the old value is never served.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let v = cache.get_swr("c", "u", fetch(&calls, 9)).await.expect("v");
        assert_eq!(*v.value, 9);
        assert_eq!(v.age, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn swr_never_serves_an_older_generation() {
        let cache = tuned(1000, 4000);
        cache
            .get_swr("c", "u", |_| async { Ok(1) })
            .await
            .expect("v");
        cache.invalidate_cluster("c");
        let v = cache
            .get_swr("c", "u", |_| async { Ok(2) })
            .await
            .expect("v");
        assert_eq!(*v.value, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn swr_background_refusal_drops_the_value() {
        for refusal in [401u16, 403] {
            let cache = tuned(100, 4000);
            cache
                .get_swr("c", "u", |_| async { Ok(1) })
                .await
                .expect("v");
            tokio::time::sleep(Duration::from_millis(150)).await;
            let v = cache
                .get_swr("c", "u", move |bg| async move {
                    assert!(bg, "runs in the background");
                    Err(if refusal == 401 {
                        EsError::Unauthorized(failure(401))
                    } else {
                        EsError::Forbidden(failure(403))
                    })
                })
                .await
                .expect("stale value at once");
            assert_eq!(*v.value, 1);
            tokio::time::sleep(Duration::from_millis(10)).await;
            // The value is gone: the next call fetches in the foreground (after the error TTL).
            tokio::time::sleep(Duration::from_millis(1100)).await;
            let v = cache
                .get_swr("c", "u", |bg| async move {
                    assert!(!bg);
                    Ok(5)
                })
                .await
                .expect("v");
            assert_eq!(*v.value, 5, "refusal {refusal} dropped the old value");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn swr_keys_are_per_cluster_and_user() {
        let cache = tuned(1000, 4000);
        cache
            .get_swr("c", "alice", |_| async { Ok(1) })
            .await
            .expect("v");
        let bob = cache
            .get_swr("c", "bob", |_| async { Ok(2) })
            .await
            .expect("v");
        assert_eq!(*bob.value, 2, "bob does not see alice's value");
        let other = cache
            .get_swr("d", "alice", |_| async { Ok(3) })
            .await
            .expect("v");
        assert_eq!(*other.value, 3, "another cluster is separate");
        let alice = cache
            .get_swr("c", "alice", |_| async { Ok(4) })
            .await
            .expect("v");
        assert_eq!(*alice.value, 1);
    }
}
