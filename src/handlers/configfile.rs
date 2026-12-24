use crate::httputil::{ok, ValidJson};
use crate::state::AppState;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    pub content: String,
    #[serde(default)]
    pub restart: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRequest {
    pub name: String,
    #[serde(default)]
    pub restart: bool,
}

pub async fn get(State(state): State<AppState>) -> Response {
    match state.configfile.get().await {
        Ok(v) => ok(v),
        Err(e) => e.into_response(),
    }
}

pub async fn save(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<SaveRequest>,
) -> Response {
    let saved = match state.configfile.save(&body.content).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let mut out = saved;
    if body.restart {
        match state.lifecycle.restart().await {
            Ok(t) => out["task"] = json!(t),
            Err(e) => out["restart_error"] = json!({ "code": e.code.as_str(), "message": e.message }),
        }
    }
    ok(out)
}

pub async fn backups(State(state): State<AppState>) -> Response {
    let items = state.configfile.backups();
    ok(json!({ "items": items, "total": items.len() }))
}

pub async fn restore(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<RestoreRequest>,
) -> Response {
    let mut out = match state.configfile.restore(&body.name).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    if body.restart {
        match state.lifecycle.restart().await {
            Ok(t) => out["task"] = json!(t),
            Err(e) => out["restart_error"] = json!({ "code": e.code.as_str(), "message": e.message }),
        }
    }
    ok(out)
}
