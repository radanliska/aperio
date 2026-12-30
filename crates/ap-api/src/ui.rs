//! `GET /api/ui`: the defaults of the browser UI that the server's `[ui]` section sets. The answer
//! is public (it needs no application session, the login screen uses it), so nothing in it may be
//! sensitive.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The color theme the UI starts with when the user has not chosen one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "UiTheme.ts")]
pub enum UiTheme {
    /// Follow the operating system.
    System,
    Light,
    Dark,
}

/// How the login screen signs a user in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "LoginKind.ts")]
pub enum LoginKind {
    /// Username and password (LDAP, local accounts, or the development login).
    Password,
    /// A button that leaves for the identity provider (OpenID Connect single sign-on).
    Oidc,
    /// No form: a trusted reverse proxy signs the user in and the server reads the identity from
    /// its headers. The screen only explains that the request carried no identity.
    Proxy,
}

/// What the login screen needs to know before anybody has signed in.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "LoginInfo.ts")]
pub struct LoginInfo {
    pub kind: LoginKind,
    /// The name on the sign-in button of an OpenID Connect login (`auth.oidc.display_name`).
    pub display_name: Option<String>,
}

/// `GET /api/ui`. One field per key of `[ui]` (add new keys here and in `UiConfig`), and the kind
/// of the application login.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "UiSettings.ts")]
pub struct UiSettings {
    /// `ui.theme`.
    pub theme: UiTheme,
    /// How the login screen signs in; `Password` also when there is no login at all (the screen
    /// is then never shown).
    pub login: LoginInfo,
}
