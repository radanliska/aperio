//! `GET` and `PUT /debug`, `GET /debug/bundle`, `POST /debug/client` (ARCHITECTURE 5.26): the
//! status and switch of the extended debug mode, the diagnostic bundle, and the intake of the
//! browser's events. They need the application session when the server has an application login
//! (like every other route) and, for the writes, the CSRF header.

use std::sync::Arc;

use ap_api::{ClientDebugAck, ClientDebugBatch, DebugStatus, DebugToggle};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

use crate::debug;
use crate::error::ApiErr;
use crate::extract::{ApiJson, AppGate};
use crate::state::AppState;

pub async fn get_status(State(state): State<Arc<AppState>>, _gate: AppGate) -> Json<DebugStatus> {
    Json(debug::status(&state))
}

pub async fn put_toggle(
    State(state): State<Arc<AppState>>,
    _gate: AppGate,
    ApiJson(toggle): ApiJson<DebugToggle>,
) -> Result<Json<DebugStatus>, ApiErr> {
    debug::apply_toggle(&state, &toggle).map(Json)
}

pub async fn get_bundle(
    State(state): State<Arc<AppState>>,
    _gate: AppGate,
) -> Result<Response, ApiErr> {
    let doc = debug::bundle(&state).await?;
    let body =
        serde_json::to_vec(&doc).map_err(|_| ApiErr::internal("cannot encode the bundle"))?;
    let mut response = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    let disposition = format!("attachment; filename=\"{}\"", debug::bundle_filename());
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

pub async fn post_client(
    State(state): State<Arc<AppState>>,
    AppGate(session): AppGate,
    ApiJson(batch): ApiJson<ClientDebugBatch>,
) -> Result<Json<ClientDebugAck>, ApiErr> {
    let user = session.as_ref().map(|s| s.username().to_owned());
    debug::accept_client(&state, &batch, user.as_deref()).map(Json)
}
