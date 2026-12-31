//! Local accounts (`auth.provider = "local"`, ARCHITECTURE chapter 4): users and Argon2id
//! password hashes in the config file.
//!
//! - Hashes are PHC strings made with `aperio hash-password` ([`hash_password`]); only Argon2id is
//!   accepted, and every hash is parsed at start so a typo stops the server, not a login.
//! - Verification is constant time per account (the `argon2` crate compares the derived key in
//!   constant time). An unknown user name is verified against a dummy hash made with the cost
//!   parameters of the first account, so the time of an answer does not reveal whether the name
//!   exists. The answer is the same `InvalidCredentials` either way.
//! - Hashing is CPU and memory heavy: it runs on the blocking pool, and at most [`MAX_PARALLEL`]
//!   verifications run at once (the rest wait), which bounds the memory a flood of logins can use.
//! - Neither passwords nor hashes are ever logged or put in an error message.

use std::collections::HashMap;
use std::sync::Arc;

use ap_config::LocalConfig;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params};
use async_trait::async_trait;

use crate::{AuthError, AuthProvider, Credentials, Identity};

/// Verifications running at the same time.
pub const MAX_PARALLEL: usize = 4;

/// Longest password `hash-password` and the login accept, in bytes.
pub const MAX_PASSWORD_LEN: usize = crate::session::MAX_PASSWORD_LEN;

struct Account {
    /// The PHC string.
    hash: String,
    groups: Vec<String>,
}

/// Verifies logins against the accounts of `[[auth.local.users]]`.
pub struct LocalProvider {
    users: HashMap<String, Account>,
    /// A valid Argon2id hash (of an unknown password) with the cost of the first account.
    dummy: String,
    slots: Arc<tokio::sync::Semaphore>,
}

impl std::fmt::Debug for LocalProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalProvider")
            .field("users", &self.users.len())
            .finish()
    }
}

/// Hashes a password with Argon2id (19 MiB, 2 passes, 1 lane: the OWASP minimum) and a random
/// salt, as a PHC string.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    if password.is_empty() {
        return Err(AuthError::Config(
            "the password must not be empty".to_owned(),
        ));
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err(AuthError::Config(format!(
            "the password must not be longer than {MAX_PASSWORD_LEN} bytes"
        )));
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| AuthError::Config("cannot hash the password".to_owned()))
}

fn dummy_hash(like: &PasswordHash<'_>) -> Result<String, AuthError> {
    let params = Params::try_from(like).unwrap_or_default();
    let salt = SaltString::generate(&mut OsRng);
    Argon2::new(Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password(b"aperio-dummy-password-for-unknown-users", &salt)
        .map(|h| h.to_string())
        .map_err(|_| AuthError::Config("cannot prepare the local login".to_owned()))
}

impl LocalProvider {
    /// Parses every hash (Argon2id only) and prepares the dummy. Hashes one password, so call it
    /// at startup.
    pub fn new(config: &LocalConfig) -> Result<Self, AuthError> {
        let mut users = HashMap::new();
        let mut first = None;
        for user in &config.users {
            let parsed = PasswordHash::new(&user.password_hash).map_err(|_| {
                AuthError::Config(format!(
                    "auth.local.users: the password_hash of {:?} is not a valid PHC string; make \
                     one with `aperio hash-password`",
                    user.name
                ))
            })?;
            if parsed.algorithm.as_str() != "argon2id" {
                return Err(AuthError::Config(format!(
                    "auth.local.users: the password_hash of {:?} is not Argon2id",
                    user.name
                )));
            }
            if parsed.hash.is_none() || parsed.salt.is_none() || Params::try_from(&parsed).is_err()
            {
                return Err(AuthError::Config(format!(
                    "auth.local.users: the password_hash of {:?} is incomplete or has invalid Argon2 parameters",
                    user.name
                )));
            }
            first.get_or_insert_with(|| user.password_hash.clone());
            users.insert(
                user.name.clone(),
                Account {
                    hash: user.password_hash.clone(),
                    groups: user.groups.clone(),
                },
            );
        }
        let first = first.ok_or_else(|| {
            AuthError::Config("auth.provider \"local\" needs at least one user".to_owned())
        })?;
        let dummy = dummy_hash(&PasswordHash::new(&first).map_err(|_| {
            AuthError::Config("auth.local.users: invalid password_hash".to_owned())
        })?)?;
        Ok(Self {
            users,
            dummy,
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_PARALLEL)),
        })
    }

    /// Verifies `password` against the PHC string `hash` on the blocking pool.
    async fn verify(&self, hash: String, password: String) -> bool {
        let Ok(_slot) = self.slots.clone().acquire_owned().await else {
            return false;
        };
        tokio::task::spawn_blocking(move || {
            PasswordHash::new(&hash).is_ok_and(|parsed| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .is_ok()
            })
        })
        .await
        .unwrap_or(false)
    }
}

#[async_trait]
impl AuthProvider for LocalProvider {
    fn name(&self) -> &'static str {
        "local"
    }

    async fn authenticate(&self, credentials: &Credentials) -> Result<Identity, AuthError> {
        if credentials.password.is_empty() {
            return Err(AuthError::InvalidCredentials);
        }
        let account = self.users.get(&credentials.username);
        // An unknown name still costs one verification, so the time says nothing about it.
        let hash = account.map_or_else(|| self.dummy.clone(), |a| a.hash.clone());
        let ok = self.verify(hash, credentials.password.clone()).await;
        match account {
            Some(account) if ok => Ok(Identity {
                username: credentials.username.clone(),
                groups: account.groups.clone(),
            }),
            _ => Err(AuthError::InvalidCredentials),
        }
    }

    fn forwards_credentials(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use ap_config::LocalUser;

    use super::*;

    fn provider(users: &[(&str, &str, &[&str])]) -> LocalProvider {
        LocalProvider::new(&LocalConfig {
            users: users
                .iter()
                .map(|(name, password, groups)| LocalUser {
                    name: (*name).to_owned(),
                    password_hash: hash_password(password).unwrap(),
                    groups: groups.iter().map(|g| (*g).to_owned()).collect(),
                })
                .collect(),
        })
        .unwrap()
    }

    fn creds(user: &str, password: &str) -> Credentials {
        Credentials {
            username: user.to_owned(),
            password: password.to_owned(),
        }
    }

    #[test]
    fn hashes_are_argon2id_phc_strings_with_random_salts() {
        let a = hash_password("secret").unwrap();
        let b = hash_password("secret").unwrap();
        assert!(a.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{a}");
        assert_ne!(a, b, "a fresh salt each time");
        assert!(hash_password("").is_err());
        assert!(hash_password(&"x".repeat(MAX_PASSWORD_LEN + 1)).is_err());
    }

    #[tokio::test]
    async fn the_right_password_signs_in_with_the_groups() {
        let p = provider(&[
            ("alice", "correct horse", &["ops", "dev"]),
            ("bob", "pw", &[]),
        ]);
        let id = p
            .authenticate(&creds("alice", "correct horse"))
            .await
            .unwrap();
        assert_eq!(id.username, "alice");
        assert_eq!(id.groups, ["ops", "dev"]);
        assert!(p.authenticate(&creds("bob", "pw")).await.is_ok());
        assert_eq!(p.name(), "local");
        assert!(!p.forwards_credentials());
    }

    #[tokio::test]
    async fn wrong_unknown_and_empty_are_the_same_answer() {
        let p = provider(&[("alice", "correct horse", &[])]);
        for (u, pw) in [
            ("alice", "wrong"),
            ("alice", ""),
            ("alice", "Correct horse"),
            ("mallory", "correct horse"),
            ("Alice", "correct horse"),
            ("", ""),
        ] {
            let err = p.authenticate(&creds(u, pw)).await.unwrap_err();
            assert!(matches!(err, AuthError::InvalidCredentials), "{u:?}/{pw:?}");
        }
    }

    #[tokio::test]
    async fn an_unknown_user_costs_a_verification_too() {
        let p = provider(&[("alice", "pw", &[])]);
        // Time a known-wrong and an unknown name; both do one Argon2 verification, so neither is
        // a near-instant answer. (Not a timing assertion between them: only that the dummy runs.)
        let started = std::time::Instant::now();
        let _ = p.authenticate(&creds("nobody", "pw")).await;
        let unknown = started.elapsed();
        let started = std::time::Instant::now();
        let _ = p.authenticate(&creds("alice", "wrong")).await;
        let wrong = started.elapsed();
        let (lo, hi) = if unknown < wrong {
            (unknown, wrong)
        } else {
            (wrong, unknown)
        };
        assert!(lo * 5 > hi, "unknown {unknown:?} vs wrong {wrong:?}");
        assert!(lo > std::time::Duration::from_millis(1), "{lo:?}");
    }

    #[test]
    fn bad_hashes_stop_the_start_without_echoing_them() {
        let cfg = |hash: &str| LocalConfig {
            users: vec![LocalUser {
                name: "alice".to_owned(),
                password_hash: hash.to_owned(),
                groups: Vec::new(),
            }],
        };
        for bad in [
            "plaintext",
            "$argon2i$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g",
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ",
            "$2b$12$abcdefghijklmnopqrstuuABCDEFGHIJKLMNOPQRSTUVWXYZ01234",
        ] {
            let err = LocalProvider::new(&cfg(bad)).unwrap_err().to_string();
            assert!(err.contains("alice"), "{err}");
            assert!(!err.contains(bad), "the hash must not be echoed: {err}");
        }
        assert!(LocalProvider::new(&LocalConfig::default()).is_err());
    }

    #[test]
    fn the_provider_never_shows_hashes() {
        let p = provider(&[("alice", "pw", &[])]);
        let shown = format!("{p:?}");
        assert!(!shown.contains("argon2"), "{shown}");
    }
}
