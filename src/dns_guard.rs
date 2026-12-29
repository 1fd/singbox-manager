//! DNS upstream guard.
//!
//! The simple panel lets the user configure one or more domestic DNS servers
//! (`local`, `local-2`, …) and one or more foreign DNS servers (`remote`,
//! `remote-2`, …) for split DNS. sing-box itself has no DNS server group, so
//! the panel watches the upstreams: a tiny UDP/TCP DNS probe runs every few
//! seconds, and after a couple of consecutive failures the guard repoints the
//! domestic split rule / `final_dns` to the next healthy domestic server, or
//! to the built-in `default` fallback when none answers. Foreign DoH servers
//! are probed through the kernel's own path for them (their `detour`
//! outbound, normally the proxy group) with a Clash API delay request; if the
//! active one fails and a backup answers, the foreign rule is repointed. When
//! the primary recovers it switches back after a few good probes.
//!
//! The guard only touches the domestic/foreign split rules and a domestic
//! `final_dns`; it skips while another task is running and reverts its own
//! edit if applying fails.

use crate::policy::{
    DnsRule, DnsServer, PolicyConfig, DEFAULT_DNS_SERVER, DEFAULT_DNS_TAG, LOCAL_DNS_TAG,
};
use crate::state::AppState;
use crate::task::Status;
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::RwLock;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

/// How often the background loop probes the custom upstream.
const TICK: Duration = Duration::from_secs(10);
/// Consecutive failed probes before switching to the fallback / a backup.
const FAIL_THRESHOLD: u32 = 2;
/// Consecutive good probes before switching back to the primary upstream.
const RECOVER_THRESHOLD: u32 = 3;
/// Per-probe network timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Clash API delay budget for probing a foreign DoH server.
const PROBE_FOREIGN_TIMEOUT_MS: u64 = 4000;
/// Domain queried by the probe (A record).
const PROBE_DOMAIN: &str = "www.baidu.com";
/// Foreign probe domain (through the proxy); reachable via any healthy proxy.
const PROBE_FOREIGN_DOMAIN: &str = "www.google.com";
const PROBE_ID: u16 = 0x5342;
const FOREIGN_PRIMARY_TAG: &str = "remote";

/// Snapshot of the guard for the UI (`GET /api/v1/dns/status`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct GuardStatus {
    /// A custom domestic upstream is configured and a fallback / backup exists.
    pub active: bool,
    /// Domestic traffic is currently served by a fallback/backup, not `local`.
    pub degraded: bool,
    /// Last domestic probe result (`null` before the first probe / unsupported).
    pub healthy: Option<bool>,
    /// Currently watched domestic upstream, e.g. `udp://127.0.0.1:5353`.
    pub upstream: String,
    /// Fallback server, e.g. `udp://223.5.5.5`.
    pub fallback: String,
    /// Consecutive failed domestic probes.
    pub failures: u32,
    /// Consecutive good domestic probes while degraded.
    pub recover_streak: u32,
    /// RFC 3339 timestamp of the last probe.
    pub last_check: String,
    /// Last probe / apply error, empty when everything is fine.
    pub last_error: String,
    /// Whether the domestic upstream protocol can be probed (UDP / TCP only).
    pub probe_supported: bool,
    /// Currently watched foreign upstream, e.g. `https://1.1.1.1`.
    pub foreign: String,
    /// Foreign traffic is currently served by a backup server.
    pub foreign_degraded: bool,
    /// Last foreign probe result.
    pub foreign_healthy: Option<bool>,
    /// Whether the foreign upstream can be probed (DoH / H3 through the proxy).
    pub foreign_probe_supported: bool,
    /// Consecutive failed foreign probes.
    pub foreign_failures: u32,
    /// Consecutive good foreign probes while degraded.
    pub foreign_recover_streak: u32,
}

#[derive(Debug, Clone, Default)]
struct GuardInner {
    status: GuardStatus,
    /// The domestic fallback/backup switch we made is still in effect.
    degraded: bool,
    /// The foreign backup switch we made is still in effect.
    foreign_degraded: bool,
}

pub struct DnsGuard {
    inner: tokio::sync::Mutex<GuardInner>,
    snapshot: RwLock<GuardStatus>,
}

impl Default for DnsGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl DnsGuard {
    pub fn new() -> Self {
        Self {
            inner: tokio::sync::Mutex::new(GuardInner::default()),
            snapshot: RwLock::new(GuardStatus::default()),
        }
    }

    /// Last published status (never blocks on an in-flight check).
    pub fn status(&self) -> GuardStatus {
        self.snapshot
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Status reconciled with the stored policy, without probing.
    pub fn status_for(&self, state: &AppState) -> GuardStatus {
        let mut st = self.status();
        let cfg = state.policy.get();
        sync_status(&mut st, &cfg, state.cfg.is_real());
        st.degraded = domestic_active_tag(&cfg) != LOCAL_DNS_TAG;
        st.foreign_degraded = foreign_active_tag(&cfg) != FOREIGN_PRIMARY_TAG;
        if !st.active {
            st.degraded = false;
            st.healthy = None;
            st.failures = 0;
            st.recover_streak = 0;
            st.last_error.clear();
        }
        st
    }

    fn publish(&self, inner: &GuardInner) -> GuardStatus {
        let mut st = inner.status.clone();
        st.degraded = inner.degraded;
        st.foreign_degraded = inner.foreign_degraded;
        *self.snapshot.write().unwrap_or_else(|p| p.into_inner()) = st.clone();
        st
    }

    /// Probe the upstreams once and apply any needed route transitions.
    pub async fn check(&self, state: &AppState) -> GuardStatus {
        let mut inner = self.inner.lock().await;
        let cfg = state.policy.get();
        let real = state.cfg.is_real();
        sync_status(&mut inner.status, &cfg, real);
        // Reconcile degradation flags with the current policy on every tick.
        inner.degraded = domestic_active_tag(&cfg) != LOCAL_DNS_TAG;
        inner.foreign_degraded = foreign_active_tag(&cfg) != FOREIGN_PRIMARY_TAG;

        let domestic = sorted_domestic(&cfg);
        let foreign = sorted_foreign(&cfg);
        let fallback = cfg
            .dns
            .servers
            .iter()
            .find(|d| d.tag == DEFAULT_DNS_TAG)
            .cloned();
        let primary_dom = domestic.iter().find(|d| d.tag == LOCAL_DNS_TAG).cloned();

        if !inner.status.active {
            // No custom domestic upstream to watch: clear domestic transient
            // state and make sure a previous fallback switch does not stick
            // around. Foreign failover may still be active when several
            // foreign upstreams are configured with the default domestic DNS.
            inner.degraded = false;
            {
                let st = &mut inner.status;
                st.healthy = None;
                st.failures = 0;
                st.recover_streak = 0;
                st.last_error.clear();
            }
            let current = domestic_active_tag(&cfg);
            if current != LOCAL_DNS_TAG && primary_dom.is_some() {
                if let Err(e) = apply_routes(
                    state,
                    Some(LOCAL_DNS_TAG),
                    None,
                    "DNS 上游恢复默认，切回主 DNS",
                )
                .await
                {
                    inner.status.last_error = e;
                }
            }
            if !inner.status.foreign_probe_supported {
                inner.foreign_degraded = foreign_active_tag(&state.policy.get()) != FOREIGN_PRIMARY_TAG;
                return self.publish(&inner);
            }
        }

        // Never probe when the kernel is missing or the user stopped it.
        if !state.exec.state().await.installed {
            inner.status.healthy = None;
            inner.status.foreign_healthy = None;
            inner.status.last_error = "sing-box 未安装，跳过 DNS 上游检测".into();
            return self.publish(&inner);
        }
        if real && !state.exec.state().await.active {
            inner.status.healthy = None;
            inner.status.foreign_healthy = None;
            inner.status.last_error = "sing-box 未运行，跳过 DNS 上游检测".into();
            return self.publish(&inner);
        }

        inner.status.last_check = chrono::Utc::now().to_rfc3339();
        let mut dom_change: Option<String> = None;
        let mut for_change: Option<String> = None;
        let mut dom_reason = String::new();
        let mut for_reason = String::new();

        /* ------------------------------ domestic --------------------------- */
        let active_dom_tag = domestic_active_tag(&cfg);
        let watched_tag = if is_domestic_tag(&active_dom_tag) {
            active_dom_tag.clone()
        } else {
            LOCAL_DNS_TAG.to_string()
        };
        let watched = domestic
            .iter()
            .find(|d| d.tag == watched_tag)
            .or_else(|| primary_dom.as_ref())
            .cloned();
        if inner.status.probe_supported {
            if let Some(local) = watched {
                match probe_upstream(&local).await {
                    Ok(()) => {
                        inner.status.healthy = Some(true);
                        inner.status.last_error.clear();
                        inner.status.failures = 0;
                        if active_dom_tag != LOCAL_DNS_TAG {
                            inner.degraded = true;
                            inner.status.recover_streak =
                                inner.status.recover_streak.saturating_add(1);
                            if inner.status.recover_streak >= RECOVER_THRESHOLD {
                                dom_change = Some(LOCAL_DNS_TAG.to_string());
                                dom_reason = "DNS 上游已恢复，切回主上游".into();
                                inner.status.recover_streak = 0;
                            }
                        } else {
                            // 已在主上游：清掉可能残留的降级标记，避免触发多余重启。
                            inner.degraded = false;
                            inner.status.recover_streak = 0;
                        }
                    }
                    Err(err) => {
                        inner.status.healthy = Some(false);
                        inner.status.last_error = err;
                        inner.status.recover_streak = 0;
                        inner.status.failures = inner.status.failures.saturating_add(1);
                        if active_dom_tag != LOCAL_DNS_TAG
                            || inner.status.failures >= FAIL_THRESHOLD
                        {
                            let current = domestic_active_tag(&cfg);
                            // Try the other domestic servers (backups) first.
                            let mut next: Option<String> = None;
                            for cand in domestic.iter() {
                                if cand.tag == current || !is_probeable(cand) {
                                    continue;
                                }
                                if probe_upstream(cand).await.is_ok() {
                                    next = Some(cand.tag.clone());
                                    break;
                                }
                            }
                            match next {
                                Some(tag) if tag != current => {
                                    dom_change = Some(tag);
                                    dom_reason = "DNS 主上游无响应，切换到备用 DNS".into();
                                }
                                _ => {
                                    if current != DEFAULT_DNS_TAG && fallback.is_some() {
                                        dom_change = Some(DEFAULT_DNS_TAG.to_string());
                                        dom_reason = "DNS 上游无响应，切换到默认 DNS".into();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        } else {
            inner.status.healthy = None;
        }

        /* ------------------------------- foreign --------------------------- */
        let active_for_tag = foreign_active_tag(&cfg);
        if inner.status.foreign_probe_supported {
            let watched_for = foreign
                .iter()
                .find(|d| d.tag == active_for_tag)
                .or_else(|| foreign.iter().find(|d| d.tag == FOREIGN_PRIMARY_TAG))
                .cloned();
            if let Some(server) = watched_for {
                match probe_foreign(state, &server).await {
                    Ok(()) => {
                        inner.status.foreign_healthy = Some(true);
                        inner.status.foreign_failures = 0;
                        if active_for_tag != FOREIGN_PRIMARY_TAG {
                            inner.foreign_degraded = true;
                            inner.status.foreign_recover_streak =
                                inner.status.foreign_recover_streak.saturating_add(1);
                            if inner.status.foreign_recover_streak >= RECOVER_THRESHOLD {
                                for_change = Some(FOREIGN_PRIMARY_TAG.to_string());
                                for_reason = "国外 DNS 已恢复，切回主上游".into();
                                inner.status.foreign_recover_streak = 0;
                            }
                        } else {
                            inner.foreign_degraded = false;
                            inner.status.foreign_recover_streak = 0;
                        }
                    }
                    Err(err) => {
                        inner.status.foreign_healthy = Some(false);
                        inner.status.foreign_recover_streak = 0;
                        inner.status.foreign_failures =
                            inner.status.foreign_failures.saturating_add(1);
                        if active_for_tag != FOREIGN_PRIMARY_TAG
                            || inner.status.foreign_failures >= FAIL_THRESHOLD
                        {
                            let mut next: Option<String> = None;
                            for cand in foreign.iter() {
                                if cand.tag == active_for_tag || !is_foreign_probeable(cand) {
                                    continue;
                                }
                                if probe_foreign(state, cand).await.is_ok() {
                                    next = Some(cand.tag.clone());
                                    break;
                                }
                            }
                            if let Some(tag) = next {
                                if tag != active_for_tag {
                                    for_change = Some(tag);
                                    for_reason = "国外 DNS 主上游无响应，切换到备用 DNS".into();
                                }
                            } else if inner.status.last_error.is_empty() {
                                inner.status.last_error = err;
                            }
                        }
                    }
                }
            }
        } else {
            inner.status.foreign_healthy = None;
        }

        /* -------------------------------- apply ---------------------------- */
        // 探测期间用户可能已保存新策略：只在当前策略仍处于被探测状态时才切换。
        let latest = state.policy.get();
        if let Some(tag) = dom_change.as_deref() {
            let now = domestic_active_tag(&latest);
            if now != active_dom_tag || now == tag {
                dom_change = None;
            }
        }
        if let Some(tag) = for_change.as_deref() {
            let now = foreign_active_tag(&latest);
            if now != active_for_tag || now == tag {
                for_change = None;
            }
        }
        if dom_change.is_some() || for_change.is_some() {
            let reason = if dom_change.is_some() && !dom_reason.is_empty() {
                dom_reason.clone()
            } else if for_change.is_some() && !for_reason.is_empty() {
                for_reason.clone()
            } else {
                "切换 DNS 上游".into()
            };
            match apply_routes(
                state,
                dom_change.as_deref(),
                for_change.as_deref(),
                &reason,
            )
            .await
            {
                Ok(()) => {}
                Err(e) => {
                    inner.status.last_error = e;
                }
            }
        }
        let latest = state.policy.get();
        inner.degraded = domestic_active_tag(&latest) != LOCAL_DNS_TAG;
        inner.foreign_degraded = foreign_active_tag(&latest) != FOREIGN_PRIMARY_TAG;
        self.publish(&inner)
    }
}

/// Reconcile the published status with the stored policy (no probing).
fn sync_status(st: &mut GuardStatus, cfg: &PolicyConfig, real: bool) {
    let domestic = sorted_domestic(cfg);
    let fallback = cfg.dns.servers.iter().find(|d| d.tag == DEFAULT_DNS_TAG);
    let custom = domestic.iter().any(is_custom_upstream);
    let active_tag = domestic_active_tag(cfg);
    let watched = domestic
        .iter()
        .find(|d| d.tag == active_tag)
        .or_else(|| domestic.iter().find(|d| d.tag == LOCAL_DNS_TAG));
    let upstream = watched.map(describe_server).unwrap_or_default();
    if upstream != st.upstream {
        st.healthy = None;
        st.failures = 0;
        st.recover_streak = 0;
        st.last_error.clear();
    }
    st.active = custom && (fallback.is_some() || domestic.len() > 1);
    st.upstream = upstream;
    st.fallback = fallback
        .map(describe_server)
        .unwrap_or_else(|| format!("udp://{DEFAULT_DNS_SERVER}"));
    st.probe_supported = st.active && watched.map(is_probeable).unwrap_or(false);

    let foreign = sorted_foreign(cfg);
    let f_tag = foreign_active_tag(cfg);
    let f_watched = foreign
        .iter()
        .find(|d| d.tag == f_tag)
        .or_else(|| foreign.iter().find(|d| d.tag == FOREIGN_PRIMARY_TAG));
    let f_upstream = f_watched.map(describe_server).unwrap_or_default();
    if f_upstream != st.foreign {
        st.foreign_healthy = None;
        st.foreign_failures = 0;
        st.foreign_recover_streak = 0;
    }
    st.foreign = f_upstream;
    // Only probe foreign upstreams when a backup exists — probing the single
    // default foreign DoH every tick would add Clash API requests for no
    // benefit.
    st.foreign_probe_supported =
        real && foreign.len() > 1 && f_watched.map(is_foreign_probeable).unwrap_or(false);
    st.foreign_degraded = f_tag != FOREIGN_PRIMARY_TAG;
}

/// Spawn the background probe loop. First check happens after the service has
/// settled, then once per `TICK`.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            let _ = state.dns_guard.check(&state).await;
            tokio::time::sleep(TICK).await;
        }
    });
}

/* ------------------------------- tag helpers ------------------------------ */

fn is_domestic_tag(tag: &str) -> bool {
    tag == LOCAL_DNS_TAG || tag.starts_with("local-")
}

fn is_foreign_tag(tag: &str) -> bool {
    tag == FOREIGN_PRIMARY_TAG || tag.starts_with("remote-")
}

fn is_domestic_route_tag(tag: &str) -> bool {
    is_domestic_tag(tag) || tag == DEFAULT_DNS_TAG
}

fn tag_order(tag: &str, primary: &str) -> u32 {
    if tag == primary {
        return 0;
    }
    tag.rsplit('-')
        .next()
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(1)
}

fn sorted_domestic(cfg: &PolicyConfig) -> Vec<DnsServer> {
    let mut v: Vec<DnsServer> = cfg
        .dns
        .servers
        .iter()
        .filter(|d| is_domestic_tag(&d.tag))
        .cloned()
        .collect();
    v.sort_by_key(|d| tag_order(&d.tag, LOCAL_DNS_TAG));
    v
}

fn sorted_foreign(cfg: &PolicyConfig) -> Vec<DnsServer> {
    let mut v: Vec<DnsServer> = cfg
        .dns
        .servers
        .iter()
        .filter(|d| is_foreign_tag(&d.tag))
        .cloned()
        .collect();
    v.sort_by_key(|d| tag_order(&d.tag, FOREIGN_PRIMARY_TAG));
    v
}

/// True for the generated "domestic domains use the domestic DNS" split rule.
fn is_split_cn_rule(r: &DnsRule) -> bool {
    if r.invert {
        return false;
    }
    r.conditions
        .get("rule_set")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().any(|x| x.as_str() == Some("geosite-cn")))
        .unwrap_or(false)
}

/// True for the generated "foreign domains use the foreign DNS" split rule.
fn is_split_foreign_rule(r: &DnsRule) -> bool {
    if !r.invert {
        return false;
    }
    r.conditions
        .get("rule_set")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().any(|x| x.as_str() == Some("geosite-cn")))
        .unwrap_or(false)
}

fn domestic_active_tag(cfg: &PolicyConfig) -> String {
    if let Some(r) = cfg
        .dns
        .rules
        .iter()
        .find(|r| r.enabled && is_split_cn_rule(r) && is_domestic_route_tag(&r.server))
    {
        return r.server.clone();
    }
    if is_domestic_route_tag(&cfg.dns.final_dns) && !cfg.dns.final_dns.is_empty() {
        return cfg.dns.final_dns.clone();
    }
    LOCAL_DNS_TAG.to_string()
}

fn foreign_active_tag(cfg: &PolicyConfig) -> String {
    if let Some(r) = cfg
        .dns
        .rules
        .iter()
        .find(|r| r.enabled && is_split_foreign_rule(r) && is_foreign_tag(&r.server))
    {
        return r.server.clone();
    }
    FOREIGN_PRIMARY_TAG.to_string()
}

/// Repoint the domestic route (`final_dns` when it is domestic, plus the CN
/// split rule) and/or the foreign split rule. Foreign `final_dns` is never
/// touched; only rules that already point at a matching group are changed.
fn apply_routes_switch(cfg: &mut PolicyConfig, domestic: Option<&str>, foreign: Option<&str>) {
    if let Some(tag) = domestic {
        if is_domestic_route_tag(&cfg.dns.final_dns) {
            cfg.dns.final_dns = tag.to_string();
        }
        for r in cfg.dns.rules.iter_mut() {
            if is_split_cn_rule(r) && is_domestic_route_tag(&r.server) {
                r.server = tag.to_string();
            }
        }
    }
    if let Some(tag) = foreign {
        for r in cfg.dns.rules.iter_mut() {
            if is_split_foreign_rule(r) && is_foreign_tag(&r.server) {
                r.server = tag.to_string();
            }
        }
    }
}

/// Apply a domestic/foreign route switch, persist, compile and restart the
/// kernel. Reverts the edit when applying fails.
async fn apply_routes(
    state: &AppState,
    domestic: Option<&str>,
    foreign: Option<&str>,
    reason: &str,
) -> Result<(), String> {
    let prev = state.policy.get();
    // 路由已指向目标上游时直接返回，避免无意义的编译与内核重启。
    {
        let mut probe = prev.clone();
        apply_routes_switch(&mut probe, domestic, foreign);
        let same_rules = serde_json::to_value(&probe.dns.rules).ok()
            == serde_json::to_value(&prev.dns.rules).ok();
        if probe.dns.final_dns == prev.dns.final_dns && same_rules {
            return Ok(());
        }
    }
    let prev_final = prev.dns.final_dns.clone();
    let prev_rules = prev.dns.rules.clone();
    let dom = domestic.map(|s| s.to_string());
    let forr = foreign.map(|s| s.to_string());
    let cfg = state
        .policy
        .mutate_unbacked(|cfg| {
            apply_routes_switch(cfg, dom.as_deref(), forr.as_deref());
            Ok(())
        })
        .map_err(|e| e.message)?;
    let errors = crate::policy::validate(&cfg);
    if !errors.is_empty() {
        let _ = revert_switch(state, &prev_final, &prev_rules);
        let first = errors[0]["message"].as_str().unwrap_or("未知错误");
        return Err(format!("策略校验失败：{first}"));
    }
    let compiled = crate::policy::compile_with(&cfg, state.rule_sets());
    let content = match serde_json::to_string_pretty(&compiled) {
        Ok(s) => format!("{s}\n"),
        Err(e) => {
            let _ = revert_switch(state, &prev_final, &prev_rules);
            return Err(format!("无法序列化配置：{e}"));
        }
    };
    let task = match state.lifecycle.apply_and_restart(content, reason.to_string()) {
        Ok(t) => t,
        Err(e) => {
            let _ = revert_switch(state, &prev_final, &prev_rules);
            return Err(e.message);
        }
    };
    match wait_task(state, &task.id).await {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = revert_switch(state, &prev_final, &prev_rules);
            Err(e)
        }
    }
}

fn revert_switch(
    state: &AppState,
    final_dns: &str,
    rules: &[DnsRule],
) -> crate::error::ApiResult<()> {
    let final_dns = final_dns.to_string();
    let rules = rules.to_vec();
    state
        .policy
        .mutate_unbacked(move |cfg| {
            cfg.dns.final_dns = final_dns;
            cfg.dns.rules = rules;
            Ok(())
        })
        .map(|_| ())
}

async fn wait_task(state: &AppState, id: &str) -> Result<(), String> {
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let Some(task) = state.repo.get(id) else {
            return Ok(());
        };
        match task.status {
            Status::Succeeded => return Ok(()),
            Status::Failed | Status::Canceled => {
                let last = task
                    .logs
                    .iter()
                    .rev()
                    .find(|l| l.level == "error")
                    .map(|l| l.message.clone());
                return Err(task
                    .error
                    .clone()
                    .or(last)
                    .unwrap_or_else(|| "应用任务失败".into()));
            }
            _ => {}
        }
    }
    Err("应用任务超时".into())
}

/* ------------------------------- upstream view ---------------------------- */

/// True unless the server is exactly the built-in default (`udp 223.5.5.5`,
/// direct). Any other address is treated as a user-supplied upstream.
fn is_custom_upstream(d: &DnsServer) -> bool {
    let t = crate::compat::parse_dns_address(&d.kind, &d.server);
    !(t.kind == "udp"
        && t.server == DEFAULT_DNS_SERVER
        && t.port.is_none()
        && matches!(d.detour.as_str(), "" | "direct"))
}

fn is_probeable(d: &DnsServer) -> bool {
    let t = crate::compat::parse_dns_address(&d.kind, &d.server);
    matches!(t.kind.as_str(), "udp" | "tcp") && !t.server.is_empty()
}

fn is_foreign_probeable(d: &DnsServer) -> bool {
    let t = crate::compat::parse_dns_address(&d.kind, &d.server);
    matches!(t.kind.as_str(), "https" | "h3" | "http") && !t.server.is_empty()
}

fn describe_server(d: &DnsServer) -> String {
    let t = crate::compat::parse_dns_address(&d.kind, &d.server);
    let host = if t.server.contains(':') && !t.server.starts_with('[') {
        format!("[{}]", t.server)
    } else {
        t.server.clone()
    };
    match t.port {
        Some(p) => format!("{}://{}:{}", t.kind, host, p),
        None => format!("{}://{}", t.kind, host),
    }
}

/* --------------------------------- probing -------------------------------- */

/// Raw DNS query for an A record (recursion desired).
fn build_query(id: u16, name: &str) -> Vec<u8> {
    let mut q = Vec::with_capacity(32 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&0x0100u16.to_be_bytes()); // standard query, RD
    q.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    q.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    q.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    q.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            continue;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&1u16.to_be_bytes()); // QTYPE A
    q.extend_from_slice(&1u16.to_be_bytes()); // QCLASS IN
    q
}

/// `Ok` when the packet is a usable DNS answer (NOERROR with data, or
/// NXDOMAIN — the server is alive and answering).
fn parse_response(query_id: u16, buf: &[u8]) -> Result<(), String> {
    if buf.len() < 12 {
        return Err("上游返回的数据过短".into());
    }
    let id = u16::from_be_bytes([buf[0], buf[1]]);
    if id != query_id {
        return Err("上游响应的事务 ID 不匹配".into());
    }
    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    if flags & 0x8000 == 0 {
        return Err("上游返回的不是 DNS 响应".into());
    }
    let rcode = flags & 0x000f;
    let ancount = u16::from_be_bytes([buf[6], buf[7]]);
    match rcode {
        0 if ancount > 0 => Ok(()),
        0 => Err("上游没有返回解析结果".into()),
        3 => Ok(()),
        n => Err(format!("上游返回错误码 {n}")),
    }
}

async fn probe_upstream(d: &DnsServer) -> Result<(), String> {
    let target = crate::compat::parse_dns_address(&d.kind, &d.server);
    let host = target
        .server
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if host.is_empty() {
        return Err("上游地址为空".into());
    }
    let port = target.port.unwrap_or(53);
    let addr = resolve_target(&host, port).await?;
    let query = build_query(PROBE_ID, PROBE_DOMAIN);

    match target.kind.as_str() {
        "udp" => {
            let sock = UdpSocket::bind("0.0.0.0:0")
                .await
                .map_err(|e| format!("无法创建探测套接字：{e}"))?;
            sock.connect(addr)
                .await
                .map_err(|e| format!("无法连接上游：{e}"))?;
            sock.send(&query)
                .await
                .map_err(|e| format!("发送探测请求失败：{e}"))?;
            let mut buf = [0u8; 512];
            let n = timeout(PROBE_TIMEOUT, sock.recv(&mut buf))
                .await
                .map_err(|_| "上游超时未响应".to_string())?
                .map_err(|e| format!("读取上游响应失败：{e}"))?;
            parse_response(PROBE_ID, &buf[..n])
        }
        "tcp" => {
            let mut stream = timeout(PROBE_TIMEOUT, TcpStream::connect(addr))
                .await
                .map_err(|_| "连接上游超时".to_string())?
                .map_err(|e| format!("连接上游失败：{e}"))?;
            let mut framed = Vec::with_capacity(2 + query.len());
            framed.extend_from_slice(&(query.len() as u16).to_be_bytes());
            framed.extend_from_slice(&query);
            stream
                .write_all(&framed)
                .await
                .map_err(|e| format!("发送探测请求失败：{e}"))?;
            let mut len_buf = [0u8; 2];
            timeout(PROBE_TIMEOUT, stream.read_exact(&mut len_buf))
                .await
                .map_err(|_| "上游超时未响应".to_string())?
                .map_err(|e| format!("读取上游响应失败：{e}"))?;
            let len = u16::from_be_bytes(len_buf) as usize;
            if len < 12 {
                return Err("上游返回的数据过短".into());
            }
            let mut buf = vec![0u8; len.min(4096)];
            timeout(PROBE_TIMEOUT, stream.read_exact(&mut buf))
                .await
                .map_err(|_| "上游超时未响应".to_string())?
                .map_err(|e| format!("读取上游响应失败：{e}"))?;
            parse_response(PROBE_ID, &buf)
        }
        other => Err(format!("不支持自动检测 {other}:// 上游")),
    }
}

/// Detour outbound a foreign DNS server actually dials through: its own
/// `detour` when set (normally the `proxy` group), otherwise `direct`.
fn foreign_detour(d: &DnsServer) -> String {
    match d.detour.trim() {
        "" | "direct" => "direct".to_string(),
        other => other.to_string(),
    }
}

/// DoH URL used to probe a foreign server: its configured host, port and path
/// with a small A query for [`PROBE_FOREIGN_DOMAIN`].
fn foreign_probe_url(d: &DnsServer) -> Option<String> {
    let target = crate::compat::parse_dns_address(&d.kind, &d.server);
    let host = target
        .server
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if host.is_empty() {
        return None;
    }
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let port = target.port.map(|p| format!(":{p}")).unwrap_or_default();
    let path = target.path.unwrap_or_else(|| "/dns-query".into());
    let scheme = if target.kind == "http" { "http" } else { "https" };
    Some(format!(
        "{scheme}://{host}{port}{path}?name={PROBE_FOREIGN_DOMAIN}&type=A"
    ))
}

/// Probe a foreign DoH server through the same outbound sing-box uses for it
/// (the server's `detour`, usually the `proxy` group) via the Clash API delay
/// endpoint.
///
/// The previous implementation sent the request through the local mixed
/// inbound and let the route rules decide. With rule mode the final outbound
/// is `direct`, so a bare-IP URL such as `https://1.1.1.1/dns-query` matched
/// no domain rule, fell through to `direct` and timed out even though the DoH
/// server was perfectly reachable over the proxy — logging
/// `open connection to 1.1.1.1:443 using outbound/direct: i/o timeout` and
/// falsely reporting the foreign DNS as failing. The Clash API delay probe
/// dials the outbound directly, bypassing the route rules.
async fn probe_foreign(state: &AppState, d: &DnsServer) -> Result<(), String> {
    if !is_foreign_probeable(d) {
        return Err("不支持自动检测该国外 DNS 协议".into());
    }
    let url = foreign_probe_url(d).ok_or_else(|| "国外 DNS 地址为空".to_string())?;
    let detour = foreign_detour(d);
    state
        .runtime
        .probe(&detour, &url, PROBE_FOREIGN_TIMEOUT_MS)
        .await
        .map(|_| ())
        .map_err(|e| format!("国外 DNS 探测失败：{}", e.chars().take(160).collect::<String>()))
}

async fn resolve_target(host: &str, port: u16) -> Result<SocketAddr, String> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut addrs = timeout(PROBE_TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| "解析上游主机名超时".to_string())?
        .map_err(|e| format!("解析上游主机名失败：{e}"))?;
    addrs
        .next()
        .ok_or_else(|| "上游主机名没有可用地址".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn server(tag: &str, kind: &str, addr: &str) -> DnsServer {
        DnsServer {
            tag: tag.into(),
            kind: kind.into(),
            server: addr.into(),
            detour: String::new(),
            domain_strategy: String::new(),
            domain_resolver: String::new(),
            extra: Value::Null,
        }
    }

    #[test]
    fn query_has_a_well_formed_question() {
        let q = build_query(0x5342, "www.baidu.com");
        assert_eq!(&q[0..2], &[0x53, 0x42]);
        assert_eq!(&q[2..4], &[0x01, 0x00]);
        assert_eq!(&q[4..6], &[0x00, 0x01]);
        assert_eq!(*q.last().unwrap(), 1);
        assert_eq!(q.len(), 12 + 4 + 6 + 4 + 1 + 4);
    }

    #[test]
    fn response_parsing_accepts_answers_and_nxdomain() {
        let mut ok = vec![0u8; 12];
        ok[0..2].copy_from_slice(&PROBE_ID.to_be_bytes());
        ok[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        ok[6..8].copy_from_slice(&1u16.to_be_bytes());
        assert!(parse_response(PROBE_ID, &ok).is_ok());

        let mut nx = ok.clone();
        nx[3] = 0x83;
        nx[6..8].copy_from_slice(&0u16.to_be_bytes());
        assert!(parse_response(PROBE_ID, &nx).is_ok());

        let mut servfail = ok.clone();
        servfail[3] = 0x82;
        assert!(parse_response(PROBE_ID, &servfail).is_err());

        let mut wrong_id = ok.clone();
        wrong_id[0] = 0;
        assert!(parse_response(PROBE_ID, &wrong_id).is_err());
        assert!(parse_response(PROBE_ID, &[0u8; 4]).is_err());
    }

    #[test]
    fn only_non_default_servers_are_watched() {
        assert!(!is_custom_upstream(&server("local", "udp", "223.5.5.5")));
        assert!(!is_custom_upstream(&server("local", "udp", "udp://223.5.5.5")));
        assert!(is_custom_upstream(&server("local", "udp", "udp://127.0.0.1:5353")));
        assert!(is_custom_upstream(&server("local", "tls", "tls://dns.alidns.com")));
        assert!(is_probeable(&server("local", "udp", "udp://127.0.0.1:5353")));
        assert!(is_probeable(&server("local", "tcp", "tcp://127.0.0.1:5353")));
        assert!(!is_probeable(&server("local", "https", "https://dns.google/dns-query")));
        assert!(is_foreign_probeable(&server("remote", "https", "1.1.1.1")));
        assert!(!is_foreign_probeable(&server("remote", "tls", "8.8.8.8")));
    }

    #[test]
    fn describe_reconstructs_scheme_host_port() {
        assert_eq!(describe_server(&server("local", "udp", "udp://127.0.0.1:5353")), "udp://127.0.0.1:5353");
        assert_eq!(describe_server(&server("local", "udp", "223.5.5.5")), "udp://223.5.5.5");
    }

    #[test]
    fn foreign_probe_uses_server_url_and_detour() {
        // Bare IPv4 DoH (the default foreign upstream) keeps its IP host.
        let d = server("remote", "https", "1.1.1.1");
        assert_eq!(
            foreign_probe_url(&d).as_deref(),
            Some("https://1.1.1.1/dns-query?name=www.google.com&type=A")
        );
        // Hostname with explicit port and path.
        let d = server("remote", "https", "https://dns.google:8443/custom");
        assert_eq!(
            foreign_probe_url(&d).as_deref(),
            Some("https://dns.google:8443/custom?name=www.google.com&type=A")
        );
        // Plain http servers must not be probed over TLS.
        let d = server("remote", "http", "http://127.0.0.1:8053/dns-query");
        assert_eq!(
            foreign_probe_url(&d).as_deref(),
            Some("http://127.0.0.1:8053/dns-query?name=www.google.com&type=A")
        );
        assert!(foreign_probe_url(&server("remote", "https", "")).is_none());

        // Detour falls back to direct when unset.
        let mut d = server("remote", "https", "1.1.1.1");
        assert_eq!(foreign_detour(&d), "direct");
        d.detour = "proxy".into();
        assert_eq!(foreign_detour(&d), "proxy");
        d.detour = "direct".into();
        assert_eq!(foreign_detour(&d), "direct");
    }

    #[test]
    fn split_dns_switch_moves_cn_rule_and_final_but_keeps_foreign() {
        let mut cfg = PolicyConfig::default();
        cfg.dns.servers[0].server = "udp://127.0.0.1:5353".into();
        assert_eq!(domestic_active_tag(&cfg), LOCAL_DNS_TAG);
        assert_eq!(foreign_active_tag(&cfg), FOREIGN_PRIMARY_TAG);

        apply_routes_switch(&mut cfg, Some(DEFAULT_DNS_TAG), None);
        assert_eq!(cfg.dns.final_dns, DEFAULT_DNS_TAG);
        assert_eq!(domestic_active_tag(&cfg), DEFAULT_DNS_TAG);
        let foreign = cfg.dns.rules.iter().find(|r| r.invert).unwrap();
        assert_eq!(foreign.server, "remote", "foreign rule stays on remote");

        apply_routes_switch(&mut cfg, Some(LOCAL_DNS_TAG), None);
        assert_eq!(cfg.dns.final_dns, LOCAL_DNS_TAG);
        assert_eq!(domestic_active_tag(&cfg), LOCAL_DNS_TAG);
        let foreign = cfg.dns.rules.iter().find(|r| r.invert).unwrap();
        assert_eq!(foreign.server, "remote");
    }

    #[test]
    fn split_switch_leaves_remote_final_alone() {
        let mut cfg = PolicyConfig::default();
        cfg.dns.final_dns = "remote".into();
        apply_routes_switch(&mut cfg, Some(DEFAULT_DNS_TAG), None);
        assert_eq!(cfg.dns.final_dns, "remote", "foreign final must not be flipped");
        assert_eq!(domestic_active_tag(&cfg), DEFAULT_DNS_TAG);
        apply_routes_switch(&mut cfg, Some(LOCAL_DNS_TAG), None);
        assert_eq!(cfg.dns.final_dns, "remote");
        assert_eq!(domestic_active_tag(&cfg), LOCAL_DNS_TAG);
    }

    #[test]
    fn multi_upstream_tags_switch_domestic_and_foreign() {
        let mut cfg = PolicyConfig::default();
        cfg.dns.servers.push(server("local-2", "udp", "119.29.29.29"));
        cfg.dns.servers.push(server("remote-2", "https", "8.8.8.8"));
        let dom = sorted_domestic(&cfg);
        assert_eq!(
            dom.iter().map(|d| d.tag.as_str()).collect::<Vec<_>>(),
            vec!["local", "local-2"]
        );
        let f = sorted_foreign(&cfg);
        assert_eq!(
            f.iter().map(|d| d.tag.as_str()).collect::<Vec<_>>(),
            vec!["remote", "remote-2"]
        );

        apply_routes_switch(&mut cfg, Some("local-2"), Some("remote-2"));
        assert_eq!(cfg.dns.final_dns, "local-2");
        assert_eq!(domestic_active_tag(&cfg), "local-2");
        assert_eq!(foreign_active_tag(&cfg), "remote-2");
        let cn = cfg.dns.rules.iter().find(|r| !r.invert).unwrap();
        assert_eq!(cn.server, "local-2");
        let foreign = cfg.dns.rules.iter().find(|r| r.invert).unwrap();
        assert_eq!(foreign.server, "remote-2");

        apply_routes_switch(&mut cfg, Some(LOCAL_DNS_TAG), Some(FOREIGN_PRIMARY_TAG));
        assert_eq!(domestic_active_tag(&cfg), LOCAL_DNS_TAG);
        assert_eq!(foreign_active_tag(&cfg), FOREIGN_PRIMARY_TAG);
    }

    #[test]
    fn foreign_only_custom_is_still_watched() {
        let mut cfg = PolicyConfig::default();
        cfg.dns.servers.push(server("remote-2", "https", "8.8.8.8"));
        let mut st = GuardStatus::default();
        sync_status(&mut st, &cfg, true);
        assert!(!st.active, "default domestic upstream needs no probing");
        assert!(
            st.foreign_probe_supported,
            "foreign failover must stay armed when only foreign upstreams are customised"
        );
        assert_eq!(domestic_active_tag(&cfg), LOCAL_DNS_TAG);
        assert_eq!(foreign_active_tag(&cfg), FOREIGN_PRIMARY_TAG);
    }
}
