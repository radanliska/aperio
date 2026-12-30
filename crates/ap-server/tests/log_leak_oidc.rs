//! Nothing secret may reach the logs during a single sign-on: not the client secret, the
//! authorization code, the state, the nonce, the PKCE verifier, the ID token, or the cookies.
//! Its own test binary, as `log_leak.rs`: `tracing` caches the interest of a callsite.

mod common;
#[path = "support/oidc.rs"]
mod support;

use std::sync::{Arc, Mutex};

use ap_mockidp::Fault;
use axum::http::Method;
use support::{APP, location, set_cookie, start, value_of, visit_idp};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

#[tokio::test]
async fn no_log_line_contains_a_secret_of_the_sign_in() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let o = start("", "").await;
    let mut needles: Vec<String> = vec!["mock-client-secret".into()];
    // A good sign-in and a failed one (a token with a bad signature, which logs the failure).
    for fault in [Fault::None, Fault::TamperSignature] {
        o.idp.set_fault(fault);
        let r = o
            .harness
            .raw(Method::GET, "/api/auth/oidc/login", None, &[("host", APP)])
            .await;
        let flow = value_of(set_cookie(&r, "ap_oidc").unwrap()).to_owned();
        let authorize = url::Url::parse(&location(&r)).unwrap();
        for (k, v) in authorize.query_pairs() {
            if matches!(k.as_ref(), "state" | "nonce" | "code_challenge") {
                needles.push(v.into_owned());
            }
        }
        needles.push(flow.clone());
        let back = visit_idp(authorize.as_str(), None).await;
        let code = url::Url::parse(&format!("https://x{back}"))
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "code")
            .unwrap()
            .1
            .into_owned();
        needles.push(code);
        let cookie = format!("ap_oidc={flow}");
        let r = o
            .harness
            .raw(
                Method::GET,
                &back,
                None,
                &[("host", APP), ("cookie", cookie.as_str())],
            )
            .await;
        if let Some(session) = set_cookie(&r, "ap_session") {
            needles.push(value_of(session).to_owned());
        }
    }
    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("single sign-on failed"),
        "the capture saw no sign-in failure line: {logs}"
    );
    assert!(logs.contains("invalid_signature"));
    for needle in needles.iter().filter(|n| n.len() > 8) {
        assert!(
            !logs.contains(needle.as_str()),
            "a secret leaked into the logs: {needle}"
        );
    }
    // The ID token's own text: a JWT starts with the base64url of a JSON header.
    assert!(!logs.contains("eyJ"), "a token leaked into the logs");
}
