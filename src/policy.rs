//! Policy domain: a structured, editable representation of a sing-box config.
//!
//! The UI edits **nodes** (proxy outbounds), **groups** (policy strategies),
//! **rules** (routing), **inbounds**, DNS and global settings. `compile()`
//! turns that model into a real sing-box `config.json`; `validate()` enforces
//! tag uniqueness and referential integrity before anything is written.
use crate::error::{ApiError, ApiResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};
use crate::ids;

pub const SCHEMA_VERSION: u32 = 2;

/// Tags + address of the simple DNS setup shared with the web UI
/// (`client/src/api/simple.ts`): `local` is the primary upstream (default or
/// a local resolver such as OxiDNS), `default` is the plain fallback DNS the
/// guard switches to when a custom upstream stops answering.
pub const LOCAL_DNS_TAG: &str = "local";
pub const DEFAULT_DNS_TAG: &str = "default";
pub const DEFAULT_DNS_SERVER: &str = "223.5.5.5";

/// Built-in policy groups shared with the web UI: `proxy` is the manual
/// selector ("全球加速") that also offers the auto group; `Fallback` is the
/// latency-based `urltest` group ("自动选择最快节点").
pub const PROXY_GROUP: &str = "proxy";
pub const FALLBACK_GROUP: &str = "Fallback";
/// Default Fallback probe URL: a lightweight 204 endpoint. The urltest group
/// picks the member with the lowest latency, so the panel measures latency
/// with the same URL.
pub const FALLBACK_TEST_URL: &str = "http://cp.cloudflare.com/generate_204";
/// Previous default while the download-speed probe was tried; migrated back
/// to [`FALLBACK_TEST_URL`] when opening an old policy.
pub const LEGACY_FALLBACK_TEST_URL: &str = "https://speed.cloudflare.com/__down?bytes=262144";
/// Default Fallback speed-test interval: `0` disables automatic testing (the
/// panel only tests on manual refresh; the compiled urltest outbound omits
/// `interval` so sing-box falls back to its own default).
pub const FALLBACK_INTERVAL: &str = "0";
/// Previous default interval; migrated to `0` when opening an old policy.
pub const LEGACY_FALLBACK_INTERVAL: &str = "3m";

/// Built-in DoT rule shared with the web UI: target port 853 (DNS over TLS)
/// goes to the proxy group. Part of the default policy and recognized by the
/// simple rule profile (`client/src/api/simple.ts`).
pub const DOT_RULE_NAME: &str = "内置·DoT 853 走代理";
/// Canonical sing-box port range for DNS over TLS (sing-box 1.14+ requires
/// `start:end`, see [`normalize_port_ranges`]).
pub const DOT_PORT_RANGE: &str = "853:853";

/// Bring a stored document up to the current schema. Returns whether anything
/// changed, so `Store::open` only rewrites the file when it must.
///
/// v1 stored DNS servers the 1.11 way: the whole `https://host/path` URL in
/// `server`. 1.12 splits that into `type` + `server` + `path`, and leaving the
/// URL in place makes the DNS table disagree with what actually gets compiled.
fn migrate_schema(cfg: &mut PolicyConfig) -> bool {
    let mut changed = false;
    for s in &mut cfg.dns.servers {
        if !s.server.contains("://") {
            continue;
        }
        let t = crate::compat::parse_dns_address(&s.kind, &s.server);
        if t.server.contains("://") {
            continue; // unknown scheme: leave it for the validator to flag
        }
        s.kind = t.kind;
        s.server = t.server;
        if let Some(port) = t.port {
            let extra = s.extra.as_object_mut();
            if let Some(map) = extra {
                map.entry("server_port").or_insert(json!(port));
            } else {
                s.extra = json!({ "server_port": port });
            }
        }
        if let Some(path) = t.path {
            match s.extra.as_object_mut() {
                Some(map) => {
                    map.entry("path").or_insert(json!(path));
                }
                None => s.extra = json!({ "path": path }),
            }
        }
        changed = true;
    }
    changed
}

/// Move the old Fallback defaults to the current ones: the probe URL was
/// temporarily the speed.cloudflare download URL and the interval used to
/// default to `3m` (now `0` = automatic testing off). A user-chosen URL /
/// interval is kept untouched. Runs on every start (idempotent), not only on
/// schema upgrades.
fn migrate_legacy_fallback_settings(cfg: &mut PolicyConfig) -> bool {
    let mut changed = false;
    for g in cfg.groups.iter_mut() {
        if g.tag != FALLBACK_GROUP {
            continue;
        }
        if g.url.trim() == LEGACY_FALLBACK_TEST_URL {
            g.url = FALLBACK_TEST_URL.into();
            changed = true;
        }
        if g.interval.trim() == LEGACY_FALLBACK_INTERVAL {
            g.interval = FALLBACK_INTERVAL.into();
            changed = true;
        }
    }
    changed
}

/// Promote the old custom "port 853 → proxy" rule to the built-in DoT rule.
///
/// Earlier releases asked users to add a custom rule so DNS over TLS traffic
/// (port 853) would use the proxy; it is now a built-in default
/// (`内置·DoT 853 走代理`). Runs on every start (idempotent): a matching
/// custom rule (single `port_range` 853, outbound `proxy`, not inverted) is
/// renamed and moved to the top so it keeps matching first, duplicates are
/// dropped, and the canonical `853:853` range is written.
fn migrate_dot_proxy_rule(cfg: &mut PolicyConfig) -> bool {
    let canonical = json!({ "port_range": [DOT_PORT_RANGE] });
    let is_dot_port = |r: &Rule| -> bool {
        let Some(obj) = r.conditions.as_object() else {
            return false;
        };
        if obj.len() != 1 {
            return false;
        }
        let Some(Value::Array(items)) = obj.get("port_range") else {
            return false;
        };
        if items.len() != 1 {
            return false;
        }
        matches!(items[0].as_str().map(str::trim), Some("853") | Some("853:853"))
    };
    let is_legacy = |r: &Rule| -> bool {
        is_dot_port(r)
            && !r.invert
            && r.outbound == PROXY_GROUP
            && r.name != DOT_RULE_NAME
            && (r.name.starts_with("自定义·") || r.name.contains("DoT"))
    };

    if let Some(idx) = cfg.rules.iter().position(|r| r.name == DOT_RULE_NAME) {
        let mut changed = false;
        if cfg.rules[idx].conditions != canonical {
            cfg.rules[idx].conditions = canonical;
            changed = true;
        }
        let before = cfg.rules.len();
        cfg.rules.retain(|r| r.name == DOT_RULE_NAME || !is_legacy(r));
        return changed || cfg.rules.len() != before;
    }
    let Some(idx) = cfg.rules.iter().position(is_legacy) else {
        return false;
    };
    let mut rule = cfg.rules.remove(idx);
    rule.name = DOT_RULE_NAME.into();
    rule.conditions = canonical;
    rule.invert = false;
    cfg.rules.retain(|r| !is_legacy(r));
    cfg.rules.insert(0, rule);
    true
}

/// True when a Go duration string is absent or zero (`0`, `0s`, `0m0s`).
/// `interval = 0` means "disable automatic refresh" in the panel; the kernel
/// urltest outbound must then omit `interval` instead of receiving `0`.
pub fn duration_is_zero(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return true;
    }
    if s.chars().all(|c| c == '0' || c == '.') {
        return true;
    }
    let mut rest = s;
    let mut any = false;
    let mut non_zero = false;
    while !rest.is_empty() {
        let num_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if num_end == 0 {
            return false;
        }
        let Ok(num) = rest[..num_end].parse::<f64>() else {
            return false;
        };
        let unit_end = rest[num_end..]
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .map(|i| num_end + i)
            .unwrap_or(rest.len());
        let unit = &rest[num_end..unit_end];
        if !matches!(unit, "ns" | "us" | "µs" | "ms" | "s" | "m" | "h") {
            return false;
        }
        if num != 0.0 {
            non_zero = true;
        }
        any = true;
        rest = &rest[unit_end..];
    }
    any && !non_zero
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", ids::short(10))
}

/// A proxy outbound (a "node"). Protocol-specific fields live in `extra` and
/// are merged verbatim into the generated sing-box outbound.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub tag: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub server_port: u16,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub extra: Value,
    /// Subscription that owns this node (empty = created manually).
    /// Never emitted into the compiled sing-box config.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// Last observed exit geolocation (country / city / ISP / IP). Empty until
    /// the node has been probed; cleared whenever server or port changes,
    /// because the old answer describes an address we no longer dial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<crate::exit::ExitInfo>,
}

impl Node {
    pub fn from_input(input: NodeInput) -> Self {
        Self {
            id: new_id("nd"),
            tag: input.tag,
            kind: input.kind,
            server: input.server,
            server_port: input.server_port,
            enabled: input.enabled,
            extra: input.extra,
            source: String::new(),
            exit: None,
        }
    }
}

/// Does `prev`'s cached exit reading still describe the node `next` dials?
///
/// The cache answers "where did traffic from *this dial target* come out", so
/// it survives a rename but not a new server, port, protocol or transport
/// options. Keeping a stale region would let a region-locked group select a
/// node for the wrong country.
pub fn exit_still_valid(prev: &Node, next: &Node) -> bool {
    prev.server == next.server
        && prev.server_port == next.server_port
        && prev.kind == next.kind
        && prev.extra == next.extra
}

/// Build the sing-box outbound object for one node.
/// Shared by the config compiler and the exit-geolocation probe: the probe runs
/// a throwaway kernel that must dial the node exactly the way the real config
/// would, otherwise it would measure a different server.
pub fn node_outbound(n: &Node) -> Value {
    let mut o = Map::new();
    o.insert("type".into(), Value::String(n.kind.clone()));
    o.insert("tag".into(), Value::String(n.tag.clone()));
    if !matches!(n.kind.as_str(), "direct" | "block") {
        o.insert("server".into(), Value::String(n.server.clone()));
        o.insert("server_port".into(), json!(n.server_port));
    }
    merge_extra(&mut o, &n.extra);
    Value::Object(o)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeInput {
    pub tag: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub server_port: u16,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub tag: String,
    /// selector | urltest | fallback
    pub strategy: String,
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub interval: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Group {
    pub fn from_input(i: GroupInput) -> Self {
        Self {
            id: new_id("gr"),
            tag: i.tag,
            strategy: i.strategy,
            members: i.members,
            default: i.default,
            url: i.url,
            interval: i.interval,
            enabled: i.enabled,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupInput {
    pub tag: String,
    pub strategy: String,
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub interval: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// A routing rule. `conditions` is a raw sing-box rule fragment, e.g.
/// `{ "domain_suffix": [".cn"], "geoip": ["cn"] }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub outbound: String,
    #[serde(default)]
    pub conditions: Value,
    #[serde(default)]
    pub invert: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Rule {
    pub fn from_input(i: RuleInput) -> Self {
        Self {
            id: new_id("rl"),
            name: i.name,
            outbound: i.outbound,
            conditions: i.conditions,
            invert: i.invert,
            enabled: i.enabled,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleInput {
    #[serde(default)]
    pub name: String,
    pub outbound: String,
    #[serde(default)]
    pub conditions: Value,
    #[serde(default)]
    pub invert: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inbound {
    pub id: String,
    pub tag: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub listen: String,
    #[serde(default)]
    pub listen_port: u16,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Created or adopted by the transparent-proxy toggle. Never emitted into
    /// the compiled config; it only lets `remove_managed_inbound` know that it
    /// is allowed to delete this inbound when transparent mode is turned off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub managed: bool,
    #[serde(default)]
    pub extra: Value,
}

impl Inbound {
    pub fn from_input(i: InboundInput) -> Self {
        Self {
            id: new_id("in"),
            tag: i.tag,
            kind: i.kind,
            listen: i.listen,
            listen_port: i.listen_port,
            enabled: i.enabled,
            managed: false,
            extra: i.extra,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboundInput {
    pub tag: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub listen: String,
    #[serde(default)]
    pub listen_port: u16,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsServer {
    pub tag: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub server: String,
    /// Outbound used to reach the resolver (`direct` for plain DNS,
    /// a proxy tag for resolvers that must be tunnelled).
    #[serde(default)]
    pub detour: String,
    /// Per-server address family preference; empty inherits `dns.strategy`.
    #[serde(default)]
    pub domain_strategy: String,
    /// Tag of another DNS server used to resolve this server's own domain
    /// (DoH / DoT host names). Empty lets sing-box bootstrap automatically.
    #[serde(default)]
    pub domain_resolver: String,
    /// Protocol-specific options merged verbatim (e.g. `path`, `headers`).
    #[serde(default)]
    pub extra: Value,
}

impl DnsServer {
    /// Emit a 1.12-shaped server object.
    ///
    /// `fallback_resolver` is a tag this server can use to resolve its own
    /// hostname; 1.12 requires `domain_resolver` whenever `server` is a domain
    /// name, and refuses to start otherwise.
    fn compile(&self, fallback_resolver: &str) -> Map<String, Value> {
        self.compile_with_strategy(fallback_resolver, "")
    }

    /// Like `compile`, but applies `default_strategy` (e.g. `ipv4_only`) to
    /// the resolver used to reach this server's own hostname. Without it a
    /// DoH/DoT server on a host without IPv6 tries AAAA first and fails with
    /// `network is unreachable` on every query.
    fn compile_with_strategy(
        &self,
        fallback_resolver: &str,
        default_strategy: &str,
    ) -> Map<String, Value> {
        let target = crate::compat::parse_dns_address(&self.kind, &self.server);
        let mut o = Map::new();
        o.insert("tag".into(), Value::String(self.tag.clone()));
        o.insert("type".into(), Value::String(target.kind.clone()));
        if let Some(s) = empty_to_none(&target.server) {
            o.insert("server".into(), Value::String(s));
        }
        if let Some(p) = target.port {
            o.insert("server_port".into(), json!(p));
        }
        if let Some(path) = target.path {
            o.insert("path".into(), Value::String(path));
        }
        if let Some(detour) = empty_to_none(&self.detour) {
            o.insert("detour".into(), Value::String(detour));
        }
        // 1.12 moved the fakeip address range onto the server entry; the old
        // root-level `dns.fakeip` object no longer applies to typed servers.
        if target.kind == "fakeip" {
            o.insert("inet4_range".into(), Value::String("198.18.0.0/15".into()));
        }

        // `domain_strategy` was deprecated as a Dial Field in 1.12; the same
        // knob now lives on `domain_resolver`. Only fall back to the old field
        // when there is no resolver to attach it to.
        let mut resolver = self.domain_resolver.trim().to_string();
        if resolver.is_empty()
            && crate::compat::needs_domain_resolver(&target.kind, &target.server)
        {
            resolver = fallback_resolver.trim().to_string();
        }
        let strategy = if self.domain_strategy.trim().is_empty() {
            default_strategy.trim().to_string()
        } else {
            self.domain_strategy.trim().to_string()
        };
        match (empty_to_none(&strategy), resolver.is_empty()) {
            (Some(strategy), false) => {
                o.insert(
                    "domain_resolver".into(),
                    json!({ "server": resolver, "strategy": strategy }),
                );
            }
            (Some(strategy), true) => {
                o.insert("domain_strategy".into(), Value::String(strategy));
            }
            (None, false) => {
                o.insert("domain_resolver".into(), Value::String(resolver));
            }
            (None, true) => {}
        }
        merge_extra(&mut o, &self.extra);
        o
    }
}

/// A DNS routing rule: requests matching `conditions` are answered by
/// `server` (a `DnsServer.tag`) instead of the default `final`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsRule {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub server: String,
    #[serde(default)]
    pub conditions: Value,
    #[serde(default)]
    pub invert: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsConfig {
    pub strategy: String,
    #[serde(default)]
    pub servers: Vec<DnsServer>,
    #[serde(default)]
    pub final_dns: String,
    #[serde(default)]
    pub rules: Vec<DnsRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalSettings {
    pub log_level: String,
    pub auto_detect_interface: bool,
    pub sniff: bool,
    pub default_outbound: String,
    #[serde(default)]
    pub clash_api: String,
    #[serde(default)]
    pub clash_secret: String,
    /// Optional sing-box log file. Required for log-derived domain statistics.
    #[serde(default)]
    pub log_output: String,
    /// Cache remote rule-sets / FakeIP state on disk (`experimental.cache_file`).
    /// Enabled by default: speeds up restarts and avoids re-downloading lists.
    #[serde(default = "default_true")]
    pub cache_file: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    pub schema_version: u32,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub inbounds: Vec<Inbound>,
    pub dns: DnsConfig,
    pub settings: GlobalSettings,
}

fn default_true() -> bool {
    true
}

/// Keeps `managed: false` out of the persisted JSON so existing documents do
/// not change shape.
fn is_false(v: &bool) -> bool {
    !*v
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            nodes: vec![
                Node {
                    id: new_id("nd"),
                    tag: "direct".into(),
                    kind: "direct".into(),
                    server: String::new(),
                    server_port: 0,
                    enabled: true,
                    extra: Value::Null,
                    source: String::new(),
                    exit: None,
                },
                Node {
                    id: new_id("nd"),
                    tag: "block".into(),
                    kind: "block".into(),
                    server: String::new(),
                    server_port: 0,
                    enabled: true,
                    extra: Value::Null,
                    source: String::new(),
                    exit: None,
                },
            ],
            groups: vec![
                Group {
                    id: new_id("gr"),
                    tag: PROXY_GROUP.into(),
                    strategy: "selector".into(),
                    members: vec![FALLBACK_GROUP.into(), "direct".into()],
                    default: FALLBACK_GROUP.into(),
                    url: String::new(),
                    interval: String::new(),
                    enabled: true,
                },
                Group {
                    id: new_id("gr"),
                    tag: FALLBACK_GROUP.into(),
                    strategy: "urltest".into(),
                    members: vec!["direct".into()],
                    default: String::new(),
                    url: FALLBACK_TEST_URL.into(),
                    interval: FALLBACK_INTERVAL.into(),
                    enabled: true,
                },
            ],
            rules: vec![
                Rule {
                    id: new_id("rl"),
                    name: DOT_RULE_NAME.into(),
                    outbound: PROXY_GROUP.into(),
                    conditions: json!({ "port_range": [DOT_PORT_RANGE] }),
                    invert: false,
                    enabled: true,
                },
                Rule {
                    id: new_id("rl"),
                    name: "私有网络直连".into(),
                    outbound: "direct".into(),
                    conditions: json!({ "ip_is_private": true }),
                    invert: false,
                    enabled: true,
                },
                Rule {
                    id: new_id("rl"),
                    name: "广告拦截".into(),
                    outbound: "block".into(),
                    conditions: json!({ "rule_set": ["geosite-category-ads-all"] }),
                    invert: false,
                    enabled: true,
                },
                Rule {
                    id: new_id("rl"),
                    name: "大陆域名直连".into(),
                    outbound: "direct".into(),
                    conditions: json!({ "rule_set": ["geosite-cn"] }),
                    invert: false,
                    enabled: true,
                },
                Rule {
                    id: new_id("rl"),
                    name: "大陆IP直连".into(),
                    outbound: "direct".into(),
                    conditions: json!({ "rule_set": ["geoip-cn"] }),
                    invert: false,
                    enabled: true,
                },
            ],
            inbounds: vec![Inbound {
                id: new_id("in"),
                tag: "mixed-in".into(),
                kind: "mixed".into(),
                listen: "127.0.0.1".into(),
                listen_port: 7890,
                enabled: true,
                managed: false,
                extra: Value::Null,
            }],
            dns: DnsConfig {
                strategy: "prefer_ipv4".into(),
                servers: vec![
                    DnsServer {
                        tag: LOCAL_DNS_TAG.into(),
                        kind: "udp".into(),
                        server: DEFAULT_DNS_SERVER.into(),
                        detour: String::new(),
                        domain_strategy: String::new(),
                        domain_resolver: String::new(),
                        extra: Value::Null,
                    },
                    DnsServer {
                        tag: DEFAULT_DNS_TAG.into(),
                        kind: "udp".into(),
                        server: DEFAULT_DNS_SERVER.into(),
                        detour: String::new(),
                        domain_strategy: String::new(),
                        domain_resolver: String::new(),
                        extra: Value::Null,
                    },
                    DnsServer {
                        tag: "remote".into(),
                        kind: "https".into(),
                        server: "1.1.1.1".into(),
                        detour: "proxy".into(),
                        domain_strategy: String::new(),
                        domain_resolver: String::new(),
                        extra: Value::Null,
                    },
                ],
                final_dns: "local".into(),
                rules: vec![
                    DnsRule {
                        id: new_id("dr"),
                        name: "国内域名走国内 DNS".into(),
                        server: LOCAL_DNS_TAG.into(),
                        conditions: json!({ "rule_set": ["geosite-cn"] }),
                        invert: false,
                        enabled: true,
                    },
                    DnsRule {
                        id: new_id("dr"),
                        name: "国外域名走国外 DNS".into(),
                        server: "remote".into(),
                        conditions: json!({ "rule_set": ["geosite-cn"] }),
                        invert: true,
                        enabled: true,
                    },
                ],
            },
            settings: GlobalSettings {
                log_level: "info".into(),
                auto_detect_interface: true,
                sniff: true,
                default_outbound: "direct".into(),
                clash_api: String::new(),
                clash_secret: String::new(),
                log_output: String::new(),
                cache_file: true,
            },
        }
    }
}

const TAG_RE: &str = r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,62}$";
pub const NODE_TYPES: &[&str] = &[
    "direct", "block", "vless", "vmess", "trojan", "shadowsocks", "hysteria2", "tuic",
    "socks", "http", "wireguard", "ssh", "shadowtls", "anytls",
];
const STRATEGIES: &[&str] = &["selector", "urltest", "fallback"];
const INBOUND_TYPES: &[&str] = &["mixed", "socks", "http", "tun", "tproxy", "direct", "redirect"];
const DNS_SERVER_TYPES: &[&str] = &["udp", "tcp", "tls", "https", "quic", "h3", "local", "hosts", "fakeip"];

fn valid_tag(tag: &str) -> bool {
    let re = regex::Regex::new(TAG_RE).unwrap();
    re.is_match(tag)
}

/// Validate referential integrity. Returns a list of field errors.
pub fn validate(cfg: &PolicyConfig) -> Vec<Value> {
    let mut errors = Vec::new();
    let mut push = |field: &str, msg: String| {
        errors.push(json!({ "field": field, "message": msg }));
    };

    let mut tags: Vec<&str> = Vec::new();
    for n in &cfg.nodes {
        if !valid_tag(&n.tag) {
            push("nodes.tag", format!("invalid tag {:?} (use letters, digits, _ . -)", n.tag));
        }
        if !NODE_TYPES.contains(&n.kind.as_str()) {
            push("nodes.type", format!("unsupported node type {:?}", n.kind));
        }
        if !matches!(n.kind.as_str(), "direct" | "block") && n.server.is_empty() {
            push("nodes.server", format!("node {:?} requires a server address", n.tag));
        }
        tags.push(&n.tag);
    }
    for g in &cfg.groups {
        if !valid_tag(&g.tag) {
            push("groups.tag", format!("invalid tag {:?}", g.tag));
        }
        if !STRATEGIES.contains(&g.strategy.as_str()) {
            push("groups.strategy", format!("unsupported strategy {:?}", g.strategy));
        }
        if g.members.is_empty() {
            push("groups.members", format!("group {:?} has no members", g.tag));
        }
        tags.push(&g.tag);
    }
    for i in &cfg.inbounds {
        if !valid_tag(&i.tag) {
            push("inbounds.tag", format!("invalid tag {:?}", i.tag));
        }
        if !INBOUND_TYPES.contains(&i.kind.as_str()) {
            push("inbounds.type", format!("unsupported inbound type {:?}", i.kind));
        }
    }
    for r in &cfg.rules {
        if !r.conditions.is_object() {
            push("rules.conditions", format!("rule {:?} conditions must be a JSON object", r.name));
        }
    }
    for d in &cfg.dns.servers {
        if !valid_tag(&d.tag) {
            push("dns.servers.tag", format!("invalid DNS tag {:?}", d.tag));
        }
        if !DNS_SERVER_TYPES.contains(&d.kind.as_str()) {
            push("dns.servers.type", format!("unsupported DNS server type {:?}", d.kind));
        }
        // 1.12 takes `server` as host[:port] with the scheme carried by `type`;
        // legacy URL forms are still accepted and normalised at compile time.
        let target = crate::compat::parse_dns_address(&d.kind, &d.server);
        let needs_address = !matches!(target.kind.as_str(), "local" | "hosts" | "fakeip" | "dhcp");
        if needs_address && target.server.trim().is_empty() {
            push("dns.servers.server", format!("DNS server {:?} requires an address", d.tag));
        }
        if target.server.contains("://") || target.server.contains('/') {
            push(
                "dns.servers.server",
                format!("DNS server {:?} 的地址只写主机名或 IP（路径填 path，协议由类型决定）", d.tag),
            );
        }
    }
    let mut dns_tags = std::collections::HashSet::new();
    for d in &cfg.dns.servers {
        if !dns_tags.insert(d.tag.as_str()) {
            push("dns.servers.tag", format!("duplicate DNS tag {:?}", d.tag));
        }
    }
    if cfg.dns.servers.is_empty() {
        push("dns.servers", "at least one DNS server is required".into());
    }
    if !cfg.dns.final_dns.is_empty() && !dns_tags.contains(cfg.dns.final_dns.as_str()) {
        push(
            "dns.final_dns",
            format!("unknown final DNS server {:?}", cfg.dns.final_dns),
        );
    }
    for r in &cfg.dns.rules {
        if !r.conditions.is_object() {
            push("dns.rules.conditions", format!("DNS rule {:?} conditions must be a JSON object", r.name));
        }
        if !dns_tags.contains(r.server.as_str()) {
            push(
                "dns.rules.server",
                format!("DNS rule {:?} references unknown server {:?}", r.name, r.server),
            );
        }
    }
    for d in &cfg.dns.servers {
        if !d.domain_resolver.is_empty() && !dns_tags.contains(d.domain_resolver.as_str()) {
            push(
                "dns.servers.domain_resolver",
                format!("DNS server {:?} references unknown resolver {:?}", d.tag, d.domain_resolver),
            );
        }
    }

    let mut seen = std::collections::HashSet::new();
    for t in &tags {
        if !seen.insert(*t) {
            push("tags", format!("duplicate outbound tag {t:?}"));
        }
    }

    // Referential integrity: group members, rules and default_outbound.
    let all: std::collections::HashSet<&str> = tags.into_iter().collect();
    for g in &cfg.groups {
        for m in &g.members {
            if !all.contains(m.as_str()) {
                push("groups.members", format!("group {:?} references unknown outbound {m:?}", g.tag));
            }
        }
        if !g.default.is_empty() && !g.members.contains(&g.default) {
            push("groups.default", format!("group {:?} default must be one of its members", g.tag));
        }
    }
    for r in &cfg.rules {
        if !r.outbound.is_empty() && !all.contains(r.outbound.as_str()) {
            push("rules.outbound", format!("rule {:?} references unknown outbound {:?}", r.name, r.outbound));
        }
    }
    if !cfg.settings.default_outbound.is_empty()
        && !all.contains(cfg.settings.default_outbound.as_str())
    {
        push(
            "settings.default_outbound",
            format!("unknown default outbound {:?}", cfg.settings.default_outbound),
        );
    }
    if cfg.nodes.iter().filter(|n| n.enabled).count()
        + cfg.groups.iter().filter(|g| g.enabled).count()
        == 0
    {
        push("outbounds", "at least one enabled outbound is required".into());
    }
    errors
}

/// Rewrite every reference to the outbound tag `old` so it points at `new`.
///
/// Renaming a node or a group is an ordinary thing to want to do. Without this,
/// the validator rejects it with "group X references unknown outbound", which
/// forces the user to dismantle every group and rule that mentioned the old
/// name before the rename is allowed — and then rebuild them from memory.
pub fn rename_references(cfg: &mut PolicyConfig, old: &str, new: &str) {
    if old.is_empty() || new.is_empty() || old == new {
        return;
    }
    for g in cfg.groups.iter_mut() {
        for m in g.members.iter_mut() {
            if m == old {
                *m = new.to_string();
            }
        }
        if g.default == old {
            g.default = new.to_string();
        }
    }
    for r in cfg.rules.iter_mut() {
        if r.outbound == old {
            r.outbound = new.to_string();
        }
    }
    for d in cfg.dns.servers.iter_mut() {
        if d.detour == old {
            d.detour = new.to_string();
        }
    }
    if cfg.settings.default_outbound == old {
        cfg.settings.default_outbound = new.to_string();
    }
}

/// Rewrite `rule_set` references from `old` to `new` in every route and DNS
/// rule (used when a custom rule-set tag is renamed). An empty `new` removes
/// the reference; a rule whose conditions become empty is disabled instead of
/// silently matching all traffic. Returns whether anything changed.
pub fn rename_rule_set_references(cfg: &mut PolicyConfig, old: &str, new: &str) -> bool {
    if old.is_empty() || old == new {
        return false;
    }
    let mut changed = false;
    for r in cfg.rules.iter_mut() {
        if rename_in_conditions(&mut r.conditions, &mut r.enabled, old, new) {
            changed = true;
        }
    }
    for r in cfg.dns.rules.iter_mut() {
        if rename_in_conditions(&mut r.conditions, &mut r.enabled, old, new) {
            changed = true;
        }
    }
    changed
}

/// Rewrite `rule_set` in one rule's `conditions` object. Returns whether the
/// conditions changed; disables the rule when removing the reference leaves it
/// with no conditions at all (it would otherwise match every connection).
fn rename_in_conditions(
    conditions: &mut Value,
    enabled: &mut bool,
    old: &str,
    new: &str,
) -> bool {
    let Some(obj) = conditions.as_object_mut() else {
        return false;
    };
    let mut touched = false;
    let mut drop_key = false;
    match obj.get_mut("rule_set") {
        Some(Value::Array(arr)) => {
            let mut next: Vec<Value> = Vec::new();
            for v in arr.iter() {
                if v.as_str() == Some(old) {
                    touched = true;
                    if new.is_empty() {
                        continue;
                    }
                    let nv = Value::String(new.to_string());
                    if !next.contains(&nv) {
                        next.push(nv);
                    }
                } else if !next.contains(v) {
                    next.push(v.clone());
                }
            }
            if touched {
                *arr = next;
                if arr.is_empty() {
                    drop_key = true;
                }
            }
        }
        Some(Value::String(s)) => {
            if s == old {
                touched = true;
                if new.is_empty() {
                    drop_key = true;
                } else {
                    *s = new.to_string();
                }
            }
        }
        _ => {}
    }
    if !touched {
        return false;
    }
    if drop_key {
        obj.remove("rule_set");
    }
    if obj.is_empty() {
        *enabled = false;
    }
    true
}

/// Keep group membership consistent with the node list after imports, edits
/// or subscription refreshes:
/// * drop members that no longer name an existing node/group (so pruning a
///   subscription can never leave a dangling outbound reference);
/// * fix `default` when the selected member disappeared;
/// * append freshly added nodes to the built-in `proxy` (selector) and
///   `Fallback` (urltest) groups.
pub fn sync_groups_with_nodes(cfg: &mut PolicyConfig, added: &[String]) {
    let node_tags: std::collections::HashSet<String> =
        cfg.nodes.iter().map(|n| n.tag.clone()).collect();
    // Real proxy nodes: `direct` / `block` are built-in pseudo nodes and must
    // never be picked by the auto-fastest group as a proxy exit.
    let proxy_node_tags: std::collections::HashSet<String> = cfg
        .nodes
        .iter()
        .filter(|n| n.tag != "direct" && n.tag != "block" && n.kind != "direct" && n.kind != "block")
        .map(|n| n.tag.clone())
        .collect();
    let group_tags: std::collections::HashSet<String> =
        cfg.groups.iter().map(|g| g.tag.clone()).collect();
    let mut valid: std::collections::HashSet<String> = node_tags.clone();
    valid.extend(group_tags.iter().cloned());
    valid.insert("direct".into());
    valid.insert("block".into());

    for g in cfg.groups.iter_mut() {
        let own = g.tag.clone();
        g.members.retain(|m| m != &own && valid.contains(m));
        if g.tag == FALLBACK_GROUP {
            // The auto-fastest group holds proxy nodes only; `direct` is just a
            // placeholder that keeps urltest non-empty while no node exists.
            let nodes: Vec<String> = g
                .members
                .iter()
                .filter(|m| proxy_node_tags.contains(*m))
                .cloned()
                .collect();
            g.members = if nodes.is_empty() {
                vec!["direct".into()]
            } else {
                nodes
            };
        }
        if g.strategy == "selector" {
            if !g.members.is_empty() && !g.members.contains(&g.default) {
                g.default = g.members[0].clone();
            }
            if g.members.is_empty() {
                g.default.clear();
            }
        } else {
            g.default.clear();
        }
    }
    for tag in added {
        if !proxy_node_tags.contains(tag) {
            continue;
        }
        for g in cfg.groups.iter_mut() {
            if g.tag == FALLBACK_GROUP {
                // Drop the empty-group placeholder once a real node arrives.
                g.members.retain(|m| m != "direct");
            }
            if (g.tag == PROXY_GROUP || g.tag == FALLBACK_GROUP) && !g.members.contains(tag) {
                g.members.push(tag.clone());
            }
        }
    }
}

fn merge_extra(target: &mut Map<String, Value>, extra: &Value) {
    if let Value::Object(m) = extra {
        for (k, v) in m {
            target.insert(k.clone(), v.clone());
        }
    }
}

/// sing-box rejects `port_range` / `source_port_range` entries that are not a
/// `start:end` pair ("bad port range: 853"). Users type bare ports (`853`) or
/// open-ended ranges (`:3000`, `4000:`), so normalize those before emitting
/// the rule. Already-valid ranges pass through untouched.
fn normalize_port_ranges(o: &mut Map<String, Value>) {
    for key in ["port_range", "source_port_range"] {
        let Some(Value::Array(items)) = o.get(key).cloned() else {
            continue;
        };
        let mut out: Vec<Value> = Vec::with_capacity(items.len());
        for item in items {
            let Some(raw) = item.as_str() else { continue };
            let s = raw.trim();
            if s.is_empty() {
                continue;
            }
            let norm = match s.split_once(':') {
                Some((a, b)) => {
                    let a = if a.trim().is_empty() { "0" } else { a.trim() };
                    let b = if b.trim().is_empty() { "65535" } else { b.trim() };
                    format!("{a}:{b}")
                }
                None => format!("{s}:{s}"),
            };
            out.push(Value::String(norm));
        }
        if out.is_empty() {
            o.remove(key);
        } else {
            o.insert(key.into(), Value::Array(out));
        }
    }
}

fn empty_to_none(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

/// Compile the structured model into a complete sing-box configuration,
/// additionally registering `route.rule_set` entries (used for the managed
/// GeoIP / GeoSite assets).
pub fn compile_with(cfg: &PolicyConfig, rule_sets: Vec<Value>) -> Value {
    // 1.11 replaced the `block` outbound with `action: "reject"`, so a rule that
    // points at it no longer needs the outbound at all. A *group* member still
    // does, because selector/urltest can only list outbound tags — so emit the
    // legacy outbound only when a group actually lists it.
    let block_tags: Vec<&str> = cfg
        .nodes
        .iter()
        .filter(|n| n.kind == "block")
        .map(|n| n.tag.as_str())
        .collect();
    let block_needed: std::collections::HashSet<&str> = cfg
        .groups
        .iter()
        .flat_map(|g| g.members.iter())
        .filter(|m| block_tags.contains(&m.as_str()))
        .map(|m| m.as_str())
        .collect();

    let mut outbounds: Vec<Value> = Vec::new();

    for n in cfg.nodes.iter().filter(|n| n.enabled) {
        if n.kind == "block" && !block_needed.contains(n.tag.as_str()) {
            continue;
        }
        outbounds.push(node_outbound(n));
    }

    for g in cfg.groups.iter().filter(|g| g.enabled) {
        let mut o = Map::new();
        o.insert("type".into(), Value::String(g.strategy.clone()));
        o.insert("tag".into(), Value::String(g.tag.clone()));
        o.insert("outbounds".into(), json!(g.members));
        // `default` is a selector-only field; urltest/fallback pick their own
        // outbound and reject unknown options.
        if g.strategy == "selector" {
            if let Some(d) = empty_to_none(&g.default) {
                o.insert("default".into(), Value::String(d));
            }
        }
        if g.strategy == "urltest" || g.strategy == "fallback" {
            if let Some(u) = empty_to_none(&g.url) {
                o.insert("url".into(), Value::String(u));
            }
            if let Some(i) = empty_to_none(&g.interval) {
                // `0` / `0s` disables the panel's automatic refresh; sing-box
                // rejects a zero interval, so leave the field out and let the
                // kernel keep its built-in default.
                if !duration_is_zero(&i) {
                    o.insert("interval".into(), Value::String(i));
                }
            }
        }
        outbounds.push(Value::Object(o));
    }

    // `direct` is the one outbound the generated config always relies on.
    if !outbounds.iter().any(|o| o.get("tag").and_then(|v| v.as_str()) == Some("direct")) {
        outbounds.push(json!({ "type": "direct", "tag": "direct" }));
    }

    let mut inbounds: Vec<Value> = Vec::new();
    for i in cfg.inbounds.iter().filter(|i| i.enabled) {
        let mut o = Map::new();
        o.insert("type".into(), Value::String(i.kind.clone()));
        o.insert("tag".into(), Value::String(i.tag.clone()));
        if !i.listen.is_empty() {
            o.insert("listen".into(), Value::String(i.listen.clone()));
        }
        if i.listen_port > 0 {
            o.insert("listen_port".into(), json!(i.listen_port));
        }
        // The per-inbound `sniff` field was deprecated in 1.11 in favour of the
        // `sniff` rule action, which is emitted ahead of the user's rules below.
        merge_extra(&mut o, &i.extra);
        // Policies saved before the 1.12 schema fix may still carry
        // `network: "tcp,udp"` on a transparent inbound. sing-box 1.12 wants a
        // list for tproxy (`unknown network: tcp,udp` otherwise) and has no
        // `network` field on redirect at all (unknown field error).
        match i.kind.as_str() {
            "tproxy" => {
                if let Some(Value::String(s)) = o.get("network").cloned() {
                    let list: Vec<Value> = s
                        .split(',')
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(|x| Value::String(x.to_string()))
                        .collect();
                    if !list.is_empty() {
                        o.insert("network".into(), Value::Array(list));
                    } else {
                        o.remove("network");
                    }
                }
            }
            "redirect" => {
                o.remove("network");
            }
            _ => {}
        }
        inbounds.push(Value::Object(o));
    }

    let mut rules: Vec<Value> = Vec::new();
    // Non-final action: it sniffs, then matching continues with the real rules.
    if cfg.settings.sniff {
        rules.push(json!({ "action": "sniff" }));
    }
    // DNS requests entering sing-box (TUN / transparent inbounds) are answered
    // by the DNS module so `dns.rules` can split domestic vs. foreign names
    // instead of leaking the query to whatever resolver the client picked.
    // Port 53 is recognised as `dns` even when sniffing is disabled.
    if should_hijack_dns(cfg) {
        rules.push(json!({ "protocol": "dns", "action": "hijack-dns" }));
    }
    for r in cfg.rules.iter().filter(|r| r.enabled) {
        let mut o = Map::new();
        merge_extra(&mut o, &crate::compat::migrate_legacy_conditions(&r.conditions));
        normalize_port_ranges(&mut o);
        // 1.11+ makes `action` explicit; `outbound` alone is deprecated.
        if r.outbound == "block" || block_tags.contains(&r.outbound.as_str()) {
            o.insert("action".into(), json!("reject"));
        } else {
            o.insert("action".into(), json!("route"));
            o.insert("outbound".into(), Value::String(r.outbound.clone()));
        }
        if r.invert {
            o.insert("invert".into(), Value::Bool(true));
        }
        rules.push(Value::Object(o));
    }

    // DNS rules are emitted in order; `server` is the only required field.
    let dns_rules: Vec<Value> = cfg
        .dns
        .rules
        .iter()
        .filter(|r| r.enabled)
        .map(|r| {
            let mut o = Map::new();
            merge_extra(&mut o, &crate::compat::migrate_legacy_conditions(&r.conditions));
            normalize_port_ranges(&mut o);
            o.insert("server".into(), Value::String(r.server.clone()));
            if r.invert {
                o.insert("invert".into(), Value::Bool(true));
            }
            Value::Object(o)
        })
        .collect();

    // A referenced rule-set that was never installed would make sing-box refuse
    // to start ("rule-set not found"), and the default DNS rule points at
    // `geosite-cn` out of the box. Fill the gap with the canonical remote
    // definition instead of shipping a config that cannot load.
    let mut rule_sets = rule_sets;
    let mut defined: std::collections::HashSet<String> = rule_sets
        .iter()
        .filter_map(|v| v.get("tag").and_then(|t| t.as_str()).map(str::to_string))
        .collect();
    let mut wanted: Vec<String> = Vec::new();
    for r in rules.iter().chain(dns_rules.iter()) {
        for tag in crate::compat::referenced_rule_sets(r) {
            if !wanted.contains(&tag) {
                wanted.push(tag);
            }
        }
    }
    for tag in wanted {
        if defined.contains(&tag) {
            continue;
        }
        if let Some(def) = crate::compat::remote_rule_set(&tag, "direct") {
            defined.insert(tag);
            rule_sets.push(def);
        }
    }

    // A hostname-based resolver needs another server to resolve it; `local`
    // (the system resolver) is the documented bootstrap.
    let resolver_fallback = dns_fallback_resolver(cfg);
    // When the policy is IPv4-first (IPv6 disabled in the UI) resolve DoH/DoT
    // hostnames to A records only: dialing AAAA on an IPv4-only host fails
    // with "network is unreachable" and floods the kernel log.
    let resolver_strategy = match cfg.dns.strategy.as_str() {
        "prefer_ipv4" | "ipv4_only" => "ipv4_only",
        _ => "",
    };
    let dns_servers: Vec<Value> = cfg
        .dns
        .servers
        .iter()
        .map(|d| Value::Object(d.compile_with_strategy(&resolver_fallback, resolver_strategy)))
        .collect();

    let mut dns = Map::new();
    dns.insert("servers".into(), Value::Array(dns_servers));
    if !cfg.dns.strategy.is_empty() {
        dns.insert("strategy".into(), Value::String(cfg.dns.strategy.clone()));
    }
    if let Some(f) = empty_to_none(&cfg.dns.final_dns) {
        dns.insert("final".into(), Value::String(f));
    }
    if !dns_rules.is_empty() {
        dns.insert("rules".into(), Value::Array(dns_rules));
    }

    let mut route = Map::new();
    route.insert("rules".into(), Value::Array(rules));
    if !rule_sets.is_empty() {
        route.insert("rule_set".into(), Value::Array(rule_sets));
    }
    let final_out = if cfg.settings.default_outbound.is_empty() {
        "direct"
    } else {
        &cfg.settings.default_outbound
    };
    route.insert("final".into(), Value::String(final_out.to_string()));
    route.insert(
        "auto_detect_interface".into(),
        Value::Bool(cfg.settings.auto_detect_interface),
    );
    // The single default resolver for outbound dialing (1.12+). Without it a
    // proxy node with a hostname server relies on the deprecated per-outbound
    // `domain_strategy` path. For IPv4-first policies pin it to `ipv4_only`:
    // sing-box's shared DNS cache can keep only the AAAA entry once the A
    // record expires, and an IPv4-only host then fails every dial with
    // "network is unreachable" until the AAAA TTL runs out.
    if let Some(r) = empty_to_none(&resolver_fallback) {
        let resolver = if resolver_strategy.is_empty() {
            Value::String(r)
        } else {
            json!({ "server": r, "strategy": resolver_strategy })
        };
        route.insert("default_domain_resolver".into(), resolver);
    }

    let mut root = Map::new();
    let mut log = Map::new();
    log.insert("level".into(), Value::String(cfg.settings.log_level.clone()));
    log.insert("timestamp".into(), Value::Bool(true));
    if !cfg.settings.log_output.is_empty() {
        log.insert("output".into(), Value::String(cfg.settings.log_output.clone()));
    }
    root.insert("log".into(), Value::Object(log));
    root.insert("dns".into(), Value::Object(dns));
    root.insert("inbounds".into(), Value::Array(inbounds));
    root.insert("outbounds".into(), Value::Array(outbounds));
    root.insert("route".into(), Value::Object(route));

    // The Clash API is the panel's only data source for connections, traffic
    // and latency; emit it whenever an address is configured. Remote rule-sets
    // only persist across restarts when the cache file is enabled.
    let mut experimental = Map::new();
    if let Some(clash) = build_clash(cfg) {
        experimental.insert("clash_api".into(), clash);
    }
    if cfg.settings.cache_file {
        experimental.insert("cache_file".into(), json!({ "enabled": true }));
    }
    if !experimental.is_empty() {
        root.insert("experimental".into(), Value::Object(experimental));
    }
    Value::Object(root)
}

/// The server other servers can use to resolve their own hostname.
///
/// Prefer the system resolver, then a plaintext IP server that dials directly:
/// using a proxy-detoured server here would make the proxy resolve its own
/// hostname through itself.
fn dns_fallback_resolver(cfg: &PolicyConfig) -> String {
    // A local resolver such as OxiDNS / mosdns is stored as
    // `udp://127.0.0.1:5353`; check the parsed host, not the raw string, or
    // the scheme and port would hide the IP literal and skip this server.
    let direct_ip = |d: &&DnsServer| {
        let target = crate::compat::parse_dns_address(&d.kind, &d.server);
        crate::compat::is_ip_literal(&target.server) && matches!(d.detour.as_str(), "" | "direct")
    };
    let any_ip = |d: &&DnsServer| {
        let target = crate::compat::parse_dns_address(&d.kind, &d.server);
        crate::compat::is_ip_literal(&target.server)
    };
    // The active final server comes first: when a custom local upstream is
    // unreachable the DNS guard switches `final_dns` to the plain `default`
    // server, and outbound hostnames must then be resolved through that same
    // reachable server instead of the dead one.
    if let Some(d) = cfg.dns.servers.iter().find(|d| d.tag == cfg.dns.final_dns) {
        if d.kind == "local" || direct_ip(&d) {
            return d.tag.clone();
        }
    }
    if let Some(t) = cfg.dns.servers.iter().find(|d| d.kind == "local") {
        return t.tag.clone();
    }
    if let Some(t) = cfg.dns.servers.iter().find(direct_ip) {
        return t.tag.clone();
    }
    cfg.dns
        .servers
        .iter()
        .find(any_ip)
        .map(|d| d.tag.clone())
        .unwrap_or_default()
}

/// Whether DNS requests entering sing-box should be hijacked into the DNS
/// module so `dns.rules` (domestic vs. foreign split) apply.
///
/// Skip when the domestic upstream is a local resolver — loopback / private
/// IP such as OxiDNS at `127.0.0.1:5353`, or the `local` system resolver type.
/// That resolver's own upstream queries travel through TUN, would be hijacked
/// again and routed back to the same resolver, forming a loop; such resolvers
/// already do their own split DNS. A public resolver (the default `223.5.5.5`)
/// or a DoH/DoT hostname is safe: sing-box dials it directly, bypassing TUN.
fn should_hijack_dns(cfg: &PolicyConfig) -> bool {
    let Some(local) = cfg.dns.servers.iter().find(|d| d.tag == LOCAL_DNS_TAG) else {
        return true;
    };
    if local.kind == "local" {
        return false;
    }
    let target = crate::compat::parse_dns_address(&local.kind, &local.server);
    // `parse_dns_address` keeps brackets/port on IPv6 literals (`[::1]:5353`).
    let host = target.server.trim();
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host,
    };
    let Ok(ip) = host.parse::<std::net::IpAddr>() else {
        return true; // hostname resolver: dialed directly by sing-box
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified())
        }
        std::net::IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

fn build_clash(cfg: &PolicyConfig) -> Option<Value> {
    if cfg.settings.clash_api.is_empty() {
        return None;
    }
    let mut m = Map::new();
    m.insert("external_controller".into(), Value::String(cfg.settings.clash_api.clone()));
    if !cfg.settings.clash_secret.is_empty() {
        m.insert("secret".into(), Value::String(cfg.settings.clash_secret.clone()));
    }
    Some(Value::Object(m))
}

// ---------------------------------------------------------------------------
// Store (atomic write + rotating backups + schema migration)
// ---------------------------------------------------------------------------

pub struct Store {
    path: PathBuf,
    backup_dir: PathBuf,
    inner: RwLock<PolicyConfig>,
    /// Bumped on every successful write; lets callers cache derived data
    /// (the compiled sing-box config) without recompiling on every poll.
    revision: std::sync::atomic::AtomicU64,
}

impl Store {
    pub fn open(data_dir: &PathBuf) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
        let path = data_dir.join("policy.json");
        let backup_dir = data_dir.join("policy-backups");
        std::fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
        let cfg = if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let mut parsed: PolicyConfig =
                serde_json::from_str(&text).map_err(|e| format!("invalid policy.json: {e}"))?;
            if parsed.schema_version > SCHEMA_VERSION {
                return Err(format!(
                    "policy.json schema v{} is newer than supported v{}",
                    parsed.schema_version, SCHEMA_VERSION
                ));
            }
            // Upgrade once, then persist, so the stored document matches what
            // the UI shows. `schema_version` must be bumped *before* the write,
            // otherwise the migrated file still claims the old version.
            let upgrade = parsed.schema_version < SCHEMA_VERSION;
            let mut dirty = upgrade;
            if upgrade {
                migrate_schema(&mut parsed);
            }
            if migrate_legacy_fallback_settings(&mut parsed) {
                dirty = true;
            }
            if migrate_dot_proxy_rule(&mut parsed) {
                dirty = true;
            }
            parsed.schema_version = SCHEMA_VERSION;
            if dirty {
                let text = serde_json::to_string_pretty(&parsed).map_err(|e| e.to_string())?;
                crate::platform::atomic_write(&path, &format!("{text}\n"))?;
            }
            parsed
        } else {
            let d = PolicyConfig::default();
            let text = serde_json::to_string_pretty(&d).map_err(|e| e.to_string())?;
            crate::platform::atomic_write(&path, &format!("{text}\n"))?;
            d
        };
        Ok(Arc::new(Self {
            path,
            backup_dir,
            inner: RwLock::new(cfg),
            revision: std::sync::atomic::AtomicU64::new(1),
        }))
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn get(&self) -> PolicyConfig {
        self.inner.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Replace the whole model after validation. Creates one backup.
    pub fn put(&self, cfg: PolicyConfig) -> ApiResult<PolicyConfig> {
        let mut cfg = cfg;
        cfg.schema_version = SCHEMA_VERSION;
        let errors = validate(&cfg);
        if !errors.is_empty() {
            return Err(ApiError::validation("Policy configuration is invalid")
                .with_details(errors));
        }
        self.persist(&cfg)?;
        Ok(cfg)
    }

    fn persist(&self, cfg: &PolicyConfig) -> ApiResult<()> {
        self.persist_inner(cfg, true)
    }

    /// `backup = false` skips the snapshot. Only for writes of derived data.
    fn persist_inner(&self, cfg: &PolicyConfig, backup: bool) -> ApiResult<()> {
        let text = serde_json::to_string_pretty(cfg)
            .map_err(|e| ApiError::internal("cannot serialize policy").caused_by(e))?;
        if backup && self.path.exists() {
            let name = format!("policy-{}.json", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
            let _ = std::fs::copy(&self.path, self.backup_dir.join(name));
            self.prune_backups();
        }
        crate::platform::atomic_write(&self.path, &format!("{text}\n"))
            .map_err(|e| ApiError::internal("cannot write policy").caused_by(e))?;
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = cfg.clone();
        self.revision.fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn prune_backups(&self) {
        let Ok(entries) = std::fs::read_dir(&self.backup_dir) else {
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        for f in files.into_iter().skip(20) {
            let _ = std::fs::remove_file(f.path());
        }
    }

    /// Mutate under one lock, validate, persist. `f` returns field errors.
    pub fn mutate<F>(&self, f: F) -> ApiResult<PolicyConfig>
    where
        F: FnOnce(&mut PolicyConfig) -> Result<(), ApiError>,
    {
        self.mutate_inner(f, true)
    }

    /// Mutate without taking a backup snapshot.
    ///
    /// Only for writes of *derived* data — currently the exit-geolocation probe.
    /// Backups are capped at 20 and pruned oldest-first, so a probe batch per
    /// day would evict every real edit from the window within weeks, leaving the
    /// user unable to roll back an actual mistake.
    pub fn mutate_unbacked<F>(&self, f: F) -> ApiResult<PolicyConfig>
    where
        F: FnOnce(&mut PolicyConfig) -> Result<(), ApiError>,
    {
        self.mutate_inner(f, false)
    }

    fn mutate_inner<F>(&self, f: F, backup: bool) -> ApiResult<PolicyConfig>
    where
        F: FnOnce(&mut PolicyConfig) -> Result<(), ApiError>,
    {
        let current = self.get();
        let mut next = current.clone();
        f(&mut next)?;
        let errors = validate(&next);
        if !errors.is_empty() {
            return Err(ApiError::validation("Policy configuration is invalid")
                .with_details(errors));
        }
        self.persist_inner(&next, backup)?;
        Ok(next)
    }

    pub fn list_backups(&self) -> Vec<Value> {
        let Ok(entries) = std::fs::read_dir(&self.backup_dir) else {
            return Vec::new();
        };
        let mut items: Vec<Value> = entries
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some(json!({
                    "name": e.file_name().to_string_lossy(),
                    "size": meta.len(),
                    "modified": chrono::DateTime::<chrono::Utc>::from(meta.modified().ok()?).to_rfc3339(),
                }))
            })
            .collect();
        items.sort_by(|a, b| b["name"].as_str().cmp(&a["name"].as_str()));
        items
    }

    pub fn restore_backup(&self, name: &str) -> ApiResult<PolicyConfig> {
        if name.contains('/') || name.contains('\\') || name.contains("..") || !name.ends_with(".json") {
            return Err(ApiError::validation("invalid backup name"));
        }
        let path = self.backup_dir.join(name);
        let text = std::fs::read_to_string(&path)
            .map_err(|_| ApiError::not_found("backup not found"))?;
        let mut cfg: PolicyConfig = serde_json::from_str(&text)
            .map_err(|_| ApiError::validation("backup is not a valid policy file"))?;
        cfg.schema_version = SCHEMA_VERSION;
        let errors = validate(&cfg);
        if !errors.is_empty() {
            return Err(ApiError::validation("Backup is invalid").with_details(errors));
        }
        self.persist(&cfg)?;
        Ok(cfg)
    }
}

// ---------------------------------------------------------------------------
// Transparent proxy plumbing
// ---------------------------------------------------------------------------

/// Tags reserved for the inbound the panel manages on the user's behalf.
pub const TUN_TAG: &str = "tun-in";
pub const TPROXY_TAG: &str = "tproxy-in";
pub const REDIRECT_TAG: &str = "redirect-in";

/// Inbound types that can carry transparent traffic.
pub fn is_transparent(kind: &str) -> bool {
    matches!(kind, "tun" | "tproxy" | "redirect")
}

pub fn has_transparent_inbound(cfg: &PolicyConfig) -> bool {
    cfg.inbounds.iter().any(|i| i.enabled && is_transparent(&i.kind))
}

fn free_tag(cfg: &PolicyConfig, base: &str) -> String {
    if !cfg.inbounds.iter().any(|i| i.tag == base) {
        return base.to_string();
    }
    for n in 2..100 {
        let candidate = format!("{base}-{n}");
        if !cfg.inbounds.iter().any(|i| i.tag == candidate) {
            return candidate;
        }
    }
    new_id("in")
}

/// Create (or adopt) the inbound that a transparent-proxy mode needs.
///
/// * `tun`   — a TUN inbound with `auto_route` / `strict_route`; sing-box owns
///   routing, so no nftables rules are involved.
/// * `tproxy`/`redirect` — a tproxy inbound bound to `port`; the nftables table
///   redirects traffic into it. An existing tproxy inbound is re-pointed at the
///   requested port instead of adding a second listener.
///
/// An inbound that already fits the mode is reused and marked `managed`, so
/// turning transparent mode off removes exactly what this function touched and
/// leaves the user's own inbounds alone.
///
/// Returns the inbound tag that was created or updated.
pub fn ensure_transparent_inbound(
    cfg: &mut PolicyConfig,
    mode: &str,
    port: u16,
) -> Result<String, ApiError> {
    let mode = mode.trim().to_ascii_lowercase();
    if mode == "tun" {
        // Compatibility profile for the panel-managed TUN inbound:
        // * `stack: "gvisor"` keeps TCP/UDP in userspace. The `mixed`/`system`
        //   stacks hand captured TCP connections to a random local listener
        //   port, which arrives on INPUT and is dropped by firewalls that
        //   default-drop INPUT (1Panel, ufw, firewalld).
        // * `auto_redirect: false` uses policy routing instead of nftables
        //   redirect; auto_redirect also redirects forwarded TCP to a random
        //   local port, which the same firewalls discard.
        let tun_extra = || {
            json!({
                "stack": "gvisor",
                "auto_route": true,
                "strict_route": true,
                "auto_redirect": false,
                "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"],
            })
        };
        if let Some(existing) = cfg.inbounds.iter_mut().find(|i| i.kind == "tun") {
            let was_managed = existing.managed;
            existing.enabled = true;
            existing.managed = true;
            // Upgrade inbounds the panel created earlier (mixed + auto_redirect)
            // to the compatible profile; a hand-made tun inbound keeps its
            // own settings.
            if was_managed {
                if let Some(obj) = existing.extra.as_object_mut() {
                    obj.insert("stack".into(), json!("gvisor"));
                    obj.insert("auto_route".into(), json!(true));
                    obj.insert("strict_route".into(), json!(true));
                    obj.insert("auto_redirect".into(), json!(false));
                } else {
                    existing.extra = tun_extra();
                }
            }
            return Ok(existing.tag.clone());
        }
        let tag = free_tag(cfg, TUN_TAG);
        cfg.inbounds.push(Inbound {
            id: new_id("in"),
            tag: tag.clone(),
            kind: "tun".into(),
            listen: String::new(),
            listen_port: 0,
            enabled: true,
            managed: true,
            extra: tun_extra(),
        });
        return Ok(tag);
    }
    if matches!(mode.as_str(), "tproxy" | "redirect") {
        let kind = if mode == "redirect" { "redirect" } else { "tproxy" };
        // sing-box 1.12: `tproxy` takes `network` as a list (`["tcp","udp"]`);
        // a `"tcp,udp"` string is rejected with `unknown network: tcp,udp`.
        // `redirect` has no `network` field at all (it is TCP-only) and its
        // decoder refuses unknown fields, so it must stay absent.
        let tproxy_extra = || json!({ "network": ["tcp", "udp"] });
        let set_kind = |existing: &mut Inbound| {
            existing.kind = kind.to_string();
            if !existing.extra.is_object() {
                existing.extra = json!({});
            }
            if let Some(obj) = existing.extra.as_object_mut() {
                if kind == "redirect" {
                    obj.remove("network");
                } else {
                    obj.insert("network".into(), json!(["tcp", "udp"]));
                }
            }
        };
        if let Some(existing) = cfg
            .inbounds
            .iter_mut()
            .find(|i| i.kind == "tproxy" || i.kind == "redirect")
        {
            existing.enabled = true;
            existing.managed = true;
            // Switching tproxy <-> redirect keeps the same listener but the
            // inbound type must follow the nftables hook (tproxy vs redirect).
            set_kind(existing);
            // Keep the panel-managed default tag in sync with the type; a tag
            // the user chose on an adopted inbound is left untouched.
            if existing.tag == TPROXY_TAG || existing.tag == REDIRECT_TAG {
                existing.tag = if kind == "redirect" { REDIRECT_TAG } else { TPROXY_TAG }.to_string();
            }
            if port > 0 {
                existing.listen_port = port;
            }
            return Ok(existing.tag.clone());
        }
        let tag = free_tag(
            cfg,
            if kind == "redirect" { REDIRECT_TAG } else { TPROXY_TAG },
        );
        cfg.inbounds.push(Inbound {
            id: new_id("in"),
            tag: tag.clone(),
            kind: kind.into(),
            listen: "0.0.0.0".into(),
            listen_port: if port == 0 { 7895 } else { port },
            enabled: true,
            managed: true,
            extra: if kind == "tproxy" { tproxy_extra() } else { json!({}) },
        });
        return Ok(tag);
    }
    Err(ApiError::validation(format!(
        "未知的透明代理模式 {mode:?}（可选 tun / tproxy / redirect / off）"
    )))
}

/// Drop the inbound that the transparent-proxy toggle created or adopted.
///
/// Only inbounds flagged `managed` are removed, so a hand-made tun/tproxy
/// inbound is never deleted behind the user's back.
pub fn remove_managed_inbound(cfg: &mut PolicyConfig, mode: &str) -> Option<String> {
    let want: &[&str] = match mode {
        "tun" => &["tun"],
        "tproxy" | "redirect" => &["tproxy", "redirect"],
        _ => return None,
    };
    let removed = cfg
        .inbounds
        .iter()
        .find(|i| i.managed && want.contains(&i.kind.as_str()))
        .map(|i| i.tag.clone())?;
    cfg.inbounds.retain(|i| i.tag != removed);
    Some(removed)
}

/// Warnings that would otherwise only surface as a silent "no traffic is
/// proxied" at runtime.
pub fn route_warnings(cfg: &PolicyConfig) -> Vec<Value> {
    let mut out = Vec::new();
    let tun = cfg.inbounds.iter().any(|i| i.enabled && i.kind == "tun");
    if tun {
        if let Some(i) = cfg.inbounds.iter().find(|i| i.kind == "tun") {
            let auto = i.extra.get("auto_route").and_then(|v| v.as_bool()).unwrap_or(false);
            if !auto {
                out.push(json!({
                    "field": "inbounds.tun",
                    "message": "TUN 入站未开启 auto_route，系统流量不会被接管"
                }));
            }
        }
    }
    // A fakeip server that no rule points at never returns a mapping.
    let fakeip_tags: Vec<&str> = cfg
        .dns
        .servers
        .iter()
        .filter(|d| d.kind == "fakeip")
        .map(|d| d.tag.as_str())
        .collect();
    if !fakeip_tags.is_empty()
        && !cfg.dns.rules.iter().any(|r| r.enabled && fakeip_tags.contains(&r.server.as_str()))
    {
        out.push(json!({
            "field": "dns.rules",
            "message": "存在 fakeip 服务器但没有 DNS 规则指向它，FakeIP 不会生效"
        }));
    }
    // Large inline lists are the single biggest config-size cost; a rule set
    // file is parsed once at startup instead of on every match.
    for r in &cfg.rules {
        if let Some(map) = r.conditions.as_object() {
            let big = map
                .iter()
                .filter(|(k, v)| {
                    matches!(k.as_str(), "domain" | "domain_suffix" | "domain_keyword" | "ip_cidr")
                        && v.as_array().map(|a| a.len() > 200).unwrap_or(false)
                })
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>();
            if !big.is_empty() {
                out.push(json!({
                    "field": "rules.conditions",
                    "message": format!(
                        "规则 {:?} 内联了超过 200 条的 {}，建议改用 GeoSite / rule_set 以降低启动与匹配开销",
                        r.name, big.join("/")
                    )
                }));
            }
        }
    }
    out
}

/// Compiles the policy into a sing-box config at most once per revision.
///
/// The preview page polls this endpoint; re-serializing a config with a few
/// hundred nodes and rule sets on every poll is pure waste, so the result is
/// memoized against `Store::revision` plus the Geo rule-set fingerprint.
pub struct CompiledCache {
    inner: std::sync::Mutex<Option<Cached>>,
}

struct Cached {
    revision: u64,
    rule_sets: usize,
    config: Value,
    content: String,
}

impl Default for CompiledCache {
    fn default() -> Self {
        Self {
            inner: std::sync::Mutex::new(None),
        }
    }
}

impl CompiledCache {
    /// `rule_sets` is the `route.rule_set` array; its length is a cheap proxy
    /// for "the Geo assets changed".
    pub fn get(&self, store: &Store, rule_sets: Vec<Value>) -> (Value, String) {
        let revision = store.revision();
        let key = rule_sets.len();
        if let Ok(guard) = self.inner.lock() {
            if let Some(c) = guard.as_ref() {
                if c.revision == revision && c.rule_sets == key {
                    return (c.config.clone(), c.content.clone());
                }
            }
        }
        let cfg = store.get();
        let compiled = compile_with(&cfg, rule_sets);
        let content = serde_json::to_string_pretty(&compiled).unwrap_or_default();
        if let Ok(mut guard) = self.inner.lock() {
            *guard = Some(Cached {
                revision,
                rule_sets: key,
                config: compiled.clone(),
                content: content.clone(),
            });
        }
        (compiled, content)
    }
}

/// Ensure runtime-related settings exist. The Clash API secret is generated
/// once and persisted with the policy document so it survives restarts and
/// stays in sync with the compiled `config.json`.
pub fn ensure_runtime(store: &Store, cfg: &crate::config::Config) -> ApiResult<()> {
    let mut next = store.get();
    let mut changed = false;
    if next.settings.clash_api.is_empty() && !cfg.clash_api.is_empty() {
        next.settings.clash_api = cfg.clash_api.clone();
        changed = true;
    }
    if next.settings.clash_secret.is_empty() {
        next.settings.clash_secret = if cfg.clash_secret.is_empty() {
            format!("sb_{}", crate::ids::simple())
        } else {
            cfg.clash_secret.clone()
        };
        changed = true;
    }
    if next.settings.log_output.is_empty() && !cfg.log_output.is_empty() {
        next.settings.log_output = cfg.log_output.clone();
        changed = true;
    }
    if changed {
        store.put(next)?;
    }
    Ok(())
}

/// Metadata for the frontend: dynamic form fields, supported strategies,
/// condition keys. Keeps the UI in sync with the compiler.
pub fn catalog() -> Value {
    let node_fields = |name: &str, fields: Vec<(&str, &str, &str, bool)>| {
        json!({
            "type": name,
            "fields": fields.iter().map(|(k, label, kind, required)| json!({
                "key": k, "label": label, "kind": kind, "required": required
            })).collect::<Vec<_>>()
        })
    };
    json!({
        "schema_version": SCHEMA_VERSION,
        "node_types": NODE_TYPES,
        "strategies": STRATEGIES,
        "inbound_types": INBOUND_TYPES,
        "dns_strategies": ["prefer_ipv4", "prefer_ipv6", "ipv4_only", "ipv6_only"],
        "dns_server_types": ["udp", "tcp", "tls", "https", "quic", "h3", "local", "hosts", "fakeip"],
        "dns_presets": [
            { "tag": "local", "type": "udp", "server": "223.5.5.5", "label": "阿里 DNS（直连）" },
            { "tag": "local", "type": "udp", "server": "119.29.29.29", "label": "腾讯 DNS（直连）" },
            { "tag": "remote", "type": "https", "server": "1.1.1.1", "label": "Cloudflare DoH（走代理）" },
            { "tag": "remote", "type": "https", "server": "8.8.8.8", "label": "Google DoH（走代理）" },
            { "tag": "remote", "type": "https", "server": "dns.alidns.com", "label": "阿里 DoH（直连）" },
            { "tag": "remote", "type": "quic", "server": "dns.adguard-dns.com", "label": "AdGuard DoQ（去广告）" },
            { "tag": "fakeip", "type": "fakeip", "server": "", "label": "FakeIP（透明代理提速）" }
        ],
        "dns_rule_condition_keys": [
            { "key": "domain", "label": "完整域名", "kind": "list" },
            { "key": "domain_suffix", "label": "域名后缀", "kind": "list" },
            { "key": "domain_keyword", "label": "域名关键字", "kind": "list" },
            { "key": "domain_regex", "label": "域名正则", "kind": "list" },
            { "key": "rule_set", "label": "规则集", "kind": "list" },
            { "key": "inbound", "label": "入站 Tag", "kind": "list" },
            { "key": "query_type", "label": "查询类型 (A/AAAA)", "kind": "list" },
            { "key": "clash_mode", "label": "Clash 模式", "kind": "text" }
        ],
        "log_levels": ["trace", "debug", "info", "warn", "error", "fatal", "panic"],
        "node_forms": [
            node_fields("vless", vec![
                ("uuid", "UUID", "text", true),
                ("flow", "Flow (xtls-rprx-vision)", "text", false),
                ("security", "Security (tls/reality/none)", "text", false),
                ("sni", "SNI", "text", false),
                ("packet_encoding", "Packet Encoding", "text", false),
            ]),
            node_fields("vmess", vec![
                ("uuid", "UUID", "text", true),
                ("alter_id", "Alter ID", "number", false),
                ("security", "Security", "text", false),
                ("tls", "TLS", "object", false),
            ]),
            node_fields("trojan", vec![
                ("password", "Password", "password", true),
                ("sni", "SNI", "text", false),
                ("tls", "TLS", "object", false),
            ]),
            node_fields("shadowsocks", vec![
                ("method", "Method (2022-blake3-aes-128-gcm)", "text", true),
                ("password", "Password", "password", true),
                ("plugin", "Plugin", "text", false),
            ]),
            node_fields("hysteria2", vec![
                ("password", "Password", "password", true),
                ("up_mbps", "Up Mbps", "number", false),
                ("down_mbps", "Down Mbps", "number", false),
                ("tls", "TLS", "object", false),
            ]),
            node_fields("tuic", vec![
                ("uuid", "UUID", "text", true),
                ("password", "Password", "password", true),
                ("congestion_control", "Congestion Control", "text", false),
            ]),
            node_fields("socks", vec![
                ("username", "Username", "text", false),
                ("password", "Password", "password", false),
                ("version", "Version", "text", false),
            ]),
            node_fields("http", vec![
                ("username", "Username", "text", false),
                ("password", "Password", "password", false),
                ("tls", "TLS", "object", false),
            ]),
            node_fields("wireguard", vec![
                ("private_key", "Private Key", "text", true),
                ("peer_key", "Peer Public Key", "text", true),
                ("local_address", "Local Address", "text", false),
            ]),
            node_fields("direct", vec![]),
            node_fields("block", vec![]),
        ],
        "rule_condition_keys": [
            { "key": "domain", "label": "完整域名", "kind": "list" },
            { "key": "domain_suffix", "label": "域名后缀", "kind": "list" },
            { "key": "domain_keyword", "label": "域名关键字", "kind": "list" },
            { "key": "domain_regex", "label": "域名正则", "kind": "list" },
            { "key": "geosite", "label": "Geosite 分类（编译时转规则集）", "kind": "list" },
            { "key": "geoip", "label": "GeoIP 地区（编译时转规则集）", "kind": "list" },
            { "key": "ip_cidr", "label": "IP CIDR", "kind": "list" },
            { "key": "ip_is_private", "label": "私有 IP", "kind": "bool" },
            { "key": "port", "label": "端口", "kind": "number_list" },
            { "key": "port_range", "label": "端口范围", "kind": "list" },
            { "key": "network", "label": "网络 (tcp/udp)", "kind": "list" },
            { "key": "protocol", "label": "协议", "kind": "list" },
            { "key": "process_name", "label": "进程名", "kind": "list" },
            { "key": "process_path", "label": "进程路径", "kind": "list" },
            { "key": "inbound", "label": "入站 Tag", "kind": "list" },
            { "key": "clash_mode", "label": "Clash 模式", "kind": "text" },
            { "key": "rule_set", "label": "规则集", "kind": "list" }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(tag: &str) -> Node {
        Node {
            id: format!("nd-{tag}"),
            tag: tag.into(),
            kind: "shadowsocks".into(),
            server: "1.2.3.4".into(),
            server_port: 8388,
            enabled: true,
            extra: json!({ "method": "aes-128-gcm", "password": "x" }),
            source: String::new(),
            exit: None,
        }
    }

    #[test]
    fn cached_exit_survives_a_rename_but_not_a_new_dial_target() {
        let mut prev = node("old");
        prev.exit = Some(crate::exit::ExitInfo {
            ip: "203.0.113.9".into(),
            country_code: "JP".into(),
            country: "Japan".into(),
            city: "Tokyo".into(),
            isp: "NTT".into(),
            probed_at: 1_700_000_000,
        });

        // Rename only: same host, same port, same transport -> cache is valid.
        let mut renamed = prev.clone();
        renamed.tag = "new-name".into();
        assert!(exit_still_valid(&prev, &renamed));

        // Any change to what we dial invalidates the reading.
        let mut moved = prev.clone();
        moved.server = "5.6.7.8".into();
        assert!(!exit_still_valid(&prev, &moved));

        let mut report = prev.clone();
        report.server_port = 443;
        assert!(!exit_still_valid(&prev, &report));

        let mut rekeyed = prev.clone();
        rekeyed.extra = json!({ "method": "aes-256-gcm", "password": "x" });
        assert!(!exit_still_valid(&prev, &rekeyed));

        let mut switched = prev.clone();
        switched.kind = "vless".into();
        assert!(!exit_still_valid(&prev, &switched));
    }

    fn dns_server(tag: &str, kind: &str, server: &str) -> DnsServer {
        DnsServer {
            tag: tag.into(),
            kind: kind.into(),
            server: server.into(),
            detour: String::new(),
            domain_strategy: String::new(),
            domain_resolver: String::new(),
            extra: Value::Null,
        }
    }

    fn base() -> PolicyConfig {
        let mut cfg = PolicyConfig::default();
        cfg.nodes.clear();
        cfg.groups.clear();
        cfg.rules.clear();
        cfg.inbounds.clear();
        cfg.nodes.push(node("hk"));
        cfg.settings.default_outbound = "hk".into();
        cfg
    }

    fn resolver_tag(v: &Value) -> &str {
        v.as_str()
            .or_else(|| v.get("server").and_then(|s| s.as_str()))
            .unwrap_or("")
    }

    #[test]
    fn default_policy_validates_clean() {
        let cfg = PolicyConfig::default();
        let errs = validate(&cfg);
        assert!(errs.is_empty(), "default policy should be valid: {errs:?}");
        let mixed = cfg.inbounds.iter().find(|i| i.kind == "mixed").unwrap();
        assert_eq!(mixed.listen_port, 7890);
    }

    #[test]
    fn default_domain_resolver_prefers_local_loopback_resolver() {
        let mut cfg = base();
        // Point the default `local` server at a local resolver (OxiDNS/mosdns)
        // with an explicit port; the proxy-detoured `remote` DoH must not
        // become the bootstrap resolver for outbound hostnames.
        cfg.dns.servers[0].server = "udp://127.0.0.1:5353".into();
        let out = compile_with(&cfg, vec![]);
        assert_eq!(resolver_tag(&out["route"]["default_domain_resolver"]), "local");
        assert_eq!(
            out["route"]["default_domain_resolver"],
            json!({ "server": "local", "strategy": "ipv4_only" })
        );
        let servers = out["dns"]["servers"].as_array().unwrap();
        let local = servers.iter().find(|s| s["tag"] == "local").unwrap();
        assert_eq!(local["server"], "127.0.0.1");
        assert_eq!(local["server_port"], 5353);
    }

    #[test]
    fn default_domain_resolver_follows_the_active_final_server() {
        let mut cfg = base();
        cfg.dns.servers = vec![
            dns_server("local", "udp", "udp://127.0.0.1:5353"),
            dns_server("default", "udp", "223.5.5.5"),
            dns_server("remote", "https", "1.1.1.1"),
        ];
        cfg.dns.servers[2].detour = "proxy".into();
        cfg.dns.final_dns = "local".into();
        let out = compile_with(&cfg, vec![]);
        assert_eq!(resolver_tag(&out["route"]["default_domain_resolver"]), "local");
        assert_eq!(out["dns"]["final"], "local");

        // Degraded: the guard moved `final_dns` to the plain fallback, so the
        // outbound bootstrap resolver must move with it.
        cfg.dns.final_dns = "default".into();
        let out = compile_with(&cfg, vec![]);
        assert_eq!(resolver_tag(&out["route"]["default_domain_resolver"]), "default");
        assert_eq!(out["dns"]["final"], "default");
        let servers = out["dns"]["servers"].as_array().unwrap();
        assert!(servers.iter().any(|s| s["tag"] == "local"), "custom upstream is kept");
        let fallback = servers.iter().find(|s| s["tag"] == "default").unwrap();
        assert_eq!(fallback["server"], "223.5.5.5");
        assert_eq!(fallback["type"], "udp");
        assert!(fallback.get("detour").is_none());
    }

    #[test]
    fn default_domain_resolver_is_pinned_to_ipv4_only_for_ipv4_first_policies() {
        let mut cfg = base();
        cfg.dns.strategy = "prefer_ipv4".into();
        let out = compile_with(&cfg, vec![]);
        assert_eq!(
            out["route"]["default_domain_resolver"],
            json!({ "server": "local", "strategy": "ipv4_only" })
        );

        cfg.dns.strategy = "ipv6_only".into();
        let out = compile_with(&cfg, vec![]);
        assert_eq!(out["route"]["default_domain_resolver"], "local");
    }

    #[test]
    fn default_policy_ships_a_default_fallback_dns() {
        let cfg = PolicyConfig::default();
        let d = cfg
            .dns
            .servers
            .iter()
            .find(|s| s.tag == DEFAULT_DNS_TAG)
            .expect("default fallback server");
        assert_eq!(d.kind, "udp");
        assert_eq!(d.server, DEFAULT_DNS_SERVER);
        assert!(d.detour.is_empty());
        assert!(validate(&cfg).is_empty());
    }

    #[test]
    fn default_policy_splits_dns_between_local_and_remote() {
        let cfg = PolicyConfig::default();
        let remote = cfg
            .dns
            .servers
            .iter()
            .find(|s| s.tag == "remote")
            .expect("remote server");
        assert_eq!(remote.kind, "https");
        assert_eq!(remote.server, "1.1.1.1");
        assert_eq!(remote.detour, "proxy");
        assert_eq!(cfg.dns.final_dns, LOCAL_DNS_TAG);

        let cn = cfg
            .dns
            .rules
            .iter()
            .find(|r| r.enabled && !r.invert && r.server == LOCAL_DNS_TAG)
            .expect("domestic DNS rule");
        assert_eq!(cn.conditions["rule_set"], json!(["geosite-cn"]));
        let foreign = cfg
            .dns
            .rules
            .iter()
            .find(|r| r.enabled && r.invert && r.server == "remote")
            .expect("foreign DNS rule");
        assert_eq!(foreign.conditions["rule_set"], json!(["geosite-cn"]));

        let out = compile_with(&cfg, vec![]);
        let rules = out["dns"]["rules"].as_array().expect("dns.rules emitted");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0]["server"], LOCAL_DNS_TAG);
        assert!(rules[0].get("invert").is_none());
        assert_eq!(rules[1]["server"], "remote");
        assert_eq!(rules[1]["invert"], true);
        assert_eq!(rules[1]["rule_set"][0], "geosite-cn");
        assert_eq!(out["dns"]["final"], LOCAL_DNS_TAG);
        // Both rules share one rule-set definition; it must not be duplicated.
        let sets = out["route"]["rule_set"].as_array().expect("rule_set emitted");
        let matching: Vec<&Value> = sets.iter().filter(|s| s["tag"] == "geosite-cn").collect();
        assert_eq!(matching.len(), 1);
    }

    #[test]
    fn dns_server_omits_empty_optional_fields() {
        let d = dns_server("local", "local", "");
        let compiled = Value::Object(d.compile(""));
        assert_eq!(compiled["tag"], "local");
        assert_eq!(compiled["type"], "local");
        assert!(compiled.get("server").is_none(), "empty server must not be emitted");
        assert!(compiled.get("detour").is_none());
        assert!(compiled.get("domain_strategy").is_none());
        assert!(compiled.get("domain_resolver").is_none());
    }

    #[test]
    fn dns_server_merges_protocol_extra() {
        let mut d = dns_server("cf", "https", "https://1.1.1.1/dns-query");
        d.extra = json!({ "path": "/dns-query", "headers": { "x-a": "b" } });
        let compiled = Value::Object(d.compile(""));
        assert_eq!(compiled["server"], "1.1.1.1", "a legacy URL is not an address");
        assert_eq!(compiled["path"], "/dns-query");
        assert_eq!(compiled["headers"]["x-a"], "b");
    }

    #[test]
    fn schema_migration_rewrites_a_legacy_dns_url() {
        let mut cfg = PolicyConfig::default();
        cfg.dns.servers = vec![dns_server("remote", "https", "https://dns.google/dns-query")];
        cfg.schema_version = 1;
        assert!(migrate_schema(&mut cfg));
        let s = &cfg.dns.servers[0];
        assert_eq!(s.server, "dns.google");
        assert_eq!(s.kind, "https");
        assert_eq!(s.extra["path"], "/dns-query");
        // Idempotent: a canonical address is left alone.
        assert!(!migrate_schema(&mut cfg));
    }

    #[test]
    fn schema_migration_keeps_an_explicit_path() {
        let mut cfg = PolicyConfig::default();
        let mut s = dns_server("remote", "https", "https://dns.google/custom");
        s.extra = json!({ "path": "/mine" });
        cfg.dns.servers = vec![s];
        migrate_schema(&mut cfg);
        assert_eq!(cfg.dns.servers[0].extra["path"], "/mine");
    }

    #[test]
    fn hostname_dns_server_gets_the_fallback_resolver() {
        let d = dns_server("cf", "https", "dns.google");
        let compiled = Value::Object(d.compile("local"));
        assert_eq!(compiled["server"], "dns.google");
        assert_eq!(compiled["domain_resolver"], "local");
    }

    #[test]
    fn domain_strategy_moves_onto_the_resolver() {
        let mut d = dns_server("cf", "https", "dns.google");
        d.domain_strategy = "prefer_ipv4".into();
        let compiled = Value::Object(d.compile("local"));
        assert_eq!(compiled["domain_resolver"]["server"], "local");
        assert_eq!(compiled["domain_resolver"]["strategy"], "prefer_ipv4");
        assert!(compiled.get("domain_strategy").is_none());
    }

    #[test]
    fn ipv4_first_policy_resolves_doh_hostnames_over_ipv4_only() {
        let mut cfg = base();
        cfg.dns.strategy = "prefer_ipv4".into();
        cfg.dns.servers = vec![
            dns_server("local", "https", "dns.alidns.com"),
            dns_server("default", "udp", "223.5.5.5"),
        ];
        cfg.dns.final_dns = "local".into();
        let out = compile_with(&cfg, vec![]);
        let local = out["dns"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["tag"] == "local")
            .unwrap();
        assert_eq!(local["domain_resolver"]["server"], "default");
        assert_eq!(local["domain_resolver"]["strategy"], "ipv4_only");

        // With IPv6 enabled the explicit per-server strategy wins / is left alone.
        cfg.dns.strategy = "prefer_ipv6".into();
        let out6 = compile_with(&cfg, vec![]);
        let local6 = out6["dns"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["tag"] == "local")
            .unwrap();
        assert_eq!(local6["domain_resolver"], "default");
    }

    #[test]
    fn cache_file_toggle_controls_experimental_cache() {
        let mut cfg = base();
        cfg.settings.cache_file = false;
        let out = compile_with(&cfg, vec![]);
        assert!(out["experimental"].get("cache_file").is_none());
        cfg.settings.cache_file = true;
        let out = compile_with(&cfg, vec![]);
        assert_eq!(out["experimental"]["cache_file"]["enabled"], true);
    }

    #[test]
    fn compile_emits_dns_rules_in_order_and_skips_disabled() {
        let mut cfg = base();
        cfg.dns.servers = vec![
            dns_server("local", "udp", "223.5.5.5"),
            dns_server("remote", "https", "https://1.1.1.1/dns-query"),
        ];
        cfg.dns.final_dns = "local".into();
        cfg.dns.rules = vec![
            DnsRule {
                id: "dr1".into(),
                name: "cn".into(),
                server: "local".into(),
                conditions: json!({ "geosite": ["cn"] }),
                invert: false,
                enabled: true,
            },
            DnsRule {
                id: "dr2".into(),
                name: "off".into(),
                server: "remote".into(),
                conditions: json!({ "domain_suffix": ["x.com"] }),
                invert: false,
                enabled: false,
            },
        ];
        let out = compile_with(&cfg, vec![]);
        let rules = out["dns"]["rules"].as_array().expect("dns.rules emitted");
        assert_eq!(rules.len(), 1, "disabled DNS rule must be skipped");
        assert_eq!(rules[0]["server"], "local");
        // `geosite` was removed in 1.12; it is rewritten into a rule-set tag.
        assert_eq!(rules[0]["rule_set"][0], "geosite-cn");
        assert!(rules[0].get("geosite").is_none());
        assert_eq!(out["dns"]["final"], "local");
    }

    #[test]
    fn fakeip_range_lives_on_the_server_entry() {
        let mut cfg = base();
        cfg.dns.servers = vec![dns_server("fk", "fakeip", "")];
        cfg.dns.final_dns = "fk".into();
        let out = compile_with(&cfg, vec![]);
        // 1.12 dropped the root-level object.
        assert!(out["dns"].get("fakeip").is_none(), "legacy root fakeip must go");
        let server = &out["dns"]["servers"][0];
        assert_eq!(server["type"], "fakeip");
        assert_eq!(server["inet4_range"], "198.18.0.0/15");
    }

    #[test]
    fn validate_rejects_dns_reference_errors() {
        let mut cfg = base();
        cfg.dns.servers = vec![dns_server("local", "udp", "223.5.5.5")];
        cfg.dns.final_dns = "nope".into();
        cfg.dns.rules = vec![DnsRule {
            id: "dr1".into(),
            name: "bad".into(),
            server: "missing".into(),
            conditions: json!({ "geosite": ["cn"] }),
            invert: false,
            enabled: true,
        }];
        let mut d = dns_server("dot", "tls", "1.1.1.1:853");
        d.domain_resolver = "ghost".into();
        cfg.dns.servers.push(d);

        let fields: Vec<String> = validate(&cfg)
            .iter()
            .filter_map(|e| e["field"].as_str().map(str::to_string))
            .collect();
        assert!(fields.contains(&"dns.final_dns".to_string()), "{fields:?}");
        assert!(fields.contains(&"dns.rules.server".to_string()), "{fields:?}");
        assert!(fields.contains(&"dns.servers.domain_resolver".to_string()), "{fields:?}");
    }

    #[test]
    fn validate_rejects_duplicate_dns_tag_and_bad_scheme() {
        let mut cfg = base();
        cfg.dns.servers = vec![
            dns_server("dup", "udp", "223.5.5.5"),
            dns_server("dup", "https", "1.1.1.1/dns-query"),
        ];
        let fields: Vec<String> = validate(&cfg)
            .iter()
            .filter_map(|e| e["field"].as_str().map(str::to_string))
            .collect();
        assert!(fields.contains(&"dns.servers.tag".to_string()), "{fields:?}");
        assert!(fields.contains(&"dns.servers.server".to_string()), "{fields:?}");
    }

    #[test]
    fn ensure_tun_inbound_creates_then_reuses() {
        let mut cfg = base();
        let tag = ensure_transparent_inbound(&mut cfg, "tun", 0).expect("tun inbound");
        assert_eq!(tag, TUN_TAG);
        let tun = cfg.inbounds.iter().find(|i| i.tag == tag).unwrap();
        assert_eq!(tun.kind, "tun");
        assert_eq!(tun.extra["auto_route"], true);
        assert_eq!(tun.extra["strict_route"], true);
        // Host-firewall compatibility: userspace stack + routing mode so no
        // captured TCP is delivered to a random local port on INPUT.
        assert_eq!(tun.extra["stack"], "gvisor");
        assert_eq!(tun.extra["auto_redirect"], false);

        // Second call must not add a duplicate listener.
        let again = ensure_transparent_inbound(&mut cfg, "tun", 0).expect("reuse");
        assert_eq!(again, tag);
        assert_eq!(cfg.inbounds.iter().filter(|i| i.kind == "tun").count(), 1);
    }

    #[test]
    fn managed_tun_inbound_is_upgraded_to_compatible_profile() {
        let mut cfg = base();
        cfg.inbounds.push(Inbound {
            id: "in-old-tun".into(),
            tag: TUN_TAG.into(),
            kind: "tun".into(),
            listen: String::new(),
            listen_port: 0,
            enabled: true,
            managed: true,
            extra: json!({
                "stack": "mixed",
                "auto_route": true,
                "strict_route": true,
                "auto_redirect": true,
                "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"],
            }),
        });
        let tag = ensure_transparent_inbound(&mut cfg, "tun", 0).unwrap();
        assert_eq!(tag, TUN_TAG);
        let tun = cfg.inbounds.iter().find(|i| i.tag == TUN_TAG).unwrap();
        assert_eq!(tun.extra["stack"], "gvisor");
        assert_eq!(tun.extra["auto_redirect"], false);
        assert_eq!(tun.extra["auto_route"], true);
        assert_eq!(tun.extra["strict_route"], true);
        assert_eq!(tun.extra["address"], json!(["172.19.0.1/30", "fdfe:dcba:9876::1/126"]));
        assert_eq!(cfg.inbounds.iter().filter(|i| i.kind == "tun").count(), 1);
    }

    #[test]
    fn ensure_tproxy_inbound_repoints_existing_port() {
        let mut cfg = base();
        let tag = ensure_transparent_inbound(&mut cfg, "tproxy", 7895).unwrap();
        assert_eq!(tag, TPROXY_TAG);
        let again = ensure_transparent_inbound(&mut cfg, "tproxy", 9040).unwrap();
        assert_eq!(again, tag, "existing tproxy inbound is reused");
        let tproxy = cfg.inbounds.iter().find(|i| i.tag == tag).unwrap();
        assert_eq!(tproxy.listen_port, 9040, "port is re-pointed");
        assert_eq!(cfg.inbounds.iter().filter(|i| i.kind == "tproxy").count(), 1);
    }

    #[test]
    fn ensure_transparent_inbound_rejects_unknown_mode() {
        let mut cfg = base();
        assert!(ensure_transparent_inbound(&mut cfg, "off", 0).is_err());
    }

    #[test]
    fn transparent_inbound_compiles_to_sing_box_1_12_schema() {
        let mut cfg = base();
        ensure_transparent_inbound(&mut cfg, "tproxy", 7895).unwrap();
        let out = compile_with(&cfg, vec![]);
        let tp = out["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "tproxy")
            .expect("tproxy inbound");
        assert_eq!(tp["tag"], TPROXY_TAG);
        assert_eq!(tp["network"], json!(["tcp", "udp"]), "1.12 wants a network list");

        // Switching to redirect must drop `network` (redirect rejects the
        // unknown field) and rename the panel-managed tag.
        let tag = ensure_transparent_inbound(&mut cfg, "redirect", 7895).unwrap();
        assert_eq!(tag, REDIRECT_TAG);
        assert_eq!(cfg.inbounds.iter().filter(|i| i.kind == "redirect").count(), 1);
        assert_eq!(cfg.inbounds.iter().filter(|i| i.kind == "tproxy").count(), 0);
        let out = compile_with(&cfg, vec![]);
        let rd = out["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "redirect")
            .expect("redirect inbound");
        assert_eq!(rd["tag"], REDIRECT_TAG);
        assert!(rd.get("network").is_none(), "redirect has no network field");
        assert_eq!(rd["listen_port"], 7895);

        // And back: tproxy again carries the list, with the tproxy tag.
        let tag = ensure_transparent_inbound(&mut cfg, "tproxy", 7895).unwrap();
        assert_eq!(tag, TPROXY_TAG);
        let out = compile_with(&cfg, vec![]);
        let tp = out["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "tproxy")
            .expect("tproxy inbound");
        assert_eq!(tp["network"], json!(["tcp", "udp"]));
    }

    #[test]
    fn legacy_transparent_inbound_network_is_normalized_on_compile() {
        let mut cfg = base();
        cfg.inbounds.push(Inbound {
            id: "in-old".into(),
            tag: "tproxy-in".into(),
            kind: "tproxy".into(),
            listen: "0.0.0.0".into(),
            listen_port: 7895,
            enabled: true,
            managed: true,
            extra: json!({ "network": "tcp,udp" }),
        });
        let out = compile_with(&cfg, vec![]);
        let tp = out["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["tag"] == "tproxy-in")
            .expect("tproxy inbound");
        assert_eq!(tp["network"], json!(["tcp", "udp"]));

        // Same legacy extra, but the type was switched to redirect: the field
        // must disappear entirely.
        cfg.inbounds.last_mut().unwrap().kind = "redirect".into();
        let out = compile_with(&cfg, vec![]);
        let rd = out["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["tag"] == "tproxy-in")
            .expect("redirect inbound");
        assert!(rd.get("network").is_none());
    }

    #[test]
    fn remove_managed_inbound_keeps_user_inbounds() {
        let mut cfg = base();
        cfg.inbounds.push(Inbound {
            id: "in-mine".into(),
            tag: "my-tun".into(),
            kind: "tun".into(),
            listen: String::new(),
            listen_port: 0,
            enabled: true,
            managed: false,
            extra: json!({ "auto_route": true }),
        });
        // A hand-made tun inbound is never deleted.
        assert!(remove_managed_inbound(&mut cfg, "tun").is_none());
        assert_eq!(cfg.inbounds.len(), 1);

        // Applying TUN adopts the existing inbound instead of adding a second
        // listener, and marks it so `stop` can clean up.
        let tag = ensure_transparent_inbound(&mut cfg, "tun", 0).unwrap();
        assert_eq!(tag, "my-tun", "the existing tun inbound is adopted");
        assert_eq!(cfg.inbounds.len(), 1, "no duplicate listener");
        assert!(
            cfg.inbounds[0].extra.get("stack").is_none(),
            "a hand-made tun inbound keeps its own settings"
        );
        assert_eq!(remove_managed_inbound(&mut cfg, "tun").as_deref(), Some("my-tun"));
        assert!(cfg.inbounds.is_empty());
    }

    #[test]
    fn managed_flag_is_not_compiled_into_config() {
        let mut cfg = base();
        ensure_transparent_inbound(&mut cfg, "tun", 0).unwrap();
        let out = compile_with(&cfg, vec![]);
        let tun = out["inbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["tag"] == TUN_TAG)
            .expect("tun inbound compiled");
        assert!(
            tun.get("managed").is_none(),
            "internal bookkeeping must not leak into config.json: {tun}"
        );
    }

    #[test]
    fn route_warnings_flags_tun_without_auto_route() {
        let mut cfg = base();
        cfg.inbounds.push(Inbound {
            id: "in-t".into(),
            tag: "tun-manual".into(),
            kind: "tun".into(),
            listen: String::new(),
            listen_port: 0,
            enabled: true,
            managed: false,
            extra: json!({ "auto_route": false }),
        });
        let msgs: Vec<String> = route_warnings(&cfg)
            .iter()
            .filter_map(|w| w["message"].as_str().map(str::to_string))
            .collect();
        assert!(msgs.iter().any(|m| m.contains("auto_route")), "{msgs:?}");
    }

    #[test]
    fn route_warnings_flags_unused_fakeip() {
        let mut cfg = base();
        cfg.dns.servers = vec![dns_server("fk", "fakeip", "")];
        cfg.dns.final_dns = "fk".into();
        let msgs: Vec<String> = route_warnings(&cfg)
            .iter()
            .filter_map(|w| w["message"].as_str().map(str::to_string))
            .collect();
        assert!(msgs.iter().any(|m| m.contains("FakeIP")), "{msgs:?}");

        // Pointing a rule at it clears the warning.
        cfg.dns.rules = vec![DnsRule {
            id: "dr".into(),
            name: "fk".into(),
            server: "fk".into(),
            conditions: json!({ "geosite": ["geolocation-!cn"] }),
            invert: false,
            enabled: true,
        }];
        let msgs: Vec<String> = route_warnings(&cfg)
            .iter()
            .filter_map(|w| w["message"].as_str().map(str::to_string))
            .collect();
        assert!(!msgs.iter().any(|m| m.contains("FakeIP")), "{msgs:?}");
    }

    #[test]
    fn route_warnings_flags_oversized_inline_list() {
        let mut cfg = base();
        let domains: Vec<String> = (0..201).map(|i| format!("d{i}.example.com")).collect();
        cfg.rules.push(Rule {
            id: "r1".into(),
            name: "big".into(),
            outbound: "hk".into(),
            conditions: json!({ "domain_suffix": domains }),
            invert: false,
            enabled: true,
        });
        let msgs: Vec<String> = route_warnings(&cfg)
            .iter()
            .filter_map(|w| w["message"].as_str().map(str::to_string))
            .collect();
        assert!(msgs.iter().any(|m| m.contains("rule_set")), "{msgs:?}");
    }

    #[test]
    fn compile_emits_direct_and_skips_an_unused_block_outbound() {
        let cfg = base();
        let out = compile_with(&cfg, vec![]);
        let tags: Vec<&str> = out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|o| o["tag"].as_str())
            .collect();
        assert!(tags.contains(&"direct"));
        // 1.11 replaced the `block` outbound with the `reject` rule action.
        assert!(!tags.contains(&"block"), "block must not be emitted: {tags:?}");
        assert_eq!(out["route"]["final"], "hk");
    }

    #[test]
    fn rename_carries_every_reference_to_the_new_tag() {
        let mut cfg = base();
        cfg.nodes.push(node("old"));
        cfg.nodes.push(node("other"));
        cfg.groups.push(Group {
            id: "gr-t".into(),
            tag: "grp".into(),
            strategy: "selector".into(),
            members: vec!["old".into(), "other".into()],
            default: "old".into(),
            url: String::new(),
            interval: String::new(),
            enabled: true,
        });
        cfg.rules.push(Rule {
            id: "ru-t".into(),
            name: "via-old".into(),
            outbound: "old".into(),
            conditions: json!({}),
            invert: false,
            enabled: true,
        });
        cfg.dns.servers[0].detour = "old".into();
        cfg.settings.default_outbound = "old".into();

        rename_references(&mut cfg, "old", "renamed");

        assert_eq!(cfg.groups[0].members, vec!["renamed", "other"]);
        assert_eq!(cfg.groups[0].default, "renamed");
        assert_eq!(cfg.rules[0].outbound, "renamed");
        assert_eq!(cfg.dns.servers[0].detour, "renamed");
        assert_eq!(cfg.settings.default_outbound, "renamed");
        // The node itself is renamed by the handler, not here.
        assert!(cfg.nodes.iter().any(|n| n.tag == "old"));
    }

    #[test]
    fn rename_to_the_same_or_empty_tag_is_a_no_op() {
        let mut cfg = base();
        cfg.rules.push(Rule {
            id: "ru-t".into(),
            name: "r".into(),
            outbound: "keep".into(),
            conditions: json!({}),
            invert: false,
            enabled: true,
        });
        rename_references(&mut cfg, "keep", "keep");
        rename_references(&mut cfg, "", "x");
        rename_references(&mut cfg, "keep", "");
        assert_eq!(cfg.rules[0].outbound, "keep");
    }

    #[test]
    fn compile_keeps_a_block_outbound_only_for_group_members() {
        let mut cfg = base();
        cfg.nodes.push(Node {
            id: "nd-b".into(),
            tag: "block".into(),
            kind: "block".into(),
            server: String::new(),
            server_port: 0,
            enabled: true,
            extra: Value::Null,
            source: String::new(),
            exit: None,
        });
        let out = compile_with(&cfg, vec![]);
        let tags: Vec<&str> = out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|o| o["tag"].as_str())
            .collect();
        assert!(!tags.contains(&"block"), "no group references it");

        cfg.groups.push(Group {
            id: "gr-x".into(),
            tag: "g".into(),
            strategy: "selector".into(),
            members: vec!["block".into()],
            default: String::new(),
            url: String::new(),
            interval: String::new(),
            enabled: true,
        });
        let out = compile_with(&cfg, vec![]);
        let tags: Vec<&str> = out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|o| o["tag"].as_str())
            .collect();
        assert!(tags.contains(&"block"), "a selector member still needs it: {tags:?}");
    }

    #[test]
    fn rules_use_explicit_actions() {
        let mut cfg = base();
        cfg.rules = vec![
            Rule {
                id: "rl1".into(),
                name: "block ads".into(),
                outbound: "block".into(),
                conditions: json!({ "domain_suffix": [".ads"] }),
                invert: false,
                enabled: true,
            },
            Rule {
                id: "rl2".into(),
                name: "cn".into(),
                outbound: "hk".into(),
                conditions: json!({ "geoip": ["cn"] }),
                invert: false,
                enabled: true,
            },
        ];
        let out = compile_with(&cfg, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        let block = rules.iter().find(|r| r["domain_suffix"].is_array()).unwrap();
        assert_eq!(block["action"], "reject");
        assert!(block.get("outbound").is_none(), "reject takes no outbound");
        let cn = rules.iter().find(|r| r["rule_set"].is_array()).unwrap();
        assert_eq!(cn["action"], "route");
        assert_eq!(cn["outbound"], "hk");
        assert_eq!(cn["rule_set"][0], "geoip-cn");
    }

    #[test]
    fn sniff_is_a_rule_action_not_an_inbound_field() {
        let mut cfg = base();
        cfg.settings.sniff = true;
        let out = compile_with(&cfg, vec![]);
        assert_eq!(out["route"]["rules"][0]["action"], "sniff");
        for i in out["inbounds"].as_array().into_iter().flatten() {
            assert!(i.get("sniff").is_none(), "inbound sniff is deprecated: {i}");
        }
    }

    #[test]
    fn dns_hijack_rule_precedes_user_rules() {
        let mut cfg = base();
        cfg.rules.push(Rule {
            id: "rl1".into(),
            name: "test".into(),
            outbound: "hk".into(),
            conditions: json!({ "domain_suffix": ["example.com"] }),
            invert: false,
            enabled: true,
        });
        let out = compile_with(&cfg, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0]["action"], "sniff");
        assert_eq!(rules[1]["protocol"], "dns");
        assert_eq!(rules[1]["action"], "hijack-dns");
        assert_eq!(rules[2]["outbound"], "hk", "user rules follow the hijack");

        // Without sniffing the hijack still applies: port 53 is dns by default.
        let mut no_sniff = base();
        no_sniff.settings.sniff = false;
        let out = compile_with(&no_sniff, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0]["action"], "hijack-dns");
        assert_eq!(rules[0]["protocol"], "dns");

        // A local/private domestic resolver (OxiDNS / mosdns) must not be
        // hijacked: its own upstream queries would loop back into sing-box.
        for addr in ["udp://127.0.0.1:5353", "udp://192.168.101.200:53", "tcp://[::1]:5353"] {
            let mut local = base();
            local.dns.servers[0].kind = if addr.starts_with("tcp") { "tcp".into() } else { "udp".into() };
            local.dns.servers[0].server = addr.into();
            let out = compile_with(&local, vec![]);
            let rules = out["route"]["rules"].as_array().unwrap();
            assert!(
                !rules.iter().any(|r| r["action"] == "hijack-dns"),
                "local resolver {addr} must not be hijacked: {rules:?}"
            );
        }
        let mut system = base();
        system.dns.servers[0].kind = "local".into();
        system.dns.servers[0].server = String::new();
        let out = compile_with(&system, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        assert!(!rules.iter().any(|r| r["action"] == "hijack-dns"));
    }

    #[test]
    fn compile_fills_missing_rule_sets_with_remote_definitions() {
        // The default DNS rule points at `geosite-cn`; without a definition the
        // kernel refuses to start, so the compiler must supply one.
        let cfg = base();
        let out = compile_with(&cfg, vec![]);
        let sets = out["route"]["rule_set"].as_array().expect("rule_set emitted");
        let cn = sets.iter().find(|s| s["tag"] == "geosite-cn").unwrap();
        assert_eq!(cn["type"], "remote");
        assert_eq!(cn["format"], "binary");
        assert!(cn["url"].as_str().unwrap().ends_with("geosite-cn.srs"));
        assert_eq!(out["experimental"]["cache_file"]["enabled"], true);
    }

    #[test]
    fn compile_keeps_an_installed_rule_set_instead_of_fetching() {
        let cfg = base();
        let local = vec![json!({
            "type": "local", "tag": "geosite-cn", "format": "binary", "path": "/x.srs"
        })];
        let out = compile_with(&cfg, local);
        let sets = out["route"]["rule_set"].as_array().unwrap();
        let matching: Vec<&Value> = sets.iter().filter(|s| s["tag"] == "geosite-cn").collect();
        assert_eq!(matching.len(), 1, "must not duplicate the tag");
        assert_eq!(matching[0]["type"], "local");
    }

    #[test]
    fn sync_groups_attaches_new_nodes_and_prunes_removed() {
        let mut cfg = PolicyConfig::default();
        cfg.nodes.push(node("hk"));
        sync_groups_with_nodes(&mut cfg, &["hk".to_string()]);
        let proxy = cfg.groups.iter().find(|g| g.tag == PROXY_GROUP).unwrap();
        let fallback = cfg.groups.iter().find(|g| g.tag == FALLBACK_GROUP).unwrap();
        assert!(proxy.members.contains(&"hk".to_string()));
        assert_eq!(proxy.default, FALLBACK_GROUP);
        assert!(fallback.members.contains(&"hk".to_string()));
        assert!(!fallback.members.contains(&"direct".to_string()), "auto group must hold proxy nodes only");
        assert_eq!(fallback.url, FALLBACK_TEST_URL);
        assert!(validate(&cfg).is_empty(), "{:?}", validate(&cfg));

        // Pruning a subscription removes its nodes from every group and fixes
        // the selector default when it pointed at the removed node.
        let proxy = cfg.groups.iter_mut().find(|g| g.tag == PROXY_GROUP).unwrap();
        proxy.default = "hk".into();
        cfg.nodes.retain(|n| n.tag != "hk");
        sync_groups_with_nodes(&mut cfg, &[]);
        let proxy = cfg.groups.iter().find(|g| g.tag == PROXY_GROUP).unwrap();
        let fallback = cfg.groups.iter().find(|g| g.tag == FALLBACK_GROUP).unwrap();
        assert!(!proxy.members.contains(&"hk".to_string()));
        assert!(!fallback.members.contains(&"hk".to_string()));
        assert_eq!(fallback.members, vec!["direct".to_string()], "empty auto group falls back to direct placeholder");
        assert_ne!(proxy.default, "hk");
        assert!(validate(&cfg).is_empty(), "{:?}", validate(&cfg));
    }

    #[test]
    fn compile_emits_urltest_group_with_test_url_and_selector_default() {
        let mut cfg = PolicyConfig::default();
        cfg.nodes.push(node("hk"));
        sync_groups_with_nodes(&mut cfg, &["hk".to_string()]);
        let out = compile_with(&cfg, vec![]);
        let outbounds = out["outbounds"].as_array().unwrap();
        let fallback = outbounds
            .iter()
            .find(|o| o["tag"] == FALLBACK_GROUP)
            .expect("Fallback outbound");
        assert_eq!(fallback["type"], "urltest");
        assert_eq!(fallback["url"], FALLBACK_TEST_URL);
        assert_eq!(FALLBACK_INTERVAL, "0");
        assert!(
            fallback.get("interval").is_none(),
            "default interval 0 (off) must be omitted"
        );
        assert!(fallback.get("default").is_none(), "urltest must not carry default");
        assert!(fallback["outbounds"].as_array().unwrap().iter().any(|m| m == "hk"));
        assert!(!fallback["outbounds"].as_array().unwrap().iter().any(|m| m == "direct"));
        let proxy = outbounds.iter().find(|o| o["tag"] == PROXY_GROUP).unwrap();
        assert_eq!(proxy["type"], "selector");
        assert_eq!(proxy["default"], FALLBACK_GROUP);

        // An explicit non-zero interval is passed through to the kernel.
        cfg.groups
            .iter_mut()
            .find(|g| g.tag == FALLBACK_GROUP)
            .unwrap()
            .interval = "3m".into();
        let out = compile_with(&cfg, vec![]);
        let fallback = out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["tag"] == FALLBACK_GROUP)
            .unwrap();
        assert_eq!(fallback["interval"], "3m");
    }

    #[test]
    fn zero_interval_is_omitted_and_legacy_fallback_url_is_migrated() {
        assert!(duration_is_zero("0"));
        assert!(duration_is_zero("0s"));
        assert!(duration_is_zero("0m0s"));
        assert!(duration_is_zero(""));
        assert!(!duration_is_zero("3m"));
        assert!(!duration_is_zero("500ms"));

        let mut cfg = PolicyConfig::default();
        cfg.nodes.push(node("hk"));
        sync_groups_with_nodes(&mut cfg, &["hk".to_string()]);
        let fallback = cfg.groups.iter_mut().find(|g| g.tag == FALLBACK_GROUP).unwrap();
        fallback.url = LEGACY_FALLBACK_TEST_URL.into();
        fallback.interval = LEGACY_FALLBACK_INTERVAL.into();
        assert!(migrate_legacy_fallback_settings(&mut cfg));
        let fallback = cfg.groups.iter().find(|g| g.tag == FALLBACK_GROUP).unwrap();
        assert_eq!(fallback.url, FALLBACK_TEST_URL, "legacy test URL migrates");
        assert_eq!(fallback.interval, FALLBACK_INTERVAL, "legacy interval migrates to 0");
        assert!(!migrate_legacy_fallback_settings(&mut cfg), "migration is idempotent");
        let out = compile_with(&cfg, vec![]);
        let outbounds = out["outbounds"].as_array().unwrap();
        let compiled = outbounds.iter().find(|o| o["tag"] == FALLBACK_GROUP).unwrap();
        assert!(compiled.get("interval").is_none(), "zero interval must be omitted");
    }

    #[test]
    fn default_policy_ships_builtin_dot_proxy_rule() {
        let cfg = PolicyConfig::default();
        let dot = cfg
            .rules
            .iter()
            .find(|r| r.name == DOT_RULE_NAME)
            .expect("built-in DoT rule");
        assert_eq!(dot.outbound, PROXY_GROUP);
        assert_eq!(dot.conditions, json!({ "port_range": [DOT_PORT_RANGE] }));
        assert!(dot.enabled && !dot.invert);
        assert!(validate(&cfg).is_empty(), "{:?}", validate(&cfg));

        let out = compile_with(&cfg, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        let compiled = rules
            .iter()
            .find(|r| r["port_range"] == json!([DOT_PORT_RANGE]))
            .expect("compiled DoT rule");
        assert_eq!(compiled["outbound"], PROXY_GROUP);
        assert_eq!(compiled["action"], "route");
    }

    #[test]
    fn legacy_custom_dot_rule_is_migrated_to_builtin() {
        let mut cfg = PolicyConfig::default();
        cfg.rules.retain(|r| r.name != DOT_RULE_NAME);
        cfg.rules.insert(
            0,
            Rule {
                id: new_id("rl"),
                name: "自定义·853".into(),
                outbound: PROXY_GROUP.into(),
                conditions: json!({ "port_range": ["853"] }),
                invert: false,
                enabled: true,
            },
        );
        cfg.rules.push(Rule {
            id: new_id("rl"),
            name: "自定义·DoT 853 走代理".into(),
            outbound: PROXY_GROUP.into(),
            conditions: json!({ "port_range": ["853:853"] }),
            invert: false,
            enabled: true,
        });
        assert!(migrate_dot_proxy_rule(&mut cfg));
        let dot: Vec<&Rule> = cfg.rules.iter().filter(|r| r.name == DOT_RULE_NAME).collect();
        assert_eq!(dot.len(), 1, "exactly one built-in rule");
        assert_eq!(cfg.rules[0].name, DOT_RULE_NAME, "moved to the top");
        assert_eq!(cfg.rules[0].conditions, json!({ "port_range": [DOT_PORT_RANGE] }));
        assert!(
            !cfg.rules.iter().any(|r| r.name.starts_with("自定义·")),
            "duplicate custom DoT rules removed"
        );
        assert!(!migrate_dot_proxy_rule(&mut cfg), "migration is idempotent");
        assert!(validate(&cfg).is_empty(), "{:?}", validate(&cfg));
    }

    #[test]
    fn rename_rule_set_references_rewrites_route_and_dns_rules() {
        let mut cfg = PolicyConfig::default();
        cfg.rules.push(Rule {
            id: new_id("rl"),
            name: "自定义·old-rs".into(),
            outbound: PROXY_GROUP.into(),
            conditions: json!({ "rule_set": ["old-rs"], "network": ["tcp"] }),
            invert: false,
            enabled: true,
        });
        cfg.rules.push(Rule {
            id: new_id("rl"),
            name: "自定义·only-old".into(),
            outbound: PROXY_GROUP.into(),
            conditions: json!({ "rule_set": ["old-rs"] }),
            invert: false,
            enabled: true,
        });
        cfg.dns.rules.push(DnsRule {
            id: new_id("dr"),
            name: "dns-old".into(),
            server: "local".into(),
            conditions: json!({ "rule_set": ["old-rs"] }),
            invert: false,
            enabled: true,
        });

        assert!(rename_rule_set_references(&mut cfg, "old-rs", "new-rs"));
        let mixed = cfg.rules.iter().find(|r| r.name == "自定义·old-rs").unwrap();
        assert_eq!(mixed.conditions["rule_set"], json!(["new-rs"]));
        assert_eq!(mixed.conditions["network"], json!(["tcp"]));
        let only = cfg.rules.iter().find(|r| r.name == "自定义·only-old").unwrap();
        assert_eq!(only.conditions["rule_set"], json!(["new-rs"]));
        assert!(only.enabled);
        let dns = cfg.dns.rules.iter().find(|r| r.name == "dns-old").unwrap();
        assert_eq!(dns.conditions["rule_set"], json!(["new-rs"]));
        assert!(!rename_rule_set_references(&mut cfg, "missing", "x"));

        // Removing a reference disables a rule that would otherwise match all.
        assert!(rename_rule_set_references(&mut cfg, "new-rs", ""));
        let mixed = cfg.rules.iter().find(|r| r.name == "自定义·old-rs").unwrap();
        assert!(mixed.conditions.get("rule_set").is_none());
        assert_eq!(mixed.conditions["network"], json!(["tcp"]));
        assert!(mixed.enabled);
        let only = cfg.rules.iter().find(|r| r.name == "自定义·only-old").unwrap();
        assert!(only.conditions.get("rule_set").is_none());
        assert!(!only.enabled, "empty conditions must be disabled");
        let dns = cfg.dns.rules.iter().find(|r| r.name == "dns-old").unwrap();
        assert!(dns.conditions.get("rule_set").is_none());
        assert!(!dns.enabled);
    }

    #[test]
    fn rule_can_target_a_specific_node_or_group() {
        let mut cfg = PolicyConfig::default();
        cfg.nodes.push(node("hk"));
        sync_groups_with_nodes(&mut cfg, &["hk".to_string()]);
        cfg.rules.insert(
            0,
            Rule {
                id: new_id("rl"),
                name: "自定义·按节点分流".into(),
                outbound: "hk".into(),
                conditions: json!({ "domain_suffix": ["example.org"] }),
                invert: false,
                enabled: true,
            },
        );
        cfg.rules.push(Rule {
            id: new_id("rl"),
            name: "自定义·自动组".into(),
            outbound: FALLBACK_GROUP.into(),
            conditions: json!({ "domain_suffix": ["example.net"] }),
            invert: false,
            enabled: true,
        });
        let out = compile_with(&cfg, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        let hk = rules
            .iter()
            .find(|r| r["domain_suffix"] == json!(["example.org"]))
            .expect("rule targeting node");
        assert_eq!(hk["action"], "route");
        assert_eq!(hk["outbound"], "hk");
        let fb = rules
            .iter()
            .find(|r| r["domain_suffix"] == json!(["example.net"]))
            .expect("rule targeting group");
        assert_eq!(fb["outbound"], FALLBACK_GROUP);
    }

    #[test]
    fn port_range_values_are_normalized_for_sing_box() {
        let mut cfg = PolicyConfig::default();
        cfg.rules.insert(
            0,
            Rule {
                id: new_id("rl"),
                name: "自定义·DoT".into(),
                outbound: "direct".into(),
                conditions: json!({ "port_range": ["853", ":3000", "4000:", "1000:2000"] }),
                invert: false,
                enabled: true,
            },
        );
        let out = compile_with(&cfg, vec![]);
        let rules = out["route"]["rules"].as_array().unwrap();
        let dot = rules
            .iter()
            .find(|r| r["outbound"] == "direct" && r.get("port_range").is_some())
            .expect("port_range rule");
        assert_eq!(dot["port_range"], json!(["853:853", "0:3000", "4000:65535", "1000:2000"]));
    }

    #[test]
    fn catalog_exposes_dns_helpers() {
        let c = catalog();
        let presets = c["dns_presets"].as_array().expect("dns_presets");
        assert!(!presets.is_empty());
        let keys = c["dns_rule_condition_keys"].as_array().expect("dns condition keys");
        assert!(keys.iter().any(|k| k["key"] == "rule_set"));
        assert!(keys.iter().any(|k| k["key"] == "query_type"));
        assert!(c["dns_server_types"].as_array().unwrap().iter().any(|v| v == "fakeip"));
    }
}
