//! Integration tests against the dev glauth server (`docker compose -f docker/compose.yaml
//! up -d`): `ldap://localhost:3893`, users `alice` (OU admins) and `bob` (OU users), password
//! `secret`. Every test is skipped (and passes) when the server is not reachable.

use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use ap_auth::{AuthError, AuthProvider, Credentials, LdapProvider};
use ap_config::LdapConfig;

const URL: &str = "ldap://localhost:3893";

fn server_up() -> bool {
    let addrs: [SocketAddr; 2] = [
        "127.0.0.1:3893".parse().unwrap(),
        "[::1]:3893".parse().unwrap(),
    ];
    let up = addrs
        .iter()
        .any(|a| TcpStream::connect_timeout(a, Duration::from_millis(500)).is_ok());
    if !up {
        eprintln!("SKIPPED: glauth is not reachable on localhost:3893 (start the docker stack)");
    }
    up
}

fn provider(ou: &str) -> LdapProvider {
    LdapProvider::new(&LdapConfig {
        url: URL.into(),
        user_dn_template: format!("cn={{username}},ou={ou},dc=example,dc=com"),
        ca_file: String::new(),
    })
    .unwrap()
}

fn creds(username: &str, password: &str) -> Credentials {
    Credentials {
        username: username.into(),
        password: password.into(),
    }
}

#[tokio::test]
async fn good_password_authenticates() {
    if !server_up() {
        return;
    }
    let identity = provider("admins")
        .authenticate(&creds("alice", "secret"))
        .await
        .unwrap();
    assert_eq!(identity.username, "alice");
    assert!(identity.groups.is_empty());
    let identity = provider("users")
        .authenticate(&creds("bob", "secret"))
        .await
        .unwrap();
    assert_eq!(identity.username, "bob");
}

#[tokio::test]
async fn wrong_password_is_invalid_credentials() {
    if !server_up() {
        return;
    }
    let err = provider("admins")
        .authenticate(&creds("alice", "wrong"))
        .await
        .unwrap_err();
    assert!(matches!(err, AuthError::InvalidCredentials), "{err:?}");
}

#[tokio::test]
async fn unknown_user_is_invalid_credentials() {
    if !server_up() {
        return;
    }
    let err = provider("admins")
        .authenticate(&creds("nobody", "secret"))
        .await
        .unwrap_err();
    assert!(matches!(err, AuthError::InvalidCredentials), "{err:?}");
    // A real user under the wrong OU does not exist there either.
    let err = provider("users")
        .authenticate(&creds("alice", "secret"))
        .await
        .unwrap_err();
    assert!(matches!(err, AuthError::InvalidCredentials), "{err:?}");
}

#[tokio::test]
async fn empty_password_is_rejected() {
    if !server_up() {
        return;
    }
    let err = provider("admins")
        .authenticate(&creds("alice", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, AuthError::InvalidCredentials), "{err:?}");
    let err = provider("admins")
        .authenticate(&creds("", "secret"))
        .await
        .unwrap_err();
    assert!(matches!(err, AuthError::InvalidCredentials), "{err:?}");
}

#[tokio::test]
async fn injection_style_usernames_fail() {
    if !server_up() {
        return;
    }
    let p = provider("admins");
    for username in [
        "alice,ou=admins",
        "*)(uid=*",
        "alice)(|(cn=*",
        "alice,ou=admins,dc=example,dc=com\u{0}",
        "*",
        "alice\\",
        "#alice",
        " alice",
    ] {
        let err = p
            .authenticate(&creds(username, "secret"))
            .await
            .unwrap_err();
        assert!(
            matches!(err, AuthError::InvalidCredentials),
            "{username:?} -> {err:?}"
        );
    }
}
