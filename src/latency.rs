//! Customizable latency probe targets for the overview strip.
//!
//! The overview shows round-trip time to a handful of well-known sites. The
//! list is a panel preference (not part of the sing-box policy): users can
//! rename entries, swap URLs, choose a timeout, and pick whether an entry is
//! probed directly (`direct`) or through the current proxy node (`proxy`).
//! Stored in `data/latency.json`; a missing or corrupt file falls back to the
//! four built-in defaults instead of failing startup.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

pub const MAX_TARGETS: usize = 8;
/// sing-box's Clash API answers 504 as soon as this deadline expires, and a
/// proxied HTTPS handshake through a slow node regularly takes 1–3 s. 3 s cut
/// real successes off; 5 s leaves headroom without hiding a dead node.
pub const DEFAULT_TIMEOUT_MS: u64 = 5000;
/// Default shipped before 0.2.1; files still carrying it are migrated to the
/// new default on load (see `migrate_legacy_timeouts`).
pub const LEGACY_DEFAULT_TIMEOUT_MS: u64 = 3000;
pub const MIN_TIMEOUT_MS: u64 = 500;
pub const MAX_TIMEOUT_MS: u64 = 10_000;
pub const VIA_DIRECT: &str = "direct";
pub const VIA_PROXY: &str = "proxy";
const MAX_LABEL_CHARS: usize = 24;

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

fn default_via() -> String {
    VIA_PROXY.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Stable key used in results and DOM ids; generated when empty or invalid.
    #[serde(default)]
    pub key: String,
    pub label: String,
    pub url: String,
    /// `direct` probes through the built-in direct outbound, `proxy` follows
    /// the policy's default outbound (usually the `proxy` selector).
    #[serde(default = "default_via")]
    pub via: String,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn target(key: &str, label: &str, url: &str, via: &str) -> Target {
    Target {
        key: key.into(),
        label: label.into(),
        url: url.into(),
        via: via.into(),
        timeout_ms: DEFAULT_TIMEOUT_MS,
    }
}

/// Domestic names are probed directly: measuring Baidu through an overseas
/// exit only reports the proxy round-trip, not the domestic latency.
pub fn defaults() -> Vec<Target> {
    vec![
        target("baidu", "百度", "https://www.baidu.com", VIA_DIRECT),
        target("google", "Google", "https://www.google.com/generate_204", VIA_PROXY),
        target("github", "GitHub", "https://github.com", VIA_PROXY),
        target("openai", "OpenAI", "https://chat.openai.com", VIA_PROXY),
    ]
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 32
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn normalize(list: Vec<Target>) -> Result<Vec<Target>, String> {
    if list.is_empty() {
        return Err("至少保留一个测速项".into());
    }
    if list.len() > MAX_TARGETS {
        return Err(format!("最多 {MAX_TARGETS} 个测速项"));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(list.len());
    for (i, t) in list.into_iter().enumerate() {
        let label = t.label.trim().to_string();
        let url = t.url.trim().to_string();
        let via = t.via.trim().to_ascii_lowercase();
        let label_len = label.chars().count();
        if label_len == 0 {
            return Err(format!("第 {} 项缺少名称", i + 1));
        }
        if label_len > MAX_LABEL_CHARS {
            return Err(format!("第 {} 项名称过长（最多 {MAX_LABEL_CHARS} 个字符）", i + 1));
        }
        if url.is_empty() {
            return Err(format!("「{label}」缺少测速地址"));
        }
        if url.len() > 512 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("「{label}」的测速地址无效"));
        }
        // sing-box's Clash API replaces plain http:// probes with its own
        // default URL, so only https:// can actually be honoured.
        if !url.starts_with("https://") || url.len() <= "https://".len() {
            return Err(format!("「{label}」的测速地址必须以 https:// 开头"));
        }
        if via != VIA_DIRECT && via != VIA_PROXY {
            return Err(format!("「{label}」的线路只能是直连或代理"));
        }
        if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&t.timeout_ms) {
            return Err(format!(
                "「{label}」的超时需在 {MIN_TIMEOUT_MS}–{MAX_TIMEOUT_MS} 毫秒之间"
            ));
        }
        let mut key = t.key.trim().to_string();
        if !valid_key(&key) || seen.contains(&key) {
            loop {
                key = format!("lt{}", crate::ids::short(6));
                if !seen.contains(&key) {
                    break;
                }
            }
        }
        seen.insert(key.clone());
        out.push(Target {
            key,
            label,
            url,
            via,
            timeout_ms: t.timeout_ms,
        });
    }
    Ok(out)
}

/// Lift targets still on the old 3 s default to the new 5 s default. Any
/// other explicit value (including 500–2999) is a deliberate user choice and
/// is left untouched. Returns the migrated list and whether anything changed.
fn migrate_legacy_timeouts(list: Vec<Target>) -> (Vec<Target>, bool) {
    let mut changed = false;
    let out = list
        .into_iter()
        .map(|mut t| {
            if t.timeout_ms == LEGACY_DEFAULT_TIMEOUT_MS {
                t.timeout_ms = DEFAULT_TIMEOUT_MS;
                changed = true;
            }
            t
        })
        .collect();
    (out, changed)
}

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(default)]
    targets: Vec<Target>,
}

pub struct Store {
    path: PathBuf,
    inner: RwLock<Vec<Target>>,
}

impl Store {
    pub fn open(dir: &Path) -> Arc<Self> {
        let path = dir.join("latency.json");
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<File>(&s).ok())
            .and_then(|f| normalize(f.targets).ok());
        let (targets, migrated) = match loaded {
            Some(list) => migrate_legacy_timeouts(list),
            None => (defaults(), false),
        };
        let store = Arc::new(Self {
            path,
            inner: RwLock::new(targets),
        });
        if migrated {
            // Best effort: the in-memory list is already correct, so a
            // read-only data dir only means the bump is repeated next boot.
            let _ = store.persist(&store.targets());
        }
        store
    }

    pub fn targets(&self) -> Vec<Target> {
        self.inner
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| defaults())
    }

    pub fn set(&self, list: Vec<Target>) -> Result<Vec<Target>, String> {
        let next = normalize(list)?;
        self.persist(&next)?;
        if let Ok(mut w) = self.inner.write() {
            *w = next.clone();
        }
        Ok(next)
    }

    pub fn reset(&self) -> Result<Vec<Target>, String> {
        self.set(defaults())
    }

    fn persist(&self, list: &[Target]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
        }
        let body = serde_json::to_string_pretty(&File {
            targets: list.to_vec(),
        })
        .map_err(|e| e.to_string())?;
        crate::platform::atomic_write(&self.path, &format!("{body}\n"))
            .map_err(|e| format!("写入失败: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_probe_baidu_direct() {
        let list = normalize(defaults()).unwrap();
        assert_eq!(list.len(), 4);
        let baidu = list.iter().find(|t| t.key == "baidu").unwrap();
        assert_eq!(baidu.via, VIA_DIRECT);
        assert!(list.iter().filter(|t| t.key != "baidu").all(|t| t.via == VIA_PROXY));
    }

    #[test]
    fn defaults_use_the_five_second_timeout() {
        assert!(defaults().iter().all(|t| t.timeout_ms == DEFAULT_TIMEOUT_MS));
        assert_eq!(DEFAULT_TIMEOUT_MS, 5000);
    }

    #[test]
    fn legacy_default_timeout_is_lifted_but_explicit_values_stay() {
        let mut list = defaults();
        list[0].timeout_ms = LEGACY_DEFAULT_TIMEOUT_MS;
        list[1].timeout_ms = 8000;
        list[2].timeout_ms = 1500;
        let (out, changed) = migrate_legacy_timeouts(list);
        assert!(changed);
        assert_eq!(out[0].timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(out[1].timeout_ms, 8000);
        assert_eq!(out[2].timeout_ms, 1500);
        // A list already on the new default is not rewritten.
        let (_, again) = migrate_legacy_timeouts(out);
        assert!(!again);
    }

    #[test]
    fn normalize_rejects_bad_input() {
        assert!(normalize(vec![]).is_err());
        let mut http = defaults();
        http[0].url = "http://www.baidu.com".into();
        assert!(normalize(http).unwrap_err().contains("https://"));
        let mut via = defaults();
        via[0].via = "warp".into();
        assert!(normalize(via).is_err());
        let mut timeout = defaults();
        timeout[0].timeout_ms = 100;
        assert!(normalize(timeout).is_err());
        let mut label = defaults();
        label[0].label = "   ".into();
        assert!(normalize(label).is_err());
        let many: Vec<Target> = (0..MAX_TARGETS + 1).map(|i| target("", &format!("t{i}"), "https://example.com", VIA_PROXY)).collect();
        assert!(normalize(many).is_err());
    }

    #[test]
    fn normalize_generates_and_dedupes_keys() {
        let list = normalize(vec![
            target("dup", "A", "https://a.example", VIA_PROXY),
            target("dup", "B", "https://b.example", VIA_DIRECT),
            target("bad key!", "C", "https://c.example", VIA_PROXY),
        ])
        .unwrap();
        assert_eq!(list[0].key, "dup");
        assert_ne!(list[1].key, "dup");
        assert!(valid_key(&list[1].key));
        assert!(valid_key(&list[2].key));
        assert_ne!(list[1].key, list[2].key);
    }
}
