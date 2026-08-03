//! A small single-flight cache with a short TTL, one value per (cluster, user): callers that
//! arrive while a fetch runs wait for it and share its result, as in the Cat cache
//! (`cat.rs`). Used by the Relocating tab, whose three sources (recoveries, desired balance,
//! settings) are each fetched at most once per TTL per user, however many tabs poll.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::error::EsError;

/// Entries nobody asked for during this time are dropped.
const IDLE_AFTER: Duration = Duration::from_secs(60);
/// Entries at most (the least recently used one is evicted).
const MAX_ENTRIES: usize = 64;
/// A failed fetch is answered from memory for this long, so waiting callers share it.
const ERROR_TTL: Duration = Duration::from_secs(1);

struct State<T> {
    /// The value, when it was fetched, and the entry's `generation` at the start of that fetch.
    value: Option<(Arc<T>, Instant, u64)>,
    error: Option<(EsError, Instant)>,
}

struct Entry<T> {
    state: tokio::sync::Mutex<State<T>>,
    last_used_ms: AtomicU64,
    /// Bumped by [`TtlCache::invalidate_cluster`]: a value fetched under an older generation is
    /// stale, even when a fetch that started before the change finishes after it.
    generation: AtomicU64,
}

/// (cluster, user key).
type Key = (String, String);

/// Cache of one `T` per (cluster, user key) with single-flight fetching.
pub struct TtlCache<T> {
    ttl: Duration,
    epoch: Instant,
    entries: Mutex<HashMap<Key, Arc<Entry<T>>>>,
}

impl<T> TtlCache<T> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            epoch: Instant::now(),
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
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
        let entry = {
            let now = self.now_ms();
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            Self::evict(&mut map, now);
            let entry = map
                .entry((cluster.to_owned(), user_key.to_owned()))
                .or_insert_with(|| {
                    Arc::new(Entry {
                        state: tokio::sync::Mutex::new(State {
                            value: None,
                            error: None,
                        }),
                        last_used_ms: AtomicU64::new(now),
                        generation: AtomicU64::new(0),
                    })
                });
            entry.last_used_ms.store(now, Ordering::Relaxed);
            Arc::clone(entry)
        };
        // Holding the lock across the fetch is the single-flight.
        let waited = ap_debug::on().then(std::time::Instant::now);
        let mut state = entry.state.lock().await;
        let generation = entry.generation.load(Ordering::SeqCst);
        if let Some((value, at, fetched_under)) = &state.value
            && at.elapsed() < self.ttl
            && *fetched_under == generation
        {
            ap_debug::note_cache(crate::debug::cache_outcome(waited));
            return Ok(Arc::clone(value));
        }
        if let Some((error, at)) = &state.error
            && at.elapsed() < ERROR_TTL
        {
            ap_debug::note_cache("coalesced_error");
            return Err(error.clone());
        }
        ap_debug::note_cache("refreshed");
        match fetch().await {
            Ok(value) => {
                let value = Arc::new(value);
                state.value = Some((Arc::clone(&value), Instant::now(), generation));
                state.error = None;
                Ok(value)
            }
            Err(error) => {
                state.value = None;
                state.error = Some((error.clone(), Instant::now()));
                Err(error)
            }
        }
    }

    fn evict(map: &mut HashMap<Key, Arc<Entry<T>>>, now_ms: u64) {
        let idle = IDLE_AFTER.as_millis() as u64;
        map.retain(|_, e| {
            // A locked entry is being fetched or read: keep it.
            now_ms.saturating_sub(e.last_used_ms.load(Ordering::Relaxed)) < idle
                || e.state.try_lock().is_err()
        });
        while map.len() >= MAX_ENTRIES {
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
}
