//! Panel-level runtime preferences (not part of the sing-box policy):
//! display timezone and journal log retention. Stored in `data/panel.json`;
//! missing/corrupt files fall back to the `config.env` defaults.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Timezones the panel offers in the UI (IANA names). Keep in sync with
/// `client/src/composables/usePanelSettings.ts`.
pub const TIMEZONES: &[(&str, &str)] = &[
    ("Asia/Shanghai", "UTC+8 中国上海（默认）"),
    ("Asia/Hong_Kong", "UTC+8 中国香港"),
    ("Asia/Singapore", "UTC+8 新加坡"),
    ("Asia/Tokyo", "UTC+9 日本东京"),
    ("Asia/Seoul", "UTC+9 韩国首尔"),
    ("Asia/Kolkata", "UTC+5:30 印度"),
    ("Europe/Moscow", "UTC+3 莫斯科"),
    ("Europe/Berlin", "UTC+1 柏林"),
    ("Europe/London", "UTC+0 伦敦"),
    ("UTC", "UTC+0 协调世界时"),
    ("America/New_York", "UTC-5 纽约"),
    ("America/Chicago", "UTC-6 芝加哥"),
    ("America/Los_Angeles", "UTC-8 洛杉矶"),
    ("Australia/Sydney", "UTC+11 悉尼"),
];

pub fn is_valid_timezone(tz: &str) -> bool {
    TIMEZONES.iter().any(|(name, _)| *name == tz)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanelSettings {
    /// IANA timezone name, e.g. `Asia/Shanghai`.
    pub timezone: String,
    /// Days of journal logs to keep (`0` = keep forever).
    pub log_retention_days: u32,
    /// Rule-set auto-update interval in hours (`0` = manual only).
    #[serde(default)]
    pub rule_update_interval_hours: u32,
}

impl PanelSettings {
    fn normalized(mut self) -> Self {
        if !is_valid_timezone(&self.timezone) {
            self.timezone = "Asia/Shanghai".into();
        }
        if self.log_retention_days > 3650 {
            self.log_retention_days = 3650;
        }
        if self.rule_update_interval_hours > 720 {
            self.rule_update_interval_hours = 720;
        }
        self
    }
}

pub struct Store {
    path: PathBuf,
    inner: RwLock<PanelSettings>,
}

impl Store {
    pub fn open(
        dir: &Path,
        default_timezone: &str,
        default_retention: u32,
        default_rule_update_hours: u32,
    ) -> std::sync::Arc<Self> {
        let path = dir.join("panel.json");
        let defaults = PanelSettings {
            timezone: default_timezone.to_string(),
            log_retention_days: default_retention,
            rule_update_interval_hours: default_rule_update_hours,
        }
        .normalized();
        let settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<PanelSettings>(&s).ok())
            .unwrap_or(defaults)
            .normalized();
        std::sync::Arc::new(Self {
            path,
            inner: RwLock::new(settings),
        })
    }

    pub fn get(&self) -> PanelSettings {
        self.inner.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set(&self, next: PanelSettings) -> Result<PanelSettings, String> {
        if !is_valid_timezone(&next.timezone) {
            return Err(format!("不支持的时区：{}", next.timezone));
        }
        if next.log_retention_days > 3650 {
            return Err("日志保存天数必须在 0–3650 之间（0 表示永久保留）".into());
        }
        if next.rule_update_interval_hours > 720 {
            return Err("规则集自动更新间隔必须在 0–720 小时之间（0 表示关闭）".into());
        }
        let next = next.normalized();
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("无法创建数据目录：{e}"))?;
        }
        let body = serde_json::to_string_pretty(&next).map_err(|e| format!("无法序列化设置：{e}"))?;
        crate::platform::atomic_write(&self.path, &format!("{body}\n"))
            .map_err(|e| format!("无法保存设置：{e}"))?;
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = next.clone();
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_validation() {
        let dir = std::env::temp_dir().join(format!("sb-panel-{}", crate::ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir, "Asia/Shanghai", 7, 0);
        assert_eq!(store.get().timezone, "Asia/Shanghai");
        assert_eq!(store.get().log_retention_days, 7);
        assert_eq!(store.get().rule_update_interval_hours, 0);
        assert!(store
            .set(PanelSettings {
                timezone: "Mars/Olympus".into(),
                log_retention_days: 7,
                rule_update_interval_hours: 0,
            })
            .is_err());
        assert!(store
            .set(PanelSettings {
                timezone: "UTC".into(),
                log_retention_days: 14,
                rule_update_interval_hours: 9999,
            })
            .is_err());
        let saved = store
            .set(PanelSettings {
                timezone: "UTC".into(),
                log_retention_days: 14,
                rule_update_interval_hours: 24,
            })
            .unwrap();
        assert_eq!(saved.timezone, "UTC");
        let reopened = Store::open(&dir, "Asia/Shanghai", 7, 0);
        assert_eq!(reopened.get().timezone, "UTC");
        assert_eq!(reopened.get().log_retention_days, 14);
        assert_eq!(reopened.get().rule_update_interval_hours, 24);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
