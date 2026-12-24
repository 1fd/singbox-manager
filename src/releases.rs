//! Release lookup. Kept network-free by default (built-in curated list); in
//! real mode it best-effort queries GitHub, with a TTL cache, and always
//! degrades gracefully so /status never fails because of an upstream outage.
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Oldest kernel this panel can drive.
///
/// The compiled config uses the 1.12 schema: DNS servers are `type` + `server`
/// (a URL in `server` is no longer an address), `route.geoip` / `route.geosite`
/// are gone, and rule-sets replace them. A 1.11 kernel rejects that file at
/// startup, so offering it for install would only produce a broken service.
pub const MIN_KERNEL: (u32, u32) = (1, 12);

#[derive(Debug, Clone, Serialize)]
pub struct Release {
    pub version: String,
    pub published_at: String,
    pub prerelease: bool,
    pub current: bool,
}

struct Cache {
    fetched_at: Option<Instant>,
    items: Vec<Release>,
}

pub struct Client {
    cfg: Config,
    cache: Mutex<Cache>,
}

impl Client {
    pub fn new(cfg: &Config) -> Arc<Self> {
        Arc::new(Self {
            cfg: cfg.clone(),
            cache: Mutex::new(Cache {
                fetched_at: None,
                items: Vec::new(),
            }),
        })
    }

    /// Strict allow-list: prevents URL/path injection in download URLs.
    pub fn validate_version(v: &str) -> ApiResult<()> {
        let re = regex::Regex::new(r"^v?[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.\-]+)?$").unwrap();
        if v.is_empty() || !re.is_match(v) {
            return Err(ApiError::validation(format!(
                "invalid version {v:?}; expected e.g. v1.12.4"
            )));
        }
        Ok(())
    }

    fn normalize(v: &str) -> String {
        if v.starts_with('v') {
            v.to_string()
        } else {
            format!("v{v}")
        }
    }

    /// Does this kernel understand the config this panel compiles?
    pub fn supported(version: &str) -> bool {
        let core = version.trim_start_matches('v');
        let mut parts = core.split('.');
        let major: u32 = match parts.next().and_then(|p| p.parse().ok()) {
            Some(m) => m,
            None => return false,
        };
        let minor: u32 = match parts.next().and_then(|p| p.parse().ok()) {
            Some(m) => m,
            None => return false,
        };
        (major, minor) >= MIN_KERNEL
    }

    fn builtin() -> Vec<Release> {
        [
            ("v1.12.4", "2025-11-18T00:00:00Z"),
            ("v1.12.3", "2025-11-02T00:00:00Z"),
            ("v1.12.2", "2025-10-20T00:00:00Z"),
            ("v1.12.1", "2025-10-05T00:00:00Z"),
            ("v1.12.0", "2025-09-22T00:00:00Z"),
        ]
        .iter()
        .map(|(v, d)| Release {
            version: v.to_string(),
            published_at: d.to_string(),
            prerelease: false,
            current: false,
        })
        .collect()
    }

    pub async fn list(&self, current: Option<&str>) -> Vec<Release> {
        let ttl = Duration::from_secs(300);
        {
            if let Ok(c) = self.cache.lock() {
                if let Some(t) = c.fetched_at {
                    if t.elapsed() < ttl && !c.items.is_empty() {
                        return mark_current(c.items.clone(), current);
                    }
                }
            }
        }

        let mut items = Self::builtin();
        if self.cfg.is_real() {
            if let Some(remote) = self.fetch_remote().await {
                if !remote.is_empty() {
                    items = remote;
                }
            }
        }
        // Keep the running version visible even when it is too old to drive —
        // hiding it would make the page look like nothing is installed.
        items.retain(|r| Self::supported(&r.version) || Some(r.version.as_str()) == current);
        if let Ok(mut c) = self.cache.lock() {
            c.items = items.clone();
            c.fetched_at = Some(Instant::now());
        }
        mark_current(items, current)
    }

    pub async fn latest(&self) -> Option<String> {
        self.list(None).await.into_iter().next().map(|r| r.version)
    }

    /// Resolve ""/"latest" to a concrete version; validate explicit requests.
    pub async fn resolve(&self, requested: &str) -> ApiResult<String> {
        if requested.is_empty() || requested == "latest" {
            return self
                .latest()
                .await
                .ok_or_else(|| ApiError::unavailable("no releases available"));
        }
        Self::validate_version(requested)?;
        let version = Self::normalize(requested);
        if !Self::supported(&version) {
            return Err(ApiError::validation(format!(
                "内核 {version} 低于配置所需的最低版本 v{}.{}；1.12 起 DNS 服务器与规则集格式已变更",
                MIN_KERNEL.0, MIN_KERNEL.1
            )));
        }
        Ok(version)
    }

    async fn fetch_remote(&self) -> Option<Vec<Release>> {
        let out = tokio::process::Command::new("curl")
            .args([
                "-fsSL",
                "--max-time",
                "8",
                "-H",
                "Accept: application/vnd.github+json",
                &self.cfg.release_api,
            ])
            .output()
            .await
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        let arr = value.as_array()?;
        let mut items: Vec<Release> = arr
            .iter()
            .filter_map(|v| {
                let tag = v.get("tag_name")?.as_str()?;
                if !tag.starts_with('v') || !Self::validate_version(tag).is_ok() {
                    return None;
                }
                Some(Release {
                    version: tag.to_string(),
                    published_at: v
                        .get("published_at")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    prerelease: v
                        .get("prerelease")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false),
                    current: false,
                })
            })
            .collect();
        items.sort_by(|a, b| b.version.cmp(&a.version));
        Some(items)
    }
}

fn mark_current(mut items: Vec<Release>, current: Option<&str>) -> Vec<Release> {
    if let Some(c) = current {
        for r in &mut items {
            r.current = r.version == c;
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_needs_a_1_12_kernel() {
        assert!(Client::supported("v1.12.0"));
        assert!(Client::supported("v1.12.4"));
        assert!(Client::supported("1.13.0"));
        assert!(Client::supported("v2.0.0"));
        assert!(!Client::supported("v1.11.15"));
        assert!(!Client::supported("v1.11.0"));
        assert!(!Client::supported("v1.9.7"));
        assert!(!Client::supported("garbage"));
        assert!(!Client::supported("v1"));
    }

    #[test]
    fn builtin_list_only_offers_supported_kernels() {
        let all = Client::builtin();
        assert!(
            all.iter().all(|r| Client::supported(&r.version)),
            "builtin list still offers a kernel that cannot read our config"
        );
    }
}
