//! Centralized, typed configuration. Everything comes from the environment
//! (or `.env`), validated once at startup — fail fast.
use std::{env, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Mock,
    Real,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Mock => "mock",
            Mode::Real => "real",
        }
    }
}

/// Password used when `SB_ADMIN_PASSWORD` is unset. Kept in one place so the
/// "am I still on the default?" question has exactly one answer: the UI hint,
/// the real-mode guard and the login-failure message all read it from here.
pub const DEFAULT_ADMIN_PASSWORD: &str = "password";

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: String,
    pub mode: Mode,
    pub data_dir: PathBuf,
    pub admin_user: String,
    pub admin_password: String,
    pub jwt_secret: Vec<u8>,
    pub access_ttl_secs: i64,
    pub refresh_ttl_secs: i64,
    pub secure_cookies: bool,
    pub cors_origins: Vec<String>,
    pub bin_path: String,
    pub config_path: String,
    pub unit_path: String,
    /// Directory holding the GeoIP / GeoSite assets (geoip.db, geosite.db).
    pub geo_dir: String,
    /// Clash API listen address injected into the compiled config.
    pub clash_api: String,
    /// Bearer secret for the Clash API (empty = auto-generated and persisted
    /// into the policy document on first start).
    pub clash_secret: String,
    /// Where sing-box writes its log file. Required for DNS / domain stats;
    /// empty disables log-derived statistics.
    pub log_output: String,
    pub release_api: String,
    pub release_base: String,
    pub mock_installed: bool,
    pub mock_version: String,
    pub mock_step_delay_ms: u64,
    pub task_retention: usize,
    pub task_log_limit: usize,
    pub request_timeout_secs: u64,
    pub shutdown_timeout_secs: u64,
    pub max_body_bytes: usize,
    pub login_rate_limit: usize,
    pub login_rate_window_secs: u64,
    /// Default panel display timezone (IANA name, e.g. `Asia/Shanghai`).
    pub timezone: String,
    /// Default log retention in days (`0` = keep forever).
    pub log_retention_days: u32,
    /// How often the background cleanup vacuums journald logs (hours).
    pub log_clean_interval_hours: u64,
    /// Default rule-set auto-update interval in hours (`0` = manual only).
    pub rule_update_interval_hours: u32,
}

impl Config {
    pub fn is_real(&self) -> bool {
        self.mode == Mode::Real
    }
}

fn ev(key: &str, default: &str) -> String {
    match env::var(key) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => default.to_string(),
    }
}

fn ev_num<T: std::str::FromStr>(key: &str, default: T) -> Result<T, String> {
    match env::var(key) {
        Ok(v) if !v.trim().is_empty() => v
            .trim()
            .parse::<T>()
            .map_err(|_| format!("{key} must be a number, got {v:?}")),
        _ => Ok(default),
    }
}

/// Minimal `config.env` loader (no external crate). Existing process env wins,
/// then `config.env`, then the legacy `.env` / `server/.env` files.
fn load_dotenv() {
    let candidates = ["config.env", ".env", "server/.env"];
    for path in candidates {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                let v = v.trim().trim_matches('"').trim_matches('\'');
                if !k.is_empty() && env::var(k).is_err() {
                    env::set_var(k, v);
                }
            }
        }
    }
}

pub fn load() -> Result<(Config, Vec<String>), String> {
    load_dotenv();
    let mut warnings = Vec::new();

    let mode = match ev("SB_MODE", "mock").to_lowercase().as_str() {
        "mock" => Mode::Mock,
        "real" => Mode::Real,
        other => return Err(format!("SB_MODE must be 'mock' or 'real', got {other:?}")),
    };

    let admin_password = ev("SB_ADMIN_PASSWORD", DEFAULT_ADMIN_PASSWORD);
    let raw_secret = ev("SB_JWT_SECRET", "");
    let jwt_secret = if raw_secret.is_empty() {
        if mode == Mode::Real {
            return Err("SB_JWT_SECRET is required when SB_MODE=real".into());
        }
        warnings.push("SB_JWT_SECRET unset; using an ephemeral random secret (sessions reset on restart)".into());
        let mut b = [0u8; 32];
        for (i, x) in b.iter_mut().enumerate() {
            *x = ((std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                >> (i % 8 * 8)) as u8)
                .wrapping_add((i as u8).wrapping_mul(37));
        }
        b.to_vec()
    } else {
        raw_secret.into_bytes()
    };

    if admin_password == DEFAULT_ADMIN_PASSWORD {
        warnings.push(format!(
            "using default credentials {} / {DEFAULT_ADMIN_PASSWORD}; change it in the panel when exposed to a network",
            ev("SB_ADMIN_USER", "admin")
        ));
    }

    let cors_origins: Vec<String> = ev("SB_CORS_ORIGINS", "")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if mode == Mode::Real && cors_origins.iter().any(|o| o == "*") {
        return Err("CORS wildcard '*' is not allowed in real mode".into());
    }

    let cfg = Config {
        addr: ev("SB_ADDR", "127.0.0.1:8080"),
        mode,
        data_dir: PathBuf::from(ev("SB_DATA_DIR", "./data")),
        admin_user: ev("SB_ADMIN_USER", "admin"),
        admin_password,
        jwt_secret,
        access_ttl_secs: ev_num("SB_ACCESS_TTL_SECS", 900)?,
        refresh_ttl_secs: ev_num("SB_REFRESH_TTL_SECS", 604800)?,
        secure_cookies: ev("SB_SECURE_COOKIES", "false").parse().unwrap_or(false),
        cors_origins,
        bin_path: ev("SB_BIN_PATH", "/usr/local/bin/sing-box"),
        config_path: ev("SB_CONFIG_PATH", "/etc/sing-box/config.json"),
        unit_path: ev("SB_UNIT_PATH", "/etc/systemd/system/sing-box.service"),
        geo_dir: ev("SB_GEO_DIR", "/usr/local/share/sing-box"),
        clash_api: ev("SB_CLASH_API", "127.0.0.1:9090"),
        clash_secret: ev("SB_CLASH_SECRET", ""),
        log_output: ev("SB_LOG_OUTPUT", ""),
        release_api: ev(
            "SB_RELEASE_API",
            "https://api.github.com/repos/SagerNet/sing-box/releases",
        ),
        release_base: ev(
            "SB_RELEASE_BASE",
            "https://github.com/SagerNet/sing-box/releases/download",
        ),
        mock_installed: ev("SB_MOCK_INSTALLED", "false").parse().unwrap_or(false),
        mock_version: ev("SB_MOCK_VERSION", "v1.12.4"),
        mock_step_delay_ms: ev_num("SB_MOCK_STEP_DELAY_MS", 90)?,
        task_retention: ev_num("SB_TASK_RETENTION", 200)?,
        task_log_limit: ev_num("SB_TASK_LOG_LIMIT", 2000)?,
        request_timeout_secs: ev_num("SB_REQUEST_TIMEOUT_SECS", 60)?,
        shutdown_timeout_secs: ev_num("SB_SHUTDOWN_TIMEOUT_SECS", 15)?,
        max_body_bytes: ev_num("SB_MAX_BODY_BYTES", 1024 * 1024)?,
        login_rate_limit: ev_num("SB_LOGIN_RATE_LIMIT", 10)?,
        login_rate_window_secs: ev_num("SB_LOGIN_RATE_WINDOW_SECS", 60)?,
        timezone: ev("SB_TIMEZONE", "Asia/Shanghai"),
        log_retention_days: ev_num("SB_LOG_RETENTION_DAYS", 7)?,
        log_clean_interval_hours: ev_num("SB_LOG_CLEAN_INTERVAL_HOURS", 6)?,
        rule_update_interval_hours: ev_num("SB_RULE_UPDATE_INTERVAL_HOURS", 0)?,
    };

    if cfg.max_body_bytes == 0 {
        return Err("SB_MAX_BODY_BYTES must be > 0".into());
    }
    if !crate::panel::is_valid_timezone(&cfg.timezone) {
        return Err(format!(
            "SB_TIMEZONE {:?} is not a supported timezone (see config.env for the list)",
            cfg.timezone
        ));
    }
    if cfg.log_retention_days > 3650 {
        return Err("SB_LOG_RETENTION_DAYS must be between 0 and 3650".into());
    }
    if cfg.rule_update_interval_hours > 720 {
        return Err("SB_RULE_UPDATE_INTERVAL_HOURS must be between 0 and 720".into());
    }
    Ok((cfg, warnings))
}

impl Config {
    /// True when nobody set `SB_ADMIN_PASSWORD`, so the console is still on the
    /// documented development password. Real mode refuses to start in that
    /// state, so this can only be true for a local mock run.
    pub fn uses_default_password(&self) -> bool {
        self.admin_password == DEFAULT_ADMIN_PASSWORD
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_password_is_recognised() {
        let (mut cfg, _) = load().expect("default configuration should load");
        cfg.admin_password = DEFAULT_ADMIN_PASSWORD.to_string();
        assert!(cfg.uses_default_password());
        cfg.admin_password = "s3cret-not-the-default".into();
        assert!(!cfg.uses_default_password());
    }
}
