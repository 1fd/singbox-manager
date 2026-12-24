use crate::httputil::{created, ValidJson};
use crate::releases::Client as ReleaseClient;
use crate::state::AppState;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct VersionRequest {
    #[serde(default)]
    pub version: String,
}

/// Empty string means "latest"; anything else must pass the strict allow-list.
fn check_version(v: &str) -> Option<Response> {
    if v.is_empty() {
        return None;
    }
    ReleaseClient::validate_version(v)
        .err()
        .map(|e| e.into_response())
}

pub async fn install(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<VersionRequest>,
) -> Response {
    if let Some(r) = check_version(&body.version) {
        return r;
    }
    match state.lifecycle.install(&body.version).await {
        Ok(t) => created(json!(t)),
        Err(e) => e.into_response(),
    }
}

pub async fn upgrade(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<VersionRequest>,
) -> Response {
    if let Some(r) = check_version(&body.version) {
        return r;
    }
    match state.lifecycle.upgrade(&body.version).await {
        Ok(t) => created(json!(t)),
        Err(e) => e.into_response(),
    }
}

pub async fn restart(State(state): State<AppState>) -> Response {
    match state.lifecycle.restart().await {
        Ok(t) => created(json!(t)),
        Err(e) => e.into_response(),
    }
}

pub async fn start(State(state): State<AppState>) -> Response {
    match state.lifecycle.start() {
        Ok(t) => created(json!(t)),
        Err(e) => e.into_response(),
    }
}

pub async fn stop(State(state): State<AppState>) -> Response {
    match state.lifecycle.stop() {
        Ok(t) => created(json!(t)),
        Err(e) => e.into_response(),
    }
}

