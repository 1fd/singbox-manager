//! HTTP transport helpers shared by every handler: a validating JSON
//! extractor, a response helper and strict query-parameter parsing.
use crate::error::{ApiError, ApiResult};
use axum::{
    async_trait,
    body::to_bytes,
    extract::{FromRequest, Request},
    http::{header::CONTENT_LENGTH, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

pub const DEFAULT_BODY_LIMIT: usize = 1024 * 1024; // 1 MiB

/// Inserted by the request-id middleware so the extractor stays decoupled
/// from `AppState` and still honours centralized configuration.
#[derive(Debug, Clone, Copy)]
pub struct BodyLimit(pub usize);

/// A drop-in replacement for `Json<T>` that enforces the trust boundary:
/// size cap, empty body rejection, unknown-field rejection (via
/// `#[serde(deny_unknown_fields)]` on the DTO) and trailing-data rejection.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidJson<T>(pub T);

#[async_trait]
impl<S, T> FromRequest<S> for ValidJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let limit = req
            .extensions()
            .get::<BodyLimit>()
            .map(|b| b.0)
            .unwrap_or(DEFAULT_BODY_LIMIT);

        // Cheap pre-check for the common case; chunked bodies are caught below.
        let declared = req
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok());
        if declared.map(|n| n > limit).unwrap_or(false) {
            return Err(ApiError::payload_too_large(format!(
                "Request body exceeds the {limit} byte limit"
            )));
        }

        let body = req.into_body();
        let bytes = to_bytes(body, limit).await.map_err(|e| {
            ApiError::payload_too_large(format!("Request body exceeds the {limit} byte limit"))
                .caused_by(e)
        })?;

        if bytes.is_empty() {
            return Err(ApiError::bad_request("Request body must not be empty")
                .with_details(vec![field_error("body", "a JSON object is required")]));
        }

        // Malformed JSON / trailing data is a transport problem (400), not a
        // domain validation failure (422), so clients can distinguish them.
        let value: T = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                let detail = e.to_string();
                return Err(ApiError::bad_request(format!("Invalid JSON payload: {detail}"))
                    .with_details(vec![field_error("body", &detail)])
                    .caused_by(e));
            }
        };
        Ok(ValidJson(value))
    }
}

pub fn write_json(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

/// Strict integer parsing: `"12abc"`, `"1.5"`, `"-1"` (when min >= 0) are
/// rejected. Values above `max` are clamped. `min` may be 0 (offset).
pub fn parse_int_param(raw: Option<&str>, default: usize, min: usize, max: usize) -> ApiResult<usize> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    if raw.is_empty() {
        return Ok(default);
    }
    let n: i64 = raw
        .parse()
        .map_err(|_| ApiError::validation(format!("Query parameter must be an integer, got {raw:?}")))?;
    if n < 0 || (n as usize) < min {
        return Err(ApiError::validation(format!(
            "Query parameter must be >= {min}, got {n}"
        )));
    }
    Ok((n as usize).min(max))
}

pub fn ok(value: Value) -> Response {
    write_json(StatusCode::OK, value)
}

pub fn created(value: Value) -> Response {
    write_json(StatusCode::CREATED, value)
}

pub fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

pub fn field_error(field: &str, message: &str) -> Value {
    json!({ "field": field, "message": message })
}
