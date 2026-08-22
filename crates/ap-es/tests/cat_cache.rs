//! The Cat cache against an in-process ap-mockes with request counters.

mod common;

use std::time::Duration;

use ap_api::CatQuery;
use ap_es::cat::{CatCache, cat_window};
use ap_es::{BasicAuth, EsError};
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
