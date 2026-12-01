//! Startup validation: bad files and patterns fail fast with a clear message.

mod common;

use std::sync::Arc;

use ap_config::Config;
use ap_server::devauth::DevAuthProvider;
use ap_server::secret::MasterKey;
use ap_server::{AppState, StateOptions};

fn build(toml: &str) -> Result<AppState, ap_server::StartupError> {
    AppState::new(
        Config::from_toml(toml).expect("config"),
        Some(Arc::new(DevAuthProvider)),
        StateOptions {
            master_key: MasterKey::from_bytes(common::MASTER),
            secure_cookies: true,
        },
    )
}

#[test]
fn empty_config_starts() {
    assert!(build("").is_ok());
}

#[test]
fn unreadable_or_invalid_ca_bundles_fail_startup() {
    let err = build("[[ca_bundles]]\nname = \"corp\"\nfile = \"/nonexistent/ca.pem\"")
        .err()
        .expect("must fail");
    assert!(err.to_string().contains("corp"), "{err}");

    let dir = tempfile::tempdir().unwrap();
    let pem = dir.path().join("garbage.pem");
    std::fs::write(&pem, "this is not a certificate").unwrap();
    let err = build(&format!(
        "[[ca_bundles]]\nname = \"corp\"\nfile = \"{}\"",
        pem.display()
    ))
    .err()
    .expect("must fail");
    assert!(err.to_string().contains("CA bundle"), "{err}");
}

#[test]
fn unreadable_cluster_ca_file_fails_startup() {
    let err = build(
        "[[clusters]]\nid = \"a\"\nname = \"A\"\nurl = \"https://a:9200\"\nca_file = \"/nonexistent/ca.pem\"",
    )
    .err()
    .expect("must fail");
    assert!(err.to_string().contains("ca_file"), "{err}");
}

#[test]
fn invalid_cluster_url_and_allowlist_fail_startup() {
    assert!(build("[[clusters]]\nid = \"a\"\nname = \"A\"\nurl = \"not a url\"").is_err());
    assert!(build("[safeguards]\ncustom_url_allowlist = [\"10.0.0.0/99\"]").is_err());
}

#[test]
fn the_example_config_parses() {
    let text = include_str!("../../../config/aperio.example.toml");
    let config = Config::from_toml(text).expect("example config");
    assert_eq!(config.clusters.len(), 1);
    assert_eq!(config.ca_bundles.len(), 1);
    // The example starts with the simple setup: no application login, an account typed per cluster.
    // The LDAP blocks in it are commented examples.
    assert!(config.auth.ldap.is_none());
    assert_eq!(config.auth.provider_name(), "none");
}
