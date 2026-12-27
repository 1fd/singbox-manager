//! Request pipeline: request-id → access log → security headers → CORS →
//! optional auth guard. Applied in exactly that order by the router.
use crate::auth::{cookie_value, TokenType, ACCESS_COOKIE};
use crate::error::ApiError;
use crate::httputil::BodyLimit;
use crate::logging;
use crate::state::{AppState, AuthUser};
use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::time::{Duration, Instant};

pub async fn request_context(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let id = logging::gen_request_id();

    // The task-local scope must cover the WHOLE request, not just `next.run`:
    // otherwise the access log and the timeout warning are emitted after the
    // scope has been popped and lose their request_id (logged as "-").
    logging::scope(id.clone(), async move {
        let method = req.method().clone();
        let path = req.uri().path().to_string();
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        req.extensions_mut()
            .insert(BodyLimit(state.cfg.max_body_bytes));

        // CORS preflight is answered before auth so browsers never get a 401.
        if method == Method::OPTIONS {
            let mut resp = StatusCode::NO_CONTENT.into_response();
            apply_cors(&mut resp, origin.as_deref(), &state);
            apply_security(&mut resp);
            return resp;
        }

        let started = Instant::now();
        // SSE streams are long-lived by design and have their own idle timeout in
        // the handler; cutting them here would kill every task console after 60s.
        let streaming = path.starts_with("/api/v1/tasks/") && path.ends_with("/stream");
        // Geo databases are a few MB and may crawl through a mirror; the
        // handler bounds each curl attempt itself, so don't cut it at 60s.
        let geo_download = path == "/api/v1/geo/install";
        // Refreshing every rule-set downloads the managed Geo assets and each
        // enabled custom rule-set through the mirror chain before applying the
        // config. On a slow network that takes far longer than a normal API
        // call, and cutting it mid-way leaves some files updated while the
        // metadata/apply step never runs — give it the same budget as above.
        let ruleset_refresh = path == "/api/v1/rulesets/refresh";
        let timeout_secs = if geo_download || ruleset_refresh {
            900
        } else {
            state.cfg.request_timeout_secs
        };
        let fut = next.run(req);
        let mut resp = if streaming || timeout_secs == 0 {
            fut.await
        } else {
            match tokio::time::timeout(Duration::from_secs(timeout_secs), fut).await {
                Ok(r) => r,
                Err(_) => {
                    logging::warn(
                        "request timed out",
                        json!({
                            "method": method.as_str(),
                            "path": path.as_str(),
                            "timeout_secs": timeout_secs,
                        }),
                    );
                    ApiError::gateway_timeout("请求处理超时，请稍后重试").into_response()
                }
            }
        };

        let elapsed = started.elapsed().as_millis();
        logging::info(
            "http request",
            json!({
                "method": method.as_str(),
                "path": path.as_str(),
                "status": resp.status().as_u16(),
                "duration_ms": elapsed,
            }),
        );
        resp.headers_mut().insert(
            "x-request-id",
            HeaderValue::from_str(&id).unwrap_or_else(|_| HeaderValue::from_static("-")),
        );
        apply_cors(&mut resp, origin.as_deref(), &state);
        apply_security(&mut resp);
        resp
    })
    .await
}

fn apply_cors(resp: &mut Response, origin: Option<&str>, state: &AppState) {
    let Some(origin) = origin else { return };
    let allowed = if state.cfg.cors_origins.iter().any(|o| o == "*") {
        Some("*")
    } else if state.cfg.cors_origins.iter().any(|o| o == origin) {
        Some(origin)
    } else {
        None
    };
    let Some(allowed) = allowed else { return };
    if let Ok(v) = HeaderValue::from_str(allowed) {
        resp.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
    }
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Last-Event-ID"),
    );
    resp.headers_mut().insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("X-Request-ID"),
    );
    resp.headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Origin"));
}

fn apply_security(resp: &mut Response) {
    let h = resp.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'",
        ),
    );
}

/// Guards protected routes. Cookies (not Authorization headers) are used so
/// `EventSource` can authenticate SSE streams without custom JS.
pub async fn auth_guard(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = cookie_value(req.headers(), ACCESS_COOKIE);
    let claims = token.and_then(|t| state.auth.verify(&t, TokenType::Access).ok());
    match claims {
        Some(c) if c.sub == state.cfg.admin_user => {
            req.extensions_mut().insert(AuthUser(c.sub));
            next.run(req).await
        }
        // Cryptographically valid token, but the account it was issued for is
        // no longer the configured admin (e.g. renamed / disabled).
        Some(_) => ApiError::forbidden("账号已变更或已停用，请重新登录").into_response(),
        None => ApiError::unauthorized("登录状态无效或已过期，请重新登录").into_response(),
    }
}
