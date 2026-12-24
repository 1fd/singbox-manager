//! Panel-level preferences that are not part of the sing-box policy:
//! download mirror, display timezone, journal log retention and the
//! rule-set auto-update interval.
use crate::download::Settings;
use crate::error::ApiError;
use crate::httputil::{ok, ValidJson};
use crate::panel::PanelSettings;
use crate::state::AppState;
use axum::{extract::State, response::{IntoResponse, Response}};
use serde::Deserialize;

pub async fn get_download(State(state): State<AppState>) -> Response {
    ok(state.download.view())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadRequest {
    pub preset: String,
    #[serde(default)]
    pub prefix: String,
}

pub async fn put_download(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<DownloadRequest>,
) -> Response {
    let next = Settings {
        preset: body.preset,
        prefix: body.prefix,
    };
    match state.download.set(next) {
        Ok(_) => ok(state.download.view()),
        Err(e) => ApiError::validation(e).into_response(),
    }
}

pub async fn get_panel(State(state): State<AppState>) -> Response {
    ok(serde_json::to_value(state.panel.get()).unwrap_or_default())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelRequest {
    pub timezone: String,
    pub log_retention_days: u32,
    #[serde(default)]
    pub rule_update_interval_hours: u32,
}

pub async fn put_panel(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<PanelRequest>,
) -> Response {
    let next = PanelSettings {
        timezone: body.timezone.trim().to_string(),
        log_retention_days: body.log_retention_days,
        rule_update_interval_hours: body.rule_update_interval_hours,
    };
    match state.panel.set(next) {
        Ok(saved) => ok(serde_json::to_value(saved).unwrap_or_default()),
        Err(e) => ApiError::validation(e).into_response(),
    }
}
