//! Policy endpoints: the structured editor surface for nodes, strategies,
//! rules, inbounds, DNS and global settings. Controllers only parse/validate
//! and delegate — all business rules live in `crate::policy::Store`.
use crate::error::{ApiError, ApiResult};
use crate::httputil::{created, ok, ValidJson};
use crate::plan;
use crate::policy::{
    self, DnsConfig, DnsRule, GlobalSettings, Group, GroupInput, Inbound, InboundInput, Node,
    NodeInput, PolicyConfig, Rule, RuleInput,
};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{json, Value};

fn respond(result: ApiResult<PolicyConfig>) -> Response {
    match result {
        Ok(cfg) => ok(json!(cfg)),
        Err(e) => e.into_response(),
    }
}

fn not_found(what: &str) -> ApiError {
    ApiError::not_found(format!("{what}不存在"))
}

fn duplicate(kind: &str, tag: &str) -> ApiError {
    ApiError::conflict(format!("{kind} tag {tag:?} 已存在"))
}

// ---------------------------------------------------------------------------
// Whole document
// ---------------------------------------------------------------------------

pub async fn get(State(state): State<AppState>) -> Response {
    ok(json!(state.policy.get()))
}

pub async fn put(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<PolicyConfig>,
) -> Response {
    respond(state.policy.put(body))
}

pub async fn catalog() -> Response {
    ok(policy::catalog())
}

pub async fn compiled(State(state): State<AppState>) -> Response {
    let (compiled, content) = state.compiled.get(&state.policy, state.rule_sets());
    ok(json!({
        "config": compiled,
        "content": content,
        "errors": policy::validate(&state.policy.get()),
        "warnings": policy::route_warnings(&state.policy.get()),
        "revision": state.policy.revision(),
    }))
}

pub async fn reset(State(state): State<AppState>) -> Response {
    respond(state.policy.put(PolicyConfig::default()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRequest {
    #[serde(default)]
    pub reason: String,
    #[serde(default = "restart_default")]
    pub restart: bool,
    /// `plan_id` from `GET /api/v1/policy/plan`. When present the compiled
    /// config must still hash to the same value, otherwise the user is about
    /// to apply something they never previewed.
    #[serde(default)]
    pub plan_id: String,
}

fn restart_default() -> bool {
    true
}

/// What would change if we applied the current policy right now.
pub async fn plan(State(state): State<AppState>) -> Response {
    let cfg = state.policy.get();
    let errors = policy::validate(&cfg);
    let (compiled, _) = state.compiled.get(&state.policy, state.rule_sets());
    let current = match state.configfile.get().await {
        Ok(v) => v
            .get("content")
            .and_then(|c| c.as_str())
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    let diff = plan::diff(&current, &compiled);
    ok(json!({
        "plan": diff,
        "errors": errors,
        "warnings": policy::route_warnings(&cfg),
        "revision": state.policy.revision(),
        "config_path": state.cfg.config_path,
        "has_current": !current.is_null(),
    }))
}

/// Compile the policy into a real sing-box config, then either save it or
/// save + restart via one atomic task (no 409 race between write and restart).
pub async fn apply(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<ApplyRequest>,
) -> Response {
    let cfg = state.policy.get();
    let errors = policy::validate(&cfg);
    if !errors.is_empty() {
        return ApiError::validation("策略配置不合法，无法应用")
            .with_details(errors)
            .into_response();
    }
    let compiled = policy::compile_with(&cfg, state.rule_sets());
    if !body.plan_id.trim().is_empty() {
        let actual = plan::plan_id(&compiled);
        if actual != body.plan_id.trim() {
            return ApiError::conflict("配置在预览之后发生了变化，请重新预览")
                .with_details(vec![json!({
                    "field": "plan_id",
                    "message": format!("预览为 {}，当前为 {}（revision {}）", body.plan_id.trim(), actual, state.policy.revision()),
                })])
                .into_response();
        }
    }
    let content = match serde_json::to_string_pretty(&compiled) {
        Ok(s) => format!("{s}\n"),
        Err(e) => return ApiError::internal("cannot serialize config").caused_by(e).into_response(),
    };
    let reason = if body.reason.trim().is_empty() {
        "apply policy configuration".to_string()
    } else {
        body.reason.clone()
    };

    if !body.restart {
        return match state.configfile.save(&content).await {
            Ok(v) => ok(json!({ "saved": v, "config": compiled, "restart": false })),
            Err(e) => e.into_response(),
        };
    }
    match state.lifecycle.apply_and_restart(content, reason) {
        Ok(t) => created(json!({ "task": t, "config": compiled, "restart": true })),
        Err(e) => e.into_response(),
    }
}

pub async fn backups(State(state): State<AppState>) -> Response {
    let items = state.policy.list_backups();
    ok(json!({ "items": items, "total": items.len() }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreRequest {
    pub name: String,
}

pub async fn restore_backup(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<RestoreRequest>,
) -> Response {
    respond(state.policy.restore_backup(&body.name))
}

// ---------------------------------------------------------------------------
// Nodes (proxy outbounds)
// ---------------------------------------------------------------------------

pub async fn create_node(
    State(state): State<AppState>,
    ValidJson(input): ValidJson<NodeInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if cfg.nodes.iter().any(|n| n.tag == input.tag) {
            return Err(duplicate("节点", &input.tag));
        }
        let tag = input.tag.clone();
        cfg.nodes.push(Node::from_input(input));
        policy::sync_groups_with_nodes(cfg, &[tag]);
        Ok(())
    }))
}

pub async fn update_node(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ValidJson(input): ValidJson<NodeInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if cfg.nodes.iter().any(|n| n.id != id && n.tag == input.tag) {
            return Err(duplicate("节点", &input.tag));
        }
        if !cfg.nodes.iter().any(|n| n.id == id) {
            return Err(not_found("节点"));
        }
        let new_tag = input.tag.clone();
        let mut node = Node::from_input(input);
        node.id = id.clone();
        let mut old_tag = String::new();
        if let Some(slot) = cfg.nodes.iter_mut().find(|n| n.id == id) {
            old_tag = slot.tag.clone();
            // Renaming keeps the cached exit; a new dial target invalidates it.
            if crate::policy::exit_still_valid(slot, &node) {
                node.exit = slot.exit.clone();
            }
            *slot = node;
        }
        // Groups, rules, DNS detours and default_outbound all name this node by
        // tag; carry the rename through them instead of rejecting it.
        crate::policy::rename_references(cfg, &old_tag, &new_tag);
        Ok(())
    }))
}

pub async fn delete_node(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        let tag = cfg
            .nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.tag.clone())
            .ok_or_else(|| not_found("节点"))?;
        let groups: Vec<String> = cfg
            .groups
            .iter()
            .filter(|g| g.members.contains(&tag))
            .map(|g| g.tag.clone())
            .collect();
        let rules: Vec<String> = cfg
            .rules
            .iter()
            .filter(|r| r.outbound == tag)
            .map(|r| r.name.clone())
            .collect();
        if !groups.is_empty()
            || !rules.is_empty()
            || cfg.settings.default_outbound == tag
        {
            return Err(ApiError::conflict(format!(
                "节点 {tag:?} 仍被引用（策略组: {groups:?}, 规则: {rules:?}），请先解除引用"
            )));
        }
        cfg.nodes.retain(|n| n.id != id);
        policy::sync_groups_with_nodes(cfg, &[]);
        Ok(())
    }))
}

// ---------------------------------------------------------------------------
// Groups (policy strategies)
// ---------------------------------------------------------------------------

pub async fn create_group(
    State(state): State<AppState>,
    ValidJson(input): ValidJson<GroupInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if cfg.groups.iter().any(|g| g.tag == input.tag) {
            return Err(duplicate("策略组", &input.tag));
        }
        cfg.groups.push(Group::from_input(input));
        Ok(())
    }))
}

pub async fn update_group(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ValidJson(input): ValidJson<GroupInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if cfg.groups.iter().any(|g| g.id != id && g.tag == input.tag) {
            return Err(duplicate("策略组", &input.tag));
        }
        if !cfg.groups.iter().any(|g| g.id == id) {
            return Err(not_found("策略组"));
        }
        let mut group = Group::from_input(input);
        group.id = id.clone();
        let mut old_tag = String::new();
        if let Some(slot) = cfg.groups.iter_mut().find(|g| g.id == id) {
            old_tag = slot.tag.clone();
            *slot = group.clone();
        }
        // Other groups, rules, DNS detours and default_outbound may name this
        // group; rename those references too.
        crate::policy::rename_references(cfg, &old_tag, &group.tag);
        Ok(())
    }))
}

pub async fn delete_group(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        let tag = cfg
            .groups
            .iter()
            .find(|g| g.id == id)
            .map(|g| g.tag.clone())
            .ok_or_else(|| not_found("策略组"))?;
        let rules: Vec<String> = cfg
            .rules
            .iter()
            .filter(|r| r.outbound == tag)
            .map(|r| r.name.clone())
            .collect();
        let parents: Vec<String> = cfg
            .groups
            .iter()
            .filter(|g| g.members.contains(&tag))
            .map(|g| g.tag.clone())
            .collect();
        if !rules.is_empty() || !parents.is_empty() || cfg.settings.default_outbound == tag {
            return Err(ApiError::conflict(format!(
                "策略组 {tag:?} 仍被引用（规则: {rules:?}, 上层组: {parents:?}），请先解除引用"
            )));
        }
        cfg.groups.retain(|g| g.id != id);
        Ok(())
    }))
}

// ---------------------------------------------------------------------------
// Rules (routing)
// ---------------------------------------------------------------------------

pub async fn create_rule(
    State(state): State<AppState>,
    ValidJson(input): ValidJson<RuleInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        cfg.rules.push(Rule::from_input(input));
        Ok(())
    }))
}

pub async fn update_rule(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ValidJson(input): ValidJson<RuleInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if !cfg.rules.iter().any(|r| r.id == id) {
            return Err(not_found("规则"));
        }
        let mut rule = Rule::from_input(input);
        rule.id = id.clone();
        if let Some(slot) = cfg.rules.iter_mut().find(|r| r.id == id) {
            *slot = rule;
        }
        Ok(())
    }))
}

pub async fn delete_rule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        let before = cfg.rules.len();
        cfg.rules.retain(|r| r.id != id);
        if cfg.rules.len() == before {
            return Err(not_found("规则"));
        }
        Ok(())
    }))
}

// ---------------------------------------------------------------------------
// Node import (share links / Clash YAML / sing-box JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    /// Pasted payload: one or more share links, a base64 bundle, Clash YAML
    /// or a sing-box/v2ray JSON outbound array.
    #[serde(default)]
    pub content: String,
    /// Alternatively fetch the payload from a URL (subscription-style).
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub user_agent: String,
    /// Prefix applied to imported tags so the source stays recognisable.
    #[serde(default)]
    pub prefix: String,
}

/// Parses a payload and merges the result into the node list. Imported nodes
/// are **manual** (`source` stays empty) so a later subscription refresh never
/// prunes them; duplicates are matched by fingerprint and refreshed in place.
pub async fn import_nodes(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<ImportRequest>,
) -> Response {
    let format = if body.format.trim().is_empty() {
        "auto".to_string()
    } else {
        body.format.clone()
    };
    let raw = if !body.url.trim().is_empty() {
        match crate::subscription::fetch(body.url.trim(), &body.user_agent).await {
            Ok(f) => f.body,
            Err(e) => return ApiError::unavailable("拉取失败").caused_by(e).into_response(),
        }
    } else {
        body.content.clone()
    };
    if raw.trim().is_empty() {
        return ApiError::validation("请粘贴节点链接 / 订阅内容，或填写订阅地址").into_response();
    }
    let mut parsed = match crate::subscription::parse(&raw, &format) {
        Ok(n) => n,
        Err(e) => return ApiError::validation("解析失败").caused_by(e).into_response(),
    };
    let prefix = body.prefix.trim();
    if !prefix.is_empty() {
        for p in parsed.iter_mut() {
            p.tag = format!("{prefix}{}", p.tag);
        }
    }
    let total = parsed.len();
    let mut stats = crate::subscription::MergeStats::default();
    let mut rejected: Vec<String> = Vec::new();
    let result = state.policy.mutate(|cfg| {
        // Validate first: a single malformed node must not abort the import.
        let before: std::collections::HashSet<String> =
            cfg.nodes.iter().map(|n| n.tag.clone()).collect();
        let valid: Vec<_> = parsed
            .into_iter()
            .filter(|p| {
                if policy::NODE_TYPES.contains(&p.kind.as_str())
                    && !p.server.trim().is_empty()
                    && p.port > 0
                {
                    true
                } else {
                    rejected.push(format!("{} ({})", p.tag, p.kind));
                    false
                }
            })
            .collect();
        stats = crate::subscription::merge_nodes(&mut cfg.nodes, "", valid, false);
        let added: Vec<String> = cfg
            .nodes
            .iter()
            .filter(|n| !before.contains(&n.tag))
            .map(|n| n.tag.clone())
            .collect();
        policy::sync_groups_with_nodes(cfg, &added);
        Ok(())
    });
    match result {
        Ok(_) => ok(json!({
            "parsed": total,
            "added": stats.added,
            "updated": stats.updated,
            "skipped": total - stats.added - stats.updated,
            "rejected": rejected,
            "rejected_count": rejected.len(),
            "policy": state.policy.get(),
        })),
        Err(e) => e.into_response(),
    }
}

// ---------------------------------------------------------------------------
// Inbounds
// ---------------------------------------------------------------------------

pub async fn create_inbound(
    State(state): State<AppState>,
    ValidJson(input): ValidJson<InboundInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if cfg.inbounds.iter().any(|i| i.tag == input.tag) {
            return Err(duplicate("入站", &input.tag));
        }
        cfg.inbounds.push(Inbound::from_input(input));
        Ok(())
    }))
}

pub async fn update_inbound(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ValidJson(input): ValidJson<InboundInput>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        if cfg.inbounds.iter().any(|i| i.id != id && i.tag == input.tag) {
            return Err(duplicate("入站", &input.tag));
        }
        if !cfg.inbounds.iter().any(|i| i.id == id) {
            return Err(not_found("入站"));
        }
        let mut inbound = Inbound::from_input(input);
        inbound.id = id.clone();
        if let Some(slot) = cfg.inbounds.iter_mut().find(|i| i.id == id) {
            *slot = inbound;
        }
        Ok(())
    }))
}

pub async fn delete_inbound(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        let before = cfg.inbounds.len();
        cfg.inbounds.retain(|i| i.id != id);
        if cfg.inbounds.len() == before {
            return Err(not_found("入站"));
        }
        Ok(())
    }))
}

// ---------------------------------------------------------------------------
// DNS + global settings
// ---------------------------------------------------------------------------

pub async fn put_dns(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<DnsConfig>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        cfg.dns = body;
        Ok(())
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsRuleInput {
    #[serde(default)]
    pub name: String,
    pub server: String,
    #[serde(default)]
    pub conditions: Value,
    #[serde(default)]
    pub invert: bool,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

pub async fn create_dns_rule(
    State(state): State<AppState>,
    ValidJson(input): ValidJson<DnsRuleInput>,
) -> Response {
    // The rule id is generated here so the response can echo the created rule;
    // callers need it to edit or delete the rule afterwards.
    let rule = DnsRule {
        id: format!("dr_{}", crate::ids::short(10)),
        name: input.name,
        server: input.server,
        conditions: input.conditions,
        invert: input.invert,
        enabled: input.enabled,
    };
    let created = rule.clone();
    match state.policy.mutate(move |cfg| {
        cfg.dns.rules.push(rule);
        Ok(())
    }) {
        Ok(policy) => ok(json!({ "rule": created, "policy": policy })),
        Err(e) => e.into_response(),
    }
}

pub async fn update_dns_rule(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ValidJson(input): ValidJson<DnsRuleInput>,
) -> Response {
    let mut updated: Option<DnsRule> = None;
    let result = state.policy.mutate(|cfg| {
        let Some(slot) = cfg.dns.rules.iter_mut().find(|r| r.id == id) else {
            return Err(not_found("DNS 规则"));
        };
        slot.name = input.name;
        slot.server = input.server;
        slot.conditions = input.conditions;
        slot.invert = input.invert;
        slot.enabled = input.enabled;
        updated = Some(slot.clone());
        Ok(())
    });
    match result {
        Ok(policy) => ok(json!({ "rule": updated, "policy": policy })),
        Err(e) => e.into_response(),
    }
}

pub async fn delete_dns_rule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        let before = cfg.dns.rules.len();
        cfg.dns.rules.retain(|r| r.id != id);
        if cfg.dns.rules.len() == before {
            return Err(not_found("DNS 规则"));
        }
        Ok(())
    }))
}

pub async fn put_settings(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<GlobalSettings>,
) -> Response {
    respond(state.policy.mutate(|cfg| {
        cfg.settings = body;
        Ok(())
    }))
}
