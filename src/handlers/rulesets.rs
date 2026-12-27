//! Custom rule-set sources: CRUD for user-supplied rule-set URLs plus a
//! "refresh now" endpoint that downloads every managed and custom rule-set,
//! recompiles the policy when something changed and restarts the kernel.
use crate::error::ApiError;
use crate::httputil::{ok, ValidJson};
use crate::rulesets::{CustomRuleSet, RuleSetInput};
use crate::state::AppState;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn list(State(state): State<AppState>) -> Response {
    ok(state.rulesets.view())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    pub items: Vec<RuleSetInput>,
}

pub async fn save(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<SaveRequest>,
) -> Response {
    let prev = state.rulesets.list();
    match state.rulesets.set(body.items) {
        Ok(next) => {
            // A renamed tag (same id, new tag) or a removed rule-set must not
            // leave custom rules pointing at the old tag, otherwise the rules
            // list and the rule-set list show different names.
            sync_policy_references(&state, &prev, &next);
            // Removing / disabling / re-tagging a custom rule-set deletes its
            // downloaded file right away. If the *applied* config still lists
            // that tag, the next kernel restart would fail on the missing file,
            // so recompile & apply immediately to drop the stale definition.
            let mut view = state.rulesets.view();
            if let Some(err) = sync_applied_config(&state).await {
                view["apply_error"] = json!(err);
            }
            ok(view)
        }
        Err(e) => ApiError::validation(e).into_response(),
    }
}

/// Rewrite `rule_set` references in the policy when a custom rule-set is
/// renamed (same id, different tag) or removed (`new` tag = ""), so custom
/// rules follow the rule-set list instead of dangling on the old tag.
fn sync_policy_references(state: &AppState, prev: &[CustomRuleSet], next: &[CustomRuleSet]) {
    let mut changes: Vec<(String, String)> = Vec::new();
    for old in prev {
        match next.iter().find(|n| n.id == old.id) {
            Some(n) if n.tag != old.tag => changes.push((old.tag.clone(), n.tag.clone())),
            None => changes.push((old.tag.clone(), String::new())),
            _ => {}
        }
    }
    if changes.is_empty() {
        return;
    }
    if let Err(e) = state.policy.mutate(|cfg| {
        for (old, new) in &changes {
            crate::policy::rename_rule_set_references(cfg, old, new);
        }
        Ok(())
    }) {
        crate::logging::warn(
            "rule-set reference sync failed",
            json!({ "error": e.message, "changes": changes }),
        );
    }
}

/// Tags referenced by `route.rule_set` in the on-disk config that are no
/// longer provided by the current policy/geo/custom rule-set state.
fn stale_rule_set_tags(applied: &[String], available: &[String]) -> Vec<String> {
    applied
        .iter()
        .filter(|t| !available.iter().any(|a| a == *t))
        .cloned()
        .collect()
}

/// Recompile and apply the policy when the applied config references a
/// rule-set tag that no longer exists (e.g. a custom rule-set was deleted).
/// Returns `None` when nothing needed syncing or the apply succeeded.
async fn sync_applied_config(state: &AppState) -> Option<String> {
    let current = state.configfile.get().await.ok()?;
    let content = current.get("content").and_then(Value::as_str).unwrap_or("");
    let parsed: Value = serde_json::from_str(content).ok()?;
    let applied: Vec<String> = parsed
        .pointer("/route/rule_set")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("tag").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if applied.is_empty() {
        return None;
    }
    let available: Vec<String> = state
        .rule_sets()
        .iter()
        .filter_map(|s| s.get("tag").and_then(Value::as_str).map(str::to_string))
        .collect();
    let stale = stale_rule_set_tags(&applied, &available);
    if stale.is_empty() {
        return None;
    }
    let cfg = state.policy.get();
    let errors = crate::policy::validate(&cfg);
    if !errors.is_empty() {
        return Some(format!(
            "已移除的规则集（{}）仍被当前配置引用，但策略校验失败，未自动应用",
            stale.join("、")
        ));
    }
    let compiled = crate::policy::compile_with(&cfg, state.rule_sets());
    let content = match serde_json::to_string_pretty(&compiled) {
        Ok(s) => format!("{s}\n"),
        Err(e) => return Some(format!("编译配置失败：{e}")),
    };
    match state
        .lifecycle
        .apply_and_restart(content, "同步规则集".into())
    {
        Ok(task) => match crate::rulesets::wait_task(state, &task.id).await {
            Ok(()) => None,
            Err(e) => Some(e),
        },
        Err(e) => Some(e.message),
    }
}

pub async fn refresh(State(state): State<AppState>) -> Response {
    match crate::rulesets::refresh_all(&state).await {
        Ok(outcome) => ok(serde_json::to_value(outcome).unwrap_or_default()),
        Err(e) => ApiError::conflict(e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_tags_are_detected() {
        let applied = vec!["geosite-cn".to_string(), "t4verify".to_string()];
        let available = vec!["geosite-cn".to_string(), "geoip-cn".to_string()];
        assert_eq!(stale_rule_set_tags(&applied, &available), vec!["t4verify"]);
        assert!(stale_rule_set_tags(&available, &available).is_empty());
        assert!(stale_rule_set_tags(&[], &available).is_empty());
    }
}
