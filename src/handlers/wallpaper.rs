//! Login-page wallpaper endpoints: public config/image reads (the login page
//! renders before authentication) and the protected preference update.
use crate::error::ApiError;
use crate::httputil::{ok, ValidJson};
use crate::state::AppState;
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

pub async fn get(State(state): State<AppState>) -> Response {
    ok(state.wallpaper.view())
}

#[derive(Debug, Deserialize, Default)]
pub struct BingQuery {
    #[serde(default)]
    pub refresh: Option<String>,
}

pub async fn bing(State(state): State<AppState>, Query(q): Query<BingQuery>) -> Response {
    let refresh = matches!(q.refresh.as_deref(), Some("1") | Some("true"));
    ok(state.wallpaper.bing_list(refresh).await)
}

pub async fn local_file(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let Some((path, mime)) = state.wallpaper.user_file(&name) else {
        return ApiError::not_found("背景图片不存在").into_response();
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "public, max-age=3600")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(_) => ApiError::not_found("背景图片不存在").into_response(),
    }
}

pub async fn bing_image(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.wallpaper.bing_image(&id).await {
        Ok((bytes, mime)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "public, max-age=86400")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(e) => ApiError::unavailable(e).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WallpaperRequest {
    pub mode: String,
    #[serde(default)]
    pub fixed: String,
}

pub async fn put(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<WallpaperRequest>,
) -> Response {
    match state.wallpaper.set(&body.mode, &body.fixed) {
        Ok(_) => ok(state.wallpaper.view()),
        Err(e) => ApiError::validation(e).into_response(),
    }
}
