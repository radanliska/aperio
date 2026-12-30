//! `GET /ui` (ARCHITECTURE 5.27): the `[ui]` defaults for the browser. Public on purpose: the
//! login screen needs the theme before anybody has signed in, so no session is required and
//! nothing sensitive may be added to `UiSettings`.

use std::sync::Arc;

use ap_api::{LoginInfo, LoginKind, UiSettings, UiTheme};
use ap_config::ThemeSetting;
use axum::Json;
use axum::extract::State;

use crate::state::AppState;

pub async fn get(State(state): State<Arc<AppState>>) -> Json<UiSettings> {
    Json(UiSettings {
        theme: match state.config.ui.theme {
            ThemeSetting::System => UiTheme::System,
            ThemeSetting::Light => UiTheme::Light,
            ThemeSetting::Dark => UiTheme::Dark,
        },
        login: login_info(&state),
    })
}

/// How the login screen signs in, from the provider: a button for OpenID Connect, no form for a
/// proxy login, a username and password form otherwise (also without any login, where the screen
/// is never shown).
fn login_info(state: &AppState) -> LoginInfo {
    let auth = state.auth.as_deref();
    if let Some(oidc) = auth.and_then(|a| a.as_oidc()) {
        LoginInfo {
            kind: LoginKind::Oidc,
            display_name: Some(oidc.display_name().to_owned()),
        }
    } else if auth.is_some_and(|a| a.proxy().is_some()) {
        LoginInfo {
            kind: LoginKind::Proxy,
            display_name: None,
        }
    } else {
        LoginInfo {
            kind: LoginKind::Password,
            display_name: None,
        }
    }
}
