//! End to end with the dev docker stack: real LDAP login (glauth) -> session -> summary from a
//! real Elasticsearch whose LDAP realm maps `alice` to the superuser role. Skipped (passes)
//! when the stack is not reachable or not configured (`docker/setup.sh`).

mod common;

use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use ap_api::{IndexWindow, Summary};
use ap_auth::LdapProvider;
use ap_config::LdapConfig;
use axum::http::StatusCode;
use common::{Harness, state_with};

fn reachable(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().expect("addr"),
        Duration::from_millis(500),
    )
    .is_ok()
}

async fn check(es_port: u16, major: &str) {
    if !reachable(3893) || !reachable(es_port) {
        eprintln!("SKIPPED: glauth (3893) and/or Elasticsearch ({es_port}) not reachable");
        return;
    }
    let ldap = LdapProvider::new(&LdapConfig {
        url: "ldap://localhost:3893".into(),
        user_dn_template: "cn={username},ou=admins,dc=example,dc=com".into(),
        ca_file: String::new(),
    })
    .expect("ldap provider");
    let config = ap_config::Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"Real ES\"\nurl = \"https://localhost:{es_port}\"\ninsecure = true\n"
    ))
    .expect("config");
    let mut h = Harness::new(state_with(config, Arc::new(ldap)));

    // Wrong LDAP password: 401, no cookie.
    let bad = h.try_login("alice", "not-the-password").await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
    assert!(bad.set_cookies().is_empty());

    h.login("alice", "secret").await;
    let me = h.get("/api/auth/me").await;
    assert_eq!(me.value()["username"], "alice");

    let r = h.get("/api/c/es/summary").await;
    if r.status == StatusCode::UNAUTHORIZED || r.status == StatusCode::FORBIDDEN {
        eprintln!(
            "SKIPPED: Elasticsearch on {es_port} does not accept alice (run docker/setup.sh; a ReadonlyREST stack has no LDAP realm)"
        );
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let summary: Summary = r.json();
    assert!(
        summary.es_version.starts_with(major),
        "{}",
        summary.es_version
    );
    assert!(summary.insecure);
    assert!(summary.counts.nodes >= 1);
    let w: IndexWindow = h.get("/api/c/es/indices?limit=5").await.json();
    assert_eq!(w.total, summary.counts.indices);
    eprintln!(
        "LDAP login -> ES {} {:?}: {} indices, {} shards, {} nodes",
        summary.es_version,
        summary.cluster_name,
        summary.counts.indices,
        summary.counts.shards,
        summary.counts.nodes
    );
}

#[tokio::test]
async fn ldap_login_to_real_es8() {
    check(9201, "8.").await;
}

#[tokio::test]
async fn ldap_login_to_real_es9() {
    check(9202, "9.").await;
}
