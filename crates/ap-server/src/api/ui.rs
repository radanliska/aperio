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
        login: match state.auth.as_deref().and_then(|a| a.as_oidc()) {
            Some(oidc) => LoginInfo {
                kind: LoginKind::Oidc,
                display_name: Some(oidc.display_name().to_owned()),
            },
            None => LoginInfo {
                kind: LoginKind::Password,
                display_name: None,
            },
        },
    })
}
