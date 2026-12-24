//! Every host side effect (process execution, file writes, systemd, downloads)
//! is isolated behind `Executor`. `mock` keeps all writes inside a sandbox and
//! never touches the real machine; `real` drives a Linux/systemd host.
use crate::config::Config;
use async_trait::async_trait;
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Log emitter handed to workflows: (level, message).
pub type Emit = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Debug, Clone, Serialize)]
pub struct SystemInfo {
    pub os: &'static str,
    pub arch: &'static str,
    pub mode: String,
    pub bin_path: String,
    pub config_path: String,
    pub unit_path: String,
    pub data_dir: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct HostState {
    pub installed: bool,
    pub version: Option<String>,
    pub active: bool,
    pub pid: Option<u32>,
    pub uptime_secs: Option<u64>,
    pub state_label: String,
}

#[async_trait]
pub trait Executor: Send + Sync {
    fn mode(&self) -> &str;
    fn info(&self) -> SystemInfo;
    fn default_config(&self) -> String;
    fn systemd_unit(&self) -> String;
    async fn state(&self) -> HostState;
    /// Run a systemd service command (`argv` are systemctl arguments, e.g.
    /// `["restart", "sing-box"]`).
    async fn run(&self, label: &str, argv: &[&str], emit: &Emit) -> Result<String, String>;
    /// Run an arbitrary system command (`argv[0]` is the executable, e.g.
    /// `["nft", "-f", "/path"]`).
    async fn run_cmd(&self, label: &str, argv: &[&str], emit: &Emit) -> Result<String, String>;
    async fn download(&self, version: &str, emit: &Emit) -> Result<(), String>;
    async fn backup_binary(&self, emit: &Emit) -> Result<String, String>;
    async fn restore_binary(&self, backup: &str, emit: &Emit) -> Result<(), String>;
    async fn version(&self, emit: &Emit) -> Result<String, String>;
    async fn check_config(&self, content: &str, emit: &Emit) -> Result<(), String>;
    async fn read_file(&self, path: &str) -> Result<String, String>;
    async fn write_file(&self, path: &str, content: &str) -> Result<(), String>;
    async fn exists(&self, path: &str) -> bool;
    async fn backup(&self, path: &str) -> Result<String, String>;
    async fn restore(&self, backup: &str, target: &str) -> Result<(), String>;
    async fn remove(&self, path: &str) -> Result<(), String>;
    fn config_path(&self) -> &str;
}

pub fn build_executor(cfg: &Config) -> Result<Arc<dyn Executor>, String> {
    if cfg.is_real() {
        Ok(Arc::new(RealExecutor::new(cfg)))
    } else {
        Ok(Arc::new(MockExecutor::new(cfg)?))
    }
}

pub fn default_config_json() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "log": { "level": "info", "timestamp": true },
        "dns": {
            "servers": [{ "tag": "local", "type": "udp", "server": "223.5.5.5" }],
            "strategy": "prefer_ipv4"
        },
        "inbounds": [
            { "type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": 7890 }
        ],
        "outbounds": [
            { "type": "direct", "tag": "direct" },
            { "type": "block", "tag": "block" }
        ],
        "route": { "rules": [], "final": "direct", "auto_detect_interface": true }
    }))
    .unwrap_or_else(|_| "{}".into())
    .trim()
    .to_string()
        + "\n"
}

pub fn systemd_unit(cfg: &Config) -> String {
    format!(
        "[Unit]\nDescription=sing-box service\nDocumentation=https://sing-box.sagernet.org\nAfter=network.target nss-lookup.target\n\n[Service]\nType=simple\nExecStart={bin} run -c {config}\nExecReload=/bin/kill -HUP $MAINPID\nRestart=on-failure\nRestartSec=5s\nLimitNOFILE=infinity\n\n[Install]\nWantedBy=multi-user.target\n",
        bin = cfg.bin_path,
        config = cfg.config_path,
    )
}

/// Atomic write: temp file in the same directory + rename.
pub fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let mut tmp = path.to_path_buf();
    tmp.set_extension(format!(
        "{}.tmp-{}",
        path.extension().and_then(|s| s.to_str()).unwrap_or("json"),
        crate::ids::simple()
    ));
    std::fs::write(&tmp, content).map_err(|e| format!("write temp: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename temp: {e}")
    })?;
    Ok(())
}

pub fn backup_path(path: &str) -> String {
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    format!("{path}.bak-{}-{}", stamp, crate::ids::short(6))
}

// ---------------------------------------------------------------------------
// Mock executor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct MockRuntime {
    installed: bool,
    version: String,
    active: bool,
    pid: Option<u32>,
    started_at: Option<std::time::Instant>,
}

pub struct MockExecutor {
    cfg: Config,
    sandbox_root: PathBuf,
    delay: Duration,
    runtime: Mutex<MockRuntime>,
}

impl MockExecutor {
    pub fn new(cfg: &Config) -> Result<Self, String> {
        let sandbox_root = cfg.data_dir.join("mockfs");
        std::fs::create_dir_all(&sandbox_root)
            .map_err(|e| format!("cannot create mock sandbox: {e}"))?;
        Ok(Self {
            cfg: cfg.clone(),
            sandbox_root,
            delay: Duration::from_millis(cfg.mock_step_delay_ms),
            runtime: Mutex::new(MockRuntime {
                installed: cfg.mock_installed,
                version: cfg.mock_version.clone(),
                active: cfg.mock_installed,
                pid: if cfg.mock_installed { Some(4242) } else { None },
                started_at: cfg.mock_installed.then(std::time::Instant::now),
            }),
        })
    }

    /// Map an absolute system path into the sandbox so nothing real is touched.
    fn sandbox(&self, p: &str) -> PathBuf {
        let trimmed = p.trim_start_matches('/').replace(':', "_");
        self.sandbox_root.join(trimmed)
    }

    async fn step(&self, label: &str, emit: &Emit, line: &str) {
        emit("info", line);
        if self.delay > Duration::ZERO {
            tokio::time::sleep(self.delay).await;
        }
        emit("debug", &format!("  ↳ {label} completed"));
    }

    fn set_installed(&self, version: &str) {
        if let Ok(mut r) = self.runtime.lock() {
            r.installed = true;
            r.version = version.to_string();
            r.active = true;
            r.pid = Some(4242);
            r.started_at = Some(std::time::Instant::now());
        }
    }
}

#[async_trait]
impl Executor for MockExecutor {
    fn mode(&self) -> &str {
        "mock"
    }
    fn info(&self) -> SystemInfo {
        SystemInfo {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            mode: "mock".into(),
            bin_path: self.cfg.bin_path.clone(),
            config_path: self.cfg.config_path.clone(),
            unit_path: self.cfg.unit_path.clone(),
            data_dir: self.cfg.data_dir.display().to_string(),
        }
    }
    fn default_config(&self) -> String {
        default_config_json()
    }
    fn systemd_unit(&self) -> String {
        systemd_unit(&self.cfg)
    }
    fn config_path(&self) -> &str {
        &self.cfg.config_path
    }

    async fn state(&self) -> HostState {
        let r = self.runtime.lock().map(|g| g.clone()).unwrap_or_default();
        HostState {
            installed: r.installed,
            version: r.installed.then_some(r.version.clone()),
            active: r.active,
            pid: r.pid,
            uptime_secs: r.started_at.map(|t| t.elapsed().as_secs()),
            state_label: if !r.installed {
                "not installed".into()
            } else if r.active {
                "running".into()
            } else {
                "stopped".into()
            },
        }
    }

    async fn run(&self, label: &str, argv: &[&str], emit: &Emit) -> Result<String, String> {
        let cmd = argv.join(" ");
        self.step(label, emit, &format!("$ {cmd}")).await;
        let op = argv.first().copied().unwrap_or("");
        if let Ok(mut r) = self.runtime.lock() {
            match op {
                "start" | "restart" | "enable" => {
                    r.active = true;
                    r.pid = Some(4242);
                    r.started_at = Some(std::time::Instant::now());
                }
                "stop" | "disable" => {
                    r.active = false;
                    r.pid = None;
                    r.started_at = None;
                }
                _ => {}
            }
        }
        Ok(String::new())
    }

    async fn run_cmd(&self, label: &str, argv: &[&str], emit: &Emit) -> Result<String, String> {
        self.step(label, emit, &format!("$ {}", argv.join(" "))).await;
        Ok(String::new())
    }

    async fn download(&self, version: &str, emit: &Emit) -> Result<(), String> {
        self.step(
            "download",
            emit,
            &format!("fetching sing-box release {version} from mirror (simulated)"),
        )
        .await;
        let bin = self.sandbox(&self.cfg.bin_path);
        atomic_write(&bin, &format!("#!/bin/sh\necho sing-box {version}\n"))?;
        self.set_installed(version);
        emit("info", &format!("installed binary at {}", bin.display()));
        Ok(())
    }

    async fn backup_binary(&self, emit: &Emit) -> Result<String, String> {
        let src = self.sandbox(&self.cfg.bin_path);
        if !src.exists() {
            return Err("binary not found".into());
        }
        let dst = backup_path(&src.display().to_string());
        std::fs::copy(&src, &dst).map_err(|e| format!("backup binary: {e}"))?;
        emit("info", "previous binary backed up");
        Ok(dst)
    }

    async fn restore_binary(&self, backup: &str, emit: &Emit) -> Result<(), String> {
        let dst = self.sandbox(&self.cfg.bin_path);
        atomic_write(&dst, &std::fs::read_to_string(backup).map_err(|e| e.to_string())?)?;
        emit("warn", "previous binary restored after failed upgrade");
        Ok(())
    }

    async fn version(&self, emit: &Emit) -> Result<String, String> {
        let r = self.runtime.lock().map(|g| g.clone()).unwrap_or_default();
        if !r.installed {
            return Err("sing-box is not installed".into());
        }
        emit("debug", &format!("sing-box version {}", r.version));
        Ok(r.version)
    }

    async fn check_config(&self, content: &str, emit: &Emit) -> Result<(), String> {
        self.step("check", emit, "$ sing-box check -c config.json").await;
        let value: serde_json::Value =
            serde_json::from_str(content).map_err(|e| format!("invalid JSON: {e}"))?;
        if !value.is_object() {
            return Err("config root must be a JSON object".into());
        }
        emit("info", "configuration check passed");
        Ok(())
    }

    async fn read_file(&self, path: &str) -> Result<String, String> {
        let p = self.sandbox(path);
        std::fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<(), String> {
        atomic_write(&self.sandbox(path), content)
    }
    async fn exists(&self, path: &str) -> bool {
        self.sandbox(path).exists()
    }
    async fn backup(&self, path: &str) -> Result<String, String> {
        let src = self.sandbox(path);
        if !src.exists() {
            return Err(format!("{} does not exist", self.cfg.config_path));
        }
        let dst = backup_path(&src.display().to_string());
        std::fs::copy(&src, &dst).map_err(|e| format!("backup failed: {e}"))?;
        Ok(dst)
    }
    async fn restore(&self, backup: &str, target: &str) -> Result<(), String> {
        let content = std::fs::read_to_string(backup).map_err(|e| e.to_string())?;
        atomic_write(&self.sandbox(target), &content)
    }
    async fn remove(&self, path: &str) -> Result<(), String> {
        let p = self.sandbox(path);
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Real executor (Linux/systemd)
// ---------------------------------------------------------------------------

pub struct RealExecutor {
    cfg: Config,
}

impl RealExecutor {
    pub fn new(cfg: &Config) -> Self {
        Self { cfg: cfg.clone() }
    }

    async fn command(&self, program: &str, args: &[&str], label: &str, emit: &Emit) -> Result<String, String> {
        emit("info", &format!("$ {} {}", program, args.join(" ")));
        let out = tokio::process::Command::new(program)
            .args(args)
            .output()
            .await
            .map_err(|e| format!("{label}: cannot execute {program}: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        for line in stdout.lines().chain(stderr.lines()).take(200) {
            if !line.trim().is_empty() {
                emit(if out.status.success() { "info" } else { "error" }, line.trim());
            }
        }
        if !out.status.success() {
            return Err(format!("{label} failed with status {}", out.status));
        }
        Ok(stdout.into_owned())
    }
}

#[async_trait]
impl Executor for RealExecutor {
    fn mode(&self) -> &str {
        "real"
    }
    fn info(&self) -> SystemInfo {
        SystemInfo {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            mode: "real".into(),
            bin_path: self.cfg.bin_path.clone(),
            config_path: self.cfg.config_path.clone(),
            unit_path: self.cfg.unit_path.clone(),
            data_dir: self.cfg.data_dir.display().to_string(),
        }
    }
    fn default_config(&self) -> String {
        default_config_json()
    }
    fn systemd_unit(&self) -> String {
        systemd_unit(&self.cfg)
    }
    fn config_path(&self) -> &str {
        &self.cfg.config_path
    }

    async fn state(&self) -> HostState {
        let installed = Path::new(&self.cfg.bin_path).exists();
        let noop: Emit = Arc::new(|_: &str, _: &str| {});
        let version = if installed {
            self.version(&noop).await.ok()
        } else {
            None
        };
        let active = tokio::process::Command::new("systemctl")
            .args(["is-active", "sing-box"])
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
        let pid = if active {
            tokio::process::Command::new("systemctl")
                .args(["show", "-p", "MainPID", "--value", "sing-box"])
                .output()
                .await
                .ok()
                .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok())
        } else {
            None
        };
        let uptime_secs = if active {
            let entered_us = tokio::process::Command::new("systemctl")
                .args([
                    "show",
                    "-p",
                    "ActiveEnterTimestampMonotonic",
                    "--value",
                    "sing-box",
                ])
                .output()
                .await
                .ok()
                .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok())
                .filter(|v| *v > 0);
            entered_us.and_then(|us| {
                std::fs::read_to_string("/proc/uptime").ok().and_then(|s| {
                    let boot = s.split_whitespace().next()?.parse::<f64>().ok()?;
                    Some(uptime_from_monotonic(boot, us))
                })
            })
        } else {
            None
        };
        HostState {
            installed,
            version,
            active,
            pid,
            uptime_secs,
            state_label: if !installed {
                "not installed".into()
            } else if active {
                "running".into()
            } else {
                "stopped".into()
            },
        }
    }

    async fn run(&self, label: &str, argv: &[&str], emit: &Emit) -> Result<String, String> {
        self.command("systemctl", argv, label, emit).await
    }

    async fn run_cmd(&self, label: &str, argv: &[&str], emit: &Emit) -> Result<String, String> {
        let program = argv
            .first()
            .copied()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| format!("{label}: empty command"))?;
        self.command(program, &argv[1..], label, emit).await
    }

    async fn download(&self, version: &str, emit: &Emit) -> Result<(), String> {
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            "arm" => "armv7",
            other => return Err(format!("unsupported architecture: {other}")),
        };
        let tag = if version.starts_with('v') {
            version.to_string()
        } else {
            format!("v{version}")
        };
        // Release tags carry a leading `v` (v1.12.4) but the archive names do
        // not (sing-box-1.12.4-linux-arm64.tar.gz); using the tag verbatim in
        // the file name 404s.
        let ver = tag.trim_start_matches('v');
        let url = format!(
            "{base}/{tag}/sing-box-{ver}-linux-{arch}.tar.gz",
            base = self.cfg.release_base.trim_end_matches('/'),
            tag = tag,
            ver = ver,
        );
        // 国内直连 github.com 常常只有几十 KB/s；镜像前缀在设置里可选，
        // 并且按「配置的镜像 → 其它内置镜像 → 直连」依次回退，避免某个镜像
        // 挂掉（DNS 污染/超时）就让安装彻底失败。
        let urls = crate::download::candidates(&url);
        let tmp = std::env::temp_dir().join(format!("sb-{}-{}", tag, crate::ids::simple()));
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let archive = tmp.join("release.tar.gz");
        let mut last_err = String::new();
        let mut downloaded = false;
        for candidate in &urls {
            let _ = std::fs::remove_file(&archive);
            emit("info", &format!("downloading {candidate}"));
            let res = self
                .command(
                    "curl",
                    &[
                        "-fL",
                        "--connect-timeout",
                        "15",
                        "--max-time",
                        "600",
                        "--speed-limit",
                        "1024",
                        "--speed-time",
                        "30",
                        "--retry",
                        "2",
                        "--retry-delay",
                        "1",
                        "-o",
                        archive.to_str().unwrap_or_default(),
                        candidate,
                    ],
                    "download",
                    emit,
                )
                .await;
            match res {
                Ok(_) => {
                    downloaded = true;
                    break;
                }
                Err(e) => {
                    emit("warn", &format!("mirror failed ({candidate}): {e}"));
                    last_err = e;
                }
            }
        }
        if !downloaded {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!(
                "download failed after trying {} mirror(s): {last_err}",
                urls.len()
            ));
        }
        self.command(
            "tar",
            &["-xzf", archive.to_str().unwrap_or_default(), "-C", tmp.to_str().unwrap_or_default()],
            "extract",
            emit,
        )
        .await?;
        let found = walk_find_binary(&tmp).ok_or("sing-box binary not found in release archive")?;
        let content = std::fs::read(&found).map_err(|e| e.to_string())?;
        let target = Path::new(&self.cfg.bin_path);
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        // Stage next to the target: /tmp is often a separate tmpfs, so a
        // rename from the extraction dir to /usr/local/bin fails with EXDEV
        // ("Cross-device link"). Keeping the temp file in the target directory
        // makes the final rename atomic and same-filesystem.
        let staged = parent.join(format!(".sing-box-staged-{}", crate::ids::simple()));
        std::fs::write(&staged, &content).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
        }
        if let Err(e) = std::fs::rename(&staged, target) {
            let _ = std::fs::remove_file(&staged);
            return Err(e.to_string());
        }
        emit("info", &format!("installed {}", target.display()));
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }

    async fn backup_binary(&self, emit: &Emit) -> Result<String, String> {
        let dst = backup_path(&self.cfg.bin_path);
        std::fs::copy(&self.cfg.bin_path, &dst).map_err(|e| e.to_string())?;
        emit("info", "previous binary backed up");
        Ok(dst)
    }
    async fn restore_binary(&self, backup: &str, emit: &Emit) -> Result<(), String> {
        std::fs::copy(backup, &self.cfg.bin_path).map_err(|e| e.to_string())?;
        emit("warn", "previous binary restored after failed upgrade");
        Ok(())
    }
    async fn version(&self, emit: &Emit) -> Result<String, String> {
        let out = self
            .command(&self.cfg.bin_path, &["version"], "version", emit)
            .await?;
        Ok(out
            .lines()
            .find(|l| l.to_lowercase().contains("version"))
            .unwrap_or(out.trim())
            .trim()
            .to_string())
    }
    async fn check_config(&self, content: &str, emit: &Emit) -> Result<(), String> {
        let tmp = std::env::temp_dir().join(format!("sb-check-{}.json", crate::ids::simple()));
        std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
        let res = self
            .command(
                &self.cfg.bin_path,
                &["check", "-c", tmp.to_str().unwrap_or_default()],
                "config check",
                emit,
            )
            .await;
        let _ = std::fs::remove_file(&tmp);
        res.map(|_| ())
    }
    async fn read_file(&self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<(), String> {
        atomic_write(Path::new(path), content)
    }
    async fn exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }
    async fn backup(&self, path: &str) -> Result<String, String> {
        if !Path::new(path).exists() {
            return Err(format!("{path} does not exist"));
        }
        let dst = backup_path(path);
        std::fs::copy(path, &dst).map_err(|e| format!("backup failed: {e}"))?;
        Ok(dst)
    }
    async fn restore(&self, backup: &str, target: &str) -> Result<(), String> {
        let content = std::fs::read_to_string(backup).map_err(|e| e.to_string())?;
        atomic_write(Path::new(target), &content)
    }
    async fn remove(&self, path: &str) -> Result<(), String> {
        if Path::new(path).exists() {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn walk_find_binary(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = walk_find_binary(&p) {
                return Some(f);
            }
        } else if p.file_name().and_then(|n| n.to_str()) == Some("sing-box") {
            return Some(p);
        }
    }
    None
}

/// Seconds the kernel has been active: `/proc/uptime` (seconds since boot)
/// minus systemd's `ActiveEnterTimestampMonotonic` (µs since boot).
fn uptime_from_monotonic(boot_secs: f64, entered_us: u64) -> u64 {
    (boot_secs - entered_us as f64 / 1_000_000.0).max(0.0) as u64
}

#[cfg(test)]
mod tests {
    use super::uptime_from_monotonic;

    #[test]
    fn uptime_is_boot_time_minus_unit_start() {
        assert_eq!(uptime_from_monotonic(1000.0, 940_000_000), 60);
        // Clock skew or a unit that started before boot must not underflow.
        assert_eq!(uptime_from_monotonic(10.0, 50_000_000), 0);
    }
}
