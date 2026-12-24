//! Auth endpoints. Credentials are compared in constant time; login is rate
//! limited; tokens are set as HttpOnly cookies and never exposed to JS.
use crate::auth::{cookie_value, REFRESH_COOKIE};
use crate::error::ApiError;
use crate::httputil::{ok, no_content, ValidJson};
use crate::state::{AppState, AuthUser};
use axum::{
    extract::{ConnectInfo, State},
    http::{header::SET_COOKIE, HeaderValue},
    response::{IntoResponse, Response},
    Extension,
};
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    /// Local-only console: the login form asks for the password only.
    /// Optional keeps older clients (and the smoke suite) working, and makes
    /// a custom SB_ADMIN_USER keep working without a UI field for it.
    #[serde(default)]
    pub username: Option<String>,
    pub password: String,
}

pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    ValidJson(body): ValidJson<LoginRequest>,
) -> Response {
    if !state.limiter.allow(addr.ip()) {
        return ApiError::rate_limited("登录尝试过于频繁，请稍后再试").into_response();
    }
    let username = body.username.as_deref().unwrap_or(&state.cfg.admin_user);
    if !state.auth.check_credentials(username, &body.password) {
        // Only say what the password is when it is still the documented default.
        // Once SB_ADMIN_PASSWORD is set this collapses to a plain "密码错误",
        // so the console never claims a password it cannot verify.
        let message = if state.auth.uses_default_password() {
            format!(
                "密码错误。当前仍在使用开发默认密码 {}",
                crate::config::DEFAULT_ADMIN_PASSWORD
            )
        } else {
            "密码错误".to_string()
        };
        return ApiError::unauthorized(message).into_response();
    }
    let (access, refresh, session) = match state.auth.issue_pair(username) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let mut resp = ok(json!({
        "user": session.username,
        "mode": session.mode,
        "expires_at": session.expires_at,
    }));
    for (_, value) in state.auth.cookie_values(&access, &refresh) {
        if let Ok(v) = HeaderValue::from_str(&value) {
            resp.headers_mut().append(SET_COOKIE, v);
        }
    }
    resp
}

pub async fn refresh(State(state): State<AppState>, headers: axum::http::HeaderMap) -> Response {
    let token = cookie_value(&headers, REFRESH_COOKIE);
    let Some(token) = token else {
        return ApiError::unauthorized("缺少刷新令牌").into_response();
    };
    let (access, refresh, session) = match state.auth.rotate(&token) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let mut resp = ok(json!({
        "user": session.username,
        "mode": session.mode,
        "expires_at": session.expires_at,
    }));
    for (_, value) in state.auth.cookie_values(&access, &refresh) {
        if let Ok(v) = HeaderValue::from_str(&value) {
            resp.headers_mut().append(SET_COOKIE, v);
        }
    }
    resp
}

pub async fn logout(State(state): State<AppState>, headers: axum::http::HeaderMap) -> Response {
    state
        .auth
        .revoke_refresh_token(cookie_value(&headers, REFRESH_COOKIE).as_deref());
    let mut resp = no_content();
    for value in state.auth.cleared_cookies() {
        if let Ok(v) = HeaderValue::from_str(&value) {
            resp.headers_mut().append(SET_COOKIE, v);
        }
    }
    resp
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

/// Changes the admin password. All previously issued tokens are invalidated;
/// the caller receives a fresh cookie pair so the current browser stays
/// signed in while every other session has to log in again.
pub async fn change_password(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Extension(user): Extension<AuthUser>,
    ValidJson(body): ValidJson<ChangePasswordRequest>,
) -> Response {
    if let Err(e) = state.auth.change_password(&body.current_password, &body.new_password) {
        return e.into_response();
    }
    state
        .auth
        .revoke_refresh_token(cookie_value(&headers, REFRESH_COOKIE).as_deref());
    let (access, refresh, session) = match state.auth.issue_pair(&user.0) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let mut resp = ok(json!({
        "message": "密码已修改",
        "user": session.username,
    }));
    for (_, value) in state.auth.cookie_values(&access, &refresh) {
        if let Ok(v) = HeaderValue::from_str(&value) {
            resp.headers_mut().append(SET_COOKIE, v);
        }
    }
    resp
}

pub async fn me(Extension(user): Extension<AuthUser>, State(state): State<AppState>) -> Response {
    ok(json!({
        "user": user.0,
        "mode": state.cfg.mode.as_str(),
    }))
}
