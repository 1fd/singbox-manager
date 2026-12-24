use crate::error::ApiError;
use crate::httputil::{ok, parse_int_param};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::{sse::Event, IntoResponse, Response, Sse},
};
use serde_json::json;
use std::{collections::HashMap, convert::Infallible, time::Duration};

pub async fn list(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = match parse_int_param(q.get("limit").map(|s| s.as_str()), 20, 1, 100) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let offset = match parse_int_param(q.get("offset").map(|s| s.as_str()), 0, 0, 1_000_000) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let (items, total) = state.repo.list(limit, offset);
    ok(json!({ "items": items, "total": total, "limit": limit, "offset": offset }))
}

pub async fn get(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.repo.get(&id) {
        Some(t) => ok(json!(t)),
        None => ApiError::not_found("任务不存在").into_response(),
    }
}

pub async fn cancel(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.manager.cancel(&id) {
        Ok(t) => ok(json!(t)),
        Err(e) => e.into_response(),
    }
}

/// SSE stream. Replays persisted logs from `Last-Event-ID`, then subscribes
/// to the live broker. Terminal tasks replay + emit status/done and close.
pub async fn stream(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(task) = state.repo.get(&id) else {
        return ApiError::not_found("任务不存在").into_response();
    };

    let last: u64 = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);

    let terminal = task.status.is_terminal();
    let status_label = serde_json::to_value(&task.status)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "unknown".into());
    let task_error = task.error.clone();
    let repo = state.repo.clone();

    // Only live tasks need a broker channel. Terminal streams replay entirely
    // from the repository — subscribing for them would allocate a channel that
    // is never cleaned up (one 512-slot ring buffer per historical view).
    let rx = if terminal {
        None
    } else {
        Some(state.broker.subscribe(&id))
    };

    let s = async_stream::stream! {
        for line in task.logs.iter().filter(|l| l.seq > last) {
            yield Ok::<_, Infallible>(
                Event::default()
                    .id(line.seq.to_string())
                    .event("log")
                    .data(serde_json::to_string(line).unwrap_or_default()),
            );
        }

        if terminal {
            yield Ok(Event::default()
                .event("status")
                .data(json!({ "status": status_label, "error": task_error }).to_string()));
            yield Ok(Event::default()
                .event("done")
                .data(json!({ "status": status_label }).to_string()));
            return;
        }

        // Narrow the race where the task finished between the initial read and
        // the stream being polled: replay-based completion instead of waiting
        // for a `done` broadcast that will never arrive for a late subscriber.
        if let Some(t) = repo.get(&id) {
            if t.status.is_terminal() {
                let label = serde_json::to_value(&t.status)
                    .ok()
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_else(|| "unknown".into());
                yield Ok(Event::default()
                    .event("status")
                    .data(json!({ "status": label, "error": t.error }).to_string()));
                yield Ok(Event::default()
                    .event("done")
                    .data(json!({ "status": label }).to_string()));
                return;
            }
        }

        let Some(mut rx) = rx else { return; };
        loop {
            match tokio::time::timeout(Duration::from_secs(600), rx.recv()).await {
                Ok(Ok(ev)) => {
                    if ev.kind == "log" && ev.seq <= last as i64 {
                        continue; // already covered by replay
                    }
                    let mut e = Event::default()
                        .event(ev.kind.clone())
                        .data(ev.payload.to_string());
                    if ev.seq > 0 && ev.seq < i64::MAX - 1 {
                        e = e.id(ev.seq.to_string());
                    }
                    let done = ev.kind == "done";
                    yield Ok(e);
                    if done {
                        break;
                    }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                // Lagged: skip the gap rather than breaking the stream.
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Err(_) => break, // idle timeout
            }
        }
    };

    Sse::new(s)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}
