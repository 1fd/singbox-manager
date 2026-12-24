//! Release catalogue endpoint. Lookup is best-effort and cached in the
//! service layer, so /releases never fails because of an upstream outage.
use crate::httputil::ok;
use crate::state::AppState;
use axum::{extract::State, response::Response};
use serde_json::json;

pub async fn list(State(state): State<AppState>) -> Response {
    let current = state.exec.state().await.version;
    let items = state.releases.list(current.as_deref()).await;
    ok(json!({
        "items": items,
        "total": items.len(),
        "source": if state.cfg.is_real() { "github" } else { "builtin" },
    }))
}
