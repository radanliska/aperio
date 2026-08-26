//! Development-only authentication provider. NEVER enable it outside local development.

use ap_auth::{AuthError, AuthProvider, Credentials, Identity};
use async_trait::async_trait;

/// Accepts any non-empty username and password. Enabled by `--dev-auth` /
/// `APERIO_DEV_AUTH=1` so the app can run against `ap-mockes` without an LDAP server.
/// The typed credentials still go into the session and on to Elasticsearch.
#[derive(Debug, Default)]
pub struct DevAuthProvider;

#[async_trait]
impl AuthProvider for DevAuthProvider {
    fn name(&self) -> &'static str {
        "dev"
    }

    async fn authenticate(&self, credentials: &Credentials) -> Result<Identity, AuthError> {
        if credentials.username.is_empty() || credentials.password.is_empty() {
            return Err(AuthError::InvalidCredentials);
        }
        Ok(Identity {
            username: credentials.username.clone(),
            groups: Vec::new(),
        })
    }
}
