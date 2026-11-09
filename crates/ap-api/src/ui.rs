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

/// `GET /api/ui`. One field per key of `[ui]`; add new keys here and in `UiConfig`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "UiSettings.ts")]
pub struct UiSettings {
    /// `ui.theme`.
    pub theme: UiTheme,
}
