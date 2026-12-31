//! Bulk operations of `ap_es::ops` against an in-process mock: batching, percent-encoding, the
//! retry budget, aborts, and the never-wildcard rule on the wire.

use std::sync::Arc;
use std::time::Duration;

use ap_api::{IndexAction, OpEvent};
use ap_es::ops::{self, Action};
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState, Credentials, app};

async fn start(creds: Option<(&str, &str)>) -> (EsClient, Arc<AppState>) {
    let cluster = tokio::task::spawn_blocking(|| {
        generate(&GenOptions {
            indices: 100,
            nodes: 6,
            seed: 11,
            es_version: "8.15.0".to_owned(),
            shard_factor: 1,
        })
    })
    .await
    .expect("generate");
    let state = AppState::new(
        cluster,
        creds.map(|(u, p)| Credentials {
            user: u.to_owned(),
            password: p.to_owned(),
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let router = app(Arc::clone(&state));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client = EsClient::new(
        &EsTarget {
            base_url: url,
            insecure: false,
            ca_pem: None,
            client_identity: None,
        },
        ClientOptions::default(),
    )
    .expect("client");
    (client, state)
}

fn auth() -> BasicAuth {
    BasicAuth::new("elastic", "changeme")
}

fn action(a: IndexAction) -> Action {
    Action::parse(&a, &Default::default()).expect("action")
}

#[tokio::test]
async fn odd_but_legal_names_survive_the_url_round_trip() {
    let (client, mock) = start(None).await;
    let names = [
        "odd%name+x",
        ".dotted_1",
        "ünïcode-ñ",
        "UPPER-not-allowed-by-es-but-ok-here",
    ];
    mock.mutate(|c| {
        for n in names {
            c.add_index(n, 1, 0);
        }
    });
    let before = mock.snapshot().indices.len();
    let (events, done, failed) = ops::run_collect(
        client,
        auth(),
        action(IndexAction::Delete),
        names.iter().map(|s| (*s).to_owned()).collect(),
    )
    .await;
    assert_eq!(done, 4, "{failed:?}");
    assert!(failed.is_empty());
    assert_eq!(mock.snapshot().indices.len(), before - 4);
    assert!(matches!(
        events.first(),
        Some(OpEvent::Progress {
            done: 0,
            total: 4,
            failed: 0
        })
    ));
    assert!(matches!(
        events.last(),
        Some(OpEvent::Result { done: 4, .. })
    ));
}

#[tokio::test]
async fn names_that_fail_validation_never_reach_the_server() {
    let (client, mock) = start(None).await;
    mock.faults().clear_log();
    let (_, done, failed) = ops::run_collect(
        client,
        auth(),
        action(IndexAction::Delete),
        ["*", "a,b", "_all", "ok-name-that-does-not-exist"]
            .map(str::to_owned)
            .to_vec(),
    )
    .await;
    assert_eq!(done, 0);
    assert_eq!(failed.len(), 4);
    let refused: Vec<_> = failed.iter().filter(|f| f.status == 400).collect();
    assert_eq!(refused.len(), 3, "{failed:?}");
    assert!(refused.iter().all(|f| f.reason.starts_with("refused")));
    let writes = mock.faults().write_requests();
    assert_eq!(writes.len(), 1, "only the legal name was sent: {writes:?}");
    assert!(writes[0].contains("ok-name-that-does-not-exist"));
}

#[tokio::test]
async fn duplicates_are_sent_once() {
    let (client, mock) = start(None).await;
    let name = mock.snapshot().indices[10].name.clone();
    mock.faults().clear_log();
    let (_, done, failed) = ops::run_collect(
        client,
        auth(),
        action(IndexAction::Refresh),
        vec![name.clone(), name.clone(), name],
    )
    .await;
    assert_eq!((done, failed.len()), (1, 0));
    assert_eq!(mock.faults().write_requests().len(), 1);
}

#[tokio::test]
async fn the_retry_budget_bounds_the_extra_requests() {
    let (client, mock) = start(None).await;
    // 600 indices that all fail with 403: bisection would need ~1200 requests without a cap
    mock.mutate(|c| {
        for i in 0..600 {
            c.add_index(&format!("forbidden-{i:04}"), 1, 0);
        }
    });
    mock.faults().forbid_indices_containing(Some("forbidden-"));
    mock.faults().clear_log();
    let names: Vec<String> = (0..600).map(|i| format!("forbidden-{i:04}")).collect();
    let (_, done, failed) =
        ops::run_collect(client, auth(), action(IndexAction::Refresh), names).await;
    assert_eq!(done, 0);
    assert_eq!(failed.len(), 600);
    assert!(failed.iter().all(|f| f.status == 403));
    let requests = mock.faults().write_requests().len();
    let batches = ops::batches(
        &(0..600)
            .map(|i| format!("forbidden-{i:04}"))
            .collect::<Vec<_>>(),
    )
    .len();
    assert!(
        requests as i64 <= ops::RETRY_BUDGET + batches as i64 + 1,
        "{requests} requests for {batches} batches"
    );
}

#[tokio::test]
async fn rejected_credentials_abort_at_once() {
    let (client, mock) = start(Some(("elastic", "right"))).await;
    mock.mutate(|c| {
        for i in 0..90 {
            c.add_index(&format!("{}-{i:03}", "a".repeat(120)), 1, 0);
        }
    });
    let names: Vec<String> = (0..90)
        .map(|i| format!("{}-{i:03}", "a".repeat(120)))
        .collect();
    let batches = ops::batches(&names).len();
    assert!(batches >= 4, "{batches}");
    let (_, done, failed) = ops::run_collect(
        client,
        BasicAuth::new("elastic", "wrong"),
        action(IndexAction::Delete),
        names,
    )
    .await;
    assert_eq!(done, 0);
    assert_eq!(failed.len(), 90);
    assert!(failed.iter().any(|f| f.status == 401));
    // the batches that never started are reported as not attempted
    assert!(
        failed
            .iter()
            .any(|f| f.status == 503 && f.reason.contains("not attempted"))
    );
}

#[tokio::test]
async fn a_slow_batch_does_not_block_progress_reports() {
    let (client, mock) = start(None).await;
    mock.faults().set_delay(Duration::from_millis(150));
    let names: Vec<String> = mock
        .snapshot()
        .indices
        .iter()
        .take(60)
        .map(|i| i.name.clone())
        .collect();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(ops::run(
        client,
        auth(),
        action(IndexAction::Flush),
        names,
        tx,
    ));
    let first = tokio::time::timeout(Duration::from_millis(100), rx.recv())
        .await
        .expect("the first progress line is immediate")
        .expect("event");
    assert!(matches!(
        first,
        OpEvent::Progress {
            done: 0,
            total: 60,
            ..
        }
    ));
    let mut last = None;
    while let Some(ev) = rx.recv().await {
        last = Some(ev);
    }
    assert!(
        matches!(last, Some(OpEvent::Result { done: 60, .. })),
        "{last:?}"
    );
}
