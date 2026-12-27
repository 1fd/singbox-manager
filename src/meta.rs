//! Capability contract — the single source of truth for "what can this build
//! actually do right now".
//!
//! The UI used to guess: it assumed the Clash API existed, assumed a restart
//! was always possible, and rendered a green "running" badge even when the
//! kernel was not installed. Both classes of bug disappear if the server
//! publishes a contract and the UI renders from it.
//!
//! Shape (stable for `API_VERSION = 1`):
//!
//! ```json
//! {
//!   "api_version": "1",
//!   "contract": "2026-12-09",
//!   "product": { "name": "...", "version": "0.2.0" },
//!   "kernel":  { "mode": "mock", "installed": true, "active": true, ... },
//!   "features": {
//!     "policy.plan": { "available": true, "degraded": false, "reason": "" }
//!   },
//!   "endpoints": { "plan": "/api/v1/policy/plan" },
//!   "limits": { "delay_history_points": 288 }
//! }
//! ```
use crate::config::Config;
use crate::policy::PolicyConfig;
use crate::services::StatusSnapshot;
use serde_json::{json, Map, Value};

pub const API_VERSION: &str = "1";
/// Bump when the shape of a response changes in a way that breaks clients.
pub const CONTRACT: &str = "2026-12-09";

pub const DELAY_HISTORY_POINTS: usize = 288;

struct Feature {
    key: &'static str,
    available: bool,
    degraded: bool,
    reason: &'static str,
}

/// `degraded` means "works, but against simulated data or with a caveat the
/// user must know about" — not "broken".
fn features(cfg: &Config, status: &StatusSnapshot) -> Vec<Feature> {
    let mock = !cfg.is_real();
    let kernel_ready = status.installed;
    vec![
        Feature {
            key: "policy.read",
            available: true,
            degraded: false,
            reason: "",
        },
        Feature {
            key: "policy.compile",
            available: true,
            degraded: false,
            reason: "",
        },
        Feature {
            key: "policy.plan",
            available: true,
            degraded: false,
            reason: "",
        },
        Feature {
            key: "policy.apply",
            available: true,
            degraded: !kernel_ready,
            reason: if kernel_ready {
                ""
            } else {
                "内核尚未安装，应用只会写入配置文件"
            },
        },
        Feature {
            key: "policy.hot_reload",
            available: false,
            degraded: false,
            reason: "sing-box 不支持热重载：应用即重启内核，已建立的连接会断开",
        },
        Feature {
            key: "runtime.connections",
            available: true,
            degraded: mock,
            reason: if mock {
                "mock 模式下连接列表为模拟数据"
            } else {
                ""
            },
        },
        Feature {
            key: "runtime.delay",
            available: true,
            degraded: mock,
            reason: if mock {
                "mock 模式下延迟为模拟值"
            } else {
                ""
            },
        },
        Feature {
            key: "runtime.delay_history",
            available: true,
            degraded: mock,
            reason: "",
        },
        Feature {
            // Real exit geolocation needs a kernel to dial through. In mock
            // mode the answer is deterministic per tag, so the UI and the
            // region logic stay exercisable — but it is not a measurement.
            key: "runtime.exit_probe",
            available: true,
            degraded: mock,
            reason: if mock {
                "mock 模式下出口归属为按 tag 推导的模拟值"
            } else {
                ""
            },
        },
        Feature {
            key: "subscriptions",
            available: true,
            degraded: false,
            reason: "",
        },
        Feature {
            key: "geo.assets",
            available: true,
            degraded: false,
            reason: "",
        },
        Feature {
            key: "firewall.transparent",
            available: true,
            degraded: mock,
            reason: if mock {
                "mock 模式下防火墙规则写入沙箱目录"
            } else {
                ""
            },
        },
        Feature {
            key: "kernel.lifecycle",
            available: true,
            degraded: false,
            reason: "",
        },
        Feature {
            key: "download.mirror",
            available: true,
            degraded: false,
            reason: "",
        },
    ]
}

pub fn build(cfg: &Config, status: &StatusSnapshot, policy: &PolicyConfig) -> Value {
    let mut map = Map::new();
    for f in features(cfg, status) {
        map.insert(
            f.key.to_string(),
            json!({
                "available": f.available,
                "degraded": f.degraded,
                "reason": f.reason,
            }),
        );
    }

    json!({
        "api_version": API_VERSION,
        "contract": CONTRACT,
        "product": {
            "name": "sing-box manager",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "kernel": {
            "mode": status.mode.clone(),
            "installed": status.installed,
            "active": status.active,
            "version": status.version.clone(),
            "latest_version": status.latest_version.clone(),
            "pid": status.pid,
            "state_label": status.state_label.clone(),
            "config_path": status.config_path.clone(),
        },
        "policy": {
            "schema_version": policy.schema_version,
            "nodes": policy.nodes.len(),
            "groups": policy.groups.len(),
            "rules": policy.rules.len(),
            "inbounds": policy.inbounds.len(),
            "default_outbound": policy.settings.default_outbound.clone(),
        },
        "features": Value::Object(map),
        "endpoints": {
            "meta": "/api/v1/meta",
            "status": "/api/v1/status",
            "plan": "/api/v1/policy/plan",
            "apply": "/api/v1/policy/apply",
            "delay_history": "/api/v1/runtime/delay/history",
            "exit_probe": "/api/v1/runtime/exit/probe",
            "speed_probe": "/api/v1/runtime/speed",
            "download_settings": "/api/v1/settings/download",
        },
        "limits": {
            "delay_history_points": DELAY_HISTORY_POINTS,
            "plan_rules_preview": 20,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cfg() -> Config {
        let (cfg, _) = crate::config::load().expect("default configuration should load");
        cfg
    }

    fn status(mode: &str, installed: bool) -> StatusSnapshot {
        StatusSnapshot {
            installed,
            version: installed.then(|| "v1.12.4".to_string()),
            active: installed,
            pid: None,
            uptime_secs: None,
            state_label: if installed { "running" } else { "not installed" }.into(),
            mode: mode.into(),
            latest_version: None,
            system: crate::platform::SystemInfo {
                os: "windows".into(),
                arch: "x86_64".into(),
                mode: mode.into(),
                bin_path: String::new(),
                config_path: String::new(),
                unit_path: String::new(),
                data_dir: String::new(),
            },
            active_task: None,
            policy_summary: json!({}),
            config_path: String::new(),
        }
    }

    #[test]
    fn contract_is_stable_and_self_describing() {
        let cfg = test_cfg();
        let out = build(&cfg, &status("mock", true), &PolicyConfig::default());
        assert_eq!(out["api_version"], API_VERSION);
        assert_eq!(out["contract"], CONTRACT);
        assert_eq!(out["features"]["policy.plan"]["available"], true);
        // The honest part: hot reload is advertised as unavailable, with a reason.
        assert_eq!(out["features"]["policy.hot_reload"]["available"], false);
        assert!(out["features"]["policy.hot_reload"]["reason"]
            .as_str()
            .unwrap()
            .contains("热重载"));
        // mock mode is degraded, never silently "fine".
        assert_eq!(out["features"]["runtime.connections"]["degraded"], true);
    }

    #[test]
    fn missing_kernel_degrades_apply() {
        let cfg = test_cfg();
        let out = build(&cfg, &status("real", false), &PolicyConfig::default());
        assert_eq!(out["features"]["policy.apply"]["degraded"], true);
    }
}
