//! A mock OpenID Connect identity provider for tests of the application login: discovery, key
//! set, an authorization endpoint that signs the user in at once, a token endpoint that checks
//! PKCE and the client secret, and an end-session endpoint. Faults (a tampered signature, a wrong
//! issuer, an expired token, ...) are switched on at run time, over Rust or over
//! `POST /__control`, so every error branch of the application can be driven.
//!
//! It is a test tool: the users, the key, and the secret are made up, and nothing here is meant
//! to protect anything.

mod keys;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use keys::{SigAlg, SigningKey};

/// A user the mock can sign in.
#[derive(Debug, Clone)]
pub struct MockUser {
    pub name: String,
    pub email: String,
    /// `None` leaves the `groups` claim out.
    pub groups: Option<Vec<String>>,
}

impl MockUser {
    pub fn new(name: &str, groups: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            email: format!("{name}@example.com"),
            groups: Some(groups.iter().map(|g| (*g).to_owned()).collect()),
        }
    }
}

/// What the mock provider is set up with.
#[derive(Debug, Clone)]
pub struct IdpOptions {
    pub client_id: String,
    /// When set, the token endpoint demands it (basic or post).
    pub client_secret: Option<String>,
    /// Redirect URIs the client may use; empty accepts any.
    pub redirect_uris: Vec<String>,
    pub users: Vec<MockUser>,
    /// The user who signs in when the authorization request has no `login_hint`.
    pub default_user: String,
    pub alg: SigAlg,
    /// Whether discovery announces an `end_session_endpoint`.
    pub end_session: bool,
}

impl Default for IdpOptions {
    fn default() -> Self {
        Self {
            client_id: "aperio".to_owned(),
            client_secret: Some("mock-client-secret".to_owned()),
            redirect_uris: Vec::new(),
            users: vec![
                MockUser::new("alice", &["aperio-admins"]),
                MockUser::new("bob", &["other"]),
            ],
            default_user: "alice".to_owned(),
            alg: SigAlg::Es256,
            end_session: true,
        }
    }
}

/// What goes wrong next. Stays on until it is set to `None`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[serde(tag = "fault", rename_all = "snake_case")]
pub enum Fault {
    #[default]
    None,
    /// The token's signature is altered after signing.
    TamperSignature,
    /// The payload is altered after signing (the signature no longer fits).
    TamperPayload,
    /// Signed with a key that is not in the key set, under the `kid` of the real one.
    SignWithOtherKey,
    /// The header names a `kid` the key set does not have.
    UnknownKid,
    WrongIssuer,
    WrongAudience,
    WrongNonce,
    Expired,
    NotYetValid,
    MissingSub,
    /// No `groups` claim.
    NoGroups,
    /// `alg: none`, no signature.
    AlgNone,
    /// `alg: HS256`.
    Hs256,
    /// The token response has no `id_token`.
    NoIdToken,
    /// The token endpoint answers 400 `invalid_grant`.
    TokenInvalidGrant,
    /// The token endpoint answers 400 `invalid_grant` "Incorrect redirect_uri".
    TokenRedirectMismatch,
    /// The authorization endpoint sends the browser back with `error=access_denied`.
    AuthorizeDenied,
    /// The discovery document announces another issuer.
    DiscoveryIssuer,
    /// The discovery endpoint answers 500.
    DiscoveryDown,
    /// The provider's clock is this many seconds off: token times and the `Date` header move.
    ClockOffset {
        seconds: i64,
    },
}

/// What the mock has seen, for assertions.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Seen {
    pub discovery_requests: u64,
    pub jwks_requests: u64,
    pub authorize_requests: u64,
    pub token_requests: u64,
    pub logout_requests: u64,
    /// The `scope` of the last authorization request.
    pub last_scope: Option<String>,
    /// The `redirect_uri` of the last authorization request.
    pub last_redirect_uri: Option<String>,
    pub last_code_challenge_method: Option<String>,
    /// How the client authenticated at the last token request: `basic`, `post`, or `none`.
    pub last_client_auth: Option<String>,
    pub last_logout_client_id: Option<String>,
    pub last_logout_redirect: Option<String>,
}

struct Pending {
    user: MockUser,
    nonce: String,
    challenge: String,
    redirect_uri: String,
    issued: u64,
}

struct Inner {
    options: IdpOptions,
    base: String,
    key: SigningKey,
    other_key: SigningKey,
    fault: Fault,
    codes: HashMap<String, Pending>,
    seen: Seen,
    next_kid: u32,
}

type Shared = Arc<Mutex<Inner>>;

/// A running mock provider.
pub struct MockIdp {
    pub addr: SocketAddr,
    inner: Shared,
    task: JoinHandle<()>,
}

impl Drop for MockIdp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn random(n: usize) -> String {
    use ring::rand::SecureRandom as _;
    let mut bytes = vec![0u8; n];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .expect("random");
    URL_SAFE_NO_PAD.encode(bytes)
}

impl MockIdp {
    /// Starts the mock on `listen` (port 0 picks a free one). \`public_host\` is how the browser
    /// and the application reach it (the issuer is `http://<public_host>:<port>`); `None` uses
    /// the bound address.
    pub async fn start(
        listen: SocketAddr,
        public_host: Option<&str>,
        options: IdpOptions,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(listen).await?;
        let addr = listener.local_addr()?;
        let host = public_host.map_or_else(|| addr.ip().to_string(), str::to_owned);
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let base = format!("http://{host}:{}", addr.port());
        let inner = Arc::new(Mutex::new(Inner {
            key: SigningKey::new("mock-key-1", options.alg),
            other_key: SigningKey::new("mock-key-1", options.alg),
            options,
            base,
            fault: Fault::None,
            codes: HashMap::new(),
            seen: Seen::default(),
            next_kid: 2,
        }));
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/logout", get(logout))
            .route("/__control", post(control))
            .route("/__rotate", post(rotate))
            .route("/__seen", get(seen))
            .with_state(inner.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { addr, inner, task })
    }

    /// The issuer, which is also the base address of every endpoint.
    pub fn issuer(&self) -> String {
        self.inner.lock().unwrap().base.clone()
    }

    pub fn set_fault(&self, fault: Fault) {
        self.inner.lock().unwrap().fault = fault;
    }

    /// Replaces the signing key (a new `kid`); the key set then holds only the new key.
    pub fn rotate_key(&self) {
        let mut inner = self.inner.lock().unwrap();
        rotate_locked(&mut inner);
    }

    pub fn seen(&self) -> Seen {
        self.inner.lock().unwrap().seen.clone()
    }

    /// Issues an authorization code as the authorization endpoint would, for a test that drives
    /// the token endpoint without a browser. Returns the code.
    pub fn issue_code(
        &self,
        user: &str,
        nonce: &str,
        challenge: &str,
        redirect_uri: &str,
    ) -> String {
        let mut inner = self.inner.lock().unwrap();
        let user = inner
            .options
            .users
            .iter()
            .find(|u| u.name == user)
            .cloned()
            .expect("unknown mock user");
        let code = random(24);
        inner.codes.insert(
            code.clone(),
            Pending {
                user,
                nonce: nonce.to_owned(),
                challenge: challenge.to_owned(),
                redirect_uri: redirect_uri.to_owned(),
                issued: now(),
            },
        );
        code
    }
}

fn rotate_locked(inner: &mut Inner) {
    let kid = format!("mock-key-{}", inner.next_kid);
    inner.next_kid += 1;
    inner.key = SigningKey::new(&kid, inner.options.alg);
}

async fn discovery(State(inner): State<Shared>) -> Response {
    let mut inner = inner.lock().unwrap();
    inner.seen.discovery_requests += 1;
    if inner.fault == Fault::DiscoveryDown {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let base = inner.base.clone();
    let issuer = if inner.fault == Fault::DiscoveryIssuer {
        "https://other-issuer.example.com".to_owned()
    } else {
        base.clone()
    };
    let mut doc = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "jwks_uri": format!("{base}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": [inner.options.alg.name()],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
    });
    if inner.options.end_session {
        doc["end_session_endpoint"] = json!(format!("{base}/logout"));
    }
    axum::Json(doc).into_response()
}

async fn jwks(State(inner): State<Shared>) -> Response {
    let mut inner = inner.lock().unwrap();
    inner.seen.jwks_requests += 1;
    axum::Json(json!({ "keys": [inner.key.jwk()] })).into_response()
}

fn bad(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, format!("Mock IdP: {msg}")).into_response()
}

async fn authorize(
    State(inner): State<Shared>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let mut inner = inner.lock().unwrap();
    inner.seen.authorize_requests += 1;
    inner.seen.last_scope = q.get("scope").cloned();
    inner.seen.last_redirect_uri = q.get("redirect_uri").cloned();
    inner.seen.last_code_challenge_method = q.get("code_challenge_method").cloned();
    if q.get("client_id") != Some(&inner.options.client_id) {
        return bad("unknown client_id");
    }
    let Some(redirect_uri) = q.get("redirect_uri") else {
        return bad("missing redirect_uri");
    };
    if !inner.options.redirect_uris.is_empty()
        && !inner.options.redirect_uris.contains(redirect_uri)
    {
        return bad("Invalid parameter: redirect_uri");
    }
    if q.get("response_type").map(String::as_str) != Some("code") {
        return bad("response_type must be code");
    }
    if q.get("code_challenge_method").map(String::as_str) != Some("S256")
        || q.get("code_challenge").is_none_or(String::is_empty)
    {
        return bad("PKCE with S256 is required");
    }
    if !q
        .get("scope")
        .is_some_and(|s| s.split(' ').any(|x| x == "openid"))
    {
        return bad("scope must contain openid");
    }
    let (Some(state), Some(nonce)) = (q.get("state"), q.get("nonce")) else {
        return bad("state and nonce are required");
    };
    let mut back = url::Url::parse(redirect_uri).expect("redirect_uri");
    if inner.fault == Fault::AuthorizeDenied {
        back.query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("state", state);
        return Redirect::to(back.as_str()).into_response();
    }
    let name = q
        .get("login_hint")
        .cloned()
        .unwrap_or_else(|| inner.options.default_user.clone());
    let Some(user) = inner.options.users.iter().find(|u| u.name == name).cloned() else {
        return bad("unknown user");
    };
    let code = random(24);
    inner.codes.insert(
        code.clone(),
        Pending {
            user,
            nonce: nonce.clone(),
            challenge: q["code_challenge"].clone(),
            redirect_uri: redirect_uri.clone(),
            issued: now(),
        },
    );
    back.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", state);
    Redirect::to(back.as_str()).into_response()
}

fn json_error(status: StatusCode, error: &str, description: &str) -> Response {
    (
        status,
        axum::Json(json!({"error": error, "error_description": description})),
    )
        .into_response()
}

async fn token(State(inner): State<Shared>, headers: HeaderMap, body: String) -> Response {
    let mut inner = inner.lock().unwrap();
    inner.seen.token_requests += 1;
    let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    // Client authentication.
    let mut method = "none";
    let mut presented: Option<(String, String)> = None;
    if let Some(basic) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        && let Ok(raw) = STANDARD.decode(basic)
        && let Ok(text) = String::from_utf8(raw)
        && let Some((id, secret)) = text.split_once(':')
    {
        let decode = |s: &str| {
            url::form_urlencoded::parse(s.as_bytes())
                .next()
                .map(|(k, _)| k.into_owned())
                .unwrap_or_default()
        };
        method = "basic";
        presented = Some((decode(id), decode(secret)));
    } else if let Some(secret) = form.get("client_secret") {
        method = "post";
        presented = Some((
            form.get("client_id").cloned().unwrap_or_default(),
            secret.clone(),
        ));
    }
    inner.seen.last_client_auth = Some(method.to_owned());
    if let Some(expected) = inner.options.client_secret.clone() {
        let ok = presented
            .as_ref()
            .is_some_and(|(id, secret)| *id == inner.options.client_id && *secret == expected);
        if !ok {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "invalid_client",
                "Invalid client credentials",
            );
        }
    } else if presented.is_none() && form.get("client_id") != Some(&inner.options.client_id) {
        return json_error(StatusCode::UNAUTHORIZED, "invalid_client", "Invalid client");
    }
    if form.get("grant_type").map(String::as_str) != Some("authorization_code") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "grant_type",
        );
    }
    match inner.fault {
        Fault::TokenInvalidGrant => {
            return json_error(StatusCode::BAD_REQUEST, "invalid_grant", "Code not valid");
        }
        Fault::TokenRedirectMismatch => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                "Incorrect redirect_uri",
            );
        }
        _ => {}
    }
    let Some(pending) = form.get("code").and_then(|c| inner.codes.remove(c)) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid_grant", "Code not valid");
    };
    if now() > pending.issued + 60 {
        return json_error(StatusCode::BAD_REQUEST, "invalid_grant", "Code expired");
    }
    if form.get("redirect_uri") != Some(&pending.redirect_uri) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "Incorrect redirect_uri",
        );
    }
    let verifier = form.get("code_verifier").map_or("", String::as_str);
    let challenge = URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    if challenge != pending.challenge {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "PKCE verification failed",
        );
    }

    let offset = match inner.fault {
        Fault::ClockOffset { seconds } => seconds,
        _ => 0,
    };
    let at = now().saturating_add_signed(offset);
    let mut claims = json!({
        "iss": inner.base,
        "sub": format!("sub-{}", pending.user.name),
        "aud": inner.options.client_id,
        "azp": inner.options.client_id,
        "exp": at + 300,
        "iat": at,
        "auth_time": at,
        "nonce": pending.nonce,
        "preferred_username": pending.user.name,
        "email": pending.user.email,
    });
    if let Some(groups) = &pending.user.groups {
        claims["groups"] = json!(groups);
    }
    match inner.fault {
        Fault::WrongIssuer => claims["iss"] = json!("https://evil.example.com"),
        Fault::WrongAudience => {
            claims["aud"] = json!("another-client");
            claims["azp"] = json!("another-client");
        }
        Fault::WrongNonce => claims["nonce"] = json!("not-the-nonce"),
        Fault::Expired => claims["exp"] = json!(at.saturating_sub(3600)),
        Fault::NotYetValid => claims["nbf"] = json!(at + 3600),
        Fault::MissingSub => {
            claims.as_object_mut().unwrap().remove("sub");
        }
        Fault::NoGroups => {
            claims.as_object_mut().unwrap().remove("groups");
        }
        _ => {}
    }
    let id_token = sign_token(&inner, &claims);
    let mut response = if inner.fault == Fault::NoIdToken {
        axum::Json(json!({"access_token": random(16), "token_type": "Bearer", "expires_in": 300}))
            .into_response()
    } else {
        axum::Json(json!({
            "access_token": random(16),
            "token_type": "Bearer",
            "expires_in": 300,
            "id_token": id_token,
        }))
        .into_response()
    };
    // The date of this provider's clock (shifted by a clock fault), as a real server sends it.
    if offset != 0 {
        let date = http_date(at);
        response
            .headers_mut()
            .insert(header::DATE, HeaderValue::from_str(&date).expect("date"));
    }
    response
}

fn sign_token(inner: &Inner, claims: &Value) -> String {
    let enc = |v: &Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).expect("json"));
    let alg = match inner.fault {
        Fault::AlgNone => "none",
        Fault::Hs256 => "HS256",
        _ => inner.key.alg.name(),
    };
    let kid = if inner.fault == Fault::UnknownKid {
        "no-such-key".to_owned()
    } else {
        inner.key.kid.clone()
    };
    let header = json!({"alg": alg, "typ": "JWT", "kid": kid});
    let signing_input = format!("{}.{}", enc(&header), enc(claims));
    let signature = match inner.fault {
        Fault::AlgNone => Vec::new(),
        Fault::Hs256 => vec![7u8; 32],
        Fault::SignWithOtherKey => inner.other_key.sign(signing_input.as_bytes()),
        _ => inner.key.sign(signing_input.as_bytes()),
    };
    let mut token = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&signature));
    match inner.fault {
        Fault::TamperSignature => {
            let mut sig = signature.clone();
            let last = sig.len() - 1;
            sig[last] ^= 0x01;
            token = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig));
        }
        Fault::TamperPayload => {
            let mut altered = claims.clone();
            altered["sub"] = json!("sub-admin");
            altered["preferred_username"] = json!("admin");
            token = format!(
                "{}.{}.{}",
                enc(&header),
                enc(&altered),
                URL_SAFE_NO_PAD.encode(&signature)
            );
        }
        _ => {}
    }
    token
}

/// `Date` header form of unix seconds.
fn http_date(secs: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        DAYS[(days.rem_euclid(7)) as usize],
        MONTHS[(month - 1) as usize],
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

async fn logout(State(inner): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Response {
    let mut inner = inner.lock().unwrap();
    inner.seen.logout_requests += 1;
    inner.seen.last_logout_client_id = q.get("client_id").cloned();
    inner.seen.last_logout_redirect = q.get("post_logout_redirect_uri").cloned();
    match q.get("post_logout_redirect_uri") {
        Some(target) => Redirect::to(target).into_response(),
        None => "signed out".into_response(),
    }
}

async fn control(State(inner): State<Shared>, axum::Json(fault): axum::Json<Fault>) -> Response {
    inner.lock().unwrap().fault = fault;
    StatusCode::NO_CONTENT.into_response()
}

async fn rotate(State(inner): State<Shared>) -> Response {
    rotate_locked(&mut inner.lock().unwrap());
    StatusCode::NO_CONTENT.into_response()
}

async fn seen(State(inner): State<Shared>) -> Response {
    axum::Json(inner.lock().unwrap().seen.clone()).into_response()
}
