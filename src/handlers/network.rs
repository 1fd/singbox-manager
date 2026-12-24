//! Overview dashboard telemetry: host/network info, NAT probe and long-range
//! traffic history for the 今日 / 7 天 chart tabs.
use crate::error::ApiError;
use crate::httputil::ok;
use crate::policy::PolicyConfig;
use crate::state::AppState;
use axum::{
    extract::{Query, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

pub async fn get(State(state): State<AppState>) -> Response {
    let cfg = state.policy.get();
    let mut v = state.hostinfo.snapshot().await;
    v["dns"] = json!(dns_labels(&cfg));
    v["tun_active"] = json!(cfg
        .inbounds
        .iter()
        .any(|i| i.enabled && i.kind.eq_ignore_ascii_case("tun")));
    ok(v)
}

pub async fn nat(State(state): State<AppState>) -> Response {
    let result = state.hostinfo.probe_nat(true).await;
    ok(json!({ "nat": result }))
}

#[derive(Debug, Deserialize, Default)]
pub struct RangeQuery {
    #[serde(default)]
    pub range: Option<String>,
}

pub async fn traffic_history(
    State(state): State<AppState>,
    Query(q): Query<RangeQuery>,
) -> Response {
    let range = q.range.as_deref().unwrap_or("today");
    if range != "today" && range != "week" {
        return ApiError::validation("range 必须是 today 或 week").into_response();
    }
    ok(state.hostinfo.traffic_series(range))
}

/// Display labels for the configured split-DNS upstreams (`local`, `remote`).
fn dns_labels(cfg: &PolicyConfig) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in ["local", "remote"] {
        let Some(s) = cfg.dns.servers.iter().find(|s| s.tag == tag) else {
            continue;
        };
        let raw = s.server.trim();
        let label = if s.kind == "local" || raw.is_empty() {
            "local".to_string()
        } else {
            let stripped = raw
                .split_once("://")
                .map(|(_, rest)| rest)
                .unwrap_or(raw);
            stripped.trim_end_matches('/').to_string()
        };
        if !label.is_empty() && !out.contains(&label) {
            out.push(label);
        }
    }
    out
}
