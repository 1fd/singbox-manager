//! Managed GeoIP / GeoSite assets.
//!
//! Two flavours are supported:
//! - `geoip.db` / `geosite.db`: the complete databases published by
//!   `SagerNet/sing-geoip` and `SagerNet/sing-geosite`. They are kept for
//!   compatibility and for rules that reference the whole database.
//! - `geoip-<category>.srs` / `geosite-<category>.srs`: per-category binary
//!   rule-sets from the `rule-set` branch. These are the ones automatically
//!   registered as `route.rule_set`, so a rule can reference `geosite-cn`
//!   without matching the entire database.
use crate::config::Config;
use crate::ids;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const DB_GEOIP_URL: &str =
    "https://github.com/SagerNet/sing-geoip/releases/latest/download/geoip.db";
pub const DB_GEOSITE_URL: &str =
    "https://github.com/SagerNet/sing-geosite/releases/latest/download/geosite.db";
const SRS_BASE: &str = "https://github.com/SagerNet/sing-{kind}/raw/rule-set/{kind}-{name}.srs";

pub struct Manager {
    cfg: Config,
}

impl Manager {
    pub fn new(cfg: &Config) -> Arc<Self> {
        Arc::new(Self { cfg: cfg.clone() })
    }

    /// In mock mode everything lands in `data/mockfs/...` so the host is never
    /// touched; the path shape mirrors the real one.
    pub fn root(&self) -> PathBuf {
        if self.cfg.is_real() {
            PathBuf::from(&self.cfg.geo_dir)
        } else {
            self.cfg
                .data_dir
                .join("mockfs")
                .join(self.cfg.geo_dir.trim_start_matches(['/', '\\']))
        }
    }

    pub fn dir(&self) -> String {
        self.root().display().to_string()
    }

    fn asset(&self, kind: &str, name: &str) -> Option<Value> {
        let root = self.root();
        let (file, is_srs) = if name == kind || name.is_empty() {
            (format!("{kind}.db"), false)
        } else {
            (format!("{kind}-{name}.srs"), true)
        };
        let path = root.join(&file);
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
        Some(json!({
            "kind": kind,
            "name": if is_srs { name.to_string() } else { kind.to_string() },
            "file": file,
            "path": path.display().to_string(),
            "size": meta.len(),
            "format": if is_srs { "srs" } else { "db" },
            "rule_set_tag": if is_srs { Some(format!("{kind}-{name}")) } else { None },
            "modified": modified,
            "valid": validate(&path, is_srs),
        }))
    }

    pub fn list(&self) -> Vec<Value> {
        let root = self.root();
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in entries.flatten() {
            let file = e.file_name().to_string_lossy().to_string();
            if let Some(kind) = file.strip_suffix(".db") {
                if matches!(kind, "geoip" | "geosite") {
                    if let Some(v) = self.asset(kind, kind) {
                        out.push(v);
                    }
                }
            } else if let Some(stem) = file.strip_suffix(".srs") {
                if let Some((kind, category)) = stem.split_once('-') {
                    if matches!(kind, "geoip" | "geosite") {
                        if let Some(v) = self.asset(kind, category) {
                            out.push(v);
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            a["kind"]
                .as_str()
                .cmp(&b["kind"].as_str())
                .then(a["file"].as_str().cmp(&b["file"].as_str()))
        });
        out
    }

    pub fn status(&self) -> Value {
        let assets = self.list();
        json!({
            "dir": self.dir(),
            "mock": !self.cfg.is_real(),
            "assets": assets,
            "rule_sets": self.rule_sets(),
            "defaults": {
                "geoip": DB_GEOIP_URL,
                "geosite": DB_GEOSITE_URL,
            }
        })
    }

    /// `route.rule_set` entries for every installed per-category asset.
    pub fn rule_sets(&self) -> Vec<Value> {
        self.list()
            .into_iter()
            .filter(|a| a["format"] == "srs" && a["valid"] == true)
            .map(|a| srs_rule_set(&a))
            .collect()
    }

    /// Downloads an asset. `name` empty or equal to `kind` installs the full
    /// database; any other value installs that category as `.srs`.
    pub async fn install(&self, kind: &str, name: &str) -> Result<Value, String> {
        if !matches!(kind, "geoip" | "geosite") {
            return Err("类型必须是 geoip 或 geosite".into());
        }
        let root = self.root();
        std::fs::create_dir_all(&root).map_err(|e| format!("无法创建目录: {e}"))?;

        let full = name.is_empty() || name == kind;
        if !full && !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("分类名只能包含字母、数字、- 和 _".into());
        }
        let (file, url) = if full {
            let url = match kind {
                "geoip" => DB_GEOIP_URL,
                _ => DB_GEOSITE_URL,
            };
            (format!("{kind}.db"), url.to_string())
        } else {
            (
                format!("{kind}-{name}.srs"),
                SRS_BASE
                    .replace("{kind}", kind)
                    .replace("{name}", name),
            )
        };

        let tmp = root.join(format!(".dl-{}-{}", ids::short(8), file));
        cleanup_stale_temp(&root);
        // Mirror-aware with fallback: the configured mirror is tried first,
        // then the other built-in mirrors and finally direct GitHub. A mirror
        // that cannot resolve (DNS poisoned) or stalls (speed-limit) moves on
        // instead of failing the whole install.
        let fetched_via = crate::download::fetch_first(&url, &tmp, |p| validate(p, !full)).await?;
        let target = root.join(&file);
        if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
        std::fs::rename(&tmp, &target).map_err(|e| format!("写入失败: {e}"))?;

        Ok(json!({
            "kind": kind,
            "name": if full { kind.to_string() } else { name.to_string() },
            "file": file,
            "path": target.display().to_string(),
            "url": url,
            "fetched_via": fetched_via,
            "size": std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0),
        }))
    }

    pub fn remove(&self, kind: &str, name: &str) -> Result<(), String> {
        if !matches!(kind, "geoip" | "geosite") {
            return Err("类型必须是 geoip 或 geosite".into());
        }
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("分类名不合法".into());
        }
        let file = if name.is_empty() || name == kind {
            format!("{kind}.db")
        } else {
            format!("{kind}-{name}.srs")
        };
        let path = self.root().join(file);
        std::fs::remove_file(&path).map_err(|e| format!("删除失败: {e}"))
    }
}

/// Leftover `.dl-*` files from an interrupted download (process killed, request
/// timed out) are invisible to `list()` but still waste disk; drop old ones on
/// the next install.
fn cleanup_stale_temp(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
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

/// sing-box `route.rule_set` entry for an installed `.srs` file. The type must
/// be `local` (not the asset kind `geosite`/`geoip`, which is not a rule-set
/// type and makes `sing-box check` fail with "unknown rule-set type").
fn srs_rule_set(a: &Value) -> Value {
    json!({
        "type": "local",
        "tag": a["rule_set_tag"],
        "format": "binary",
        "path": a["path"],
    })
}

/// `.srs` rule-sets carry a strong `SRS` magic. Full databases (`geoip.db` /
/// `geosite.db`) published by SagerNet are *not* SQLite — they use sing-box's
/// own binary format (older releases used SQLite) — so only obvious non-binary
/// error bodies (HTML / JSON / Git LFS pointer) are rejected.
fn validate(path: &Path, srs: bool) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() < 64 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::Read;
    let mut head = [0u8; 64];
    let n = f.read(&mut head).unwrap_or(0);
    let head = &head[..n];
    if srs {
        return head.starts_with(b"SRS");
    }
    if head.starts_with(b"SQLite format 3\0") {
        return true;
    }
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start();
    if trimmed.starts_with('<') || trimmed.starts_with('{') || trimmed.starts_with('[') {
        return false;
    }
    if text.starts_with("version https://git-lfs") {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{srs_rule_set, validate};
    use serde_json::json;

    #[test]
    fn rejects_error_bodies_and_bad_srs() {
        let dir = std::env::temp_dir();
        let p = dir.join(format!("geo-test-{}.db", crate::ids::short(6)));
        let html = b"<!DOCTYPE html><html><body>404 Not Found</body></html>".repeat(2);
        std::fs::write(&p, &html).unwrap();
        assert!(!validate(&p, false));
        assert!(!validate(&p, true));
        let lfs = b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 123\n".repeat(2);
        std::fs::write(&p, &lfs).unwrap();
        assert!(!validate(&p, false));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn accepts_sqlite_and_singbox_db_and_srs() {
        let dir = std::env::temp_dir();
        let p = dir.join(format!("geo-test-{}.db", crate::ids::short(6)));
        let mut sqlite = b"SQLite format 3\0".to_vec();
        sqlite.extend(std::iter::repeat(0u8).take(128));
        std::fs::write(&p, &sqlite).unwrap();
        assert!(validate(&p, false));

        // Current SagerNet geoip.db: binary, not SQLite (00 00 01 09 09 95 ...).
        let mut singbox = vec![0u8, 0, 1, 9, 9, 0x95, 0, 0, 2, 9, 9, 0x95];
        singbox.extend(std::iter::repeat(0u8).take(128));
        std::fs::write(&p, &singbox).unwrap();
        assert!(validate(&p, false));

        let mut srs = b"SRS\x01".to_vec();
        srs.extend(std::iter::repeat(0u8).take(128));
        std::fs::write(&p, &srs).unwrap();
        assert!(validate(&p, true));
        assert!(validate(&p, false));

        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn installed_srs_becomes_a_local_rule_set() {
        let a = json!({
            "kind": "geosite",
            "rule_set_tag": "geosite-cn",
            "path": "/usr/local/share/sing-box/geosite-cn.srs",
        });
        let def = srs_rule_set(&a);
        assert_eq!(def["type"], "local");
        assert_eq!(def["tag"], "geosite-cn");
        assert_eq!(def["format"], "binary");
        assert_eq!(def["path"], "/usr/local/share/sing-box/geosite-cn.srs");
    }
}
