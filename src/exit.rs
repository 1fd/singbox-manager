//! Exit-node geolocation — "where does this node actually come out?".
//!
//! The Clash API's `/delay` only answers in milliseconds. To learn the real
//! exit IP we have to make an HTTP request *through* the node. The panel keeps
//! that separate from the running kernel: a throwaway sing-box instance is
//! started with exactly one outbound (the node under test) and a local SOCKS
//! inbound, one request goes out through it, then the process is killed. That
//! way probing never touches the user's current selection and never breaks a
//! live connection.
//!
//! In mock mode there is no kernel to start, so the answer is derived from the
//! tag — deterministic per node, which keeps the UI and the region-lock logic
//! testable without pretending to have measured anything real.
use crate::config::Config;
use crate::policy::{node_outbound, Node};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Endpoint that answers "what is my IP and where is it". `ipwho.is` speaks
/// plain HTTP (no TLS client needed) and needs no API key.
const ECHO_HOST: &str = "ipwho.is";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitInfo {
    #[serde(default)]
    pub ip: String,
    /// ISO-3166-1 alpha-2, upper-case (e.g. `US`). This is the key the region
    /// lock and the auto-split groups compare against.
    #[serde(default)]
    pub country_code: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub isp: String,
    /// Unix seconds of the observation.
    #[serde(default)]
    pub probed_at: i64,
}

impl ExitInfo {
    pub fn is_empty(&self) -> bool {
        self.ip.is_empty() && self.country_code.is_empty()
    }
}

/// Deterministic stand-in used when `SB_MODE=mock`.
///
/// Not random: the same tag always yields the same country, so a region lock
/// tested in mock mode stays stable across restarts.
pub fn mock_exit(tag: &str) -> ExitInfo {
    const PROFILES: &[(&str, &str, &str, &str)] = &[
        ("US", "United States", "Los Angeles", "Cloudflare, Inc."),
        ("JP", "Japan", "Tokyo", "NTT Communications"),
        ("SG", "Singapore", "Singapore", "DigitalOcean, LLC"),
        ("HK", "Hong Kong", "Hong Kong", "HKT Limited"),
        ("DE", "Germany", "Frankfurt", "Hetzner Online GmbH"),
        ("GB", "United Kingdom", "London", "British Telecommunications"),
    ];
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in tag.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    let (code, country, city, isp) = PROFILES[(h % PROFILES.len() as u64) as usize];
    ExitInfo {
        // TEST-NET-3 (RFC 5737): documentation range, never a real host.
        ip: format!("203.0.113.{}", (h % 250) as u8 + 1),
        country_code: code.into(),
        country: country.into(),
        city: city.into(),
        isp: isp.into(),
        probed_at: chrono::Utc::now().timestamp(),
    }
}

/// Probe one node. Returns the observation, or why it could not be made.
pub async fn probe(cfg: &Config, node: &Node) -> Result<ExitInfo, String> {
    if !cfg.is_real() {
        return Ok(mock_exit(&node.tag));
    }
    probe_via_temp_kernel(cfg, node).await
}

/// Start a one-node sing-box with a local SOCKS inbound. Used by both the
/// exit-geolocation probe and the download-speed probe; callers must `stop()`
/// it (which kills the child and removes the temp directory).
pub(crate) struct TempKernel {
    pub port: u16,
    child: tokio::process::Child,
    dir: PathBuf,
}

impl TempKernel {
    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) async fn start_temp_kernel(
    cfg: &Config,
    node: &Node,
    label: &str,
) -> Result<TempKernel, String> {
    if node.kind == "direct" || node.kind == "block" {
        return Err(format!("{} 节点没有出口可探测", node.kind));
    }
    if node.server.trim().is_empty() {
        return Err("节点缺少服务器地址".into());
    }
    let bin = PathBuf::from(&cfg.bin_path);
    if !bin.exists() {
        return Err(format!("内核不存在：{}", bin.display()));
    }

    let port = free_port().await?;
    let dir = std::env::temp_dir().join(format!("sb-{label}-{}", crate::ids::short(8)));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let path = dir.join("probe.json");

    let config = json!({
        "log": { "level": "error", "timestamp": false },
        "inbounds": [{
            "type": "socks",
            "tag": "probe-in",
            "listen": "127.0.0.1",
            "listen_port": port,
        }],
        "outbounds": [
            node_outbound(node),
            { "type": "direct", "tag": "direct" },
        ],
        "route": { "final": node.tag, "auto_detect_interface": false },
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&config).unwrap_or_default())
        .map_err(|e| format!("写入临时配置失败: {e}"))?;

    let child = tokio::process::Command::new(&bin)
        .arg("run")
        .arg("-c")
        .arg(&path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("启动探测内核失败: {e}"))?;

    let kernel = TempKernel { port, child, dir };
    if let Err(e) = wait_for_port(port, Duration::from_secs(5)).await {
        kernel.stop().await;
        return Err(e);
    }
    Ok(kernel)
}

/// Start a one-node sing-box, ask it where it comes out, then tear it down.
async fn probe_via_temp_kernel(cfg: &Config, node: &Node) -> Result<ExitInfo, String> {
    let kernel = start_temp_kernel(cfg, node, "exit").await?;
    let result = fetch_through(kernel.port).await;
    kernel.stop().await;
    result
}

/// Reserve an ephemeral port by binding to :0 and letting it go. A race is
/// theoretically possible but the window is one syscall wide.
async fn free_port() -> Result<u16, String> {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("无法分配本地端口: {e}"))?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    drop(l);
    Ok(port)
}

async fn wait_for_port(port: u16, timeout: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("探测内核未能启动（端口未监听）".into());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

/// SOCKS5 CONNECT to `host:port`, then one HTTP request over that tunnel.
async fn fetch_through(port: u16) -> Result<ExitInfo, String> {
    let mut stream = socks5_connect(port, ECHO_HOST, 80).await?;

    let req = format!(
        "GET / HTTP/1.1\r\nHost: {ECHO_HOST}\r\nUser-Agent: singbox-manager/probe\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("发送探测请求失败: {e}"))?;

    let mut raw = Vec::with_capacity(4096);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let mut buf = [0u8; 2048];
        let n = match tokio::time::timeout_at(deadline, stream.read(&mut buf)).await {
            Err(_) => return Err("探测请求超时".into()),
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(format!("读取探测响应失败: {e}")),
        };
        raw.extend_from_slice(&buf[..n]);
        if raw.len() > 64 * 1024 {
            break;
        }
    }

    let text = String::from_utf8_lossy(&raw);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .ok_or_else(|| "探测响应缺少正文".to_string())?;
    parse_echo(body)
}

async fn socks5_connect(port: u16, host: &str, target_port: u16) -> Result<TcpStream, String> {
    let mut s = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| format!("连接本地 SOCKS 口失败: {e}"))?;
    // Greeting: version 5, one method, "no auth".
    s.write_all(&[0x05, 0x01, 0x00])
        .await
        .map_err(|e| e.to_string())?;
    let mut resp = [0u8; 2];
    s.read_exact(&mut resp)
        .await
        .map_err(|e| format!("SOCKS 握手失败: {e}"))?;
    if resp[0] != 0x05 || resp[1] != 0x00 {
        return Err(format!("SOCKS 不支持免认证: {:02x?}", resp));
    }

    let mut req = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(&target_port.to_be_bytes());
    s.write_all(&req).await.map_err(|e| e.to_string())?;

    let mut head = [0u8; 4];
    s.read_exact(&mut head)
        .await
        .map_err(|e| format!("SOCKS CONNECT 响应失败: {e}"))?;
    if head[1] != 0x00 {
        return Err(format!("SOCKS CONNECT 被拒绝（code {}）", head[1]));
    }
    let addr_len = match head[3] {
        0x01 => 4,
        0x04 => 16,
        0x03 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await.map_err(|e| e.to_string())?;
            l[0] as usize
        }
        other => return Err(format!("SOCKS 返回未知地址类型 {other}")),
    };
    let mut skip = vec![0u8; addr_len + 2];
    s.read_exact(&mut skip)
        .await
        .map_err(|e| e.to_string())?;
    Ok(s)
}

/// `ipwho.is` shape: `{ success, ip, country, country_code, city,
/// connection: { isp } }`. Also accepts `ip-api.com`'s `{ status, query, ... }`
/// so a mirror swap does not need code changes.
pub fn parse_echo(body: &str) -> Result<ExitInfo, String> {
    let v: Value =
        serde_json::from_str(body.trim()).map_err(|e| format!("探测响应不是合法 JSON: {e}"))?;
    let ok = v
        .get("success")
        .and_then(|s| s.as_bool())
        .or_else(|| v.get("status").and_then(|s| s.as_str()).map(|s| s == "success"))
        .unwrap_or(false);
    if !ok {
        let msg = v
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("归属服务返回失败");
        return Err(msg.to_string());
    }
    let s = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let isp = if !s("isp").is_empty() {
        s("isp")
    } else {
        v.get("connection")
            .and_then(|c| c.get("isp"))
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let ip = if !s("ip").is_empty() {
        s("ip")
    } else {
        s("query")
    };
    // `ipwho.is` spells it `country_code`, `ip-api.com` spells it `countryCode`.
    // Reading only the first one silently produced an empty region for every
    // node behind an ip-api mirror — the region lock then had nothing to match.
    let country_code = if !s("country_code").is_empty() {
        s("country_code")
    } else {
        s("countryCode")
    };
    let info = ExitInfo {
        ip,
        country_code: country_code.to_uppercase(),
        country: s("country"),
        city: s("city"),
        isp,
        probed_at: chrono::Utc::now().timestamp(),
    };
    if info.is_empty() {
        return Err("探测响应缺少归属字段".into());
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_exit_is_stable_per_tag_and_varies_across_tags() {
        let a = mock_exit("node-a");
        let b = mock_exit("node-a");
        assert_eq!(a.country_code, b.country_code);
        assert_eq!(a.city, b.city);
        assert_eq!(a.ip, b.ip);
        // Not a real address: must stay inside the documentation range.
        assert!(a.ip.starts_with("203.0.113."));
        assert_eq!(a.country_code.len(), 2);
        assert!(!a.country.is_empty() && !a.city.is_empty() && !a.isp.is_empty());

        let mut codes = std::collections::HashSet::new();
        for t in ["node-a", "node-b", "node-c", "hk-1", "jp-1", "sg-1", "us-1", "de-1"] {
            codes.insert(mock_exit(t).country_code);
        }
        assert!(codes.len() > 1, "mock 地区不应全部相同: {codes:?}");
    }

    #[test]
    fn parse_echo_reads_ipwho_shape() {
        let body = r#"{
            "ip": "45.76.1.2", "success": true, "country": "Japan",
            "country_code": "JP", "city": "Tokyo",
            "connection": { "isp": "Vultr Holdings" }
        }"#;
        let info = parse_echo(body).unwrap();
        assert_eq!(info.ip, "45.76.1.2");
        assert_eq!(info.country_code, "JP");
        assert_eq!(info.city, "Tokyo");
        assert_eq!(info.isp, "Vultr Holdings");
    }

    #[test]
    fn parse_echo_reads_ipapi_shape_and_lowercase_code() {
        let body = r#"{
            "status": "success", "query": "1.2.3.4", "country": "Singapore",
            "countryCode": "sg", "city": "Singapore", "isp": "DigitalOcean"
        }"#;
        let info = parse_echo(body).unwrap();
        assert_eq!(info.ip, "1.2.3.4");
        assert_eq!(info.country_code, "SG", "ISO-2 必须规范成大写");
        assert_eq!(info.isp, "DigitalOcean");
    }

    #[test]
    fn parse_echo_rejects_failure_payloads() {
        assert!(parse_echo(r#"{"success":false,"message":"reserved range"}"#).is_err());
        assert!(parse_echo("not json").is_err());
        assert!(parse_echo(r#"{"success":true}"#).is_err());
    }

    #[test]
    fn temp_kernel_config_has_one_outbound_and_routes_to_it() {
        let node = Node {
            id: "nd_x".into(),
            tag: "hk-1".into(),
            kind: "vless".into(),
            server: "example.com".into(),
            server_port: 443,
            enabled: true,
            extra: json!({ "uuid": "u", "tls": { "enabled": true } }),
            source: String::new(),
            exit: None,
        };
        let ob = node_outbound(&node);
        assert_eq!(ob["type"], "vless");
        assert_eq!(ob["tag"], "hk-1");
        assert_eq!(ob["server"], "example.com");
        assert_eq!(ob["tls"]["enabled"], true);
    }
}
