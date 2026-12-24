//! GeoIP / GeoSite asset management endpoints.
use crate::error::ApiError;
use crate::httputil::{ok, ValidJson};
use crate::state::AppState;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

pub async fn status(State(state): State<AppState>) -> Response {
    ok(state.geo.status())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallRequest {
    pub kind: String,
    #[serde(default)]
    pub name: String,
}

pub async fn install(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<InstallRequest>,
) -> Response {
    match state.geo.install(&body.kind, &body.name).await {
        Ok(v) => ok(v),
        Err(e) => ApiError::unavailable("Geo 数据安装失败").caused_by(e).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveRequest {
    pub kind: String,
    #[serde(default)]
    pub name: String,
}

pub async fn remove(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<RemoveRequest>,
) -> Response {
    match state.geo.remove(&body.kind, &body.name) {
        Ok(()) => ok(json!({ "message": "已删除", "kind": body.kind, "name": body.name })),
        Err(e) => ApiError::validation("删除失败").caused_by(e).into_response(),
    }
}
