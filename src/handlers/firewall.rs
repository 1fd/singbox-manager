//! Firewall / transparent-proxy endpoints. Applying rules is always explicit:
//! `POST /firewall/apply` is the only endpoint that touches the kernel.
//!
//! Two layers cooperate here and the handler keeps them in sync:
//! * the **kernel** side (nftables table + policy routing) built by
//!   `crate::firewall`, and
//! * the **sing-box** side (a tun / tproxy inbound in the policy document).
//! Without the inbound the rules would redirect traffic into a port nobody
//! listens on, so `apply` creates it and recompiles the config.
use crate::error::ApiError;
use crate::firewall::{self, Mode};
use crate::httputil::{ok, ValidJson};
use crate::policy;
use crate::state::AppState;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

pub async fn status(State(state): State<AppState>) -> Response {
    ok(firewall::status(&state.exec, &state.cfg).await)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    pub mode: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub allow_ports: Vec<u16>,
}

fn build(body: &PlanRequest) -> Result<firewall::Plan, ApiError> {
    let mode = Mode::parse(&body.mode).map_err(ApiError::validation)?;
    Ok(firewall::build_plan(mode, body.port, &body.allow_ports))
}

/// Compile the current policy and restart the kernel. Returns the task (when
/// one was scheduled) and a non-fatal error string for the caller to report.
fn restart_after_change(
    state: &AppState,
    reason: String,
) -> (Option<crate::task::Task>, Option<String>) {
    let cfg = state.policy.get();
    let errors = policy::validate(&cfg);
    if !errors.is_empty() {
        return (None, Some(format!("策略校验失败：{}", errors.len())));
    }
    let (_, content) = state.compiled.get(&state.policy, state.rule_sets());
    match state
        .lifecycle
        .apply_and_restart(format!("{content}\n"), reason)
    {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(e.message)),
    }
}

/// Port the plan will actually use: an explicit value wins, otherwise the
/// existing tproxy inbound port, otherwise sing-box's conventional 7895.
fn effective_port(state: &AppState, requested: u16) -> u16 {
    if requested > 0 {
        return requested;
    }
    state
        .policy
        .get()
        .inbounds
        .iter()
        .find(|i| matches!(i.kind.as_str(), "tproxy" | "redirect") && i.enabled)
        .map(|i| i.listen_port)
        .filter(|p| *p > 0)
        .unwrap_or(7895)
}

pub async fn plan(State(state): State<AppState>, ValidJson(body): ValidJson<PlanRequest>) -> Response {
    let port = effective_port(&state, body.port);
    match build(&PlanRequest { port, ..body }) {
        Ok(p) => {
            let cfg = state.policy.get();
            ok(json!({
                "plan": firewall::plan_json(&p),
                "inbound": {
                    "present": policy::has_transparent_inbound(&cfg),
                    "port": port,
                },
            }))
        }
        Err(e) => e.into_response(),
    }
}

pub async fn apply(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<PlanRequest>,
) -> Response {
    let port = effective_port(&state, body.port);
    let plan = match build(&PlanRequest { port, ..body }) {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let preview = firewall::plan_json(&plan);

    // 1. Make the kernel side match the request. TUN needs no nftables rules
    //    of its own, so clear any table a previous tproxy/redirect mode left
    //    behind; otherwise those redirects would keep pointing at a stale port.
    let mut log = Vec::new();
    if plan.mode == Mode::Tun {
        match firewall::stop(&state.exec, &state.cfg).await {
            Ok(mut l) => log.append(&mut l),
            Err(e) => return ApiError::internal("清理旧防火墙规则失败").caused_by(e).into_response(),
        }
    }
    match firewall::apply(&state.exec, &state.cfg, &plan).await {
        Ok(mut l) => log.append(&mut l),
        Err(e) => return ApiError::internal("防火墙规则应用失败").caused_by(e).into_response(),
    }

    // 2. Keep the sing-box inbound in sync so the redirect has a listener.
    //    The result mirrors the shape returned by `plan` so the UI can render
    //    both responses with the same code. Switching modes removes the
    //    panel-managed inbound of the previous transparent mode first, so
    //    tproxy and tun never stay enabled side by side.
    let mode = plan.mode.as_str().to_string();
    let mut inbound_tag = String::new();
    if plan.mode != Mode::Off {
        let mut tag = String::new();
        let mutated = state.policy.mutate(|cfg| {
            let stale: &[&str] = match mode.as_str() {
                "tun" => &["tproxy", "redirect"],
                "tproxy" | "redirect" => &["tun"],
                _ => &[],
            };
            for kind in stale {
                while policy::remove_managed_inbound(cfg, kind).is_some() {}
            }
            tag = policy::ensure_transparent_inbound(cfg, &mode, port)
                .map_err(|e| ApiError::validation(e.message))?;
            Ok(())
        });
        match mutated {
            Ok(_) => inbound_tag = tag,
            Err(e) => {
                return ApiError::internal("防火墙已应用，但入站同步失败")
                    .caused_by(e.message)
                    .into_response();
            }
        }
    }
    let inbound = json!({
        "present": !inbound_tag.is_empty(),
        "port": port,
        "tag": inbound_tag,
        "note": if inbound_tag.is_empty() {
            String::new()
        } else {
            format!("已同步入站 {inbound_tag}（{mode}）")
        },
    });

    // 3. Compile + restart so the kernel picks up the new inbound. A task is
    //    returned to the caller for the console; failures here are reported
    //    but do not roll the firewall back (the rules are harmless on their
    //    own and the user can retry from the policy page).
    let (task, apply_error) =
        restart_after_change(&state, format!("apply transparent proxy ({mode})"));

    ok(json!({
        "plan": preview,
        "log": log,
        "applied": true,
        "inbound": inbound,
        "task": task,
        "apply_error": apply_error,
    }))
}

pub async fn stop(State(state): State<AppState>) -> Response {
    let log = match firewall::stop(&state.exec, &state.cfg).await {
        Ok(log) => log,
        Err(e) => return ApiError::internal("清理防火墙规则失败").caused_by(e).into_response(),
    };
    // Turning transparent proxying off should also stop sing-box from
    // capturing traffic; only panel-managed inbounds are removed.
    let mut removed = Vec::new();
    let _ = state.policy.mutate(|cfg| {
        for mode in ["tun", "tproxy"] {
            while let Some(tag) = policy::remove_managed_inbound(cfg, mode) {
                removed.push(tag);
            }
        }
        Ok(())
    });
    // Recompile + restart so the removed inbound is really gone (otherwise a
    // TUN device or tproxy listener lingers until the next policy apply).
    let (task, apply_error) =
        restart_after_change(&state, "disable transparent proxy".to_string());
    ok(json!({
        "log": log,
        "applied": true,
        "removed_inbounds": removed,
        "task": task,
        "apply_error": apply_error,
    }))
}
