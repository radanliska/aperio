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

/// Every `# --- example: NAME ---` ... `# --- end ---` block of the example file, uncommented.
fn example_blocks() -> Vec<(String, String)> {
    let text = include_str!("../../../config/aperio.example.toml");
    let mut blocks = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some(name) = line
            .strip_prefix("# --- example: ")
            .and_then(|l| l.strip_suffix(" ---"))
        {
            current = Some((name.to_owned(), String::new()));
        } else if line == "# --- end ---" {
            blocks.extend(current.take());
        } else if let Some((_, body)) = current.as_mut() {
            body.push_str(
                line.strip_prefix("# ")
                    .unwrap_or(line.trim_start_matches('#')),
            );
            body.push('\n');
        }
    }
    blocks
}

#[test]
fn the_commented_example_blocks_are_valid_configuration() {
    let blocks = example_blocks();
    let names: Vec<&str> = blocks.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "own TLS",
            "behind a reverse proxy that terminates TLS",
            "oidc login",
            "proxy login",
            "local accounts",
            "client certificate"
        ]
    );
    for (name, body) in &blocks {
        let config = Config::from_toml(body).unwrap_or_else(|e| panic!("{name}: {e}\n{body}"));
        match name.as_str() {
            "own TLS" => assert!(config.server.tls_enabled(), "{name}"),
            "oidc login" => assert_eq!(config.auth.provider_name(), "oidc", "{name}"),
            "proxy login" => assert_eq!(config.auth.provider_name(), "proxy", "{name}"),
            "local accounts" => {
                assert_eq!(config.auth.provider_name(), "local", "{name}");
                // The hash in the example is a real Argon2id hash of the documented password.
                let local = config.auth.local.as_ref().expect("local");
                ap_auth::LocalProvider::new(local).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            "client certificate" => assert!(!config.clusters[0].client_cert_file.is_empty()),
            _ => {}
        }
    }
}
