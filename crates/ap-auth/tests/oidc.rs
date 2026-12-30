//! The OpenID Connect flow against the mock identity provider (`ap-mockidp`): the whole
//! authorization code flow with PKCE, and every way it must refuse.

use std::net::SocketAddr;

use ap_auth::oidc::{CallbackParams, Completed, OidcProvider, Origin};
use ap_auth::session::unix_now;
use ap_auth::{OidcError, OidcErrorCode, SessionKey};
use ap_config::OidcConfig;
use ap_mockidp::{Fault, IdpOptions, MockIdp, SigAlg};

const SECRET: &str = "mock-client-secret";
const ORIGIN: Origin<'static> = Origin {
    scheme: "http",
    host: "localhost:9100",
};

fn key() -> SessionKey {
    SessionKey::from_bytes([9; 32])
}

async fn idp_with(options: IdpOptions) -> MockIdp {
    MockIdp::start(SocketAddr::from(([127, 0, 0, 1], 0)), None, options)
        .await
        .unwrap()
}

async fn idp() -> MockIdp {
    idp_with(IdpOptions::default()).await
}

fn config(idp: &MockIdp) -> OidcConfig {
    OidcConfig {
        issuer: idp.issuer(),
        client_id: "aperio".into(),
        client_secret_file: None,
        client_secret: Some(SECRET.into()),
        ..OidcConfig::default()
    }
}

fn provider_for(config: &OidcConfig) -> OidcProvider {
    OidcProvider::new_with_env(config, "/", &key(), None).unwrap()
}

/// What a browser does between the two halves of a sign-in: open the authorization URL, receive
/// the redirect back to the application, and read the query of that redirect.
async fn browser(authorize_url: &str, login_hint: Option<&str>) -> CallbackParams {
    let mut url = url::Url::parse(authorize_url).unwrap();
    if let Some(user) = login_hint {
        url.query_pairs_mut().append_pair("login_hint", user);
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let response = http.get(url).send().await.unwrap();
    assert_eq!(
        response.status(),
        303,
        "the mock redirects the browser back"
    );
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    let back = url::Url::parse(&location).unwrap();
    let get = |name: &str| {
        back.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    CallbackParams {
        code: get("code"),
        state: get("state"),
        error: get("error"),
        error_description: get("error_description"),
    }
}

async fn sign_in_as(provider: &OidcProvider, user: Option<&str>) -> Result<Completed, OidcError> {
    let urls = provider.resolve_urls(Some(ORIGIN)).unwrap();
    let begin = provider
        .begin(urls, Some("#/c/prod/indices"), unix_now())
        .await?;
    let params = browser(&begin.authorize_url, user).await;
    provider
        .complete(&params, Some(&begin.cookie_value), unix_now())
        .await
}

async fn sign_in(provider: &OidcProvider) -> Result<Completed, OidcError> {
    sign_in_as(provider, None).await
}

fn code_of<T: std::fmt::Debug>(result: Result<T, OidcError>) -> OidcErrorCode {
    result.unwrap_err().code
}

#[tokio::test]
async fn the_flow_works_for_every_signature_algorithm() {
    for alg in SigAlg::ALL {
        let idp = idp_with(IdpOptions {
            alg,
            ..IdpOptions::default()
        })
        .await;
        let provider = provider_for(&config(&idp));
        let done = sign_in(&provider)
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", alg.name()));
        assert_eq!(done.identity.username, "alice", "{}", alg.name());
        assert_eq!(done.next.as_deref(), Some("#/c/prod/indices"));
        assert_eq!(done.app_url, "http://localhost:9100");
    }
}

#[tokio::test]
async fn the_authorization_request_carries_pkce_state_nonce_and_the_scopes() {
    let idp = idp().await;
    let mut cfg = config(&idp);
    cfg.groups_claim = Some("groups".into());
    let provider = provider_for(&cfg);
    let urls = provider.resolve_urls(Some(ORIGIN)).unwrap();
    let begin = provider.begin(urls, None, unix_now()).await.unwrap();
    let url = url::Url::parse(&begin.authorize_url).unwrap();
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], "aperio");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["code_challenge"].len(), 43);
    assert!(q["state"].len() >= 43 && q["nonce"].len() >= 43);
    assert_ne!(q["state"], q["nonce"]);
    assert_eq!(q["scope"], "openid profile email groups");
    assert_eq!(
        q["redirect_uri"],
        "http://localhost:9100/api/auth/oidc/callback"
    );
    // Nothing secret in the URL, nothing readable in the cookie.
    assert!(!begin.authorize_url.contains(SECRET));
    assert!(!begin.cookie_value.contains(&q["nonce"]));
    assert_eq!(begin.urls.cookie_path, "/api/auth/oidc/");
    // Two sign-ins never share state.
    let again = provider
        .begin(
            provider.resolve_urls(Some(ORIGIN)).unwrap(),
            None,
            unix_now(),
        )
        .await
        .unwrap();
    assert_ne!(again.cookie_value, begin.cookie_value);
}

#[tokio::test]
async fn every_refusal_has_its_code() {
    let cases = [
        (Fault::TamperSignature, OidcErrorCode::InvalidSignature),
        (Fault::TamperPayload, OidcErrorCode::InvalidSignature),
        (Fault::SignWithOtherKey, OidcErrorCode::InvalidSignature),
        (Fault::UnknownKid, OidcErrorCode::InvalidSignature),
        (Fault::WrongIssuer, OidcErrorCode::IssuerMismatch),
        (Fault::WrongAudience, OidcErrorCode::AudienceMismatch),
        (Fault::WrongNonce, OidcErrorCode::NonceMismatch),
        (Fault::Expired, OidcErrorCode::ExpiredToken),
        (Fault::NotYetValid, OidcErrorCode::ClockSkew),
        (Fault::MissingSub, OidcErrorCode::InvalidToken),
        (Fault::AlgNone, OidcErrorCode::InvalidToken),
        (Fault::Hs256, OidcErrorCode::InvalidToken),
        (Fault::NoIdToken, OidcErrorCode::TokenExchangeFailed),
        (Fault::TokenInvalidGrant, OidcErrorCode::TokenExchangeFailed),
        (
            Fault::TokenRedirectMismatch,
            OidcErrorCode::RedirectUriMismatch,
        ),
        (
            Fault::ClockOffset { seconds: 600 },
            OidcErrorCode::ClockSkew,
        ),
        (
            Fault::ClockOffset { seconds: -900 },
            OidcErrorCode::ClockSkew,
        ),
    ];
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    sign_in(&provider).await.unwrap();
    for (fault, expected) in cases {
        idp.set_fault(fault.clone());
        let got = code_of(sign_in(&provider).await);
        assert_eq!(got, expected, "{fault:?}");
    }
    idp.set_fault(Fault::None);
    sign_in(&provider).await.unwrap();
}

#[tokio::test]
async fn a_denied_sign_in_comes_back_as_access_denied() {
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    idp.set_fault(Fault::AuthorizeDenied);
    assert_eq!(
        code_of(sign_in(&provider).await),
        OidcErrorCode::AccessDenied
    );
}

#[tokio::test]
async fn state_and_cookie_problems_are_state_mismatches() {
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    let urls = || provider.resolve_urls(Some(ORIGIN)).unwrap();
    let begin = provider.begin(urls(), None, unix_now()).await.unwrap();
    let params = browser(&begin.authorize_url, None).await;

    // No cookie at all (another browser, cookies blocked).
    assert_eq!(
        code_of(provider.complete(&params, None, unix_now()).await),
        OidcErrorCode::StateMismatch
    );
    // A cookie of another sign-in: its state differs from the one in the URL.
    let other = provider.begin(urls(), None, unix_now()).await.unwrap();
    assert_eq!(
        code_of(
            provider
                .complete(&params, Some(&other.cookie_value), unix_now())
                .await
        ),
        OidcErrorCode::StateMismatch
    );
    // The right cookie but a forged state parameter.
    let forged = CallbackParams {
        state: Some("forged".into()),
        ..CallbackParams {
            code: params.code.clone(),
            ..CallbackParams::default()
        }
    };
    assert_eq!(
        code_of(
            provider
                .complete(&forged, Some(&begin.cookie_value), unix_now())
                .await
        ),
        OidcErrorCode::StateMismatch
    );
    let missing = CallbackParams {
        code: params.code.clone(),
        ..CallbackParams::default()
    };
    assert_eq!(
        code_of(
            provider
                .complete(&missing, Some(&begin.cookie_value), unix_now())
                .await
        ),
        OidcErrorCode::StateMismatch
    );
    // A cookie that was tampered with, or made with another server key.
    assert_eq!(
        code_of(
            provider
                .complete(&params, Some("not-a-cookie"), unix_now())
                .await
        ),
        OidcErrorCode::StateMismatch
    );
    let foreign =
        OidcProvider::new_with_env(&config(&idp), "/", &SessionKey::from_bytes([1; 32]), None)
            .unwrap();
    let foreign_begin = foreign.begin(urls(), None, unix_now()).await.unwrap();
    assert_eq!(
        code_of(
            provider
                .complete(&params, Some(&foreign_begin.cookie_value), unix_now())
                .await
        ),
        OidcErrorCode::StateMismatch
    );
    // Too old: the sign-in took longer than ten minutes.
    assert_eq!(
        code_of(
            provider
                .complete(&params, Some(&begin.cookie_value), unix_now() + 700)
                .await
        ),
        OidcErrorCode::StateMismatch
    );
    // And the untouched pair still works (the failed attempts did not use the code up).
    provider
        .complete(&params, Some(&begin.cookie_value), unix_now())
        .await
        .unwrap();
}

#[tokio::test]
async fn an_authorization_code_works_once() {
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    let urls = provider.resolve_urls(Some(ORIGIN)).unwrap();
    let begin = provider.begin(urls, None, unix_now()).await.unwrap();
    let params = browser(&begin.authorize_url, None).await;
    provider
        .complete(&params, Some(&begin.cookie_value), unix_now())
        .await
        .unwrap();
    assert_eq!(
        code_of(
            provider
                .complete(&params, Some(&begin.cookie_value), unix_now())
                .await
        ),
        OidcErrorCode::TokenExchangeFailed
    );
}

#[tokio::test]
async fn a_callback_without_a_code_is_refused() {
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    let urls = provider.resolve_urls(Some(ORIGIN)).unwrap();
    let begin = provider.begin(urls, None, unix_now()).await.unwrap();
    let params = browser(&begin.authorize_url, None).await;
    let no_code = CallbackParams {
        state: params.state.clone(),
        ..CallbackParams::default()
    };
    assert_eq!(
        code_of(
            provider
                .complete(&no_code, Some(&begin.cookie_value), unix_now())
                .await
        ),
        OidcErrorCode::BadCallback
    );
    let idp_error = CallbackParams {
        state: params.state,
        error: Some("server_error".into()),
        error_description: Some("secret detail".into()),
        ..CallbackParams::default()
    };
    let e = provider
        .complete(&idp_error, Some(&begin.cookie_value), unix_now())
        .await
        .unwrap_err();
    assert_eq!(e.code, OidcErrorCode::IdpError);
    assert!(!e.to_string().contains("secret detail"));
}

#[tokio::test]
async fn username_and_group_claims() {
    let idp = idp().await;
    // The default order: preferred_username first.
    let provider = provider_for(&config(&idp));
    assert_eq!(sign_in(&provider).await.unwrap().identity.username, "alice");
    // An explicit claim is used as it is.
    let mut cfg = config(&idp);
    cfg.username_claim = Some("email".into());
    let provider = provider_for(&cfg);
    assert_eq!(
        sign_in(&provider).await.unwrap().identity.username,
        "alice@example.com"
    );
    // An explicit claim that the token lacks does not fall back to another one.
    cfg.username_claim = Some("upn".into());
    assert_eq!(
        code_of(sign_in(&provider_for(&cfg)).await),
        OidcErrorCode::MissingUsernameClaim
    );
    // Groups are read when the claim is named, and only enforced with allowed_groups.
    let mut cfg = config(&idp);
    cfg.groups_claim = Some("groups".into());
    let done = sign_in_as(&provider_for(&cfg), Some("bob")).await.unwrap();
    assert_eq!(done.identity.groups, ["other"]);
    cfg.allowed_groups = vec!["aperio-admins".into()];
    let provider = provider_for(&cfg);
    assert_eq!(
        sign_in_as(&provider, Some("alice"))
            .await
            .unwrap()
            .identity
            .username,
        "alice"
    );
    assert_eq!(
        code_of(sign_in_as(&provider, Some("bob")).await),
        OidcErrorCode::NotInAllowedGroups
    );
    // A token without the claim (Keycloak leaves it out for a user without groups) is a refusal,
    // not a configuration error.
    idp.set_fault(Fault::NoGroups);
    assert_eq!(
        code_of(sign_in_as(&provider, Some("alice")).await),
        OidcErrorCode::NotInAllowedGroups
    );
}

#[tokio::test]
async fn a_rotated_signing_key_is_picked_up_but_not_more_than_every_30_seconds() {
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    sign_in(&provider).await.unwrap();
    assert_eq!(idp.seen().jwks_requests, 1);
    // The provider rotates its key: the next token has a kid the cached set lacks, the set is
    // fetched again and the sign-in works.
    idp.rotate_key();
    sign_in(&provider).await.unwrap();
    assert_eq!(idp.seen().jwks_requests, 2);
    // Tokens under an unknown kid right after that do not cause another fetch.
    idp.set_fault(Fault::UnknownKid);
    for _ in 0..3 {
        assert_eq!(
            code_of(sign_in(&provider).await),
            OidcErrorCode::InvalidSignature
        );
    }
    assert_eq!(idp.seen().jwks_requests, 2);
}

#[tokio::test]
async fn client_authentication_methods_and_secret_sources() {
    let idp = idp().await;
    // Basic is the default.
    sign_in(&provider_for(&config(&idp))).await.unwrap();
    assert_eq!(idp.seen().last_client_auth.as_deref(), Some("basic"));
    let mut cfg = config(&idp);
    cfg.client_auth = ap_config::OidcClientAuth::Post;
    sign_in(&provider_for(&cfg)).await.unwrap();
    assert_eq!(idp.seen().last_client_auth.as_deref(), Some("post"));

    // A wrong secret is refused by the provider.
    let mut cfg = config(&idp);
    cfg.client_secret = Some("wrong".into());
    assert_eq!(
        code_of(sign_in(&provider_for(&cfg)).await),
        OidcErrorCode::TokenExchangeFailed
    );
    // The environment wins over the file, the file over the key.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secret");
    std::fs::write(&file, format!("  {SECRET}\n")).unwrap();
    let mut cfg = config(&idp);
    cfg.client_secret = Some("wrong".into());
    cfg.client_secret_file = Some(file.display().to_string());
    sign_in(&provider_for(&cfg)).await.unwrap();
    let env = OidcProvider::new_with_env(&cfg, "/", &key(), Some(SECRET)).unwrap();
    sign_in(&env).await.unwrap();
    cfg.client_secret_file = Some(dir.path().join("missing").display().to_string());
    assert!(OidcProvider::new_with_env(&cfg, "/", &key(), None).is_err());
    std::fs::write(&file, "\n").unwrap();
    cfg.client_secret_file = Some(file.display().to_string());
    assert!(OidcProvider::new_with_env(&cfg, "/", &key(), None).is_err());
    let wrong_env = OidcProvider::new_with_env(&cfg, "/", &key(), Some("wrong"));
    assert_eq!(
        code_of(sign_in(&wrong_env.unwrap()).await),
        OidcErrorCode::TokenExchangeFailed
    );

    // A public client sends no secret.
    let public = idp_with(IdpOptions {
        client_secret: None,
        ..IdpOptions::default()
    })
    .await;
    let mut cfg = config(&public);
    cfg.client_secret = None;
    sign_in(&provider_for(&cfg)).await.unwrap();
    assert_eq!(public.seen().last_client_auth.as_deref(), Some("none"));
}

#[tokio::test]
async fn the_secret_is_never_printed() {
    let idp = idp().await;
    let mut cfg = config(&idp);
    cfg.client_secret = Some("very-secret-value".into());
    let provider = provider_for(&cfg);
    assert!(!format!("{provider:?}").contains("very-secret-value"));
    assert!(!format!("{cfg:?}").contains("very-secret-value"));
}

#[tokio::test]
async fn discovery_problems() {
    let idp = idp().await;
    idp.set_fault(Fault::DiscoveryDown);
    let provider = provider_for(&config(&idp));
    assert_eq!(
        code_of(sign_in(&provider).await),
        OidcErrorCode::DiscoveryFailed
    );
    assert_eq!(
        code_of(provider.check().await.map(|_| ())),
        OidcErrorCode::DiscoveryFailed
    );
    idp.set_fault(Fault::DiscoveryIssuer);
    assert_eq!(
        code_of(sign_in(&provider).await),
        OidcErrorCode::IssuerMismatch
    );
    // The configured issuer differs from what the provider announces.
    idp.set_fault(Fault::None);
    let mut cfg = config(&idp);
    cfg.issuer = format!("{}/", idp.issuer());
    assert_eq!(
        code_of(sign_in(&provider_for(&cfg)).await),
        OidcErrorCode::IssuerMismatch,
        "a trailing slash is a different issuer"
    );
    // The provider recovers: the next sign-in works (a failure is not cached).
    sign_in(&provider).await.unwrap();
    let report = provider.check().await.unwrap();
    assert_eq!(report.signing_keys, 1);
    assert!(report.end_session);
    assert_eq!(report.algorithms, ["ES256"]);
}

#[tokio::test]
async fn an_unreachable_provider_is_told_apart_from_a_tls_problem() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let cfg = OidcConfig {
        issuer: format!("http://127.0.0.1:{closed}"),
        client_id: "aperio".into(),
        ..OidcConfig::default()
    };
    let provider = provider_for(&cfg);
    assert_eq!(
        code_of(sign_in(&provider).await),
        OidcErrorCode::IdpUnreachable
    );

    // https against a server that speaks plain http: the handshake fails, which is a TLS problem
    // (an untrusted certificate fails in the same stage).
    let idp = idp().await;
    let cfg = OidcConfig {
        issuer: format!("https://127.0.0.1:{}", idp.addr.port()),
        client_id: "aperio".into(),
        ..OidcConfig::default()
    };
    assert_eq!(
        code_of(sign_in(&provider_for(&cfg)).await),
        OidcErrorCode::IdpUnreachableTls
    );
}

#[tokio::test]
async fn logout_redirect_follows_the_provider_and_the_setting() {
    let idp = idp().await;
    let mut cfg = config(&idp);
    assert!(
        provider_for(&cfg)
            .logout_url("https://a.example.com/aperio")
            .await
            .is_none()
    );
    cfg.logout_redirect = true;
    let url = provider_for(&cfg)
        .logout_url("https://a.example.com/aperio")
        .await
        .unwrap();
    let url = url::Url::parse(&url).unwrap();
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(url.path(), "/logout");
    assert_eq!(q["client_id"], "aperio");
    assert_eq!(
        q["post_logout_redirect_uri"],
        "https://a.example.com/aperio/"
    );
    assert!(!q.contains_key("id_token_hint"));
    let no_end = idp_with(IdpOptions {
        end_session: false,
        ..IdpOptions::default()
    })
    .await;
    let mut cfg = config(&no_end);
    cfg.logout_redirect = true;
    assert!(
        provider_for(&cfg)
            .logout_url("https://a.example.com")
            .await
            .is_none()
    );
}

#[tokio::test]
async fn the_public_address_comes_from_the_configuration_first() {
    let idp = idp().await;
    let mut cfg = config(&idp);
    cfg.external_url = Some("https://aperio.example.com/tools/aperio/".into());
    let urls = provider_for(&cfg).resolve_urls(Some(ORIGIN)).unwrap();
    assert_eq!(urls.app_url, "https://aperio.example.com/tools/aperio");
    assert_eq!(
        urls.redirect_uri,
        "https://aperio.example.com/tools/aperio/api/auth/oidc/callback"
    );
    assert_eq!(urls.cookie_path, "/tools/aperio/api/auth/oidc/");
    // Without it the request decides, with the base path of the server.
    let provider = OidcProvider::new_with_env(&config(&idp), "/aperio/", &key(), None).unwrap();
    let urls = provider
        .resolve_urls(Some(Origin {
            scheme: "https",
            host: "aperio.example.com",
        }))
        .unwrap();
    assert_eq!(
        urls.redirect_uri,
        "https://aperio.example.com/aperio/api/auth/oidc/callback"
    );
    assert_eq!(urls.cookie_path, "/aperio/api/auth/oidc/");
    for host in ["", "evil.com/x", "a@b", "a b", "a\r\nb", "x#y", "a?b"] {
        assert!(
            provider
                .resolve_urls(Some(Origin {
                    scheme: "https",
                    host
                }))
                .is_err(),
            "{host:?}"
        );
    }
    assert!(
        provider
            .resolve_urls(Some(Origin {
                scheme: "javascript",
                host: "x"
            }))
            .is_err()
    );
    assert!(provider.resolve_urls(None).is_err());
}

#[tokio::test]
async fn a_next_target_outside_the_app_is_dropped() {
    let idp = idp().await;
    let provider = provider_for(&config(&idp));
    for evil in ["https://evil.example", "//evil.example", "/x", "#/login"] {
        let urls = provider.resolve_urls(Some(ORIGIN)).unwrap();
        let begin = provider.begin(urls, Some(evil), unix_now()).await.unwrap();
        let params = browser(&begin.authorize_url, None).await;
        let done = provider
            .complete(&params, Some(&begin.cookie_value), unix_now())
            .await
            .unwrap();
        assert_eq!(done.next, None, "{evil}");
    }
}
