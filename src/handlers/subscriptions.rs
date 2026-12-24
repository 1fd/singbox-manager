//! Subscription endpoints: CRUD, connectivity test, refresh + merge.
use crate::error::ApiError;
use crate::httputil::{created, no_content, ok, ValidJson};
use crate::state::AppState;
use crate::subscription::{self, SubscriptionInput};
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

pub async fn list(State(state): State<AppState>) -> Response {
    ok(json!({ "items": state.subscriptions.list() }))
}

pub async fn create(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<SubscriptionInput>,
) -> Response {
    match state.subscriptions.upsert(body, None) {
        Ok(item) => created(json!(item)),
        Err(e) => e.into_response(),
    }
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ValidJson(body): ValidJson<SubscriptionInput>,
) -> Response {
    match state.subscriptions.upsert(body, Some(&id)) {
        Ok(item) => ok(json!(item)),
        Err(e) => e.into_response(),
    }
}

pub async fn delete(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.subscriptions.delete(&id) {
        Ok(()) => no_content(),
        Err(e) => e.into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestRequest {
    pub url: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub user_agent: String,
}

/// Fetches and parses without touching the policy document — used by the
/// "添加订阅" dialog to show a preview before committing.
pub async fn test(ValidJson(body): ValidJson<TestRequest>) -> Response {
    let format = if body.format.is_empty() {
        "auto".to_string()
    } else {
        body.format
    };
    let fetched = match subscription::fetch(&body.url, &body.user_agent).await {
        Ok(f) => f,
        Err(e) => return ApiError::unavailable("订阅拉取失败").caused_by(e).into_response(),
    };
    match subscription::parse(&fetched.body, &format) {
        Ok(nodes) => {
            let sample: Vec<String> = nodes.iter().take(5).map(|n| n.tag.clone()).collect();
            ok(json!({
                "count": nodes.len(),
                "sample": sample,
                "format": subscription::detect_format(&fetched.body),
                "traffic": fetched.traffic,
            }))
        }
        Err(e) => ApiError::validation("订阅解析失败").caused_by(e).into_response(),
    }
}

/// Refresh one subscription and merge its nodes into the policy document.
pub async fn refresh(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(sub) = state.subscriptions.get(&id) else {
        return ApiError::not_found("订阅不存在").into_response();
    };
    let fetched = match subscription::fetch(&sub.url, &sub.user_agent).await {
        Ok(f) => f,
        Err(e) => {
            let _ = state.subscriptions.mark_result(&id, Err(e.clone()));
            return ApiError::unavailable("订阅拉取失败").caused_by(e).into_response();
        }
    };
    let parsed = match subscription::parse(&fetched.body, &sub.format) {
        Ok(n) => n,
        Err(e) => {
            let _ = state.subscriptions.mark_result(&id, Err(e.clone()));
            return ApiError::validation("订阅解析失败").caused_by(e).into_response();
        }
    };
    let count = parsed.len();
    let stats = match subscription::apply(&state.policy, &id, parsed, sub.prune) {
        Ok(s) => s,
        Err(e) => {
            let _ = state.subscriptions.mark_result(&id, Err(e.message.clone()));
            return e.into_response();
        }
    };
    match state
        .subscriptions
        .mark_result(&id, Ok((count, fetched.traffic)))
    {
        Ok(item) => ok(json!({
            "subscription": item,
            "merged": stats,
            "nodes": count,
        })),
        Err(e) => e.into_response(),
    }
}
