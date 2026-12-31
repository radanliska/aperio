//! Shared test helpers: an in-process ap-mockes, an `AppState` factory, and a tiny HTTP client
//! that drives the axum `Router` with `oneshot`.
#![allow(dead_code)]

pub mod real;
pub mod sse;

use std::sync::Arc;

use ap_auth::AuthProvider;
use ap_config::Config;
use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState as MockState, Credentials, app};
use ap_server::devauth::DevAuthProvider;
use ap_server::secret::MasterKey;
use ap_server::{AppState, StateOptions};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower::ServiceExt;

pub const MASTER: [u8; 32] = [3; 32];

/// Starts a mock ES on a random port and returns its base URL.
pub async fn start_mock(indices: usize, nodes: usize, creds: Option<(&str, &str)>) -> String {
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
    let state = MockState::new(
        cluster,
        creds.map(|(u, p)| Credentials {
            user: u.to_owned(),
            password: p.to_owned(),
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app(state)).await;
    });
    format!("http://{addr}")
}

/// Config with one predefined cluster `mock` pointing at `url`, plus `extra` TOML.
pub fn config(url: &str, extra: &str) -> Config {
    Config::from_toml(&format!(
        "{extra}\n[[clusters]]\nid = \"mock\"\nname = \"Mock\"\nurl = \"{url}\"\n"
    ))
    .expect("config")
}

pub fn state_with(config: Config, auth: Arc<dyn AuthProvider>) -> Arc<AppState> {
    Arc::new(
        AppState::new(
            config,
            Some(auth),
            StateOptions {
                master_key: MasterKey::from_bytes(MASTER),
                secure_cookies: true,
            },
        )
        .expect("state"),
    )
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn json<T: DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("bad JSON ({e}): {}", String::from_utf8_lossy(&self.body)))
    }

    pub fn value(&self) -> Value {
        self.json()
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_owned))
            .collect()
    }

    /// `error.kind` of an error envelope.
    pub fn error_kind(&self) -> String {
        self.value()["error"]["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

/// A state without an application login (`auth.provider = "none"`).
pub fn state_without_login(config: Config) -> Arc<AppState> {
    Arc::new(
        AppState::new(
            config,
            None,
            StateOptions {
                master_key: MasterKey::from_bytes(MASTER),
                secure_cookies: true,
            },
        )
        .expect("state"),
    )
}

/// A browser-like client: keeps the session cookie and the cookies of clusters.
pub struct Harness {
    pub app: Router,
    pub state: Arc<AppState>,
    pub cookie: Option<String>,
    /// Cookies other than `ap_session` (the per-cluster ones), by name. Like a browser, the
    /// harness sends one only to request paths its `Path` attribute covers ([`Harness::paths`]).
    pub jar: Vec<(String, String)>,
    /// The `Path` attribute of each cookie of the jar, by name.
    pub paths: std::collections::HashMap<String, String>,
    /// `server.base_path` without the trailing slash; prepended by `get` and `post`.
    pub prefix: String,
    /// The tab id sent as `X-Aperio-Tab` by `get`, `post`, `put`, and `delete`, like a browser tab
    /// does ([`DEFAULT_TAB`] unless a test changes it; `None` sends no header).
    pub tab: Option<String>,
    /// The TCP peer address each request pretends to come from (what `ConnectInfo` carries in a
    /// real server); `None` is a request without a known peer, which nothing trusts.
    pub peer: Option<std::net::SocketAddr>,
}

/// The tab id a [`Harness`] starts with.
pub const DEFAULT_TAB: &str = "harness-tab-00000000";

impl Harness {
    pub fn new(state: Arc<AppState>) -> Self {
        Self {
            app: ap_server::router(state.clone()),
            prefix: state
                .config
                .server
                .base_path
                .trim_end_matches('/')
                .to_owned(),
            state,
            cookie: None,
            jar: Vec::new(),
            paths: std::collections::HashMap::new(),
            tab: Some(DEFAULT_TAB.to_owned()),
            peer: None,
        }
    }

    /// The same harness with requests that come from `ip` (port 40000).
    pub fn with_peer(mut self, ip: &str) -> Self {
        self.peer = Some(std::net::SocketAddr::new(ip.parse().expect("ip"), 40000));
        self
    }

    /// A harness for a server without an application login.
    pub fn open(config: Config) -> Self {
        Self::new(state_without_login(config))
    }

    /// Stores (or, for `Max-Age=0`, drops) the cookies a response sets, except `ap_session`, with
    /// their `Path` attribute.
    pub fn absorb(&mut self, resp: &Resp) {
        for set in resp.set_cookies() {
            let mut parts = set.split(';');
            let Some((name, value)) = parts.next().and_then(|kv| kv.split_once('=')) else {
                continue;
            };
            if name == "ap_session" {
                continue;
            }
            let path = parts
                .filter_map(|attr| attr.trim().strip_prefix("Path="))
                .next()
                .unwrap_or("/")
                .to_owned();
            let gone = set.contains("Max-Age=0");
            self.jar.retain(|(n, _)| n != name);
            self.paths.remove(name);
            if !gone {
                self.jar.push((name.to_owned(), value.to_owned()));
                self.paths.insert(name.to_owned(), path);
            }
        }
    }

    /// The `Cookie` header value a browser would send to `path` (the full request path,
    /// query allowed): `ap_session` (its path is the base path, which every request is under)
    /// and the jar cookies whose `Path` covers the request path.
    pub fn cookie_header_for(&self, path: &str) -> Option<String> {
        let path = path.split('?').next().unwrap_or(path);
        let mut pieces: Vec<String> = Vec::new();
        if let Some(c) = &self.cookie {
            pieces.push(format!("ap_session={c}"));
        }
        pieces.extend(
            self.jar
                .iter()
                .filter(|(n, _)| {
                    self.paths
                        .get(n)
                        .is_some_and(|cookie_path| path_matches(cookie_path, path))
                })
                .map(|(n, v)| format!("{n}={v}")),
        );
        (!pieces.is_empty()).then(|| pieces.join("; "))
    }

    /// Dev-auth harness for a predefined mock cluster.
    pub fn dev(url: &str, extra: &str) -> Self {
        Self::new(state_with(config(url, extra), Arc::new(DevAuthProvider)))
    }

    pub async fn raw(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        headers: &[(&str, &str)],
    ) -> Resp {
        let mut req = Request::builder().method(method).uri(path);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut req = req
            .body(body.map_or_else(Body::empty, Body::from))
            .expect("request");
        if let Some(peer) = self.peer {
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(ap_server::edge::PeerAddr(peer)));
        }
        let resp = self.app.clone().oneshot(req).await.expect("response");
        let (parts, body) = resp.into_parts();
        let body = body.collect().await.expect("body").to_bytes().to_vec();
        Resp {
            status: parts.status,
            headers: parts.headers,
            body,
        }
    }

    /// The headers of a request to `path` (relative to the base path).
    fn base_headers(&self, csrf: bool, path: &str) -> Vec<(String, String)> {
        let mut h = Vec::new();
        if csrf {
            h.push(("x-requested-with".to_owned(), "aperio".to_owned()));
        }
        if let Some(tab) = &self.tab {
            h.push(("x-aperio-tab".to_owned(), tab.clone()));
        }
        if let Some(c) = self.cookie_header_for(&format!("{}{path}", self.prefix)) {
            h.push(("cookie".to_owned(), c));
        }
        h
    }

    /// DELETE with the CSRF header.
    pub async fn delete(&self, path: &str) -> Resp {
        let base = self.base_headers(true, path);
        let headers: Vec<(&str, &str)> =
            base.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.raw(
            Method::DELETE,
            &format!("{}{path}", self.prefix),
            None,
            &headers,
        )
        .await
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.get_with(path, &[]).await
    }

    pub async fn get_with(&self, path: &str, extra: &[(&str, &str)]) -> Resp {
        let base = self.base_headers(false, path);
        let mut headers: Vec<(&str, &str)> =
            base.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        headers.extend_from_slice(extra);
        self.raw(
            Method::GET,
            &format!("{}{path}", self.prefix),
            None,
            &headers,
        )
        .await
    }

    /// POST with JSON and the CSRF header.
    pub async fn post(&self, path: &str, body: &Value) -> Resp {
        let base = self.base_headers(true, path);
        let mut headers: Vec<(&str, &str)> =
            base.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        headers.push(("content-type", "application/json"));
        self.raw(
            Method::POST,
            &format!("{}{path}", self.prefix),
            Some(serde_json::to_vec(body).expect("json")),
            &headers,
        )
        .await
    }

    /// PUT with JSON and the CSRF header.
    pub async fn put(&self, path: &str, body: &Value) -> Resp {
        let base = self.base_headers(true, path);
        let mut headers: Vec<(&str, &str)> =
            base.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        headers.push(("content-type", "application/json"));
        self.raw(
            Method::PUT,
            &format!("{}{path}", self.prefix),
            Some(serde_json::to_vec(body).expect("json")),
            &headers,
        )
        .await
    }

    pub async fn try_login(&self, user: &str, password: &str) -> Resp {
        self.post(
            "/api/auth/login",
            &json!({"username": user, "password": password}),
        )
        .await
    }

    /// Logs in and stores the session cookie.
    pub async fn login(&mut self, user: &str, password: &str) {
        let resp = self.try_login(user, password).await;
        assert_eq!(resp.status, StatusCode::OK, "login: {:?}", resp.value());
        self.cookie = Some(cookie_value(&resp.set_cookies()[0]));
    }
}

/// RFC 6265 path matching: the cookie path is the request path, or a prefix of it that ends in
/// `/` (or is followed by `/` in the request path).
pub fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    request_path == cookie_path
        || (request_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/') || request_path[cookie_path.len()..].starts_with('/')))
}

/// `ap_session=<value>; ...` -> `<value>`.
pub fn cookie_value(set_cookie: &str) -> String {
    set_cookie
        .split(';')
        .next()
        .and_then(|kv| kv.strip_prefix("ap_session="))
        .unwrap_or_default()
        .to_owned()
}

/// Like [`start_mock`], but also returns the mock's state so a test can mutate the dataset and
/// inject faults.
pub async fn start_mock_state(
    indices: usize,
    nodes: usize,
    creds: Option<(&str, &str)>,
) -> (String, Arc<MockState>) {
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
    let state = MockState::new(
        cluster,
        creds.map(|(u, p)| Credentials {
            user: u.to_owned(),
            password: p.to_owned(),
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let served = Arc::clone(&state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app(served)).await;
    });
    (format!("http://{addr}"), state)
}

// ---- real-stack capabilities (the native dev stack and the ReadonlyREST stacks, scripts/stack.sh)

/// Which real stack the run targets: `APERIO_REAL_STACK` (`es8`, `es9`, `native`, `ror8`, `ror9`; set by
/// `scripts/real-matrix.sh`), `unspecified` when unset. Only for messages: tests decide by capability.
pub fn real_stack() -> String {
    std::env::var("APERIO_REAL_STACK").unwrap_or_else(|_| "unspecified".to_owned())
}

/// True when the cluster on `localhost:port` has X-Pack security, that is, the `_security` API
/// answers `elastic` / `changeme`. A cluster whose access control is the ReadonlyREST plugin has no
/// such API (405 or 400), which tests that create users and roles cannot work with.
pub async fn has_xpack_security(port: u16) -> bool {
    let client = ap_es::EsClient::new(
        &ap_es::EsTarget {
            base_url: format!("https://localhost:{port}"),
            insecure: true,
            ca_pem: None,
            client_identity: None,
        },
        ap_es::ClientOptions::default(),
    )
    .expect("client");
    client
        .get_json::<Value>(
            &ap_es::BasicAuth::new("elastic", "changeme"),
            "/_security/_authenticate",
        )
        .await
        .is_ok()
}

/// Prints `SKIPPED: ...` and returns true when the cluster has no X-Pack security (see above).
pub async fn skip_without_xpack_security(port: u16, what: &str) -> bool {
    if has_xpack_security(port).await {
        return false;
    }
    eprintln!(
        "SKIPPED: {what} needs the _security API; localhost:{port} (stack {}) has no X-Pack security",
        real_stack()
    );
    true
}

/// `(name, role letters)` of every node of the real cluster on `localhost:port` (`_cat/nodes`), as
/// `elastic` / `changeme`. Tests decide by these what a cluster can show (tiers, voting-only
/// masters), never by the name of the stack. Empty when the cluster does not answer.
pub async fn cat_nodes(port: u16) -> Vec<(String, String)> {
    let client = ap_es::EsClient::new(
        &ap_es::EsTarget {
            base_url: format!("https://localhost:{port}"),
            insecure: true,
            ca_pem: None,
            client_identity: None,
        },
        ap_es::ClientOptions::default(),
    )
    .expect("client");
    let v: Value = match client
        .get_json(
            &ap_es::BasicAuth::new("elastic", "changeme"),
            "/_cat/nodes?format=json&h=name,node.role",
        )
        .await
    {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|n| {
                    Some((
                        n["name"].as_str()?.to_owned(),
                        n["node.role"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Number of nodes that have a data tier role letter `letter` (`h` hot, `w` warm, `c` cold) and
/// no other data tier letter, that is dedicated tier nodes.
pub fn dedicated_tier_nodes(nodes: &[(String, String)], letter: char) -> usize {
    nodes
        .iter()
        .filter(|(_, r)| {
            r.contains(letter)
                && !r
                    .chars()
                    .any(|c| c != letter && matches!(c, 'h' | 'w' | 'c' | 'd' | 'f'))
        })
        .count()
}
