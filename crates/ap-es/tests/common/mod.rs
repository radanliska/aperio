//! Shared helpers: an in-process ap-mockes with request counters.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_mockes::generator::{Cluster, GenOptions, generate};
use ap_mockes::server::{AppState, Credentials, app};
use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;

pub struct TestMock {
    pub url: String,
    pub cluster: Arc<Cluster>,
    /// The mock's state, for fault injection.
    pub state: Arc<AppState>,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}

impl TestMock {
    /// Number of requests whose path equals `path`.
    pub fn hits(&self, path: &str) -> usize {
        self.hits
            .lock()
            .map(|m| m.get(path).copied().unwrap_or(0))
            .unwrap_or(0)
    }

    /// Fault injection of the mock (delays, refusals, a broken front).
    pub fn faults(&self) -> &ap_mockes::server::Faults {
        self.state.faults()
    }

    pub fn client(&self) -> EsClient {
        self.client_with(ClientOptions::default())
    }

    pub fn client_with(&self, options: ClientOptions) -> EsClient {
        EsClient::new(
            &EsTarget {
                base_url: self.url.clone(),
                insecure: false,
                ca_pem: None,
                client_identity: None,
            },
            options,
        )
        .expect("client")
    }
}

pub async fn start_mock(indices: usize, nodes: usize, creds: Option<(&str, &str)>) -> TestMock {
    let cluster = tokio::task::spawn_blocking(move || {
        generate(&GenOptions {
            indices,
            nodes,
            seed: 7,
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
    let cluster = state.snapshot();
    let shared = Arc::clone(&state);
    let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let counter = Arc::clone(&hits);
    let router =
        app(Arc::clone(&shared)).layer(middleware::from_fn(move |req: Request, next: Next| {
            let counter = Arc::clone(&counter);
            async move {
                let path = req.uri().path().to_owned();
                if let Ok(mut m) = counter.lock() {
                    *m.entry(path).or_default() += 1;
                }
                let resp: Response = next.run(req).await;
                resp
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestMock {
        url: format!("http://{addr}"),
        cluster,
        state: shared,
        hits,
    }
}

pub fn any_auth() -> BasicAuth {
    BasicAuth::new("elastic", "changeme")
}
