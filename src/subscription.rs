//! Subscription sources: fetch, parse, and merge into the policy node list.
//!
//! Supported payloads (auto-detected):
//! - Clash / Clash.Meta YAML (`proxies:` list)
//! - base64-encoded share links (vmess / vless / trojan / ss / hysteria2 / tuic)
//! - sing-box / v2ray JSON outbound arrays
//!
//! Fetching shells out to `curl` (same approach as the release client) so the
//! binary stays free of TLS dependencies that need a C toolchain.
use crate::error::{ApiError, ApiResult};
use crate::ids;
use crate::platform;
use crate::policy::{self, Node};
use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::RwLock,
};

pub const SCHEMA_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Traffic {
    #[serde(default)]
    pub upload: u64,
    #[serde(default)]
    pub download: u64,
    #[serde(default)]
    pub total: u64,
    /// Unix seconds; 0 means "never expires".
    #[serde(default)]
    pub expire: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// auto | clash | base64 | json
    #[serde(default = "default_format")]
    pub format: String,
    /// 0 = manual updates only.
    #[serde(default)]
    pub interval_secs: u64,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default)]
    pub prune: bool,
    #[serde(default)]
    pub last_update: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub node_count: usize,
    #[serde(default)]
    pub traffic: Option<Traffic>,
}

fn default_true() -> bool {
    true
}
fn default_format() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionInput {
    pub name: String,
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default)]
    pub interval_secs: u64,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default)]
    pub prune: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Doc {
    schema_version: u32,
    items: Vec<Subscription>,
}

pub struct Store {
    path: PathBuf,
    inner: RwLock<Doc>,
}

impl Store {
    pub fn open(data_dir: &std::path::Path) -> Result<std::sync::Arc<Self>, String> {
        std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
        let path = data_dir.join("subscriptions.json");
        let doc = if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            serde_json::from_str::<Doc>(&text)
                .map_err(|e| format!("invalid subscriptions.json: {e}"))?
        } else {
            Doc {
                schema_version: SCHEMA_VERSION,
                items: Vec::new(),
            }
        };
        Ok(std::sync::Arc::new(Self {
            path,
            inner: RwLock::new(doc),
        }))
    }

    pub fn list(&self) -> Vec<Subscription> {
        self.inner
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .items
            .clone()
    }

    pub fn get(&self, id: &str) -> Option<Subscription> {
        self.list().into_iter().find(|s| s.id == id)
    }

    pub fn upsert(&self, input: SubscriptionInput, id: Option<&str>) -> ApiResult<Subscription> {
        if input.name.trim().is_empty() {
            return Err(ApiError::validation("订阅名称不能为空"));
        }
        if input.url.trim().is_empty() {
            return Err(ApiError::validation("订阅地址不能为空"));
        }
        if !matches!(input.format.as_str(), "auto" | "clash" | "base64" | "json") {
            return Err(ApiError::validation("订阅格式必须是 auto / clash / base64 / json"));
        }
        let mut doc = self.inner.write().unwrap_or_else(|p| p.into_inner());
        let item = match id.and_then(|id| doc.items.iter_mut().find(|s| s.id == id)) {
            Some(existing) => {
                existing.name = input.name;
                existing.url = input.url;
                existing.enabled = input.enabled;
                existing.format = input.format;
                existing.interval_secs = input.interval_secs;
                existing.user_agent = input.user_agent;
                existing.prune = input.prune;
                existing.clone()
            }
            None => {
                let item = Subscription {
                    id: format!("sub_{}", ids::short(10)),
                    name: input.name,
                    url: input.url,
                    enabled: input.enabled,
                    format: input.format,
                    interval_secs: input.interval_secs,
                    user_agent: input.user_agent,
                    prune: input.prune,
                    last_update: None,
                    last_error: None,
                    node_count: 0,
                    traffic: None,
                };
                doc.items.push(item.clone());
                item
            }
        };
        self.persist(&doc)?;
        Ok(item)
    }

    pub fn delete(&self, id: &str) -> ApiResult<()> {
        let mut doc = self.inner.write().unwrap_or_else(|p| p.into_inner());
        let before = doc.items.len();
        doc.items.retain(|s| s.id != id);
        if doc.items.len() == before {
            return Err(ApiError::not_found("订阅不存在"));
        }
        self.persist(&doc)
    }

    pub fn mark_result(
        &self,
        id: &str,
        result: Result<(usize, Option<Traffic>), String>,
    ) -> ApiResult<Subscription> {
        let mut doc = self.inner.write().unwrap_or_else(|p| p.into_inner());
        let item = doc
            .items
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| ApiError::not_found("订阅不存在"))?;
        match result {
            Ok((count, traffic)) => {
                item.last_update = Some(chrono::Utc::now().to_rfc3339());
                item.last_error = None;
                item.node_count = count;
                if traffic.is_some() {
                    item.traffic = traffic;
                }
            }
            Err(e) => {
                item.last_error = Some(e);
                item.last_update = Some(chrono::Utc::now().to_rfc3339());
            }
        }
        let out = item.clone();
        self.persist(&doc)?;
        Ok(out)
    }

    fn persist(&self, doc: &Doc) -> ApiResult<()> {
        let text = serde_json::to_string_pretty(doc)
            .map_err(|e| ApiError::internal("cannot serialize subscriptions").caused_by(e))?;
        platform::atomic_write(&self.path, &format!("{text}\n"))
            .map_err(|e| ApiError::internal("cannot write subscriptions").caused_by(e))
    }
}

// ---------------------------------------------------------------------------
// Fetching
// ---------------------------------------------------------------------------

pub struct Fetched {
    pub body: String,
    pub traffic: Option<Traffic>,
}

pub async fn fetch(url: &str, user_agent: &str) -> Result<Fetched, String> {
    let url = url.trim();
    if let Some(path) = url.strip_prefix("file://") {
        let body = std::fs::read_to_string(path).map_err(|e| format!("读取本地订阅失败: {e}"))?;
        return Ok(Fetched {
            body,
            traffic: None,
        });
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        let body = std::fs::read_to_string(url).map_err(|e| format!("读取订阅文件失败: {e}"))?;
        return Ok(Fetched {
            body,
            traffic: None,
        });
    }

    let stamp = ids::simple();
    let header_path = std::env::temp_dir().join(format!("sb-sub-{stamp}.hdr"));
    let body_path = std::env::temp_dir().join(format!("sb-sub-{stamp}.body"));
    let ua = if user_agent.trim().is_empty() {
        "sing-box-manager/0.3"
    } else {
        user_agent.trim()
    };
    let out = tokio::process::Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "25",
            "-A",
            ua,
            "-H",
            "Accept: */*",
            "-D",
            &header_path.display().to_string(),
            "-o",
            &body_path.display().to_string(),
            url,
        ])
        .output()
        .await
        .map_err(|e| format!("无法执行 curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let _ = std::fs::remove_file(&header_path);
        let _ = std::fs::remove_file(&body_path);
        return Err(format!("订阅拉取失败: {err}"));
    }
    let body = std::fs::read_to_string(&body_path).unwrap_or_default();
    let headers = std::fs::read_to_string(&header_path).unwrap_or_default();
    let _ = std::fs::remove_file(&header_path);
    let _ = std::fs::remove_file(&body_path);

    if body.trim().is_empty() {
        return Err("订阅返回内容为空".into());
    }
    Ok(Fetched {
        body,
        traffic: parse_userinfo(&headers),
    })
}

fn parse_userinfo(headers: &str) -> Option<Traffic> {
    for line in headers.lines() {
        let lower = line.to_ascii_lowercase();
        if !lower.starts_with("subscription-userinfo:") {
            continue;
        }
        let mut t = Traffic {
            upload: 0,
            download: 0,
            total: 0,
            expire: 0,
        };
        for part in line.splitn(2, ':').nth(1).unwrap_or("").split(';') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let n = v.trim().parse::<u64>().unwrap_or(0);
            match k.trim() {
                "upload" => t.upload = n,
                "download" => t.download = n,
                "total" => t.total = n,
                "expire" => t.expire = n,
                _ => {}
            }
        }
        return Some(t);
    }
    None
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedNode {
    pub tag: String,
    pub kind: String,
    pub server: String,
    pub port: u16,
    pub extra: Value,
}

pub fn detect_format(text: &str) -> &'static str {
    let t = text.trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        return "json";
    }
    if t.contains("proxies:") || t.contains("Proxy:") {
        return "clash";
    }
    if t.contains("://") {
        return "base64";
    }
    if decode_b64(t).map(|s| s.contains("://")).unwrap_or(false) {
        return "base64";
    }
    "json"
}

pub fn parse(text: &str, format: &str) -> Result<Vec<ParsedNode>, String> {
    let fmt = if format == "auto" {
        detect_format(text)
    } else {
        format
    };
    let nodes = match fmt {
        "clash" => parse_clash(text)?,
        "base64" => parse_links(text)?,
        "json" => parse_json(text)?,
        other => return Err(format!("未知订阅格式: {other}")),
    };
    if nodes.is_empty() {
        return Err("订阅中没有解析出任何节点".into());
    }
    Ok(nodes)
}

fn parse_json(text: &str) -> Result<Vec<ParsedNode>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("订阅不是合法 JSON: {e}"))?;
    let arr = value
        .as_array()
        .cloned()
        .or_else(|| value.get("outbounds").and_then(|v| v.as_array()).cloned())
        .ok_or_else(|| "JSON 订阅需要是数组或含 outbounds 的对象".to_string())?;
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else { continue };
        let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind.is_empty() || matches!(kind, "direct" | "block" | "dns" | "selector" | "urltest") {
            continue;
        }
        let tag = obj
            .get("tag")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{kind}-{}", out.len() + 1));
        let server = obj
            .get("server")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let port = obj
            .get("server_port")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u16;
        let mut extra = obj.clone();
        for k in ["type", "tag", "server", "server_port"] {
            extra.remove(k);
        }
        out.push(ParsedNode {
            tag,
            kind: normalize_kind(kind),
            server,
            port,
            extra: Value::Object(extra),
        });
    }
    Ok(out)
}

fn parse_clash(text: &str) -> Result<Vec<ParsedNode>, String> {
    use yaml_rust2::{Yaml, YamlLoader};
    let docs = YamlLoader::load_from_str(text).map_err(|e| format!("YAML 解析失败: {e}"))?;
    let doc = docs.first().ok_or_else(|| "YAML 订阅为空".to_string())?;
    let proxies = match &doc["proxies"] {
        Yaml::Array(a) => a,
        _ => return Err("YAML 订阅缺少 proxies 列表".into()),
    };
    let mut out = Vec::new();
    for p in proxies {
        if let Some(node) = clash_proxy_to_node(p) {
            out.push(node);
        }
    }
    Ok(out)
}

fn yaml_str(y: &yaml_rust2::Yaml, key: &str) -> String {
    y[key].as_str().unwrap_or("").trim().to_string()
}

/// Clash / share-link protocol names are not sing-box outbound type names.
fn normalize_kind(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "ss" => "shadowsocks".into(),
        "hy2" | "hysteria-2" => "hysteria2".into(),
        "socks5" => "socks".into(),
        other => other.to_string(),
    }
}
fn yaml_u16(y: &yaml_rust2::Yaml, key: &str) -> u16 {
    y[key].as_i64().unwrap_or(0).max(0) as u16
}
fn yaml_bool(y: &yaml_rust2::Yaml, key: &str) -> bool {
    y[key].as_bool().unwrap_or(false)
}

fn clash_proxy_to_node(p: &yaml_rust2::Yaml) -> Option<ParsedNode> {
    use yaml_rust2::Yaml;
    let kind = yaml_str(p, "type").to_ascii_lowercase();
    if kind.is_empty() {
        return None;
    }
    let server = yaml_str(p, "server");
    let port = yaml_u16(p, "port");
    let tag = {
        let n = yaml_str(p, "name");
        if n.is_empty() {
            format!("{kind}-{server}:{port}")
        } else {
            n
        }
    };
    let mut extra = Map::new();

    // TLS block shared by several protocols.
    let mut tls = Map::new();
    if yaml_bool(p, "tls") {
        tls.insert("enabled".into(), Value::Bool(true));
    }
    let sni = {
        let s = yaml_str(p, "servername");
        if s.is_empty() {
            yaml_str(p, "sni")
        } else {
            s
        }
    };
    if !sni.is_empty() {
        tls.insert("enabled".into(), Value::Bool(true));
        tls.insert("server_name".into(), Value::String(sni));
    }
    if yaml_bool(p, "skip-cert-verify") {
        tls.insert("enabled".into(), Value::Bool(true));
        tls.insert("insecure".into(), Value::Bool(true));
    }
    if let Yaml::Array(alpn) = &p["alpn"] {
        let list: Vec<Value> = alpn
            .iter()
            .filter_map(|a| a.as_str().map(|s| Value::String(s.to_string())))
            .collect();
        if !list.is_empty() {
            tls.insert("enabled".into(), Value::Bool(true));
            tls.insert("alpn".into(), Value::Array(list));
        }
    }

    // Transport block (ws / grpc / h2).
    let network = yaml_str(p, "network");
    let mut transport = Map::new();
    match network.as_str() {
        "ws" => {
            transport.insert("type".into(), Value::String("ws".into()));
            let path = yaml_str(&p["ws-opts"], "path");
            if !path.is_empty() {
                transport.insert("path".into(), Value::String(path));
            }
            let host = yaml_str(&p["ws-opts"]["headers"], "Host");
            if !host.is_empty() {
                transport.insert("headers".into(), json!({ "Host": host }));
            }
        }
        "grpc" => {
            transport.insert("type".into(), Value::String("grpc".into()));
            let svc = yaml_str(&p["grpc-opts"], "grpc-service-name");
            if !svc.is_empty() {
                transport.insert("service_name".into(), Value::String(svc));
            }
        }
        "h2" | "http" => {
            transport.insert("type".into(), Value::String("http".into()));
            let path = yaml_str(&p["h2-opts"], "path");
            if !path.is_empty() {
                transport.insert("path".into(), Value::String(path));
            }
            if let Yaml::Array(hosts) = &p["h2-opts"]["host"] {
                let list: Vec<Value> = hosts
                    .iter()
                    .filter_map(|h| h.as_str().map(|s| Value::String(s.to_string())))
                    .collect();
                if !list.is_empty() {
                    transport.insert("host".into(), Value::Array(list));
                }
            }
        }
        _ => {}
    }

    match kind.as_str() {
        "ss" => {
            extra.insert("method".into(), Value::String(yaml_str(p, "cipher")));
            extra.insert("password".into(), Value::String(yaml_str(p, "password")));
        }
        "vmess" => {
            extra.insert("uuid".into(), Value::String(yaml_str(p, "uuid")));
            let cipher = yaml_str(p, "cipher");
            extra.insert(
                "security".into(),
                Value::String(if cipher.is_empty() { "auto".into() } else { cipher }),
            );
            let aid = p["alterId"].as_i64().unwrap_or(0);
            extra.insert("alter_id".into(), json!(aid));
        }
        "vless" => {
            extra.insert("uuid".into(), Value::String(yaml_str(p, "uuid")));
            let flow = yaml_str(p, "flow");
            if !flow.is_empty() {
                extra.insert("flow".into(), Value::String(flow));
            }
        }
        "trojan" => {
            extra.insert("password".into(), Value::String(yaml_str(p, "password")));
        }
        "hysteria2" | "hy2" => {
            extra.insert("password".into(), Value::String(yaml_str(p, "password")));
            if yaml_str(p, "obfs").eq_ignore_ascii_case("salamander") {
                extra.insert(
                    "obfs".into(),
                    json!({ "type": "salamander", "password": yaml_str(p, "obfs-password") }),
                );
            }
        }
        "tuic" => {
            extra.insert("uuid".into(), Value::String(yaml_str(p, "uuid")));
            extra.insert("password".into(), Value::String(yaml_str(p, "password")));
        }
        "http" | "socks5" => {
            let user = yaml_str(p, "username");
            if !user.is_empty() {
                extra.insert("username".into(), Value::String(user));
                extra.insert("password".into(), Value::String(yaml_str(p, "password")));
            }
        }
        _ => return None,
    }

    if !tls.is_empty() {
        extra.insert("tls".into(), Value::Object(tls));
    }
    if !transport.is_empty() {
        extra.insert("transport".into(), Value::Object(transport));
    }

    let kind = normalize_kind(&kind);
    Some(ParsedNode {
        tag,
        kind,
        server,
        port,
        extra: Value::Object(extra),
    })
}

struct Uri {
    scheme: String,
    userinfo: String,
    host: String,
    port: u16,
    query: Vec<(String, String)>,
    frag: String,
}

impl Uri {
    fn q(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_uri(raw: &str) -> Option<Uri> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let (rest, frag) = match rest.split_once('#') {
        Some((a, b)) => (a, pct_decode(b)),
        None => (rest, String::new()),
    };
    let (authority, query) = match rest.split_once('?') {
        Some((a, q)) => (a, parse_query(q)),
        None => (rest, Vec::new()),
    };
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (pct_decode(u), h),
        None => (String::new(), authority),
    };
    let (host, port) = split_hostport(hostport)?;
    Some(Uri {
        scheme: scheme.to_ascii_lowercase(),
        userinfo,
        host,
        port,
        query,
        frag,
    })
}

fn split_hostport(s: &str) -> Option<(String, u16)> {
    let s = s.trim();
    if let Some(stripped) = s.strip_prefix('[') {
        let (host, rest) = stripped.split_once(']')?;
        let port = rest.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(0);
        return Some((format!("[{host}]"), port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) => Some((h.to_string(), p.parse().ok()?)),
        None => None,
    }
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (pct_decode(k), pct_decode(v)),
            None => (pct_decode(p), String::new()),
        })
        .collect()
}

fn pct_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn decode_b64(s: &str) -> Option<String> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return None;
    }
    let engines: [&dyn Fn(&str) -> Result<Vec<u8>, _>; 4] = [
        &|x| general_purpose::STANDARD.decode(x),
        &|x| general_purpose::STANDARD_NO_PAD.decode(x),
        &|x| general_purpose::URL_SAFE.decode(x),
        &|x| general_purpose::URL_SAFE_NO_PAD.decode(x),
    ];
    for decode in engines {
        if let Ok(bytes) = decode(&cleaned) {
            if let Ok(text) = String::from_utf8(bytes) {
                return Some(text);
            }
        }
    }
    None
}

fn parse_links(text: &str) -> Result<Vec<ParsedNode>, String> {
    let body = if text.contains("://") {
        text.to_string()
    } else {
        decode_b64(text).ok_or_else(|| "base64 订阅解码失败".to_string())?
    };
    let mut out = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(node) = parse_link(line) {
            out.push(node);
        }
    }
    Ok(out)
}

fn parse_link(line: &str) -> Option<ParsedNode> {
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("vmess://") {
        return parse_vmess(line);
    }
    if lower.starts_with("ss://") {
        return parse_ss(line);
    }
    let uri = parse_uri(line)?;
    let name = if uri.frag.is_empty() {
        format!("{}-{}:{}", uri.scheme, uri.host, uri.port)
    } else {
        uri.frag.clone()
    };
    let tls = |enabled: bool, insecure: bool| {
        let mut m = Map::new();
        if enabled || insecure {
            m.insert("enabled".into(), Value::Bool(true));
        }
        if let Some(sni) = uri.q("sni").or_else(|| uri.q("peer")) {
            if !sni.is_empty() {
                m.insert("enabled".into(), Value::Bool(true));
                m.insert("server_name".into(), Value::String(sni.to_string()));
            }
        }
        if insecure {
            m.insert("enabled".into(), Value::Bool(true));
            m.insert("insecure".into(), Value::Bool(true));
        }
        if let Some(alpn) = uri.q("alpn") {
            let list: Vec<Value> = alpn
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_string()))
                .collect();
            if !list.is_empty() {
                m.insert("enabled".into(), Value::Bool(true));
                m.insert("alpn".into(), Value::Array(list));
            }
        }
        m
    };

    let mut extra = Map::new();
    let kind = match uri.scheme.as_str() {
        "vless" => {
            extra.insert("uuid".into(), Value::String(uri.userinfo.clone()));
            if let Some(flow) = uri.q("flow") {
                if !flow.is_empty() && flow != "none" {
                    extra.insert("flow".into(), Value::String(flow.to_string()));
                }
            }
            "vless"
        }
        "trojan" => {
            extra.insert("password".into(), Value::String(uri.userinfo.clone()));
            "trojan"
        }
        "hysteria2" | "hy2" => {
            extra.insert("password".into(), Value::String(uri.userinfo.clone()));
            if let Some(obfs) = uri.q("obfs") {
                if obfs.eq_ignore_ascii_case("salamander") {
                    extra.insert(
                        "obfs".into(),
                        json!({
                            "type": "salamander",
                            "password": uri.q("obfs-password").unwrap_or("").to_string(),
                        }),
                    );
                }
            }
            "hysteria2"
        }
        "tuic" => {
            let (uuid, pass) = uri.userinfo.split_once(':').unwrap_or((&uri.userinfo, ""));
            extra.insert("uuid".into(), Value::String(uuid.to_string()));
            extra.insert("password".into(), Value::String(pass.to_string()));
            "tuic"
        }
        _ => return None,
    };

    let security = uri.q("security").unwrap_or("").to_ascii_lowercase();
    let insecure = matches!(uri.q("allowInsecure"), Some("1") | Some("true"))
        || matches!(uri.q("insecure"), Some("1") | Some("true"));
    let mut tls_map = tls(security == "tls" || security == "reality", insecure);
    if security == "reality" {
        tls_map.insert("enabled".into(), Value::Bool(true));
        let mut reality = Map::new();
        reality.insert("enabled".into(), Value::Bool(true));
        if let Some(pbk) = uri.q("pbk").or_else(|| uri.q("public-key")).filter(|s| !s.is_empty()) {
            reality.insert("public_key".into(), Value::String(pbk.to_string()));
        }
        if let Some(sid) = uri.q("sid").or_else(|| uri.q("short-id")).filter(|s| !s.is_empty()) {
            reality.insert("short_id".into(), Value::String(sid.to_string()));
        }
        tls_map.insert("reality".into(), Value::Object(reality));
        tls_map.insert(
            "utls".into(),
            json!({ "enabled": true, "fingerprint": utls_fingerprint(uri.q("fp")) }),
        );
    } else if let Some(fp) = uri.q("fp").filter(|s| !s.is_empty()) {
        tls_map.insert("enabled".into(), Value::Bool(true));
        tls_map.insert(
            "utls".into(),
            json!({ "enabled": true, "fingerprint": utls_fingerprint(Some(fp)) }),
        );
    }
    if !tls_map.is_empty() {
        extra.insert("tls".into(), Value::Object(tls_map));
    }

    let transport_type = uri.q("type").unwrap_or("").to_ascii_lowercase();
    let mut transport = Map::new();
    match transport_type.as_str() {
        "ws" => {
            transport.insert("type".into(), Value::String("ws".into()));
            if let Some(path) = uri.q("path") {
                if !path.is_empty() {
                    transport.insert("path".into(), Value::String(pct_decode(path)));
                }
            }
            if let Some(host) = uri.q("host") {
                if !host.is_empty() {
                    transport.insert("headers".into(), json!({ "Host": host }));
                }
            }
        }
        "grpc" => {
            transport.insert("type".into(), Value::String("grpc".into()));
            if let Some(svc) = uri.q("serviceName") {
                if !svc.is_empty() {
                    transport.insert("service_name".into(), Value::String(svc.to_string()));
                }
            }
        }
        _ => {}
    }
    if !transport.is_empty() {
        extra.insert("transport".into(), Value::Object(transport));
    }

    Some(ParsedNode {
        tag: name,
        kind: kind.to_string(),
        server: uri.host,
        port: uri.port,
        extra: Value::Object(extra),
    })
}

fn strip_ci_prefix<'a>(line: &'a str, scheme: &str) -> Option<&'a str> {
    let l = line.trim();
    if l.len() >= scheme.len() && l[..scheme.len()].eq_ignore_ascii_case(scheme) {
        Some(&l[scheme.len()..])
    } else {
        None
    }
}

/// uTLS fingerprint names accepted by sing-box; unknown values fall back to
/// `chrome` (what almost every share link assumes).
fn utls_fingerprint(fp: Option<&str>) -> &'static str {
    match fp.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "chrome" => "chrome",
        "firefox" => "firefox",
        "safari" => "safari",
        "ios" => "ios",
        "android" => "android",
        "edge" => "edge",
        "360" => "360",
        "qq" => "qq",
        "random" => "random",
        "randomized" => "randomized",
        _ => "chrome",
    }
}

fn parse_vmess(line: &str) -> Option<ParsedNode> {
    let payload = strip_ci_prefix(line, "vmess://")?;
    let decoded = decode_b64(payload)?;
    let v: Value = serde_json::from_str(&decoded).ok()?;
    let get = |k: &str| v.get(k).map(|x| x.as_str().unwrap_or("")).unwrap_or("");
    let server = get("add").to_string();
    if server.is_empty() {
        return None;
    }
    let port = v
        .get("port")
        .and_then(|p| p.as_str().map(|s| s.to_string()).or_else(|| p.as_u64().map(|n| n.to_string())))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let tag = {
        let ps = get("ps");
        if ps.is_empty() {
            format!("vmess-{server}:{port}")
        } else {
            ps.to_string()
        }
    };
    let mut extra = Map::new();
    extra.insert("uuid".into(), Value::String(get("id").to_string()));
    let scy = get("scy");
    extra.insert(
        "security".into(),
        Value::String(if scy.is_empty() { "auto".into() } else { scy.to_string() }),
    );
    let aid = v
        .get("aid")
        .and_then(|x| x.as_str().map(|s| s.to_string()).or_else(|| x.as_u64().map(|n| n.to_string())))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    extra.insert("alter_id".into(), json!(aid));

    if get("tls") == "tls" {
        let mut tls = Map::new();
        tls.insert("enabled".into(), Value::Bool(true));
        let sni = get("sni");
        if !sni.is_empty() {
            tls.insert("server_name".into(), Value::String(sni.to_string()));
        }
        extra.insert("tls".into(), Value::Object(tls));
    }

    let mut transport = Map::new();
    match get("net") {
        "ws" => {
            transport.insert("type".into(), Value::String("ws".into()));
            let path = get("path");
            if !path.is_empty() {
                transport.insert("path".into(), Value::String(path.to_string()));
            }
            let host = get("host");
            if !host.is_empty() {
                transport.insert("headers".into(), json!({ "Host": host }));
            }
        }
        "grpc" => {
            transport.insert("type".into(), Value::String("grpc".into()));
            let svc = get("path");
            if !svc.is_empty() {
                transport.insert("service_name".into(), Value::String(svc.to_string()));
            }
        }
        _ => {}
    }
    if !transport.is_empty() {
        extra.insert("transport".into(), Value::Object(transport));
    }

    Some(ParsedNode {
        tag,
        kind: "vmess".into(),
        server,
        port,
        extra: Value::Object(extra),
    })
}

fn parse_ss(line: &str) -> Option<ParsedNode> {
    let rest = strip_ci_prefix(line, "ss://")?;
    let (rest, frag) = match rest.split_once('#') {
        Some((a, b)) => (a, pct_decode(b)),
        None => (rest, String::new()),
    };
    // SIP002 carries the obfuscation plugin in the query string.
    let (rest, query) = match rest.split_once('?') {
        Some((a, q)) => (a, parse_query(q)),
        None => (rest, Vec::new()),
    };

    let (method, password, host, port) = if let Some((userinfo, hostport)) = rest.rsplit_once('@') {
        let decoded = decode_b64(userinfo).unwrap_or_else(|| pct_decode(userinfo));
        let (m, p) = decoded.split_once(':')?;
        let (h, pt) = split_hostport(hostport)?;
        (m.to_string(), p.to_string(), h, pt)
    } else {
        let decoded = decode_b64(rest)?;
        let (userinfo, hostport) = decoded.rsplit_once('@')?;
        let (m, p) = userinfo.split_once(':')?;
        let (h, pt) = split_hostport(hostport)?;
        (m.to_string(), p.to_string(), h, pt)
    };

    let tag = if frag.is_empty() {
        format!("ss-{host}:{port}")
    } else {
        frag
    };
    let mut extra = Map::new();
    extra.insert("method".into(), Value::String(method));
    extra.insert("password".into(), Value::String(password));
    if let Some((_, pv)) = query.iter().find(|(k, _)| k.eq_ignore_ascii_case("plugin")) {
        if !pv.trim().is_empty() {
            let mut parts = pv.split(';');
            let name = parts.next().unwrap_or("").trim();
            let opts: Vec<&str> = parts.collect();
            if !name.is_empty() {
                extra.insert("plugin".into(), Value::String(name.to_string()));
                if !opts.is_empty() {
                    extra.insert("plugin_opts".into(), Value::String(opts.join(";")));
                }
            }
        }
    }
    Some(ParsedNode {
        tag,
        kind: "shadowsocks".into(),
        server: host,
        port,
        extra: Value::Object(extra),
    })
}

// ---------------------------------------------------------------------------
// Merge into the policy document
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Serialize)]
pub struct MergeStats {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

/// Stable identity for a node across subscription refreshes: protocol, endpoint
/// and the credential that actually authenticates it.
pub fn fingerprint(n: &ParsedNode) -> String {
    let cred = ["uuid", "password", "auth"]
        .iter()
        .find_map(|k| n.extra.get(*k).and_then(|v| v.as_str()))
        .unwrap_or("");
    format!(
        "{}|{}|{}|{}",
        n.kind.to_ascii_lowercase(),
        n.server.to_ascii_lowercase(),
        n.port,
        cred
    )
}

pub fn node_fingerprint(n: &Node) -> String {
    let cred = ["uuid", "password", "auth"]
        .iter()
        .find_map(|k| n.extra.get(*k).and_then(|v| v.as_str()))
        .unwrap_or("");
    format!(
        "{}|{}|{}|{}",
        n.kind.to_ascii_lowercase(),
        n.server.to_ascii_lowercase(),
        n.server_port,
        cred
    )
}

/// Coerce a human-readable node name (share-link fragment, subscription tag)
/// into a tag the policy validator accepts: ASCII letters/digits/`_`/`.`/`-`,
/// starting with a letter or digit, at most 63 chars. Anything else (CJK,
/// emoji, spaces, brackets…) becomes `-` and is collapsed/trimmed.
fn sanitize_tag(wanted: &str) -> String {
    let mut cleaned = String::new();
    let mut prev_dash = false;
    for ch in wanted.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.') {
            cleaned.push(ch);
            prev_dash = false;
        } else if !prev_dash && !cleaned.is_empty() {
            cleaned.push('-');
            prev_dash = true;
        }
    }
    while cleaned.ends_with('-') {
        cleaned.pop();
    }
    let trimmed = cleaned.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let mut base = if trimmed.is_empty() {
        "node".to_string()
    } else {
        trimmed.to_string()
    };
    if base.len() > 63 {
        base.truncate(63);
        while base.ends_with('-') || base.ends_with('.') {
            base.pop();
        }
    }
    base
}

fn unique_tag(taken: &HashSet<String>, wanted: &str) -> String {
    let base = sanitize_tag(wanted);
    if !taken.contains(&base) {
        return base;
    }
    for i in 2..10_000 {
        let suffix = format!("-{i}");
        let max = 63usize.saturating_sub(suffix.len());
        let mut stem = base.clone();
        if stem.len() > max {
            stem.truncate(max);
            while stem.ends_with('-') || stem.ends_with('.') {
                stem.pop();
            }
        }
        let candidate = format!("{stem}{suffix}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    let short = ids::short(4);
    let max = 63usize.saturating_sub(short.len() + 1);
    let mut stem = base.clone();
    if stem.len() > max {
        stem.truncate(max);
        while stem.ends_with('-') || stem.ends_with('.') {
            stem.pop();
        }
    }
    format!("{stem}-{short}")
}

/// Merge parsed nodes into the policy list. Existing nodes are matched by
/// fingerprint and keep their tag (so groups/rules referencing them stay
/// valid). When `prune` is set, nodes previously owned by this subscription
/// that disappeared from the payload are removed.
pub fn merge_nodes(
    nodes: &mut Vec<Node>,
    source_id: &str,
    parsed: Vec<ParsedNode>,
    prune: bool,
) -> MergeStats {
    let mut stats = MergeStats::default();
    let mut taken: HashSet<String> = nodes.iter().map(|n| n.tag.clone()).collect();
    let mut incoming: HashSet<String> = HashSet::new();

    for p in parsed {
        let fp = fingerprint(&p);
        if !incoming.insert(fp.clone()) {
            continue;
        }
        if let Some(existing) = nodes
            .iter_mut()
            .find(|n| node_fingerprint(n) == fp)
        {
            existing.server = p.server;
            existing.server_port = p.port;
            existing.extra = p.extra;
            existing.source = source_id.to_string();
            stats.updated += 1;
            continue;
        }
        let tag = unique_tag(&taken, &p.tag);
        taken.insert(tag.clone());
        nodes.push(Node {
            id: format!("nd_{}", ids::short(10)),
            tag,
            kind: p.kind,
            server: p.server,
            server_port: p.port,
            enabled: true,
            extra: p.extra,
            source: source_id.to_string(),
            exit: None,
        });
        stats.added += 1;
    }

    if prune {
        let before = nodes.len();
        nodes.retain(|n| n.source != source_id || incoming.contains(&node_fingerprint(n)));
        stats.removed = before - nodes.len();
    }
    stats
}

/// Apply a subscription payload to the policy store in one transaction.
pub fn apply(
    store: &policy::Store,
    source_id: &str,
    parsed: Vec<ParsedNode>,
    prune: bool,
) -> ApiResult<MergeStats> {
    let mut stats = MergeStats::default();
    store.mutate(|cfg| {
        let before: HashSet<String> = cfg.nodes.iter().map(|n| n.tag.clone()).collect();
        stats = merge_nodes(&mut cfg.nodes, source_id, parsed, prune);
        let added: Vec<String> = cfg
            .nodes
            .iter()
            .filter(|n| !before.contains(&n.tag))
            .map(|n| n.tag.clone())
            .collect();
        policy::sync_groups_with_nodes(cfg, &added);
        Ok(())
    })?;
    Ok(stats)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_formats() {
        assert_eq!(detect_format("{\"a\":1}"), "json");
        assert_eq!(detect_format("proxies:\n  - name: a\n"), "clash");
        assert_eq!(detect_format("vless://uuid@a.com:443#x"), "base64");
        let b64 = general_purpose::STANDARD.encode("trojan://p@a.com:443#t");
        assert_eq!(detect_format(&b64), "base64");
    }

    #[test]
    fn parses_clash_yaml() {
        let yaml = r#"
proxies:
  - name: "HK 01"
    type: vmess
    server: hk.example.com
    port: 443
    uuid: 11111111-2222-3333-4444-555555555555
    alterId: 0
    cipher: auto
    tls: true
    servername: hk.example.com
    network: ws
    ws-opts:
      path: /ray
      headers:
        Host: hk.example.com
  - name: "JP ss"
    type: ss
    server: jp.example.com
    port: 8388
    cipher: aes-256-gcm
    password: secret
"#;
        let nodes = parse(yaml, "clash").unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].kind, "vmess");
        assert_eq!(nodes[0].port, 443);
        assert_eq!(nodes[0].extra["uuid"], "11111111-2222-3333-4444-555555555555");
        assert_eq!(nodes[0].extra["transport"]["type"], "ws");
        assert_eq!(nodes[0].extra["tls"]["server_name"], "hk.example.com");
        assert_eq!(nodes[1].extra["method"], "aes-256-gcm");
    }

    #[test]
    fn parses_base64_links() {
        let links = [
            "vless://11111111-2222-3333-4444-555555555555@a.example.com:443?encryption=none&security=tls&sni=a.example.com&type=ws&path=%2Fws#Node%20A",
            "trojan://pass123@b.example.com:8443?security=tls&sni=b.example.com#Node B",
            "hysteria2://auth@c.example.com:443?sni=c.example.com#Node C",
            "ss://YWVzLTI1Ni1nY206c2VjcmV0@d.example.com:8388#Node D",
        ]
        .join("\n");
        let encoded = general_purpose::STANDARD.encode(&links);
        let nodes = parse(&encoded, "auto").unwrap();
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[0].kind, "vless");
        assert_eq!(nodes[0].tag, "Node A");
        assert_eq!(nodes[0].extra["uuid"], "11111111-2222-3333-4444-555555555555");
        assert_eq!(nodes[0].extra["transport"]["path"], "/ws");
        assert_eq!(nodes[1].kind, "trojan");
        assert_eq!(nodes[1].port, 8443);
        assert_eq!(nodes[2].kind, "hysteria2");
        assert_eq!(nodes[3].kind, "shadowsocks");
        assert_eq!(nodes[3].extra["method"], "aes-256-gcm");
        assert_eq!(nodes[3].extra["password"], "secret");
    }

    #[test]
    fn parses_vmess_json_link() {
        let payload = json!({
            "v": "2", "ps": "VM", "add": "v.example.com", "port": "443",
            "id": "11111111-2222-3333-4444-555555555555", "aid": "0",
            "net": "ws", "type": "none", "host": "v.example.com",
            "path": "/ws", "tls": "tls", "sni": "v.example.com"
        });
        let line = format!(
            "vmess://{}",
            general_purpose::STANDARD.encode(payload.to_string())
        );
        let nodes = parse(&line, "base64").unwrap();
        assert_eq!(nodes[0].kind, "vmess");
        assert_eq!(nodes[0].extra["alter_id"], 0);
        assert_eq!(nodes[0].extra["tls"]["enabled"], true);
        assert_eq!(nodes[0].extra["transport"]["type"], "ws");
    }

    #[test]
    fn parses_singbox_json_outbounds() {
        let text = r#"[{"type":"direct","tag":"direct"},{"type":"trojan","tag":"T","server":"x.example.com","server_port":443,"password":"p"}]"#;
        let nodes = parse(text, "json").unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].tag, "T");
        assert_eq!(nodes[0].extra["password"], "p");
    }

    #[test]
    fn merge_is_idempotent_and_keeps_tags() {
        let mut nodes = Vec::new();
        let parsed = vec![ParsedNode {
            tag: "A".into(),
            kind: "trojan".into(),
            server: "a.example.com".into(),
            port: 443,
            extra: json!({ "password": "p" }),
        }];
        let s1 = merge_nodes(&mut nodes, "sub_1", parsed.clone(), true);
        assert_eq!((s1.added, s1.updated), (1, 0));
        assert_eq!(nodes[0].source, "sub_1");

        // Same payload again: no new node, tag preserved even if renamed.
        let renamed = vec![ParsedNode {
            tag: "A renamed".into(),
            ..parsed[0].clone()
        }];
        let s2 = merge_nodes(&mut nodes, "sub_1", renamed, true);
        assert_eq!((s2.added, s2.updated, s2.removed), (0, 1, 0));
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].tag, "A");
    }

    #[test]
    fn merge_prunes_only_owned_nodes() {
        let mut nodes = vec![Node {
            id: "nd_manual".into(),
            tag: "manual".into(),
            kind: "direct".into(),
            server: String::new(),
            server_port: 0,
            enabled: true,
            extra: Value::Null,
            source: String::new(),
            exit: None,
        }];
        let parsed = vec![ParsedNode {
            tag: "X".into(),
            kind: "trojan".into(),
            server: "x.example.com".into(),
            port: 443,
            extra: json!({ "password": "p" }),
        }];
        merge_nodes(&mut nodes, "sub_1", parsed, true);
        assert_eq!(nodes.len(), 2);

        let stats = merge_nodes(&mut nodes, "sub_1", Vec::new(), true);
        assert_eq!(stats.removed, 1);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].tag, "manual");
    }

    #[test]
    fn parses_userinfo_header() {
        let t = parse_userinfo(
            "HTTP/1.1 200 OK\r\nsubscription-userinfo: upload=100; download=200; total=1000; expire=1700000000\r\n",
        )
        .unwrap();
        assert_eq!(t.upload, 100);
        assert_eq!(t.download, 200);
        assert_eq!(t.total, 1000);
        assert_eq!(t.expire, 1_700_000_000);
    }

    #[test]
    fn unique_tag_avoids_collisions() {
        let mut taken = HashSet::new();
        taken.insert("A".to_string());
        assert_eq!(unique_tag(&taken, "A"), "A-2");
        taken.insert("A-2".to_string());
        assert_eq!(unique_tag(&taken, "A"), "A-3");
    }

    #[test]
    fn sanitizes_human_node_names_into_valid_tags() {
        let re = regex::Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,62}$").unwrap();
        for (wanted, expected) in [
            ("香港 01 | IPLC", "01-IPLC"),
            ("🇭🇰 香港节点", "node"),
            ("US-LosAngeles-01 [1.5x]", "US-LosAngeles-01-1.5x"),
            ("   ", "node"),
            ("..hidden", "hidden"),
        ] {
            let got = unique_tag(&HashSet::new(), wanted);
            assert_eq!(got, expected, "wanted={wanted:?}");
            assert!(re.is_match(&got), "not a valid tag: {got:?}");
        }
        let long = "a".repeat(100);
        let got = unique_tag(&HashSet::new(), &long);
        assert_eq!(got.len(), 63);
        assert!(re.is_match(&got));
    }

    #[test]
    fn parses_reality_link_with_public_key_and_utls() {
        let line = "vless://11111111-2222-3333-4444-555555555555@example.com:443?security=reality&sni=www.microsoft.com&pbk=PUBKEY123&sid=ab12&fp=chrome&flow=xtls-rprx-vision#%E9%A6%99%E6%B8%AF%2001";
        let n = parse_link(line).expect("parsed");
        assert_eq!(n.kind, "vless");
        assert_eq!(n.port, 443);
        assert_eq!(n.tag, "香港 01");
        assert_eq!(n.extra["uuid"], "11111111-2222-3333-4444-555555555555");
        assert_eq!(n.extra["flow"], "xtls-rprx-vision");
        assert_eq!(n.extra["tls"]["enabled"], true);
        assert_eq!(n.extra["tls"]["server_name"], "www.microsoft.com");
        assert_eq!(n.extra["tls"]["reality"]["enabled"], true);
        assert_eq!(n.extra["tls"]["reality"]["public_key"], "PUBKEY123");
        assert_eq!(n.extra["tls"]["reality"]["short_id"], "ab12");
        assert_eq!(n.extra["tls"]["utls"]["enabled"], true);
        assert_eq!(n.extra["tls"]["utls"]["fingerprint"], "chrome");
    }

    #[test]
    fn scheme_match_is_case_insensitive_and_ss_keeps_plugin() {
        let raw = base64::engine::general_purpose::STANDARD.encode(r#"{"add":"1.2.3.4","port":443,"id":"u","ps":"V"}"#);
        let n = parse_link(&format!("VMESS://{raw}")).expect("vmess parsed");
        assert_eq!(n.kind, "vmess");
        assert_eq!(n.server, "1.2.3.4");
        let ss = "SS://YWVzLTI1Ni1nY206cGFzcw==@example.com:8388?plugin=v2ray-plugin%3Btls%3Bhost%3Dexample.com#SS%20Node";
        let n = parse_link(ss).expect("ss parsed");
        assert_eq!(n.kind, "shadowsocks");
        assert_eq!(n.extra["plugin"], "v2ray-plugin");
        assert_eq!(n.extra["plugin_opts"], "tls;host=example.com");
    }
}
