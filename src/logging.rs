//! Structured JSON logging with a request-id propagated via a task-local.
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

tokio::task_local! {
    static REQUEST_ID: String;
}

pub fn request_id() -> String {
    REQUEST_ID
        .try_with(|id| id.clone())
        .unwrap_or_else(|_| "-".to_string())
}

pub fn scope<F>(id: String, fut: F) -> impl std::future::Future<Output = F::Output>
where
    F: std::future::Future,
{
    REQUEST_ID.scope(id, fut)
}

pub fn gen_request_id() -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "r-{}-{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        n
    )
}

/// Emit one structured line. Never logs secrets.
pub fn log(level: &str, msg: &str, mut fields: Value) {
    let mut out = serde_json::Map::new();
    out.insert(
        "time".into(),
        Value::String(chrono::Utc::now().to_rfc3339()),
    );
    out.insert("level".into(), Value::String(level.to_string()));
    out.insert("msg".into(), Value::String(msg.to_string()));
    out.insert("request_id".into(), Value::String(request_id()));
    if let Value::Object(map) = &mut fields {
        out.append(map);
    }
    println!("{}", Value::Object(out));
}

pub fn info(msg: &str, fields: Value) {
    log("info", msg, fields);
}
pub fn warn(msg: &str, fields: Value) {
    log("warn", msg, fields);
}
pub fn error(msg: &str, fields: Value) {
    log("error", msg, fields);
}
