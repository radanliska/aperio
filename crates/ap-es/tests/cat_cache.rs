//! The Cat cache against an in-process ap-mockes with request counters.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_api::CatQuery;
use ap_es::cache::DataState;
use ap_es::cat::{CatCache, cat_window};
use ap_es::{BasicAuth, EsError};
use ap_mockes::server::Front;
use common::{any_auth, start_mock};

#[tokio::test]
async fn ttl_single_flight_and_users() {
    let mock = start_mock(300, 6, None).await;
    let client = mock.client();
    let cache = std::sync::Arc::new(CatCache::new(Duration::from_millis(300)));
    let auth = any_auth();

    // Ten concurrent callers, one fetch.
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let (cache, client, auth) = (cache.clone(), client.clone(), auth.clone());
        tasks.push(tokio::spawn(async move {
            cache.get(&client, &auth, "c", "u1", "nodes", None).await
        }));
    }
    let mut versions = Vec::new();
    for t in tasks {
        versions.push(t.await.unwrap().expect("table").taken_at);
    }
    assert!(versions.windows(2).all(|p| p[0] == p[1]));
    assert_eq!(mock.hits("/_cat/nodes"), 1);

    // Within the TTL: no new request. A different user, `h`, or API is a separate entry.
    cache
        .get(&client, &auth, "c", "u1", "nodes", None)
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/nodes"), 1);
    cache
        .get(&client, &auth, "c", "u2", "nodes", None)
        .await
        .unwrap();
    cache
        .get(&client, &auth, "c", "u1", "nodes", Some("name,ip"))
        .await
        .unwrap();
    cache
        .get(&client, &auth, "other", "u1", "nodes", None)
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/nodes"), 4);

    // After the TTL: refetched.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let again = cache
        .get(&client, &auth, "c", "u1", "nodes", None)
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/nodes"), 5);
    assert_eq!(again.len(), 6);

    // The window API on the cached table.
    let w = cat_window(
        again,
        "nodes".into(),
        CatQuery {
            limit: Some(2),
            ..CatQuery::default()
        },
    )
    .await
    .unwrap();
    assert_eq!((w.rows.len(), w.total), (2, 6));
}

#[tokio::test]
async fn errors_are_shared_and_not_served_as_data() {
    let mock = start_mock(50, 3, Some(("u", "p"))).await;
    let client = mock.client();
    let cache = std::sync::Arc::new(CatCache::new(Duration::from_secs(5)));
    let bad = BasicAuth::new("u", "wrong");
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let (cache, client, bad) = (cache.clone(), client.clone(), bad.clone());
        tasks.push(tokio::spawn(async move {
            cache.get(&client, &bad, "c", "u", "master", None).await
        }));
    }
    for t in tasks {
        assert!(matches!(t.await.unwrap(), Err(EsError::Unauthorized(_))));
    }
    // One ES call for the whole burst.
    assert_eq!(mock.hits("/_cat/master"), 1);
    // A good login under another key is unaffected.
    let good = BasicAuth::new("u", "p");
    assert!(
        cache
            .get(&client, &good, "c", "u-good", "master", None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn the_cache_is_bounded_and_validates_input() {
    let mock = start_mock(50, 3, None).await;
    let client = mock.client();
    let cache = CatCache::new(Duration::from_secs(5));
    let auth = any_auth();
    for i in 0..60 {
        cache
            .get(&client, &auth, "c", &format!("user{i}"), "master", None)
            .await
            .unwrap();
    }
    assert!(cache.len() <= 32, "{}", cache.len());
    // Invalid api or `h` never reaches ES and is never cached.
    let before = mock.hits("/_cat/ml");
    assert!(
        cache
            .get(&client, &auth, "c", "u", "ml/trained_models", None)
            .await
            .is_err()
    );
    assert!(
        cache
            .get(&client, &auth, "c", "u", "master", Some("a&b"))
            .await
            .is_err()
    );
    assert_eq!(mock.hits("/_cat/ml"), before);
    assert_eq!(cache.sweep(), 0);
}

#[tokio::test]
async fn active_only_is_a_separate_cache_entry() {
    let mock = start_mock(300, 6, None).await;
    let client = mock.client();
    let cache = CatCache::new(Duration::from_secs(5));
    let auth = any_auth();

    let all = cache
        .get_with(&client, &auth, "c", "u", "recovery", None, None)
        .await
        .unwrap();
    let active = cache
        .get_with(&client, &auth, "c", "u", "recovery", None, Some(true))
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/recovery"), 2);
    assert!(active.len() < all.len(), "{} {}", active.len(), all.len());
    // `false` and no parameter share one entry (the same request to ES); `true` has its own.
    cache
        .get_with(&client, &auth, "c", "u", "recovery", None, Some(false))
        .await
        .unwrap();
    cache
        .get_with(&client, &auth, "c", "u", "recovery", None, Some(true))
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/recovery"), 2);
    // Another API refuses the flag before any request.
    let Err(err) = cache
        .get_with(&client, &auth, "c", "u", "nodes", None, Some(true))
        .await
    else {
        panic!("active_only on nodes must be refused");
    };
    assert!(matches!(err, EsError::Config(_)), "{err:?}");
    assert_eq!(mock.hits("/_cat/nodes"), 0);
}

#[tokio::test]
async fn byte_cap_evicts_the_least_recently_used_table() {
    let mock = start_mock(300, 6, None).await;
    let client = mock.client();
    let auth = any_auth();
    // Learn the sizes of the three tables, then allow the last two (and a little more).
    let h = ["index,shard", "index,shard,state", "index,shard,node"];
    let probe = CatCache::new(Duration::from_secs(60));
    let mut sizes = Vec::new();
    for h in h {
        let t = probe
            .get(&client, &auth, "c", "u", "shards", Some(h))
            .await
            .unwrap();
        sizes.push(t.byte_size());
    }
    assert!(sizes[0] > 1000, "{sizes:?}");
    assert_eq!(probe.bytes(), sizes.iter().sum::<usize>(), "accounting");

    let cache = CatCache::with_limits(Duration::from_secs(60), sizes[1] + sizes[2] + 10, 16);
    for h in h {
        cache
            .get(&client, &auth, "c", "u", "shards", Some(h))
            .await
            .unwrap();
    }
    // The third table pushed the total over the cap: the first (least recently used) is gone.
    assert_eq!(cache.len(), 2);
    let before = mock.hits("/_cat/shards");
    cache
        .get(&client, &auth, "c", "u", "shards", Some(h[2]))
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/shards"), before, "the newest stays cached");
    cache
        .get(&client, &auth, "c", "u", "shards", Some(h[0]))
        .await
        .unwrap();
    assert_eq!(
        mock.hits("/_cat/shards"),
        before + 1,
        "the oldest was dropped"
    );
}

#[tokio::test]
async fn a_table_over_the_cap_is_served_but_not_kept() {
    let mock = start_mock(300, 6, None).await;
    let client = mock.client();
    let auth = any_auth();
    let cache = CatCache::with_limits(Duration::from_secs(60), 100, 16);
    let table = cache
        .get(&client, &auth, "c", "u", "nodes", None)
        .await
        .unwrap();
    assert_eq!(table.len(), 6);
    assert_eq!((cache.len(), cache.bytes()), (0, 0));
}

#[tokio::test]
async fn entries_per_user_are_capped_without_touching_other_users() {
    let mock = start_mock(100, 3, None).await;
    let client = mock.client();
    let auth = any_auth();
    let cache = CatCache::with_limits(Duration::from_secs(60), usize::MAX, 2);
    cache
        .get(&client, &auth, "c", "other", "nodes", None)
        .await
        .unwrap();
    for h in ["name", "name,ip", "name,ip,role"] {
        cache
            .get(&client, &auth, "c", "u", "nodes", Some(h))
            .await
            .unwrap();
    }
    // Two of the three of `u` stay, plus the other user's entry.
    assert_eq!(cache.len(), 3);
    let before = mock.hits("/_cat/nodes");
    cache
        .get(&client, &auth, "c", "other", "nodes", None)
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/nodes"), before);
}

// ---- stale-while-revalidate ----

fn swr_cache(ttl_ms: u64, max_stale_secs: u64) -> Arc<CatCache> {
    Arc::new(
        CatCache::new(Duration::from_millis(ttl_ms))
            .with_max_stale(Duration::from_secs(max_stale_secs)),
    )
}

/// Waits (real time) until `check` holds, at most five seconds.
async fn eventually(mut check: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < until, "condition not reached in time");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_table_past_its_ttl_is_served_at_once_and_refreshed_once() {
    let mock = start_mock(300, 6, None).await;
    let (client, auth) = (mock.client(), any_auth());
    let cache = swr_cache(150, 30);
    let first = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert_eq!(first.state, DataState::Fresh);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The cluster answers slowly; the readers must not wait for it.
    mock.faults().set_read_delay(Duration::from_millis(400));
    let started = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let (cache, client, auth) = (cache.clone(), client.clone(), auth.clone());
        tasks.push(tokio::spawn(async move {
            cache
                .get_swr(&client, &auth, "c", "u", "nodes", None, None)
                .await
        }));
    }
    for t in tasks {
        let served = t.await.unwrap().unwrap();
        assert_eq!(served.state, DataState::Refreshing);
        assert_eq!(served.table.taken_at, first.table.taken_at, "the old table");
    }
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "no reader waited"
    );
    // One background fetch, and then the new table.
    eventually(|| mock.hits("/_cat/nodes") == 2).await;
    mock.faults().set_read_delay(Duration::ZERO);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let next = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert!(next.table.taken_at > first.table.taken_at);
    assert_eq!(mock.hits("/_cat/nodes"), 2, "never two refreshes at once");
    let c = cache.counters();
    assert_eq!((c.stale_served, c.background_refreshes), (10, 1));
}

#[tokio::test]
async fn a_change_makes_the_old_table_unservable() {
    let mock = start_mock(300, 6, None).await;
    let (client, auth) = (mock.client(), any_auth());
    let cache = swr_cache(150, 30);
    let first = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    // The table would still be fresh, and after the TTL it would be served stale; after a
    // change made through Aperio (here: the cluster id invalidated) it is neither.
    cache.invalidate_cluster("c");
    let after = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert!(after.table.taken_at >= first.table.taken_at);
    assert_eq!(mock.hits("/_cat/nodes"), 2, "fetched again, not served");
    assert_eq!(after.state, DataState::Fresh);
    // Another cluster's tables are not touched.
    cache
        .get_swr(&client, &auth, "d", "u", "nodes", None, None)
        .await
        .unwrap();
    cache.invalidate_cluster("c");
    cache
        .get_swr(&client, &auth, "d", "u", "nodes", None, None)
        .await
        .unwrap();
    assert_eq!(mock.hits("/_cat/nodes"), 3);

    // And the same when the table is already past its TTL: no stale answer after a change.
    tokio::time::sleep(Duration::from_millis(200)).await;
    cache.invalidate_cluster("c");
    mock.faults().set_read_delay(Duration::from_millis(200));
    let started = Instant::now();
    let waited = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(150), "it waited");
    assert_eq!(waited.state, DataState::Fresh);
}

#[tokio::test]
async fn an_unreachable_cluster_keeps_the_old_table_and_says_so() {
    let mock = start_mock(300, 6, None).await;
    let (client, auth) = (mock.client(), any_auth());
    let cache = swr_cache(100, 30);
    let first = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    mock.faults().set_front(Some(Front::Gateway503Html));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let stale = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert_eq!(stale.table.taken_at, first.table.taken_at);
    eventually(|| cache.counters().refresh_failures >= 1).await;
    // The failed refresh did not poison the entry: the old table is still served, marked.
    let again = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert_eq!(again.table.taken_at, first.table.taken_at);
    assert_eq!(again.state, DataState::Unreachable);
    assert!(cache.counters().last_failure.is_some());
    // The cluster is back: the next refresh replaces the table and clears the mark.
    mock.faults().set_front(None);
    // A failed refresh is retried at most once a second.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let healed = cache
        .get_swr(&client, &auth, "c", "u", "nodes", None, None)
        .await
        .unwrap();
    assert!(healed.table.taken_at > first.table.taken_at);
    assert_ne!(healed.state, DataState::Unreachable, "the mark is cleared");
}

#[tokio::test]
async fn a_table_is_never_served_to_another_account_and_a_refusal_drops_it() {
    let mock = start_mock(300, 6, Some(("u", "p"))).await;
    let client = mock.client();
    let cache = swr_cache(100, 30);
    let good = BasicAuth::new("u", "p");
    let bad = BasicAuth::new("u", "wrong");
    cache
        .get_swr(&client, &good, "c", "u-good", "nodes", None, None)
        .await
        .unwrap();
    // Another account (its own key) never sees the table of the first one.
    assert!(matches!(
        cache
            .get_swr(&client, &bad, "c", "u-bad", "nodes", None, None)
            .await,
        Err(EsError::Unauthorized(_))
    ));
    // The first account loses its access: the refresh is refused and the old table goes.
    mock.faults().set_reject_auth(true);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let failures = cache.counters().refresh_failures;
    cache
        .get_swr(&client, &good, "c", "u-good", "nodes", None, None)
        .await
        .unwrap();
    eventually(|| cache.counters().refresh_failures > failures).await;
    assert!(
        cache
            .get_swr(&client, &good, "c", "u-good", "nodes", None, None)
            .await
            .is_err(),
        "a refused account is never served its old table"
    );
}
