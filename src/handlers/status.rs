use crate::httputil::ok;
use crate::state::AppState;
use axum::{extract::State, response::Response};
use serde_json::json;

pub async fn status(State(state): State<AppState>) -> Response {
    let s = state.status.get().await;
    ok(json!({
        "installed": s.installed,
        "version": s.version,
        "active": s.active,
        "pid": s.pid,
        "uptime_secs": s.uptime_secs,
        "state_label": s.state_label,
        "mode": s.mode,
        "latest_version": s.latest_version,
        "system": s.system,
        "active_task": s.active_task,
        "policy_summary": s.policy_summary,
        "config_path": s.config_path,
    }))
}

pub async fn health() -> Response {
    ok(json!({ "status": "ok", "service": "singbox-manager" }))
}

pub async fn ready(State(state): State<AppState>) -> Response {
    let active = state.manager.current_task();
    ok(json!({
        "status": "ready",
        "mode": state.cfg.mode.as_str(),
        "started_at": state.started_at,
        "running_tasks": active.is_some() as u8,
    }))
}
