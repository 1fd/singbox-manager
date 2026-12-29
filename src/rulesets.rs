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

/// Default preset rule-sets (Loyalsoldier Surge rule-sets). Seeded once into
/// `data/rulesets.json` so they show up ready to reference from custom rules;
/// the UI offers the same list (`DEFAULT_RULESET_PRESETS` in
/// `client/src/api/simple.ts`) so a deleted preset can be added back.
/// Tags carry no vendor prefix: `proxy`, `icloud`, `gfw`, `telegram`.
pub const DEFAULT_RULESET_PRESETS: &[(&str, &str, &str)] = &[
    (
        "proxy",
        "代理域名列表（proxy）",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/proxy.txt",
    ),
    (
        "icloud",
        "iCloud 域名列表（icloud）",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/icloud.txt",
    ),
    (
        "gfw",
        "GFWList 域名列表（gfw）",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/gfw.txt",
    ),
    (
        "telegram",
        "Telegram 列表（telegramcidr）",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/telegramcidr.txt",
    ),
];

/// Tags earlier releases gave the same Loyalsoldier presets
/// (`loyalsoldier-proxy`, `loyalsoldier-icloud`, ...). Kept only for
/// [`repair_policy_references`]: custom rules still pointing at one of these
/// names are rewritten to the tag the matching rule-set now uses.
pub const LEGACY_RULESET_PRESETS: &[(&str, &str)] = &[
    (
        "loyalsoldier-proxy",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/proxy.txt",
    ),
    (
        "loyalsoldier-icloud",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/icloud.txt",
    ),
    (
        "loyalsoldier-gfw",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/gfw.txt",
    ),
    (
        "loyalsoldier-telegram",
        "https://raw.githubusercontent.com/Loyalsoldier/surge-rules/release/telegramcidr.txt",
    ),
];

/// Repair rule references left behind by renamed default presets.
///
/// Two cases are handled: rules pointing at an earlier preset tag
/// (`loyalsoldier-proxy`, ...) while the rule-set was renamed (e.g. to
/// `proxy`), and rules pointing at the current preset tag while an older
/// install still keeps the legacy tag. In both cases the reference is rewritten
/// to whatever tag the rule-set with the matching preset URL currently uses, so
/// the rules page and the rule-set list always show the same names.
pub fn repair_policy_references(state: &crate::state::AppState) {
    let items = state.rulesets.list();
    let mut renames: Vec<(String, String)> = Vec::new();
    let consider = |old_tag: &str, url: &str, renames: &mut Vec<(String, String)>| {
        if items.iter().any(|i| i.tag.eq_ignore_ascii_case(old_tag)) {
            return;
        }
        if let Some(cur) = items.iter().find(|i| i.url.trim() == url) {
            if !cur.tag.eq_ignore_ascii_case(old_tag)
                && !renames.iter().any(|(old, _)| old.eq_ignore_ascii_case(old_tag))
            {
                renames.push((old_tag.to_string(), cur.tag.clone()));
            }
        }
    };
    for (tag, _name, url) in DEFAULT_RULESET_PRESETS {
        consider(tag, url, &mut renames);
    }
    for (tag, url) in LEGACY_RULESET_PRESETS {
        consider(tag, url, &mut renames);
    }
    if renames.is_empty() {
        return;
    }
    match state.policy.mutate_unbacked(|cfg| {
        for (old, new) in &renames {
            crate::policy::rename_rule_set_references(cfg, old, new);
        }
        Ok(())
    }) {
        Ok(_) => crate::logging::info(
            "rule-set references migrated",
            json!({ "renames": renames }),
        ),
        Err(e) => crate::logging::warn(
            "rule-set reference migration failed",
            json!({ "error": e.message }),
        ),
    }
}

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
    /// True once the default presets were seeded into `items`, so deleting a
    /// preset later does not make it reappear on the next start.
    #[serde(default)]
    presets_seeded: bool,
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
        // Seed the default presets once (fresh install or first start after an
        // upgrade). The flag is persisted so removing one later sticks.
        let seeded_now = !persisted.presets_seeded;
        if seeded_now {
            for (tag, name, url) in DEFAULT_RULESET_PRESETS {
                if items
                    .iter()
                    .any(|i| i.tag.eq_ignore_ascii_case(tag) || i.url.trim() == *url)
                {
                    continue;
                }
                items.push(CustomRuleSet {
                    id: format!("rs_{}", ids::short(10)),
                    tag: (*tag).to_string(),
                    name: clean_name(name, tag),
                    url: (*url).to_string(),
                    format: normalize_format("surge", url),
                    enabled: true,
                    updated_at: String::new(),
                    checked_at: String::new(),
                    fetched_via: String::new(),
                    last_error: String::new(),
                });
            }
        }
        let store = Arc::new(Self {
            path,
            dir,
            inner: RwLock::new(items),
            refresh_lock: tokio::sync::Mutex::new(()),
            last_run: RwLock::new(last_run),
        });
        if seeded_now {
            let items = store.list();
            let _ = store.persist(&items);
        }
        store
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
            if matches!(item.format.as_str(), "source" | "surge") {
                "json"
            } else {
                "srs"
            }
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
            presets_seeded: true,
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
                    // Surge rule-sets are converted to source JSON on download.
                    "format": if i.format == "binary" { "binary" } else { "source" },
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

/// `binary` (.srs), `source` (.json) or `surge` (Surge RULE-SET / DOMAIN-SET
/// text, converted to a sing-box source rule-set after download). Empty means
/// auto-detect from the URL.
pub fn normalize_format(format: &str, url: &str) -> String {
    match format.trim().to_ascii_lowercase().as_str() {
        "binary" | "srs" => "binary".into(),
        "source" | "json" => "source".into(),
        "surge" | "ruleset" | "rule-set" | "domain-set" | "domainset" => "surge".into(),
        _ => {
            let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
            if path.ends_with(".json") {
                "source".into()
            } else if path.ends_with(".conf") || path.ends_with(".list") || path.ends_with(".txt") {
                // Surge RULE-SET / DOMAIN-SET files are plain text with these
                // extensions; sing-box cannot read them directly, so treat
                // them as Surge and convert on download.
                "surge".into()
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
/// the `SRS` magic; source rule-sets (including converted Surge files, which
/// are stored as source JSON) are JSON objects with a `rules` array.
pub fn validate_file(path: &Path, format: &str) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() == 0 || meta.len() > 128 * 1024 * 1024 {
        return false;
    }
    if format != "binary" {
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

/// Raw-download check for Surge text rule-sets: non-empty text with at least
/// one non-comment line, rejecting HTML error pages, binary `.srs` and JSON
/// (the caller converts the text into a sing-box source rule-set afterwards).
pub fn validate_surge_raw(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() == 0 || meta.len() > 64 * 1024 * 1024 {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let text = text.trim_start_matches('\u{feff}');
    if text.starts_with("SRS") {
        return false;
    }
    let head: String = text
        .trim_start()
        .chars()
        .take(256)
        .collect::<String>()
        .to_ascii_lowercase();
    if head.starts_with("<!doctype") || head.starts_with("<html") || head.starts_with('{') {
        return false;
    }
    text.lines().any(|l| {
        let l = l.trim();
        !l.is_empty() && !l.starts_with('#') && !l.starts_with("//") && !l.starts_with(';')
    })
}

/// Result of converting a Surge RULE-SET / DOMAIN-SET file into a sing-box
/// source rule-set (`{"version":2,"rules":[...]}`).
#[derive(Debug, Clone, Default)]
pub struct SurgeConverted {
    pub json: String,
    /// Number of unique match entries emitted.
    pub entries: usize,
    /// Lines that cannot be represented in a sing-box source rule-set
    /// (GEOIP, RULE-SET, FINAL, logical rules, USER-AGENT, ...).
    pub skipped: usize,
}

fn push_value(
    list: &mut Vec<String>,
    seen: &mut std::collections::HashSet<String>,
    raw: &str,
) -> bool {
    let v = raw.trim();
    if v.is_empty() {
        return false;
    }
    if seen.insert(v.to_ascii_lowercase()) {
        list.push(v.to_string());
        true
    } else {
        false
    }
}

fn valid_domain(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.len() > 253 || !s.contains('.') {
        return false;
    }
    if s.starts_with('.') || s.ends_with('.') || s.contains("..") {
        return false;
    }
    s.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Surge `DOMAIN-WILDCARD` (`*` any chars, `?` one char) → anchored regex.
fn wildcard_to_regex(pat: &str) -> Option<String> {
    let p = pat.trim();
    if p.is_empty() {
        return None;
    }
    let mut out = String::from("^");
    for c in p.to_ascii_lowercase().chars() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            c => {
                if "\\.^$|+()[]{}".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
    }
    out.push('$');
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn push_port(
    spec: &str,
    ports: &mut Vec<u32>,
    port_seen: &mut std::collections::HashSet<u32>,
    ranges: &mut Vec<String>,
    range_seen: &mut std::collections::HashSet<String>,
) -> bool {
    let s = spec.trim();
    if let Some((a, b)) = s.split_once('-').or_else(|| s.split_once(':')) {
        if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
            if a <= b && b <= 65535 {
                let r = format!("{a}:{b}");
                if range_seen.insert(r.clone()) {
                    ranges.push(r);
                }
                return true;
            }
        }
        return false;
    }
    match s.parse::<u32>() {
        Ok(p) if p <= 65535 => {
            if port_seen.insert(p) {
                ports.push(p);
            }
            true
        }
        _ => false,
    }
}

/// Convert Surge RULE-SET (e.g. `DOMAIN-SUFFIX,example.com,PROXY`) and
/// DOMAIN-SET (one domain per line, leading `.` / `*.` = suffix) text into a
/// sing-box source rule-set JSON document.
///
/// Supported: DOMAIN, DOMAIN-SUFFIX, DOMAIN-KEYWORD, DOMAIN-WILDCARD,
/// DOMAIN-REGEX, IP-CIDR / IP-CIDR6, SRC-IP-CIDR, DEST-PORT, SRC-PORT,
/// PROCESS-NAME and DOMAIN-SET lines. Lines that sing-box source rule-sets
/// cannot express (GEOIP, RULE-SET, FINAL, logical AND/OR/NOT, USER-AGENT,
/// PROTOCOL, IP-ASN, ...) are skipped and counted in `skipped`.
pub fn convert_surge(text: &str) -> Result<SurgeConverted, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut domain: Vec<String> = Vec::new();
    let mut domain_suffix: Vec<String> = Vec::new();
    let mut domain_keyword: Vec<String> = Vec::new();
    let mut domain_regex: Vec<String> = Vec::new();
    let mut ip_cidr: Vec<String> = Vec::new();
    let mut source_ip_cidr: Vec<String> = Vec::new();
    let mut port: Vec<u32> = Vec::new();
    let mut port_range: Vec<String> = Vec::new();
    let mut source_port: Vec<u32> = Vec::new();
    let mut source_port_range: Vec<String> = Vec::new();
    let mut process_name: Vec<String> = Vec::new();

    let mut seen_d = std::collections::HashSet::new();
    let mut seen_ds = std::collections::HashSet::new();
    let mut seen_dk = std::collections::HashSet::new();
    let mut seen_dr = std::collections::HashSet::new();
    let mut seen_ip = std::collections::HashSet::new();
    let mut seen_sip = std::collections::HashSet::new();
    let mut seen_p = std::collections::HashSet::new();
    let mut seen_pr = std::collections::HashSet::new();
    let mut seen_sp = std::collections::HashSet::new();
    let mut seen_spr = std::collections::HashSet::new();
    let mut seen_pn = std::collections::HashSet::new();
    let mut skipped = 0usize;

    for raw in text.lines() {
        let mut line = raw.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || line.starts_with("//")
        {
            continue;
        }
        // Strip trailing comments introduced by whitespace + `#` or `//`.
        if let Some(i) = line.find(" #") {
            line = line[..i].trim();
        }
        if let Some(i) = line.find(" //") {
            line = line[..i].trim();
        }
        if line.is_empty() {
            continue;
        }

        if line.contains(',') {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            let kind = parts[0].to_ascii_uppercase();
            let val = parts.get(1).copied().unwrap_or("");
            match kind.as_str() {
                "DOMAIN" => {
                    if !push_value(&mut domain, &mut seen_d, val) && val.is_empty() {
                        skipped += 1;
                    }
                }
                "DOMAIN-SUFFIX" => {
                    if !push_value(&mut domain_suffix, &mut seen_ds, val) && val.is_empty() {
                        skipped += 1;
                    }
                }
                "DOMAIN-KEYWORD" => {
                    if !push_value(&mut domain_keyword, &mut seen_dk, val) && val.is_empty() {
                        skipped += 1;
                    }
                }
                "DOMAIN-WILDCARD" => match wildcard_to_regex(val) {
                    Some(rx) => {
                        push_value(&mut domain_regex, &mut seen_dr, &rx);
                    }
                    None => skipped += 1,
                },
                "DOMAIN-REGEX" => {
                    if val.is_empty() {
                        skipped += 1;
                    } else {
                        push_value(&mut domain_regex, &mut seen_dr, val);
                    }
                }
                "IP-CIDR" | "IP-CIDR6" => {
                    if val.contains('/') {
                        push_value(&mut ip_cidr, &mut seen_ip, val);
                    } else {
                        skipped += 1;
                    }
                }
                "SRC-IP-CIDR" => {
                    if val.contains('/') {
                        push_value(&mut source_ip_cidr, &mut seen_sip, val);
                    } else {
                        skipped += 1;
                    }
                }
                "DEST-PORT" => {
                    if !push_port(
                        val,
                        &mut port,
                        &mut seen_p,
                        &mut port_range,
                        &mut seen_pr,
                    ) {
                        skipped += 1;
                    }
                }
                "SRC-PORT" => {
                    if !push_port(
                        val,
                        &mut source_port,
                        &mut seen_sp,
                        &mut source_port_range,
                        &mut seen_spr,
                    ) {
                        skipped += 1;
                    }
                }
                "PROCESS-NAME" => {
                    if !push_value(&mut process_name, &mut seen_pn, val) && val.is_empty() {
                        skipped += 1;
                    }
                }
                // GEOIP / RULE-SET / FINAL / AND / OR / NOT / USER-AGENT /
                // PROTOCOL / IP-ASN ... cannot live inside a source rule-set.
                _ => skipped += 1,
            }
        } else {
            // DOMAIN-SET: one domain per line.
            if let Some(rest) = line.strip_prefix('.') {
                if valid_domain(rest) {
                    push_value(&mut domain_suffix, &mut seen_ds, rest);
                } else {
                    skipped += 1;
                }
            } else if let Some(rest) = line
                .strip_prefix("*.")
                .or_else(|| line.strip_prefix("+."))
            {
                if valid_domain(rest) {
                    push_value(&mut domain_suffix, &mut seen_ds, rest);
                } else {
                    skipped += 1;
                }
            } else if valid_domain(line) {
                push_value(&mut domain, &mut seen_d, line);
            } else {
                skipped += 1;
            }
        }
    }

    let entries = domain.len()
        + domain_suffix.len()
        + domain_keyword.len()
        + domain_regex.len()
        + ip_cidr.len()
        + source_ip_cidr.len()
        + port.len()
        + port_range.len()
        + source_port.len()
        + source_port_range.len()
        + process_name.len();
    if entries == 0 {
        return Err(format!(
            "未从 Surge 规则集中识别到可用规则（跳过 {skipped} 行）"
        ));
    }

    let mut rules: Vec<Value> = Vec::new();
    if !domain.is_empty() {
        rules.push(json!({ "domain": domain }));
    }
    if !domain_suffix.is_empty() {
        rules.push(json!({ "domain_suffix": domain_suffix }));
    }
    if !domain_keyword.is_empty() {
        rules.push(json!({ "domain_keyword": domain_keyword }));
    }
    if !domain_regex.is_empty() {
        rules.push(json!({ "domain_regex": domain_regex }));
    }
    if !ip_cidr.is_empty() {
        rules.push(json!({ "ip_cidr": ip_cidr }));
    }
    if !source_ip_cidr.is_empty() {
        rules.push(json!({ "source_ip_cidr": source_ip_cidr }));
    }
    if !port.is_empty() {
        rules.push(json!({ "port": port }));
    }
    if !port_range.is_empty() {
        rules.push(json!({ "port_range": port_range }));
    }
    if !source_port.is_empty() {
        rules.push(json!({ "source_port": source_port }));
    }
    if !source_port_range.is_empty() {
        rules.push(json!({ "source_port_range": source_port_range }));
    }
    if !process_name.is_empty() {
        rules.push(json!({ "process_name": process_name }));
    }
    let doc = json!({ "version": 2, "rules": rules });
    let json = serde_json::to_string_pretty(&doc).map_err(|e| format!("序列化规则集失败：{e}"))?;
    Ok(SurgeConverted {
        json: format!("{json}\n"),
        entries,
        skipped,
    })
}

/// Read a downloaded Surge text file, convert it and overwrite the file with
/// the sing-box source JSON so the usual `source` validation and config
/// compilation work unchanged.
fn convert_surge_file(path: &Path) -> Result<SurgeConverted, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取下载文件失败：{e}"))?;
    let conv = convert_surge(&text)?;
    std::fs::write(path, conv.json.as_bytes()).map_err(|e| format!("写入转换结果失败：{e}"))?;
    Ok(conv)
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
        let res = if format == "surge" {
            crate::download::fetch_first(&item.url, &tmp, validate_surge_raw).await
        } else {
            crate::download::fetch_first(&item.url, &tmp, |p| validate_file(p, &format)).await
        };
        // Surge RULE-SET / DOMAIN-SET arrive as text; convert them to a
        // sing-box source rule-set in place before the usual diff/rename.
        let res = match res {
            Ok(via) if format == "surge" => match convert_surge_file(&tmp) {
                Ok(conv) => {
                    if conv.skipped > 0 {
                        crate::logging::info(
                            "surge rule-set converted",
                            json!({
                                "tag": item.tag,
                                "entries": conv.entries,
                                "skipped": conv.skipped,
                            }),
                        );
                    }
                    Ok(via)
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(e)
                }
            },
            other => other,
        };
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
        // Surge rule-set URLs / explicit format.
        assert_eq!(normalize_format("", "https://x.test/a.list"), "surge");
        assert_eq!(normalize_format("", "https://x.test/a.conf?raw=1"), "surge");
        assert_eq!(normalize_format("", "https://x.test/a.txt"), "surge");
        assert_eq!(normalize_format("surge", "https://x.test/a.srs"), "surge");
        assert_eq!(normalize_format("RULE-SET", "https://x.test/a"), "surge");
        assert_eq!(normalize_format("domain-set", "https://x.test/a"), "surge");
    }

    #[test]
    fn surge_rule_set_converts_to_source_json() {
        let text = "# Surge RULE-SET sample\n\
// another comment style\n\
DOMAIN,exact.example.com\n\
DOMAIN-SUFFIX,google.com,PROXY\n\
DOMAIN-SUFFIX,google.com\n\
DOMAIN-KEYWORD,doubleclick\n\
DOMAIN-WILDCARD,*.tracker.example.com\n\
DOMAIN-REGEX,^ad[0-9]+\\.example\\.net$\n\
IP-CIDR,10.0.0.0/8,no-resolve\n\
IP-CIDR6,2001:db8::/32,no-resolve\n\
SRC-IP-CIDR,192.168.1.0/24\n\
DEST-PORT,443\n\
DEST-PORT,8000-8100\n\
SRC-PORT,5353\n\
PROCESS-NAME,Telegram\n\
GEOIP,CN\n\
FINAL,PROXY\n\
AND,((DOMAIN,a.com),(DEST-PORT,443)),PROXY\n\
USER-AGENT,MicroMessenger*\n";
        let conv = convert_surge(text).unwrap();
        assert_eq!(conv.entries, 12);
        assert_eq!(conv.skipped, 4);
        let v: Value = serde_json::from_str(&conv.json).unwrap();
        assert_eq!(v["version"], 2);
        let rules = v["rules"].as_array().unwrap();
        let field = |name: &str| -> Value {
            rules
                .iter()
                .find(|r| r.get(name).is_some())
                .map(|r| r[name].clone())
                .unwrap_or(Value::Null)
        };
        assert_eq!(field("domain"), json!(["exact.example.com"]));
        assert_eq!(field("domain_suffix"), json!(["google.com"]));
        assert_eq!(field("domain_keyword"), json!(["doubleclick"]));
        assert_eq!(
            field("domain_regex"),
            json!(["^.*\\.tracker\\.example\\.com$", "^ad[0-9]+\\.example\\.net$"])
        );
        assert_eq!(field("ip_cidr"), json!(["10.0.0.0/8", "2001:db8::/32"]));
        assert_eq!(field("source_ip_cidr"), json!(["192.168.1.0/24"]));
        assert_eq!(field("port"), json!([443]));
        assert_eq!(field("port_range"), json!(["8000:8100"]));
        assert_eq!(field("source_port"), json!([5353]));
        assert_eq!(field("process_name"), json!(["Telegram"]));
    }

    #[test]
    fn surge_domain_set_converts_to_source_json() {
        let text = "\u{feff}# ads domain set\n\
ads.example.com\n\
.example.org\n\
*.tracker.net\n\
+.clash-style.com\n\
bad domain here\n\
// comment\n";
        let conv = convert_surge(text).unwrap();
        assert_eq!(conv.entries, 4);
        assert_eq!(conv.skipped, 1);
        let v: Value = serde_json::from_str(&conv.json).unwrap();
        let rules = v["rules"].as_array().unwrap();
        let field = |name: &str| -> Value {
            rules
                .iter()
                .find(|r| r.get(name).is_some())
                .map(|r| r[name].clone())
                .unwrap_or(Value::Null)
        };
        assert_eq!(field("domain"), json!(["ads.example.com"]));
        assert_eq!(
            field("domain_suffix"),
            json!(["example.org", "tracker.net", "clash-style.com"])
        );
    }

    #[test]
    fn surge_conversion_rejects_garbage() {
        assert!(convert_surge("").is_err());
        assert!(convert_surge("# only comments\n// nothing\n").is_err());
        assert!(convert_surge("GEOIP,CN\nFINAL,PROXY\n").is_err());
    }

    #[test]
    fn surge_raw_validation_rejects_html_srs_and_json() {
        let dir = temp_dir("surge-raw");
        let p = dir.join("x.list");
        std::fs::write(&p, "<html><body>404</body></html>").unwrap();
        assert!(!validate_surge_raw(&p));
        std::fs::write(&p, "{\"version\":2,\"rules\":[]}").unwrap();
        assert!(!validate_surge_raw(&p));
        let mut srs = b"SRS\x01".to_vec();
        srs.extend(std::iter::repeat(0u8).take(32));
        std::fs::write(&p, &srs).unwrap();
        assert!(!validate_surge_raw(&p));
        std::fs::write(&p, "# comment\nDOMAIN-SUFFIX,example.com\n").unwrap();
        assert!(validate_surge_raw(&p));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn surge_rule_sets_emit_source_format_with_json_path() {
        let dir = temp_dir("surge-set");
        let store = Store::open_at(dir.join("rulesets.json"), dir.clone());
        store
            .set(vec![RuleSetInput {
                id: String::new(),
                tag: "surge-ads".into(),
                name: String::new(),
                url: "https://example.com/ads.list".into(),
                format: "surge".into(),
                enabled: true,
            }])
            .unwrap();
        let conv = convert_surge("DOMAIN-SUFFIX,ads.example.com\n").unwrap();
        std::fs::write(dir.join("surge-ads.json"), &conv.json).unwrap();
        let sets = store.rule_sets();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0]["format"], "source");
        assert_eq!(sets[0]["path"], dir.join("surge-ads.json").display().to_string());
        assert!(validate_file(&dir.join("surge-ads.json"), "surge"));
        let _ = std::fs::remove_dir_all(&dir);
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
