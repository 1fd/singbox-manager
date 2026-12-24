//! DNS upstream guard endpoints.
//!
//! `GET /api/v1/dns/status` reports whether a custom `local` upstream is being
//! watched and whether the guard currently fell back to the default DNS.
//! `POST /api/v1/dns/check` runs one probe + transition immediately (the
//! 「立即检测」 button); the background loop runs the same check periodically.
use crate::httputil::ok;
use crate::state::AppState;
use axum::{extract::State, response::Response};
use serde_json::json;

pub async fn status(State(state): State<AppState>) -> Response {
    ok(json!(state.dns_guard.status_for(&state)))
}

pub async fn check(State(state): State<AppState>) -> Response {
    let status = state.dns_guard.check(&state).await;
    ok(json!(status))
}
