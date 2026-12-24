//! Login-page wallpaper preferences, local background pool and Bing daily
//! wallpapers.
//!
//! The login page is shown before authentication, so its config and image
//! endpoints are public. Preferences live in `data/wallpaper.json`; user
//! backgrounds can be dropped into `data/backgrounds/`; Bing wallpapers are
//! fetched through `curl` (the panel has no TLS HTTP client dependency) and
//! cached under `data/wallpapers-bing.json` + `data/wallpapers/`.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// `(key, label, desc)` — kept in sync with the settings page.
pub const MODES: &[(&str, &str, &str)] = &[
    ("random", "本地随机", "每次打开登录页随机显示一张本地背景"),
    ("fixed", "固定背景", "固定显示选中的本地背景"),
    ("bing", "Bing 壁纸", "打开登录页时获取 Bing 每日壁纸，点「换一张」切换下一张"),
    ("gradient", "纯色渐变", "不加载图片，仅使用内置渐变背景"),
];

/// Built-in local wallpapers bundled into `web/dist/wallpapers/`.
pub const BUILTIN: &[(&str, &str)] = &[
    ("local-1.svg", "远山晨雾"),
    ("local-2.svg", "暮色海岸"),
    ("local-3.svg", "极光夜空"),
    ("local-4.svg", "青黛山峦"),
    ("local-5.svg", "暖阳沙丘"),
    ("local-6.svg", "星夜湖面"),
];

const BING_API: &str = "https://cn.bing.com/HPImageArchive.aspx?format=js&idx=0&n=8&mkt=zh-CN";
/// How long a fetched Bing list is considered fresh.
const BING_TTL_SECS: i64 = 6 * 3600;
/// Explicit refreshes inside this window reuse the cache (avoids hammering Bing).
const BING_MIN_REFRESH_SECS: i64 = 60;
const MAX_USER_FILES: usize = 100;
const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "svg"];

fn default_mode() -> String {
    "random".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub fixed: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: default_mode(),
            fixed: String::new(),
        }
    }
}

impl Settings {
    fn normalized(mut self) -> Self {
        self.mode = self.mode.trim().to_string();
        if !MODES.iter().any(|(key, _, _)| *key == self.mode) {
            self.mode = default_mode();
        }
        self.fixed = self.fixed.trim().to_string();
        self
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalItem {
    pub id: String,
    pub url: String,
    pub title: String,
    pub builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BingItem {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub fallback: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub copyright: String,
    #[serde(default)]
    pub date: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct BingCache {
    #[serde(default)]
    fetched_at: i64,
    #[serde(default)]
    items: Vec<BingItem>,
}

pub struct Store {
    data_dir: PathBuf,
    path: PathBuf,
    bing_path: PathBuf,
    image_dir: PathBuf,
    settings: RwLock<Settings>,
    bing: tokio::sync::Mutex<BingCache>,
}

impl Store {
    /// Reads `data/wallpaper.json` and the Bing list cache; a missing or
    /// corrupt file falls back to defaults instead of failing startup.
    pub fn open(dir: &Path) -> Arc<Self> {
        let path = dir.join("wallpaper.json");
        let settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default()
            .normalized();
        let bing_path = dir.join("wallpapers-bing.json");
        let bing = std::fs::read_to_string(&bing_path)
            .ok()
            .and_then(|s| serde_json::from_str::<BingCache>(&s).ok())
            .unwrap_or_default();
        Arc::new(Self {
            data_dir: dir.to_path_buf(),
            path,
            bing_path,
            image_dir: dir.join("wallpapers"),
            settings: RwLock::new(settings),
            bing: tokio::sync::Mutex::new(bing),
        })
    }

    pub fn get(&self) -> Settings {
        self.settings
            .read()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn set(&self, mode: &str, fixed: &str) -> Result<Settings, String> {
        let mode = mode.trim();
        if !MODES.iter().any(|(key, _, _)| *key == mode) {
            return Err(format!("未知的背景模式：{mode}"));
        }
        let local = self.local_items();
        let mut fixed = fixed.trim().to_string();
        if mode == "fixed" {
            if fixed.is_empty() {
                fixed = local
                    .first()
                    .map(|i| i.id.clone())
                    .ok_or_else(|| "没有可用的本地背景".to_string())?;
            }
            if !local.iter().any(|i| i.id == fixed) {
                return Err("选择的本地背景不存在".into());
            }
        } else if !fixed.is_empty() && !local.iter().any(|i| i.id == fixed) {
            fixed.clear();
        }
        let next = Settings {
            mode: mode.to_string(),
            fixed,
        };
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
        }
        let body = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        crate::platform::atomic_write(&self.path, &body).map_err(|e| format!("写入失败: {e}"))?;
        if let Ok(mut w) = self.settings.write() {
            *w = next.clone();
        }
        Ok(next)
    }

    /// Built-in wallpapers first, then images the user dropped into
    /// `data/backgrounds/` (sorted by file name).
    pub fn local_items(&self) -> Vec<LocalItem> {
        let mut items: Vec<LocalItem> = BUILTIN
            .iter()
            .map(|(file, title)| LocalItem {
                id: (*file).to_string(),
                url: format!("/wallpapers/{file}"),
                title: (*title).to_string(),
                builtin: true,
            })
            .collect();
        let dir = self.data_dir.join("backgrounds");
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return items;
        };
        let mut files: Vec<(String, String)> = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !is_user_image_name(&name) {
                continue;
            }
            let title = Path::new(&name)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&name)
                .to_string();
            files.push((name, title));
        }
        files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        for (name, title) in files.into_iter().take(MAX_USER_FILES) {
            items.push(LocalItem {
                id: format!("file:{name}"),
                url: format!("/api/v1/wallpaper/local/{}", encode_segment(&name)),
                title,
                builtin: false,
            });
        }
        items
    }

    /// Resolve a user background file name to a path + content type.
    pub fn user_file(&self, name: &str) -> Option<(PathBuf, &'static str)> {
        if !is_user_image_name(name) {
            return None;
        }
        let path = self.data_dir.join("backgrounds").join(name);
        if !path.is_file() {
            return None;
        }
        Some((path, mime_for(name)))
    }

    pub fn view(&self) -> Value {
        let s = self.get();
        let local = self.local_items();
        json!({
            "mode": s.mode,
            "fixed": s.fixed,
            "local": local,
            "modes": MODES
                .iter()
                .map(|(key, label, desc)| json!({ "key": key, "label": label, "desc": desc }))
                .collect::<Vec<_>>(),
        })
    }

    /// Bing daily wallpaper list (`cn.bing.com` 8-day archive). Serves the
    /// on-disk cache when fresh; on network failure keeps returning the stale
    /// cache with an `error` note so the login page still has wallpapers.
    pub async fn bing_list(&self, refresh: bool) -> Value {
        let mut cache = self.bing.lock().await;
        let now = now_secs();
        let age = now.saturating_sub(cache.fetched_at);
        let fresh = !cache.items.is_empty()
            && cache.fetched_at > 0
            && age < BING_TTL_SECS
            && (!refresh || age < BING_MIN_REFRESH_SECS);
        let mut error: Option<String> = None;
        if !fresh {
            match fetch_bing().await {
                Ok(items) if !items.is_empty() => {
                    cache.items = items;
                    cache.fetched_at = now;
                    self.save_bing(&cache);
                }
                Ok(_) => error = Some("Bing 未返回壁纸".into()),
                Err(e) => error = Some(e),
            }
        }
        let stale = error.is_some() && !cache.items.is_empty();
        let items: Vec<Value> = cache
            .items
            .iter()
            .map(|i| {
                json!({
                    "id": i.id,
                    "url": i.url,
                    "src": format!("/api/v1/wallpaper/bing/image/{}", i.id),
                    "fallback": i.fallback,
                    "title": i.title,
                    "copyright": i.copyright,
                    "date": i.date,
                })
            })
            .collect();
        json!({
            "items": items,
            "fetched_at": cache.fetched_at,
            "stale": stale,
            "error": error,
        })
    }

    /// Download (or serve from disk cache) one Bing wallpaper image.
    pub async fn bing_image(&self, id: &str) -> Result<(Vec<u8>, &'static str), String> {
        if id.is_empty()
            || id.len() > 80
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err("无效的壁纸编号".into());
        }
        let path = self.image_dir.join(format!("bing-{id}.jpg"));
        if let Ok(bytes) = tokio::fs::read(&path).await {
            if bytes.len() > 1024 {
                return Ok((bytes, "image/jpeg"));
            }
        }
        // Make sure the list is loaded so we know where to download from.
        let _ = self.bing_list(false).await;
        let item = {
            let cache = self.bing.lock().await;
            cache.items.iter().find(|i| i.id == id).cloned()
        };
        let Some(item) = item else {
            return Err("壁纸不存在或列表已更新".into());
        };
        for url in [item.url.as_str(), item.fallback.as_str()] {
            if url.is_empty() {
                continue;
            }
            if let Ok(bytes) = download_image(url).await {
                if tokio::fs::create_dir_all(&self.image_dir).await.is_ok() {
                    let tmp = self
                        .image_dir
                        .join(format!("bing-{id}.jpg.tmp-{}", crate::ids::simple()));
                    if tokio::fs::write(&tmp, &bytes).await.is_ok() {
                        let _ = tokio::fs::rename(&tmp, &path).await;
                    }
                }
                return Ok((bytes, "image/jpeg"));
            }
        }
        Err("下载 Bing 壁纸失败，请检查网络或稍后重试".into())
    }

    fn save_bing(&self, cache: &BingCache) {
        if let Ok(body) = serde_json::to_string_pretty(cache) {
            let _ = crate::platform::atomic_write(&self.bing_path, &body);
        }
    }
}

async fn fetch_bing() -> Result<Vec<BingItem>, String> {
    let out = tokio::process::Command::new("curl")
        .args([
            "-4",
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/json",
            BING_API,
        ])
        .output()
        .await
        .map_err(|e| format!("无法调用 curl：{e}"))?;
    if !out.status.success() {
        return Err("无法连接 Bing 壁纸接口".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let items = parse_bing(&text);
    if items.is_empty() {
        return Err("Bing 壁纸接口返回为空".into());
    }
    Ok(items)
}

async fn download_image(url: &str) -> Result<Vec<u8>, String> {
    let out = tokio::process::Command::new("curl")
        .args([
            "-4",
            "-fsSL",
            "--max-time",
            "12",
            "-A",
            "Mozilla/5.0 (compatible; singbox-manager wallpaper)",
            url,
        ])
        .output()
        .await
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err("curl failed".into());
    }
    if out.stdout.len() < 1024 {
        return Err("empty image".into());
    }
    Ok(out.stdout)
}

fn parse_bing(text: &str) -> Vec<BingItem> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(arr) = v.get("images").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<BingItem> = Vec::new();
    for img in arr {
        let Some(base) = img.get("urlbase").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !base.starts_with("/th?id=") || base.len() > 256 {
            continue;
        }
        let hsh = img.get("hsh").and_then(Value::as_str).unwrap_or("");
        let date = img.get("startdate").and_then(Value::as_str).unwrap_or("");
        let raw_id = if !hsh.is_empty() {
            hsh.to_string()
        } else {
            format!("bing-{date}")
        };
        let id: String = raw_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .take(64)
            .collect();
        if id.is_empty() || out.iter().any(|i| i.id == id) {
            continue;
        }
        let title = img
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Bing 每日壁纸")
            .trim()
            .to_string();
        let copyright = img
            .get("copyright")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        out.push(BingItem {
            url: format!("https://cn.bing.com{base}_1920x1080.jpg"),
            fallback: format!("https://www.bing.com{base}_1920x1080.jpg"),
            id,
            title,
            copyright,
            date: date.to_string(),
        });
        if out.len() >= 8 {
            break;
        }
    }
    out
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_user_image_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 120 || name.starts_with('.') {
        return false;
    }
    if name.chars().any(|c| matches!(c, '/' | '\\' | '\0')) {
        return false;
    }
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    IMAGE_EXTS.contains(&ext.as_str())
}

fn mime_for(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "image/jpeg",
    }
}

/// Percent-encode a path segment (user file names may contain spaces/CJK).
fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sb-wallpaper-{tag}-{}", crate::ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_to_local_random() {
        let dir = temp_dir("default");
        let store = Store::open(&dir);
        let s = store.get();
        assert_eq!(s.mode, "random");
        assert!(s.fixed.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_validates_mode_and_fixed() {
        let dir = temp_dir("set");
        let store = Store::open(&dir);
        assert!(store.set("nope", "").is_err());
        assert!(store.set("fixed", "missing.svg").is_err());
        let s = store.set("fixed", "local-2.svg").unwrap();
        assert_eq!(s.mode, "fixed");
        assert_eq!(s.fixed, "local-2.svg");
        let s = store.set("bing", "local-2.svg").unwrap();
        assert_eq!(s.mode, "bing");
        // Fixed background survives a round-trip through disk.
        let reopened = Store::open(&dir);
        assert_eq!(reopened.get().mode, "bing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_user_backgrounds() {
        let dir = temp_dir("user");
        std::fs::create_dir_all(dir.join("backgrounds")).unwrap();
        std::fs::write(dir.join("backgrounds").join("my photo.jpg"), b"x").unwrap();
        std::fs::write(dir.join("backgrounds").join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.join("backgrounds").join("..evil.png"), b"x").unwrap();
        let store = Store::open(&dir);
        let items = store.local_items();
        assert!(items.iter().any(|i| i.id == "file:my photo.jpg" && i.url.contains("my%20photo.jpg")));
        assert!(!items.iter().any(|i| i.title.contains("notes")));
        assert!(!items.iter().any(|i| i.title.contains("evil")));
        assert!(store.user_file("my photo.jpg").is_some());
        assert!(store.user_file("../wallpaper.json").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_bing_archive() {
        let sample = r#"{"images":[
            {"urlbase":"/th?id=OHR.One_ZH-CN1","title":"标题一","copyright":"版权一","hsh":"abc123","startdate":"20261220"},
            {"urlbase":"http://evil/x","title":"bad","hsh":"zzz"},
            {"urlbase":"/th?id=OHR.Two_ZH-CN2","title":"标题二","hsh":"def456","startdate":"20261219"}
        ]}"#;
        let items = parse_bing(sample);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "abc123");
        assert_eq!(items[0].url, "https://cn.bing.com/th?id=OHR.One_ZH-CN1_1920x1080.jpg");
        assert_eq!(items[0].fallback, "https://www.bing.com/th?id=OHR.One_ZH-CN1_1920x1080.jpg");
        assert_eq!(items[1].id, "def456");
    }
}
