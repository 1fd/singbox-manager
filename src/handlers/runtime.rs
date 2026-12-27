//! Runtime endpoints backed by the Clash API.
use crate::error::ApiError;
use crate::httputil::{ok, ValidJson};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn overview(State(state): State<AppState>) -> Response {
    let targets = state.latency.targets();
    let snapshot = state.runtime.snapshot(&targets).await;
    ok(snapshot)
}

/// Current probe targets + the last measured latency block (no probing).
pub async fn latency_get(State(state): State<AppState>) -> Response {
    ok(json!({
        "targets": state.latency.targets(),
        "latency": state.runtime.cached_latency(),
    }))
}

/// Outbound used by overview latency probes marked `via: proxy`.
///
/// This must be the proxy node group, not `settings.default_outbound`: the
/// routing default may be `direct` (the rule-mode default), which would make
/// "proxied" latency readings silently measure a direct connection.
fn latency_proxy_outbound(cfg: &crate::policy::PolicyConfig) -> String {
    if cfg
        .groups
        .iter()
        .any(|g| g.enabled && g.tag == crate::policy::PROXY_GROUP)
    {
        crate::policy::PROXY_GROUP.to_string()
    } else if !cfg.settings.default_outbound.trim().is_empty() {
        cfg.settings.default_outbound.clone()
    } else {
        crate::policy::PROXY_GROUP.to_string()
    }
}

/// Probe every configured target right now and return the fresh readings.
/// `?force=1` (manual click) bypasses the short reuse window.
pub async fn latency_refresh(
    State(state): State<AppState>,
    Query(q): Query<RefreshQuery>,
) -> Response {
    let cfg = state.policy.get();
    let targets = state.latency.targets();
    let proxy_outbound = latency_proxy_outbound(&cfg);
    let force = matches!(q.force.as_deref(), Some("1") | Some("true"));
    let latency = if force {
        state
            .runtime
            .refresh_latency_force(&proxy_outbound, &targets)
            .await
    } else {
        state
            .runtime
            .refresh_latency(&proxy_outbound, &targets)
            .await
    };
    ok(json!({ "targets": targets, "latency": latency }))
}

#[derive(Debug, Deserialize, Default)]
pub struct RefreshQuery {
    #[serde(default)]
    pub force: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyConfigRequest {
    pub targets: Vec<crate::latency::Target>,
}

/// Replace the probe target list. The cached readings are dropped so the next
/// refresh measures the new list instead of reusing the old fingerprint.
pub async fn latency_config(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<LatencyConfigRequest>,
) -> Response {
    match state.latency.set(body.targets) {
        Ok(targets) => {
            state.runtime.invalidate_latency();
            ok(json!({ "targets": targets }))
        }
        Err(e) => ApiError::validation(e).into_response(),
    }
}

pub async fn latency_reset(State(state): State<AppState>) -> Response {
    match state.latency.reset() {
        Ok(targets) => {
            state.runtime.invalidate_latency();
            ok(json!({ "targets": targets }))
        }
        Err(e) => ApiError::validation(e).into_response(),
    }
}

pub async fn connections(State(state): State<AppState>) -> Response {
    match state.runtime.connections().await {
        Ok(v) => ok(v),
        Err(e) => ApiError::unavailable("无法读取连接列表").caused_by(e).into_response(),
    }
}

pub async fn close_all(State(state): State<AppState>) -> Response {
    match state.runtime.close(None).await {
        Ok(()) => ok(json!({ "message": "已断开全部连接" })),
        Err(e) => ApiError::unavailable("断开连接失败").caused_by(e).into_response(),
    }
}

pub async fn close_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.runtime.close(Some(&id)).await {
        Ok(()) => ok(json!({ "message": "连接已断开", "id": id })),
        Err(e) => ApiError::unavailable("断开连接失败").caused_by(e).into_response(),
    }
}

pub async fn proxies(State(state): State<AppState>) -> Response {
    match state.runtime.proxies().await {
        Ok(v) => ok(v),
        Err(e) => ApiError::unavailable("无法读取代理列表").caused_by(e).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelayRequest {
    pub target: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub timeout_ms: u64,
}

pub async fn delay(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<DelayRequest>,
) -> Response {
    if body.target.trim().is_empty() {
        return ApiError::validation("target 不能为空").into_response();
    }
    let url = if body.url.trim().is_empty() {
        "https://www.gstatic.com/generate_204"
    } else {
        body.url.trim()
    };
    let timeout = if body.timeout_ms == 0 {
        3000
    } else {
        body.timeout_ms.clamp(500, 10_000)
    };
    match state
        .runtime
        .probe(body.target.trim(), url, timeout)
        .await
    {
        Ok(ms) => {
            state.history.record(body.target.trim(), Some(ms), url);
            ok(json!({ "target": body.target, "delay": ms }))
        }
        Err(e) => {
            // A failed probe is a data point too: availability is derived from it.
            state.history.record(body.target.trim(), None, url);
            ApiError::unavailable("测速失败").caused_by(e).into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    #[serde(default)]
    pub hours: Option<i64>,
    /// Comma-separated tags; empty means every tag with history.
    #[serde(default)]
    pub tags: Option<String>,
}

/// Probe history + derived stats (availability / p50 / jitter / score).
pub async fn delay_history(
    State(state): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> Response {
    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 30);
    let tags: Vec<String> = q
        .tags
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    ok(state.history.snapshot(hours, &tags))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitProbeRequest {
    /// Node tags to probe. Empty = every enabled proxy node.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Probe the real exit geolocation of one or more nodes and persist the result.
///
/// Mock mode answers instantly from a per-tag profile; real mode starts a
/// throwaway kernel per node, so the requests are serialised to stay inside the
/// echo service's rate limit.
pub async fn probe_exit(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<ExitProbeRequest>,
) -> Response {
    let policy = state.policy.get();
    let wanted: Vec<String> = body
        .tags
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();

    let targets: Vec<crate::policy::Node> = if wanted.is_empty() {
        policy
            .nodes
            .iter()
            .filter(|n| n.enabled && !matches!(n.kind.as_str(), "direct" | "block"))
            .cloned()
            .collect()
    } else {
        let mut out = Vec::new();
        for tag in &wanted {
            match policy.nodes.iter().find(|n| &n.tag == tag) {
                Some(n) if !matches!(n.kind.as_str(), "direct" | "block") => out.push(n.clone()),
                Some(_) => {
                    return ApiError::validation(format!("{tag} 是 direct/block，没有出口可探测"))
                        .into_response()
                }
                None => return ApiError::not_found(format!("节点 {tag}")).into_response(),
            }
        }
        out
    };

    if targets.is_empty() {
        return ApiError::validation("没有可探测的节点").into_response();
    }

    let real = state.cfg.is_real();
    let mut results: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    let mut observed: std::collections::HashMap<String, crate::exit::ExitInfo> =
        std::collections::HashMap::new();
    for node in &targets {
        match crate::exit::probe(&state.cfg, node).await {
            Ok(info) => {
                results.push(json!({ "tag": node.tag, "exit": info }));
                observed.insert(node.tag.clone(), info);
            }
            Err(e) => errors.push(json!({ "tag": node.tag, "error": e })),
        }
        // One request per node against a free echo service; keep it polite.
        if real {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        }
    }

    if !observed.is_empty() {
        // Derived data: no backup snapshot, or a few probe runs would push every
        // real edit out of the 20-file backup window.
        if let Err(e) = state.policy.mutate_unbacked(|cfg| {
            for n in cfg.nodes.iter_mut() {
                if let Some(info) = observed.get(&n.tag) {
                    n.exit = Some(info.clone());
                }
            }
            Ok(())
        }) {
            return e.into_response();
        }
    }

    ok(json!({
        "probed": results.len(),
        "failed": errors.len(),
        "results": results,
        "errors": errors,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeedRequest {
    /// Node tags to test. Empty = every enabled proxy node.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Download URL; empty uses the Fallback default test URL.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub timeout_ms: u64,
}

/// Download-speed probe for one or more nodes (bytes/s + time to first byte).
///
/// Mock mode answers instantly from a deterministic per-tag profile; real mode
/// starts a throwaway kernel per node and fetches `url` through it with curl,
/// so the nodes are tested one at a time with a short pause between them.
pub async fn probe_speed(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<SpeedRequest>,
) -> Response {
    let policy = state.policy.get();
    let wanted: Vec<String> = body
        .tags
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();

    let targets: Vec<crate::policy::Node> = if wanted.is_empty() {
        policy
            .nodes
            .iter()
            .filter(|n| n.enabled && !matches!(n.kind.as_str(), "direct" | "block"))
            .cloned()
            .collect()
    } else {
        let mut out = Vec::new();
        for tag in &wanted {
            match policy.nodes.iter().find(|n| &n.tag == tag) {
                Some(n) if !matches!(n.kind.as_str(), "direct" | "block") => out.push(n.clone()),
                Some(_) => {
                    return ApiError::validation(format!("{tag} 是 direct/block，无法测速"))
                        .into_response()
                }
                None => return ApiError::not_found(format!("节点 {tag}")).into_response(),
            }
        }
        out
    };

    if targets.is_empty() {
        return ApiError::validation("没有可测速的节点").into_response();
    }

    let url = if body.url.trim().is_empty() {
        crate::policy::FALLBACK_TEST_URL
    } else {
        body.url.trim()
    };
    if !(url.starts_with("http://") || url.starts_with("https://"))
        || url.chars().any(|c| c.is_whitespace())
    {
        return ApiError::validation("测速地址必须以 http:// 或 https:// 开头，且不能包含空格")
            .into_response();
    }
    let timeout = if body.timeout_ms == 0 {
        10_000
    } else {
        body.timeout_ms.clamp(2000, 15_000)
    };

    let real = state.cfg.is_real();
    let mut results: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    for node in &targets {
        match crate::speed::probe(&state.cfg, node, url, timeout).await {
            Ok(info) => results.push(json!({
                "tag": node.tag,
                "speed": {
                    "bytes_per_sec": info.bytes_per_sec,
                    "bytes": info.bytes,
                    "latency_ms": info.latency_ms,
                    "total_ms": info.total_ms,
                }
            })),
            Err(e) => errors.push(json!({ "tag": node.tag, "error": e })),
        }
        if real {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }

    ok(json!({
        "probed": results.len(),
        "failed": errors.len(),
        "results": results,
        "errors": errors,
    }))
}

pub async fn version(State(state): State<AppState>) -> Response {    if state.runtime.is_mock() {
        return ok(json!({ "version": "v1.12.4", "mock": true }));
    }
    match state.runtime.client().version().await {
        Ok(v) => ok(v),
        Err(e) => ApiError::unavailable("无法读取内核版本").caused_by(e).into_response(),
    }
}
