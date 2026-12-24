//! User-supplied rule-set sources (`route.rule_set` entries with `type: local`).
//!
//! sing-box 1.12 removed the built-in `geosite` / `geoip` rule fields; routing
//! now references rule-sets by tag (`"rule_set": ["geosite-cn"]`). The panel
//! ships a few managed Geo rule-sets (`src/geo.rs`) and this module adds the
//! missing piece: arbitrary third-party `.srs` (binary) or `.json` (source)
//! rule-set URLs that are downloaded into the same Geo directory, registered
//! as local rule-sets in the compiled config and kept fresh by a manual
//! "update now" action or a periodic background task.
//!
//! All downloads go through [`crate::download::fetch_first`], so GitHub-hosted
//! rule-sets benefit from the configured acceleration prefix and mirror
//! fallback chain.
use crate::config::Config;
use crate::ids;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Upper bound on user-defined rule-sets. Each one is downloaded into memory
/// and checked on every refresh; a sane cap keeps the refresh bounded.
pub const MAX_RULE_SETS: usize = 24;

/// Managed Geo rule-sets that the panel's "update rule-sets" action refreshes
/// in addition to the custom entries. Keep in sync with
/// `BUILTIN_RULESETS` in `client/src/api/simple.ts`.
pub const BUILTIN_RULESETS: &[(&str, &str)] = &[
    ("geosite", "cn"),
    ("geoip", "cn"),
    ("geosite", "category-ads-all"),
];

fn default_format() -> String {
    "binary".into()
}

fn default_true() -> bool {
    true
}

/// A custom rule-set as persisted in `data/rulesets.json`. File location and
/// size are derived from `tag` + `format` at read time, so moving the Geo
/// directory never leaves stale absolute paths behind.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomRuleSet {
    pub id: String,
    pub tag: String,
    #[serde(default)]
    pub name: String,
    pub url: String,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Last time the downloaded file changed (or was first fetched).
    #[serde(default)]
    pub updated_at: String,
    /// Last time the remote URL was checked, whether or not it changed.
    #[serde(default)]
    pub checked_at: String,
    /// URL (possibly a mirror) that served the current file.
    #[serde(default)]
    pub fetched_via: String,
    #[serde(default)]
    pub last_error: String,
}

/// Payload accepted by `PUT /api/v1/rulesets`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSetInput {
    #[serde(default)]
    pub id: String,
    pub tag: String,
    #[serde(default)]
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub format: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Persisted {
    #[serde(default)]
    items: Vec<CustomRuleSet>,
    /// RFC 3339 timestamp of the last refresh pass (manual or scheduled),
    /// persisted so the scheduler keeps its cadence across panel restarts.
    #[serde(default)]
    last_run: Option<String>,
}

/// Result of one refresh pass (manual or scheduled).
#[derive(Debug, Clone, Default, Serialize)]
pub struct RefreshOutcome {
    pub updated: Vec<String>,
    pub unchanged: Vec<String>,
    pub failed: Vec<FailedItem>,
    /// True when at least one file changed and the config was re-applied.
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedItem {
    pub tag: String,
    pub error: String,
}

pub struct Store {
    path: PathBuf,
    dir: PathBuf,
    inner: RwLock<Vec<CustomRuleSet>>,
    /// Serialises refresh passes (manual button + scheduled task).
    refresh_lock: tokio::sync::Mutex<()>,
    last_run: RwLock<Option<String>>,
}

impl Store {
    pub fn open(cfg: &Config, dir: PathBuf) -> Arc<Self> {
        Self::open_at(cfg.data_dir.join("rulesets.json"), dir)
    }

    fn open_at(path: PathBuf, dir: PathBuf) -> Arc<Self> {
        let persisted = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Persisted>(&s).ok())
            .unwrap_or_default();
        let mut items = persisted.items;
        let last_run = persisted.last_run.filter(|s| !s.trim().is_empty());
        items.retain(|i| valid_tag(&i.tag) && valid_url(&i.url));
        for i in &mut items {
            i.name = clean_name(&i.name, &i.tag);
            i.format = normalize_format(&i.format, &i.url);
        }
        Arc::new(Self {
            path,
            dir,
            inner: RwLock::new(items),
            refresh_lock: tokio::sync::Mutex::new(()),
            last_run: RwLock::new(last_run),
        })
    }

    pub fn list(&self) -> Vec<CustomRuleSet> {
        self.inner
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn last_run(&self) -> Option<String> {
        self.last_run
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Record the last refresh timestamp in memory and on disk (best effort:
    /// a failed write must not fail the refresh itself).
    fn set_last_run(&self, at: String) {
        *self.last_run.write().unwrap_or_else(|p| p.into_inner()) = Some(at);
        let items = self.list();
        let _ = self.persist(&items);
    }

    pub fn file_name(item: &CustomRuleSet) -> String {
        format!(
            "{}.{}",
            item.tag,
            if item.format == "source" { "json" } else { "srs" }
        )
    }

    fn path_for(&self, item: &CustomRuleSet) -> PathBuf {
        self.dir.join(Self::file_name(item))
    }

    fn persist(&self, items: &[CustomRuleSet]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("无法创建数据目录：{e}"))?;
        }
        let body = serde_json::to_string_pretty(&Persisted {
            items: items.to_vec(),
            last_run: self.last_run(),
        })
        .map_err(|e| format!("无法序列化规则集：{e}"))?;
        crate::platform::atomic_write(&self.path, &format!("{body}\n"))
            .map_err(|e| format!("写入规则集配置失败：{e}"))
    }

    /// Replace the whole list. Removed entries (and entries whose tag/format
    /// changed) have their downloaded files cleaned up.
    pub fn set(&self, inputs: Vec<RuleSetInput>) -> Result<Vec<CustomRuleSet>, String> {
        if inputs.len() > MAX_RULE_SETS {
            return Err(format!("最多只能添加 {MAX_RULE_SETS} 个自定义规则集"));
        }
        let prev = self.list();
        let mut next: Vec<CustomRuleSet> = Vec::with_capacity(inputs.len());
        let mut seen_tags: Vec<String> = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        for (idx, input) in inputs.into_iter().enumerate() {
            let tag = input.tag.trim().to_string();
            if !valid_tag(&tag) {
                return Err(format!(
                    "第 {} 条规则集标签不合法：只能包含字母、数字、-、_、.，长度 1–48，且不能以 geosite-/geoip- 开头",
                    idx + 1
                ));
            }
            let lower = tag.to_ascii_lowercase();
            if seen_tags.contains(&lower) {
                return Err(format!("规则集标签重复：{tag}"));
            }
            seen_tags.push(lower);
            let url = input.url.trim().to_string();
            if !valid_url(&url) {
                return Err(format!(
                    "规则集 {tag} 的地址必须以 http:// 或 https:// 开头，且不能包含空白字符"
                ));
            }
            let format = normalize_format(&input.format, &url);
            let id = if input.id.trim().is_empty() {
                format!("rs_{}", ids::short(10))
            } else {
                input.id.trim().to_string()
            };
            if seen_ids.contains(&id) {
                return Err("规则集 ID 重复".into());
            }
            seen_ids.push(id.clone());
            let old = prev.iter().find(|p| p.id == id);
            let (updated_at, checked_at, fetched_via, last_error) = match old {
                Some(o) if o.tag == tag && o.url == url && o.format == format => (
                    o.updated_at.clone(),
                    o.checked_at.clone(),
                    o.fetched_via.clone(),
                    o.last_error.clone(),
                ),
                _ => (String::new(), String::new(), String::new(), String::new()),
            };
            let name = clean_name(&input.name, &tag);
            next.push(CustomRuleSet {
                id,
                tag,
                name,
                url,
                format,
                enabled: input.enabled,
                updated_at,
                checked_at,
                fetched_via,
                last_error,
            });
        }
        // Files that are no longer referenced by any entry are ours to remove.
        let keep: Vec<PathBuf> = next.iter().map(|i| self.path_for(i)).collect();
        for old in &prev {
            let p = self.path_for(old);
            if !keep.contains(&p) && p.starts_with(&self.dir) {
                let _ = std::fs::remove_file(&p);
            }
        }
        self.persist(&next)?;
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = next.clone();
        Ok(next)
    }

    /// `route.rule_set` definitions for every enabled, installed custom set.
    pub fn rule_sets(&self) -> Vec<Value> {
        self.list()
            .into_iter()
            .filter(|i| i.enabled)
            .filter_map(|i| {
                let path = self.path_for(&i);
                if !validate_file(&path, &i.format) {
                    return None;
                }
                Some(json!({
                    "type": "local",
                    "tag": i.tag,
                    "format": if i.format == "source" { "source" } else { "binary" },
                    "path": path.display().to_string(),
                }))
            })
            .collect()
    }

    pub fn view(&self) -> Value {
        let items: Vec<Value> = self
            .list()
            .into_iter()
            .map(|i| {
                let path = self.path_for(&i);
                let meta = std::fs::metadata(&path).ok();
                let modified = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
                let installed = validate_file(&path, &i.format);
                json!({
                    "id": i.id,
                    "tag": i.tag,
                    "name": i.name,
                    "url": i.url,
                    "format": i.format,
                    "enabled": i.enabled,
                    "file": Self::file_name(&i),
                    "path": path.display().to_string(),
                    "size": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    "modified": modified,
                    "installed": installed,
                    "updated_at": i.updated_at,
                    "checked_at": i.checked_at,
                    "fetched_via": i.fetched_via,
                    "last_error": i.last_error,
                })
            })
            .collect();
        json!({
            "items": items,
            "dir": self.dir.display().to_string(),
            "max": MAX_RULE_SETS,
            "last_run": self.last_run(),
            "builtin": BUILTIN_RULESETS
                .iter()
                .map(|(kind, name)| json!({
                    "kind": kind,
                    "name": name,
                    "tag": format!("{kind}-{name}"),
                    "url": format!("https://github.com/SagerNet/sing-{kind}/raw/rule-set/{kind}-{name}.srs"),
                }))
                .collect::<Vec<_>>(),
        })
    }
}

/// Check a tag: safe as a file stem, and never shadowing a managed Geo tag
/// (`geosite-*` / `geoip-*`) whose remote fallback definition would otherwise
/// silently replace it.
pub fn valid_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > 48 {
        return false;
    }
    if tag.starts_with('.') || tag.ends_with('.') {
        return false;
    }
    if !tag
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return false;
    }
    let lower = tag.to_ascii_lowercase();
    if lower == "geosite" || lower == "geoip" {
        return false;
    }
    if lower.starts_with("geosite-") || lower.starts_with("geoip-") {
        return false;
    }
    true
}

pub fn valid_url(url: &str) -> bool {
    if url.len() < 8 || url.len() > 2048 {
        return false;
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return false;
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    true
}

/// `binary` (.srs) or `source` (.json). Empty means auto-detect from the URL.
pub fn normalize_format(format: &str, url: &str) -> String {
    match format.trim().to_ascii_lowercase().as_str() {
        "binary" | "srs" => "binary".into(),
        "source" | "json" => "source".into(),
        _ => {
            let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
            if path.ends_with(".json") {
                "source".into()
            } else {
                "binary".into()
            }
        }
    }
}

fn clean_name(name: &str, tag: &str) -> String {
    let n = name.trim();
    if n.is_empty() {
        tag.trim().to_string()
    } else {
        n.chars().take(80).collect()
    }
}

/// Content check for a downloaded rule-set file. Binary rule-sets start with
/// the `SRS` magic; source rule-sets are JSON objects with a `rules` array.
pub fn validate_file(path: &Path, format: &str) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() == 0 || meta.len() > 128 * 1024 * 1024 {
        return false;
    }
    if format == "source" {
        let Ok(text) = std::fs::read_to_string(path) else {
            return false;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return false;
        };
        return v.get("rules").map(|r| r.is_array()).unwrap_or(false);
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::Read;
    let mut head = [0u8; 4];
    let n = f.read(&mut head).unwrap_or(0);
    n >= 3 && head.starts_with(b"SRS")
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Drop leftover `.dl-*` temp files from an interrupted download (process
/// killed, request timed out). They are invisible to the UI but waste disk.
fn cleanup_stale_temp(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with(".dl-") {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        let stale = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs() > 600)
            .unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Refresh every managed Geo rule-set and every enabled custom rule-set.
///
/// Files are only replaced when their content actually changed; when anything
/// changed the policy is recompiled and applied (restarting the kernel) so the
/// new rule-set data takes effect immediately. Returns a per-tag summary so
/// the UI can show what was updated, what was already current and what failed.
pub async fn refresh_all(state: &crate::state::AppState) -> Result<RefreshOutcome, String> {
    let store = state.rulesets.clone();
    let _guard = match store.refresh_lock.try_lock() {
        Ok(g) => g,
        Err(_) => return Err("已有规则集更新任务正在进行，请稍候".into()),
    };
    let mut outcome = RefreshOutcome::default();
    let mut changed = false;

    // 1) managed Geo rule-sets (downloaded through geo::install so the mirror
    //    chain and on-disk naming stay identical to the node/geo page).
    let root = state.geo.root();
    for (kind, name) in BUILTIN_RULESETS {
        let tag = format!("{kind}-{name}");
        let path = root.join(format!("{tag}.srs"));
        let before = std::fs::read(&path).ok();
        match state.geo.install(kind, name).await {
            Ok(_) => {
                let after = std::fs::read(&path).ok();
                if before.is_some() && before == after {
                    outcome.unchanged.push(tag);
                } else {
                    changed = true;
                    outcome.updated.push(tag);
                }
            }
            Err(e) => outcome.failed.push(FailedItem { tag, error: e }),
        }
    }

    // 2) custom rule-sets.
    let mut next = store.list();
    if !next.is_empty() {
        let _ = std::fs::create_dir_all(&store.dir);
        cleanup_stale_temp(&store.dir);
    }
    for item in next.iter_mut() {
        if !item.enabled {
            continue;
        }
        let target = store.path_for(item);
        let tmp = store
            .dir
            .join(format!(".dl-{}-{}", ids::short(8), Store::file_name(item)));
        let format = item.format.clone();
        let res = crate::download::fetch_first(&item.url, &tmp, |p| validate_file(p, &format)).await;
        let stamp = now_rfc3339();
        item.checked_at = stamp.clone();
        match res {
            Ok(via) => {
                let before = std::fs::read(&target).ok();
                let after = std::fs::read(&tmp).ok();
                let same = before.is_some() && before == after;
                if same {
                    let _ = std::fs::remove_file(&tmp);
                    outcome.unchanged.push(item.tag.clone());
                } else {
                    if target.exists() {
                        let _ = std::fs::remove_file(&target);
                    }
                    match std::fs::rename(&tmp, &target) {
                        Ok(()) => {
                            changed = true;
                            outcome.updated.push(item.tag.clone());
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&tmp);
                            let msg = format!("写入失败：{e}");
                            item.last_error = msg.clone();
                            outcome.failed.push(FailedItem {
                                tag: item.tag.clone(),
                                error: msg,
                            });
                            continue;
                        }
                    }
                }
                item.fetched_via = via;
                item.last_error.clear();
                if !same || item.updated_at.is_empty() {
                    item.updated_at = stamp;
                }
            }
            Err(e) => {
                item.last_error = e.clone();
                outcome.failed.push(FailedItem {
                    tag: item.tag.clone(),
                    error: e,
                });
            }
        }
    }
    // Merge refresh metadata into the *current* list instead of writing back
    // the snapshot taken above: the user may have saved / removed rule-sets
    // while this pass was downloading, and those edits must not be lost.
    let fetched: std::collections::HashMap<String, CustomRuleSet> =
        next.into_iter().map(|i| (i.id.clone(), i)).collect();
    let mut latest = store.list();
    for item in latest.iter_mut() {
        if let Some(updated) = fetched.get(&item.id) {
            if updated.tag == item.tag && updated.url == item.url && updated.format == item.format {
                item.checked_at = updated.checked_at.clone();
                item.updated_at = updated.updated_at.clone();
                item.fetched_via = updated.fetched_via.clone();
                item.last_error = updated.last_error.clone();
            }
        }
    }
    store.set_last_run(now_rfc3339());
    if let Err(e) = store.persist(&latest) {
        outcome.failed.push(FailedItem {
            tag: "保存".into(),
            error: e,
        });
    }
    *store.inner.write().unwrap_or_else(|p| p.into_inner()) = latest;

    // 3) apply when at least one file changed.
    if changed {
        let cfg = state.policy.get();
        let errors = crate::policy::validate(&cfg);
        if !errors.is_empty() {
            outcome.apply_error = Some(format!(
                "策略配置不合法，未应用：{}",
                errors
                    .iter()
                    .map(|e| e["message"].as_str().unwrap_or("配置错误").to_string())
                    .collect::<Vec<_>>()
                    .join("；")
            ));
        } else {
            let compiled = crate::policy::compile_with(&cfg, state.rule_sets());
            match serde_json::to_string_pretty(&compiled) {
                Ok(content) => match state
                    .lifecycle
                    .apply_and_restart(content, "更新规则集".into())
                {
                    Ok(task) => match wait_task(state, &task.id).await {
                        Ok(()) => outcome.applied = true,
                        Err(e) => outcome.apply_error = Some(e),
                    },
                    Err(e) => outcome.apply_error = Some(e.message),
                },
                Err(e) => outcome.apply_error = Some(format!("编译配置失败：{e}")),
            }
        }
    }
    Ok(outcome)
}

pub(crate) async fn wait_task(state: &crate::state::AppState, id: &str) -> Result<(), String> {
    use crate::task::Status;
    for _ in 0..150 {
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

/// True when the configured interval (`panel.rule_update_interval_hours`,
/// 0 = disabled) has elapsed since the last refresh recorded on disk. Using
/// the persisted timestamp (instead of an in-memory timer) means a panel
/// restart or a manual refresh does not restart / double the schedule.
fn update_due(store: &Store, hours: u32) -> bool {
    if hours == 0 {
        return false;
    }
    let Some(last) = store.last_run() else {
        return true;
    };
    let Ok(t) = chrono::DateTime::parse_from_rfc3339(&last) else {
        return true;
    };
    let elapsed = chrono::Utc::now().signed_duration_since(t.with_timezone(&chrono::Utc));
    elapsed.num_seconds() >= hours as i64 * 3600
}

/// Background scheduler: every minute, check whether the configured interval
/// has elapsed since the last pass and run [`refresh_all`] if so. A busy pass
/// (manual refresh in flight) leaves `last_run` untouched so the next tick
/// retries instead of skipping a whole interval.
pub fn spawn(state: crate::state::AppState) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let hours = state.panel.get().rule_update_interval_hours;
            if !update_due(&state.rulesets, hours) {
                continue;
            }
            match refresh_all(&state).await {
                Ok(o) => crate::logging::info(
                    "rule sets auto update",
                    json!({
                        "updated": o.updated,
                        "unchanged": o.unchanged.len(),
                        "failed": o.failed.iter().map(|f| format!("{}: {}", f.tag, f.error)).collect::<Vec<_>>(),
                        "applied": o.applied,
                        "apply_error": o.apply_error,
                    }),
                ),
                Err(e) => crate::logging::warn("rule sets auto update", json!({ "error": e })),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sb-rulesets-{tag}-{}", ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tag_and_url_validation() {
        assert!(valid_tag("my-rules.v2"));
        assert!(valid_tag("proxy_ads"));
        assert!(!valid_tag(""));
        assert!(!valid_tag("geosite-cn"));
        assert!(!valid_tag("geoip-cn"));
        assert!(!valid_tag("geoip"));
        assert!(!valid_tag(".hidden"));
        assert!(!valid_tag("has space"));
        assert!(!valid_tag("bad/slash"));
        assert!(!valid_tag(&"a".repeat(49)));
        assert!(valid_url("https://example.com/rules.srs"));
        assert!(valid_url("http://192.168.1.2/rules.json"));
        assert!(!valid_url("ftp://example.com/rules.srs"));
        assert!(!valid_url("https://example.com/a b.srs"));
        assert!(!valid_url("example.com/rules.srs"));
    }

    #[test]
    fn format_is_detected_from_url() {
        assert_eq!(normalize_format("", "https://x.test/a/b.srs"), "binary");
        assert_eq!(normalize_format("", "https://x.test/a/b.json?v=2"), "source");
        assert_eq!(normalize_format("source", "https://x.test/a.srs"), "source");
        assert_eq!(normalize_format("json", "https://x.test/a.srs"), "source");
        assert_eq!(normalize_format("srs", "https://x.test/a.json"), "binary");
        assert_eq!(normalize_format("weird", "https://x.test/a.json"), "source");
    }

    #[test]
    fn set_persists_validates_and_cleans_up_files() {
        let dir = temp_dir("set");
        let store = Store::open_at(dir.join("rulesets.json"), dir.clone());
        // Invalid entries are rejected as a whole.
        assert!(store
            .set(vec![RuleSetInput {
                id: String::new(),
                tag: "geosite-cn".into(),
                name: String::new(),
                url: "https://example.com/a.srs".into(),
                format: String::new(),
                enabled: true,
            }])
            .is_err());
        assert!(store
            .set(vec![
                RuleSetInput {
                    id: String::new(),
                    tag: "a".into(),
                    name: String::new(),
                    url: "https://example.com/a.srs".into(),
                    format: String::new(),
                    enabled: true,
                },
                RuleSetInput {
                    id: String::new(),
                    tag: "A".into(),
                    name: String::new(),
                    url: "https://example.com/b.srs".into(),
                    format: String::new(),
                    enabled: true,
                },
            ])
            .is_err());
        assert!(store
            .set(vec![RuleSetInput {
                id: String::new(),
                tag: "ok".into(),
                name: String::new(),
                url: "ftp://example.com/a.srs".into(),
                format: String::new(),
                enabled: true,
            }])
            .is_err());

        let saved = store
            .set(vec![
                RuleSetInput {
                    id: String::new(),
                    tag: "my-ads".into(),
                    name: "我的广告规则".into(),
                    url: "https://example.com/ads.srs".into(),
                    format: String::new(),
                    enabled: true,
                },
                RuleSetInput {
                    id: String::new(),
                    tag: "cn-extra".into(),
                    name: String::new(),
                    url: "https://example.com/extra.json".into(),
                    format: String::new(),
                    enabled: false,
                },
            ])
            .unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].format, "binary");
        assert_eq!(saved[1].format, "source");
        assert_eq!(saved[1].name, "cn-extra");

        // Reopening reads the same list back.
        let reopened = Store::open_at(dir.join("rulesets.json"), dir.clone());
        assert_eq!(reopened.list().len(), 2);
        assert_eq!(reopened.list()[0].name, "我的广告规则");

        // Removing an entry deletes its downloaded file.
        let file = dir.join("my-ads.srs");
        let mut srs = b"SRS\x01".to_vec();
        srs.extend(std::iter::repeat(0u8).take(128));
        std::fs::write(&file, &srs).unwrap();
        assert!(file.exists());
        reopened
            .set(vec![RuleSetInput {
                id: saved[1].id.clone(),
                tag: "cn-extra".into(),
                name: String::new(),
                url: "https://example.com/extra.json".into(),
                format: String::new(),
                enabled: false,
            }])
            .unwrap();
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_run_is_persisted_and_drives_schedule() {
        let dir = temp_dir("lastrun");
        let store = Store::open_at(dir.join("rulesets.json"), dir.clone());
        assert!(store.last_run().is_none());
        assert!(update_due(&store, 6), "never refreshed -> due");
        assert!(!update_due(&store, 0), "0 hours disables the schedule");
        store.set_last_run(now_rfc3339());
        assert!(!update_due(&store, 6), "just refreshed -> not due");
        let reopened = Store::open_at(dir.join("rulesets.json"), dir.clone());
        assert!(reopened.last_run().is_some(), "last_run survives restart");
        let old = (chrono::Utc::now() - chrono::Duration::hours(7)).to_rfc3339();
        reopened.set_last_run(old);
        assert!(update_due(&reopened, 6), "7h elapsed -> due for 6h interval");
        assert!(!update_due(&reopened, 12), "7h elapsed -> not due for 12h interval");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rule_sets_only_expose_enabled_and_valid_files() {
        let dir = temp_dir("rulesets");
        let store = Store::open_at(dir.join("rulesets.json"), dir.clone());
        let items = store
            .set(vec![
                RuleSetInput {
                    id: String::new(),
                    tag: "good-bin".into(),
                    name: String::new(),
                    url: "https://example.com/good.srs".into(),
                    format: "binary".into(),
                    enabled: true,
                },
                RuleSetInput {
                    id: String::new(),
                    tag: "good-src".into(),
                    name: String::new(),
                    url: "https://example.com/good.json".into(),
                    format: "source".into(),
                    enabled: true,
                },
                RuleSetInput {
                    id: String::new(),
                    tag: "disabled".into(),
                    name: String::new(),
                    url: "https://example.com/d.srs".into(),
                    format: "binary".into(),
                    enabled: false,
                },
                RuleSetInput {
                    id: String::new(),
                    tag: "missing".into(),
                    name: String::new(),
                    url: "https://example.com/m.srs".into(),
                    format: "binary".into(),
                    enabled: true,
                },
            ])
            .unwrap();
        assert_eq!(items.len(), 4);
        let mut srs = b"SRS\x01".to_vec();
        srs.extend(std::iter::repeat(0u8).take(128));
        std::fs::write(dir.join("good-bin.srs"), &srs).unwrap();
        std::fs::write(dir.join("disabled.srs"), &srs).unwrap();
        std::fs::write(dir.join("good-src.json"), r#"{"version":3,"rules":[{"domain_suffix":["example.com"]}]}"#).unwrap();
        // An HTML error page saved as .srs must be rejected.
        std::fs::write(dir.join("missing.srs"), "<html>404</html>").unwrap();

        let sets = store.rule_sets();
        assert_eq!(sets.len(), 2);
        let bin = sets.iter().find(|s| s["tag"] == "good-bin").unwrap();
        assert_eq!(bin["type"], "local");
        assert_eq!(bin["format"], "binary");
        assert_eq!(bin["path"], dir.join("good-bin.srs").display().to_string());
        let src = sets.iter().find(|s| s["tag"] == "good-src").unwrap();
        assert_eq!(src["format"], "source");

        let view = store.view();
        assert_eq!(view["items"].as_array().unwrap().len(), 4);
        let missing = view["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["tag"] == "missing")
            .unwrap();
        assert_eq!(missing["installed"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
