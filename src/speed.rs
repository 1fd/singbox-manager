//! Download-speed probing through a single node.
//!
//! The kernel's Clash API only answers latency (ms). To show a real download
//! speed we start the same throwaway one-node kernel used by the exit probe,
//! then let `curl` fetch the configured test URL through its local SOCKS port
//! and report `time_starttransfer` (latency), bytes and `speed_download`.
//!
//! In mock mode there is no kernel, so the answer is a deterministic per-tag
//! stand-in (same tag → same speed) to keep the UI testable.
use crate::config::Config;
use crate::policy::Node;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeedInfo {
    /// Download throughput in bytes per second.
    pub bytes_per_sec: u64,
    pub bytes: u64,
    /// Time to first byte (ms).
    pub latency_ms: u64,
    /// Total request time (ms).
    pub total_ms: u64,
}

fn hash_tag(tag: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in tag.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// Deterministic stand-in used when `SB_MODE=mock`.
pub fn mock_speed(tag: &str) -> SpeedInfo {
    let h = hash_tag(tag);
    // 1.5 – 13 MB/s, stable per tag so "最快" does not jump between refreshes.
    let speed = 1_500_000 + (h % 11_500_000);
    let bytes = 262_144u64;
    let latency_ms = 18 + (h % 160);
    let total_ms = latency_ms + ((bytes as f64 / speed as f64) * 1000.0).round() as u64;
    SpeedInfo {
        bytes_per_sec: speed,
        bytes,
        latency_ms,
        total_ms,
    }
}

pub async fn probe(
    cfg: &Config,
    node: &Node,
    url: &str,
    timeout_ms: u64,
) -> Result<SpeedInfo, String> {
    if !cfg.is_real() {
        return Ok(mock_speed(&node.tag));
    }
    probe_real(cfg, node, url, timeout_ms).await
}

async fn probe_real(
    cfg: &Config,
    node: &Node,
    url: &str,
    timeout_ms: u64,
) -> Result<SpeedInfo, String> {
    let timeout_ms = timeout_ms.clamp(2000, 15_000);
    let max_time = ((timeout_ms + 999) / 1000).max(1).to_string();
    let kernel = crate::exit::start_temp_kernel(cfg, node, "speed").await?;
    let dir = std::env::temp_dir().join(format!("sb-speed-{}", crate::ids::short(8)));
    let result = async {
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
        let out_file = dir.join("body.bin");
        let proxy = format!("socks5h://127.0.0.1:{}", kernel.port);
        let out = tokio::process::Command::new("curl")
            .args([
                "-sS",
                "--proxy",
                &proxy,
                "--connect-timeout",
                "8",
                "--max-time",
                &max_time,
                "-o",
                &out_file.display().to_string(),
                "-w",
                "%{time_starttransfer} %{time_total} %{size_download} %{speed_download}",
                url,
            ])
            .output()
            .await
            .map_err(|e| format!("无法执行 curl: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "下载测速失败".into()
            } else {
                err
            });
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_curl_stats(&stdout)
    }
    .await;
    kernel.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Parse curl's `-w "%{time_starttransfer} %{time_total} %{size_download} %{speed_download}"`.
pub fn parse_curl_stats(stdout: &str) -> Result<SpeedInfo, String> {
    let parts: Vec<&str> = stdout.split_whitespace().collect();
    if parts.len() < 4 {
        return Err("测速结果解析失败".into());
    }
    let ttfb: f64 = parts[0].parse().map_err(|_| "测速结果解析失败".to_string())?;
    let total: f64 = parts[1].parse().map_err(|_| "测速结果解析失败".to_string())?;
    let size: f64 = parts[2].parse().map_err(|_| "测速结果解析失败".to_string())?;
    let speed: f64 = parts[3].parse().map_err(|_| "测速结果解析失败".to_string())?;
    if size < 1024.0 {
        return Err(format!(
            "测速地址返回内容过小（{size:.0} B），请改用返回较大文件的下载测速地址"
        ));
    }
    Ok(SpeedInfo {
        bytes_per_sec: speed.round() as u64,
        bytes: size as u64,
        latency_ms: (ttfb * 1000.0).round() as u64,
        total_ms: (total * 1000.0).round() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_speed_is_stable_per_tag_and_varies_across_tags() {
        let a = mock_speed("node-a");
        let b = mock_speed("node-a");
        assert_eq!(a, b);
        assert!(a.bytes_per_sec >= 1_500_000);
        assert!(a.latency_ms >= 18);
        let mut speeds = std::collections::HashSet::new();
        for t in ["node-a", "node-b", "node-c", "hk-1", "jp-1", "sg-1", "us-1"] {
            speeds.insert(mock_speed(t).bytes_per_sec);
        }
        assert!(speeds.len() > 1, "mock 速度不应全部相同");
    }

    #[test]
    fn parse_curl_stats_reads_the_four_numbers() {
        let info = parse_curl_stats("0.123456 1.250000 262144 209715.2\n").unwrap();
        assert_eq!(info.latency_ms, 123);
        assert_eq!(info.total_ms, 1250);
        assert_eq!(info.bytes, 262_144);
        assert_eq!(info.bytes_per_sec, 209_715);
    }

    #[test]
    fn tiny_bodies_are_rejected() {
        let err = parse_curl_stats("0.02 0.03 0 0").unwrap_err();
        assert!(err.contains("过小"), "{err}");
        let err = parse_curl_stats("garbage").unwrap_err();
        assert!(err.contains("解析失败"), "{err}");
    }
}
