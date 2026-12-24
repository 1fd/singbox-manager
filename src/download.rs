//! Download acceleration for GitHub-hosted assets.
//!
//! 直连 `github.com` 在国内常常只有几十 KB/s：安装内核要下 ~15MB 的
//! `tar.gz`，拉 Geo 资源也要几 MB，慢的时候会直接超时。这里把「下载走哪个
//! 前缀」做成一个显式的、可持久化的设置，而不是让用户去改环境变量：
//!
//! - 预设几个公共镜像（ghfast.top / gh-proxy.com / ghproxy.net）
//! - 允许填自定义前缀（自建反代、公司内网镜像）
//! - 选择「直连」时不做任何改写
//!
//! 改写只作用于 GitHub 的下载域名，`api.github.com` 的版本列表仍直连 ——
//! 镜像对 API 的支持参差不齐，把 API 也改写反而会让「检查更新」时好时坏。
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// `(key, label, prefix)` — `custom` carries an empty prefix because the user
/// supplies it.
pub const PRESETS: &[(&str, &str, &str)] = &[
    ("direct", "直连（不改写）", ""),
    ("ghfast", "ghfast.top", "https://ghfast.top/"),
    ("ghproxy", "gh-proxy.com", "https://gh-proxy.com/"),
    ("ghpnet", "ghproxy.net", "https://ghproxy.net/"),
    ("custom", "自定义前缀", ""),
];

/// Only these hosts are rewritten: they serve the release archives, the raw
/// rule-set branch and the release asset redirects.
const GITHUB_PREFIXES: [&str; 3] = [
    "https://github.com/",
    "https://raw.githubusercontent.com/",
    "https://objects.githubusercontent.com/",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    /// One of [`PRESETS`] keys.
    #[serde(default)]
    pub preset: String,
    /// Prefix used when `preset == "custom"`.
    #[serde(default)]
    pub prefix: String,
}

impl Settings {
    fn normalized(mut self) -> Self {
        if self.preset.trim().is_empty() {
            self.preset = "direct".into();
        }
        self.preset = self.preset.trim().to_string();
        self.prefix = self.prefix.trim().trim_end_matches('/').to_string();
        self
    }

    /// The prefix that will actually be prepended, or `""` for direct.
    pub fn effective(&self) -> String {
        if self.preset == "custom" {
            return self.prefix.clone();
        }
        PRESETS
            .iter()
            .find(|(key, _, _)| *key == self.preset)
            .map(|(_, _, p)| p.trim_end_matches('/').to_string())
            .unwrap_or_default()
    }
}

pub struct Store {
    path: PathBuf,
    inner: RwLock<Settings>,
}

impl Store {
    /// Reads `data/download.json`; a missing or corrupt file falls back to
    /// "direct" instead of failing startup — a broken preference must not
    /// take the panel down.
    pub fn open(dir: &Path) -> std::sync::Arc<Self> {
        let path = dir.join("download.json");
        let settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .normalized();
        let store = std::sync::Arc::new(Self {
            path,
            inner: RwLock::new(settings),
        });
        let _ = GLOBAL.set(store.clone());
        store
    }

    pub fn get(&self) -> Settings {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set(&self, next: Settings) -> Result<Settings, String> {
        let next = next.normalized();
        if !PRESETS.iter().any(|(key, _, _)| *key == next.preset) {
            return Err(format!("未知的加速方式：{}", next.preset));
        }
        if next.preset == "custom" {
            if next.prefix.is_empty() {
                return Err("自定义前缀不能为空".into());
            }
            if !(next.prefix.starts_with("http://") || next.prefix.starts_with("https://")) {
                return Err("自定义前缀必须以 http:// 或 https:// 开头".into());
            }
            if next.prefix.len() > 512 {
                return Err("自定义前缀过长（最多 512 个字符）".into());
            }
            if next.prefix.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err("自定义前缀不能包含空白字符".into());
            }
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
        }
        let body = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        crate::platform::atomic_write(&self.path, &body).map_err(|e| format!("写入失败: {e}"))?;
        if let Ok(mut w) = self.inner.write() {
            *w = next.clone();
        }
        Ok(next)
    }

    pub fn view(&self) -> Value {
        let s = self.get();
        let effective = s.effective();
        let kernel_raw =
            "https://github.com/SagerNet/sing-box/releases/download/v1.12.4/sing-box-1.12.4-linux-amd64.tar.gz";
        let geo_raw = crate::geo::DB_GEOIP_URL;
        json!({
            "preset": s.preset,
            "prefix": s.prefix,
            "effective": effective,
            "presets": PRESETS
                .iter()
                .map(|(key, label, prefix)| json!({ "key": key, "label": label, "prefix": prefix }))
                .collect::<Vec<_>>(),
            // Sample download URLs with the saved preference applied.
            "sample": {
                "kernel": proxied_with(kernel_raw, &effective),
                "geo": proxied_with(geo_raw, &effective),
            },
            // Un-rewritten URLs so the UI can preview an unsaved selection.
            "sample_raw": {
                "kernel": kernel_raw,
                "geo": geo_raw,
            },
        })
    }
}

static GLOBAL: OnceLock<std::sync::Arc<Store>> = OnceLock::new();

/// `None` before [`Store::open`] runs (unit tests, tools) — callers then get
/// the raw URL, which is the correct "direct" behaviour.
pub fn store() -> Option<&'static std::sync::Arc<Store>> {
    GLOBAL.get()
}

/// Ordered fetch URLs for a GitHub asset: the configured mirror first, then
/// the other built-in mirrors, then direct. Mirrors go down / get DNS-poisoned
/// without warning, so a single fixed prefix turns "install" into "download
/// fails"; trying the chain keeps installs working. Non-GitHub URLs are
/// returned unchanged.
pub fn candidates(url: &str) -> Vec<String> {
    if !url.starts_with("https://") || !GITHUB_PREFIXES.iter().any(|p| url.starts_with(p)) {
        return vec![url.to_string()];
    }
    let configured = store().map(|s| s.get().effective()).unwrap_or_default();
    let mut prefixes: Vec<String> = Vec::new();
    let mut push = |p: String| {
        if !prefixes.contains(&p) {
            prefixes.push(p);
        }
    };
    if configured.is_empty() {
        push(String::new());
    } else {
        push(configured.clone());
    }
    for (key, _, prefix) in PRESETS {
        if *key == "direct" || *key == "custom" || prefix.is_empty() {
            continue;
        }
        push(prefix.trim_end_matches('/').to_string());
    }
    push(String::new());
    let mut out: Vec<String> = Vec::new();
    for p in &prefixes {
        let u = proxied_with(url, p);
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

/// Download `url` into `dest`, trying the configured mirror, the other
/// built-in mirrors and direct GitHub in order. `validate` decides whether the
/// downloaded file is acceptable; rejected files are deleted and the next
/// candidate is tried. Returns the URL that actually succeeded.
pub async fn fetch_first<F>(url: &str, dest: &Path, validate: F) -> Result<String, String>
where
    F: Fn(&Path) -> bool,
{
    let urls = candidates(url);
    let mut errors: Vec<String> = Vec::new();
    for candidate in &urls {
        let _ = std::fs::remove_file(dest);
        let out = tokio::process::Command::new("curl")
            .args([
                "-fsSL",
                "--connect-timeout",
                "15",
                "--max-time",
                "300",
                "--speed-limit",
                "1024",
                "--speed-time",
                "30",
                "-o",
                &dest.display().to_string(),
                candidate,
            ])
            .output()
            .await
            .map_err(|e| format!("无法执行 curl: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(dest);
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            errors.push(format!("{candidate} → {err}"));
            continue;
        }
        if !validate(dest) {
            let _ = std::fs::remove_file(dest);
            errors.push(format!("{candidate} → 内容校验失败"));
            continue;
        }
        return Ok(candidate.clone());
    }
    let _ = std::fs::remove_file(dest);
    Err(format!("下载失败：{}", errors.join("；")))
}

pub fn proxied_with(url: &str, prefix: &str) -> String {
    let prefix = prefix.trim().trim_end_matches('/');
    if prefix.is_empty() || !url.starts_with("https://") {
        return url.to_string();
    }
    if !GITHUB_PREFIXES.iter().any(|p| url.starts_with(p)) {
        return url.to_string();
    }
    format!("{prefix}/{url}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_mode_leaves_url_untouched() {
        let url = "https://github.com/SagerNet/sing-box/releases/download/v1/sing-box-v1.tar.gz";
        assert_eq!(proxied_with(url, ""), url);
    }

    #[test]
    fn preset_prefix_is_prepended_verbatim() {
        let url = "https://github.com/a/b/releases/download/v1/c.tar.gz";
        assert_eq!(
            proxied_with(url, "https://ghfast.top/"),
            format!("https://ghfast.top/{url}")
        );
    }

    #[test]
    fn trailing_slash_in_prefix_is_not_doubled() {
        let url = "https://github.com/a/b";
        assert_eq!(proxied_with(url, "https://ghfast.top///"), format!("https://ghfast.top/{url}"));
    }

    #[test]
    fn non_github_hosts_are_never_rewritten() {
        let url = "https://api.github.com/repos/SagerNet/sing-box/releases";
        assert_eq!(proxied_with(url, "https://ghfast.top"), url);
        let mirror = "https://mirror.example.com/file.tar.gz";
        assert_eq!(proxied_with(mirror, "https://ghfast.top"), mirror);
    }

    #[test]
    fn plain_http_is_not_rewritten() {
        // A mirror in front of http:// would need its own TLS termination; not
        // worth guessing, so leave it alone.
        assert_eq!(proxied_with("http://example.com/x", "https://ghfast.top"), "http://example.com/x");
    }

    #[test]
    fn candidates_include_mirrors_and_direct_without_duplicates() {
        // The global store may already have been initialised by another test
        // in this process, so do not assume the configured prefix is empty:
        // only require that direct is tried last and all mirrors are present.
        let url = "https://github.com/a/b/releases/download/v1/c.tar.gz";
        let list = candidates(url);
        assert!(list.len() >= 3);
        // Direct is always in the chain, and the first entry is either direct
        // or a mirror pointing at the same URL.
        assert!(list.iter().any(|u| u == url));
        assert!(list.first().map(|u| u == url || u.ends_with(&format!("/{url}"))).unwrap_or(false));
        assert!(list.iter().any(|u| u.starts_with("https://gh-proxy.com/")));
        assert!(list.iter().any(|u| u.starts_with("https://ghfast.top/")));
        // Deduplicated.
        let mut sorted = list.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), list.len());
        // Non-GitHub URLs are never rewritten nor expanded.
        assert_eq!(candidates("https://mirror.example.com/x.tar.gz"), vec!["https://mirror.example.com/x.tar.gz"]);
    }

    #[test]
    fn effective_prefix_follows_the_preset() {
        let s = Settings { preset: "ghfast".into(), prefix: "".into() }.normalized();
        assert_eq!(s.effective(), "https://ghfast.top");
        let c = Settings { preset: "custom".into(), prefix: "https://m.example.com/".into() }.normalized();
        assert_eq!(c.effective(), "https://m.example.com");
        let d = Settings::default().normalized();
        assert_eq!(d.effective(), "");
    }

    #[test]
    fn set_rejects_unknown_preset_and_bad_custom_prefix() {
        let dir = std::env::temp_dir().join(format!("sb-dl-{}", crate::ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir);
        assert!(store
            .set(Settings { preset: "nope".into(), prefix: "".into() })
            .is_err());
        assert!(store
            .set(Settings { preset: "custom".into(), prefix: "   ".into() })
            .is_err());
        assert!(store
            .set(Settings { preset: "custom".into(), prefix: "ftp://x".into() })
            .is_err());
        let ok = store
            .set(Settings { preset: "custom".into(), prefix: "https://m.example.com/".into() })
            .unwrap();
        assert_eq!(ok.effective(), "https://m.example.com");
        // persisted, and a fresh store reads it back
        let reopened = Store::open(&dir);
        assert_eq!(reopened.get().preset, "custom");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
