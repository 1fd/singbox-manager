//! `GET /api/v1/meta` — capability contract (see `crate::meta`).
use crate::httputil::ok;
use crate::meta;
use crate::state::AppState;
use axum::{extract::State, response::Response};

pub async fn get(State(state): State<AppState>) -> Response {
    let status = state.status.get().await;
    let policy = state.policy.get();
    ok(meta::build(&state.cfg, &status, &policy))
}
