//! Live kernel log tail for the overview dashboard.
//!
//! Real mode reads the last lines of the `sing-box` systemd unit via
//! `journalctl`; mock mode synthesises a sliding window of log lines whose
//! newest entry advances once per second so the demo panel visibly updates.
use crate::error::ApiError;
use crate::httputil::{ok, ValidJson};
use crate::state::AppState;
use axum::{
    extract::{Query, State},
    response::Response,
};
use serde::Deserialize;
use serde_json::{json, Value};
use axum::response::IntoResponse;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Concurrent dashboard polls share one journalctl invocation for this long.
const LOG_CACHE_TTL: Duration = Duration::from_millis(1500);

#[derive(Debug, Deserialize, Default)]
pub struct LogQuery {
    #[serde(default)]
    pub limit: Option<u32>,
}

pub async fn logs(State(state): State<AppState>, Query(q): Query<LogQuery>) -> Response {
    let limit = q.limit.unwrap_or(120).clamp(1, 500) as usize;
    if state.cfg.is_real() {
        match real_logs(limit).await {
            Ok(items) => ok(json!({
                "items": items,
                "mock": false,
                "source": "journalctl",
                "error": Value::Null,
            })),
            Err(e) => ok(json!({
                "items": [],
                "mock": false,
                "source": "journalctl",
                "error": e,
            })),
        }
    } else {
        ok(json!({
            "items": mock_logs(limit),
            "mock": true,
            "source": "mock",
            "error": Value::Null,
        }))
    }
}

/// `POST /api/v1/runtime/logs/clean` — vacuum journald logs for the sing-box
/// unit's journal (systemd journals are shared, so this trims archived journal
/// files older than `days`; `0` removes all archived entries).
#[derive(Debug, Deserialize, Default)]
pub struct CleanRequest {
    #[serde(default)]
    pub days: Option<u32>,
}

pub async fn clean(
    State(state): State<AppState>,
    ValidJson(body): ValidJson<CleanRequest>,
) -> Response {
    let days = body
        .days
        .unwrap_or_else(|| state.panel.get().log_retention_days)
        .min(3650);
    if !state.cfg.is_real() {
        return ok(json!({
            "ok": true,
            "mock": true,
            "days": days,
            "freed_bytes": 0,
            "message": "演示模式：已模拟清理日志（真实模式会执行 journalctl --vacuum-time）",
        }));
    }
    match vacuum_journal(days, true).await {
        Ok(message) => {
            clear_cache();
            ok(json!({
                "ok": true,
                "mock": false,
                "days": days,
                "freed_bytes": 0,
                "message": message,
            }))
        }
        Err(e) => ApiError::internal(e).into_response(),
    }
}

/// Run `journalctl --rotate` (optional) then `--vacuum-time`. Returns a short
/// human-readable summary of what journalctl reported.
async fn vacuum_journal(days: u32, rotate: bool) -> Result<String, String> {
    if rotate {
        let out = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new("journalctl").arg("--rotate").output(),
        )
        .await
        .map_err(|_| "轮转日志超时".to_string())?
        .map_err(|e| format!("无法执行 journalctl：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("轮转日志失败：{}", err.trim().chars().take(160).collect::<String>()));
        }
    }
    let spec = if days == 0 {
        "1s".to_string()
    } else {
        format!("{days}d")
    };
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        tokio::process::Command::new("journalctl")
            .args(["--vacuum-time", &spec, "--no-pager"])
            .output(),
    )
    .await
    .map_err(|_| "清理日志超时".to_string())?
    .map_err(|e| format!("无法执行 journalctl：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("清理日志失败：{}", err.trim().chars().take(160).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let summary = if lines.is_empty() {
        format!("没有早于 {spec} 的归档日志需要清理")
    } else {
        lines.join("；")
    };
    Ok(summary.chars().take(240).collect())
}

fn clear_cache() {
    if let Some(cache) = LOG_CACHE.get() {
        if let Ok(mut g) = cache.lock() {
            *g = None;
        }
    }
}

/// Background retention loop: vacuums archived journal logs once every
/// `SB_LOG_CLEAN_INTERVAL_HOURS` hours when retention is enabled.
pub fn spawn_cleanup(state: AppState) {
    let hours = state.cfg.log_clean_interval_hours;
    if hours == 0 || !state.cfg.is_real() {
        return;
    }
    tokio::spawn(async move {
        // First pass shortly after boot so stale logs don't pile up.
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            let days = state.panel.get().log_retention_days;
            if days > 0 {
                let _ = vacuum_journal(days, false).await;
            }
            tokio::time::sleep(Duration::from_secs(hours.saturating_mul(3600))).await;
        }
    });
}

struct CachedLogs {
    at: Instant,
    limit: usize,
    items: Vec<Value>,
}

static LOG_CACHE: OnceLock<Mutex<Option<CachedLogs>>> = OnceLock::new();

fn cached_logs(limit: usize) -> Option<Vec<Value>> {
    let cache = LOG_CACHE.get_or_init(|| Mutex::new(None));
    let g = cache.lock().unwrap_or_else(|p| p.into_inner());
    g.as_ref().and_then(|c| {
        (c.limit == limit && c.at.elapsed() < LOG_CACHE_TTL).then(|| c.items.clone())
    })
}

fn store_logs(limit: usize, items: &[Value]) {
    let cache = LOG_CACHE.get_or_init(|| Mutex::new(None));
    let mut g = cache.lock().unwrap_or_else(|p| p.into_inner());
    *g = Some(CachedLogs {
        at: Instant::now(),
        limit,
        items: items.to_vec(),
    });
}

/// Read the last `limit` journal lines of the kernel service. `journalctl`
/// prints oldest first, which is the order the log panel expects.
async fn real_logs(limit: usize) -> Result<Vec<Value>, String> {
    if let Some(items) = cached_logs(limit) {
        return Ok(items);
    }
    let count = limit.to_string();
    let out = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::process::Command::new("journalctl")
            .args([
                "-u",
                "sing-box",
                "-n",
                &count,
                "--no-pager",
                "-o",
                "short-iso",
            ])
            .output(),
    )
    .await
    .map_err(|_| "读取内核日志超时".to_string())?
    .map_err(|e| format!("无法执行 journalctl：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let brief: String = err.trim().chars().take(160).collect();
        return Err(format!("journalctl 读取日志失败：{brief}"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut items: Vec<Value> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with("-- ") {
            continue;
        }
        items.push(parse_journal_line(line));
    }
    if items.len() > limit {
        items = items.split_off(items.len() - limit);
    }
    store_logs(limit, &items);
    Ok(items)
}

/// `2026-12-21T20:56:21+0800 host ident[pid]: message` -> structured entry.
///
/// sing-box itself prefixes each message with its own clock, level and
/// optional `[request_id elapsed]`; those are split into fields so the UI can
/// render a clean message instead of repeating `+0800 2026-... ERROR [...]`.
fn parse_journal_line(line: &str) -> Value {
    let ts = parse_journal_ts(line);
    let (time, rest) = split_time(line);
    let msg = if let Some(idx) = rest.find("]: ") {
        &rest[idx + 3..]
    } else if let Some(idx) = rest.find(": ") {
        if rest[..idx].contains(' ') {
            &rest[idx + 2..]
        } else {
            rest
        }
    } else {
        rest
    };
    let raw = msg.trim().to_string();
    let parsed = parse_singbox_message(&raw);
    let level = match parsed.level {
        Some(l) => l.to_string(),
        None => detect_level(&parsed.body).to_string(),
    };
    let time = if time.is_empty() {
        parsed.clock.unwrap_or_default()
    } else {
        time
    };
    let (component, _) = split_component(&parsed.body);
    json!({
        "ts": ts,
        "time": time,
        "level": level,
        "component": component,
        "message": parsed.body,
        "req": parsed.req,
        "elapsed": parsed.elapsed,
        "raw": raw,
    })
}

/// Epoch seconds of the journal line's leading ISO-8601 timestamp, so the
/// browser can render it in the panel's configured timezone.
fn parse_journal_ts(line: &str) -> Option<i64> {
    let first = line.split(' ').next()?;
    if !first.contains('T') {
        return None;
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%:z",
        "%Y-%m-%dT%H:%M:%S%.f%:z",
    ] {
        if let Ok(dt) = chrono::DateTime::parse_from_str(first, fmt) {
            return Some(dt.timestamp());
        }
    }
    None
}

fn split_time(line: &str) -> (String, &str) {
    if let Some((first, rest)) = line.split_once(' ') {
        if let Some((_, t)) = first.split_once('T') {
            let clock: String = t.chars().take(8).collect();
            if clock.len() == 8 && clock.chars().all(|c| c.is_ascii_digit() || c == ':') {
                return (clock, rest);
            }
        }
    }
    (String::new(), line)
}

struct ParsedMessage {
    clock: Option<String>,
    level: Option<&'static str>,
    req: Option<String>,
    elapsed: Option<String>,
    body: String,
}

/// Parse sing-box's own log prefix, e.g.
/// `+0800 2026-12-22 18:34:20 ERROR [1970839947 0ms] dns: exchange failed ...`
/// or `+0800 2026-12-22 18:36:32 INFO outbound/direct[direct]: ...`.
fn parse_singbox_message(message: &str) -> ParsedMessage {
    let mut s = message.trim();
    let mut clock: Option<String> = None;
    let mut level: Option<&'static str> = None;
    let mut req: Option<String> = None;
    let mut elapsed: Option<String> = None;

    // Optional timezone (+0800 / -0500), date (YYYY-MM-DD) and clock (HH:MM:SS).
    for _ in 0..3 {
        let Some((tok, rest)) = s.split_once(' ') else {
            break;
        };
        let t = tok.trim();
        let is_tz = t.len() == 5
            && (t.starts_with('+') || t.starts_with('-'))
            && t[1..].chars().all(|c| c.is_ascii_digit());
        let is_date = t.len() == 10
            && t.as_bytes()[4] == b'-'
            && t.as_bytes()[7] == b'-'
            && t[..4].chars().all(|c| c.is_ascii_digit());
        let is_clock = t.len() == 8
            && t.as_bytes()[2] == b':'
            && t.as_bytes()[5] == b':'
            && t[..2].chars().all(|c| c.is_ascii_digit());
        if is_tz || is_date || is_clock {
            if is_clock {
                clock = Some(t.to_string());
            }
            s = rest.trim_start();
            continue;
        }
        break;
    }

    // Level token (`ERROR`, `INFO`, ...); sing-box uses uppercase.
    for (tok, mapped) in [
        ("FATAL", "error"),
        ("PANIC", "error"),
        ("ERROR", "error"),
        ("WARN", "warn"),
        ("INFO", "info"),
        ("DEBUG", "debug"),
        ("TRACE", "debug"),
    ] {
        if let Some(rest) = s.strip_prefix(tok) {
            if rest.starts_with(' ') || rest.starts_with('[') {
                level = Some(mapped);
                s = rest.trim_start();
                break;
            }
        }
    }

    // Optional `[request_id elapsed]` block.
    if let Some(after) = s.strip_prefix('[') {
        if let Some(end) = after.find(']') {
            let inside = &after[..end];
            let mut parts = inside.split_whitespace();
            if let Some(first) = parts.next() {
                if first.chars().all(|c| c.is_ascii_digit()) {
                    req = Some(first.to_string());
                }
            }
            if let Some(second) = parts.next() {
                if second.ends_with("ms")
                    || second.ends_with('s')
                    || second.ends_with("µs")
                    || second.ends_with("us")
                {
                    elapsed = Some(second.to_string());
                }
            }
            s = after[end + 1..].trim_start();
        }
    }

    ParsedMessage {
        clock,
        level,
        req,
        elapsed,
        body: s.to_string(),
    }
}

/// Split `dns: exchange failed ...` into `(Some("dns"), "exchange failed ...")`.
/// Only a leading token without spaces (up to 48 chars) counts as a component.
fn split_component(body: &str) -> (Option<String>, &str) {
    if let Some((head, rest)) = body.split_once(": ") {
        if !head.is_empty() && head.len() <= 48 && !head.chars().any(char::is_whitespace) {
            return (Some(head.to_string()), rest);
        }
    }
    (None, body)
}

fn detect_level(msg: &str) -> &'static str {
    let upper = msg.to_ascii_uppercase();
    for (token, level) in [
        ("FATAL", "error"),
        ("PANIC", "error"),
        ("ERROR", "error"),
        ("WARN", "warn"),
        ("DEBUG", "debug"),
        ("TRACE", "debug"),
    ] {
        if upper.contains(token) {
            return level;
        }
    }
    "info"
}

/// One line per second over the last `limit` seconds; the message is picked
/// from a pool by a time-seeded hash so every poll brings a fresh entry.
fn mock_logs(limit: usize) -> Vec<Value> {
    let now = chrono::Utc::now().timestamp();
    let domains = [
        "www.google.com",
        "www.youtube.com",
        "github.com",
        "api.openai.com",
        "www.baidu.com",
        "cdn.jsdelivr.net",
        "www.bilibili.com",
        "api.telegram.org",
        "steamcommunity.com",
        "www.netflix.com",
    ];
    let outbounds = ["proxy", "direct", "proxy", "proxy", "direct"];
    let nodes = ["node-a", "node-a", "node-b", "node-c"];
    let mut out = Vec::with_capacity(limit);
    for k in 0..limit {
        let idx = k as i64;
        let ts = now - (limit as i64 - 1 - idx);
        let seed = (ts as u64)
            .wrapping_mul(6364136223846793005)
            .wrapping_add((idx as u64).wrapping_mul(1442695040888963407));
        let pick = (seed >> 33) as usize;
        let domain = domains[pick % domains.len()];
        let level = if idx % 53 == 29 {
            "error"
        } else if idx % 17 == 7 {
            "warn"
        } else if idx % 5 == 3 {
            "debug"
        } else {
            "info"
        };
        let (component, message) = match level {
            "error" => (
                "outbound/vless[proxy]",
                format!("connection to {domain}:443: i/o timeout"),
            ),
            "warn" => (
                "outbound/urltest[auto]",
                format!("{domain} probe failed: context deadline exceeded"),
            ),
            "debug" => (
                "router",
                format!(
                    "sniffed protocol=tls for {domain}:443 via {}",
                    outbounds[pick % outbounds.len()]
                ),
            ),
            _ => match pick % 4 {
                0 => (
                    "router",
                    format!(
                        "match[0] domain_suffix={domain} => outbound={}",
                        outbounds[pick % outbounds.len()]
                    ),
                ),
                1 => (
                    "outbound/selector[proxy]",
                    format!("selected outbound {}", nodes[pick % nodes.len()]),
                ),
                2 => (
                    "dns",
                    format!("exchanged A {domain} in {}ms via local", 6 + pick % 40),
                ),
                _ => (
                    "inbound/mixed[0]",
                    format!(
                        "connection to {domain}:443 via {}",
                        outbounds[pick % outbounds.len()]
                    ),
                ),
            },
        };
        // `ts` lets the browser format the clock in its own timezone (chrono's
        // `clock` feature is disabled in this build).
        out.push(json!({
            "ts": ts,
            "time": "",
            "level": level,
            "component": component,
            "message": message,
            "raw": format!("{}: {}", component, message),
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{detect_level, parse_journal_line, parse_singbox_message, split_component, split_time};

    #[test]
    fn journal_lines_split_into_time_and_message() {
        let v = parse_journal_line(
            "2026-12-21T20:56:21+0800 NanoPC-T4 sing-box[1234]: ERROR[0001] outbound/vless: dial tcp: i/o timeout",
        );
        assert_eq!(v["time"], "20:56:21");
        assert!(v["ts"].as_i64().is_some(), "journal timestamp parsed to epoch");
        assert_eq!(v["level"], "error");
        assert_eq!(v["component"], "outbound/vless");
        assert_eq!(v["message"], "outbound/vless: dial tcp: i/o timeout");
    }

    #[test]
    fn journal_colon_offset_timestamp_is_parsed() {
        let v = parse_journal_line(
            "2026-12-22T18:34:20+08:00 NanoPC-T4 sing-box[1]: INFO[0001] started",
        );
        assert_eq!(v["ts"].as_i64().map(|t| t % 86400), Some(10 * 3600 + 34 * 60 + 20));
        let v = parse_journal_line(
            "2026-12-22T18:34:20.123456+08:00 NanoPC-T4 sing-box[1]: INFO[0001] started",
        );
        assert!(v["ts"].as_i64().is_some());
    }

    #[test]
    fn journal_lines_without_iso_time_still_parse() {
        let (t, rest) = split_time("plain message: hello");
        assert_eq!(t, "");
        assert_eq!(rest, "plain message: hello");
    }

    #[test]
    fn levels_are_classified_from_the_message() {
        assert_eq!(detect_level("WARN[0002] dns: timeout"), "warn");
        assert_eq!(detect_level("DEBUG[0003] router: sniffed"), "debug");
        assert_eq!(detect_level("router: match[0] => outbound=proxy"), "info");
    }

    #[test]
    fn singbox_error_line_is_split_into_fields() {
        let v = parse_journal_line(
            "2026-12-22T18:34:20+0800 nanopct4 sing-box[2335194]: +0800 2026-12-22 18:34:20 ERROR [1970839947 0ms] dns: exchange failed for 4.ipw.cn. IN A: dial tcp: i/o timeout",
        );
        assert_eq!(v["time"], "18:34:20");
        assert_eq!(v["level"], "error");
        assert_eq!(v["component"], "dns");
        assert_eq!(v["req"], "1970839947");
        assert_eq!(v["elapsed"], "0ms");
        assert_eq!(
            v["message"],
            "dns: exchange failed for 4.ipw.cn. IN A: dial tcp: i/o timeout"
        );
        assert!(v["raw"].as_str().unwrap().contains("ERROR [1970839947 0ms]"));
    }

    #[test]
    fn singbox_info_line_without_request_block() {
        let p = parse_singbox_message(
            "+0800 2026-12-22 18:36:32 INFO outbound/direct[direct]: outbound connection to www.baidu.com:443",
        );
        assert_eq!(p.clock.as_deref(), Some("18:36:32"));
        assert_eq!(p.level, Some("info"));
        assert!(p.req.is_none());
        assert!(p.elapsed.is_none());
        assert_eq!(
            p.body,
            "outbound/direct[direct]: outbound connection to www.baidu.com:443"
        );
        let (comp, rest) = split_component(&p.body);
        assert_eq!(comp.as_deref(), Some("outbound/direct[direct]"));
        assert_eq!(rest, "outbound connection to www.baidu.com:443");
    }

    #[test]
    fn slow_connection_line_keeps_elapsed() {
        let v = parse_journal_line(
            "2026-12-22T18:34:25+0800 nanopct4 sing-box[2335194]: +0800 2026-12-22 18:34:25 ERROR [4026974852 5.0s] connection: open connection to 119.29.29.29:853 using outbound/direct[direct]: dial tcp 119.29.29.29:853: i/o timeout",
        );
        assert_eq!(v["level"], "error");
        assert_eq!(v["component"], "connection");
        assert_eq!(v["elapsed"], "5.0s");
        assert!(v["message"].as_str().unwrap().starts_with("connection: open connection to 119.29.29.29:853"));
    }
}
