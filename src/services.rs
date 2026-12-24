//! Service layer: business workflows and read models.
//! Services never import HTTP request/response types; they talk to injected
//! `Executor`, `Manager`, `Client` and `Store` interfaces.
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use crate::platform::{self, Executor};
use crate::policy::Store as PolicyStore;
use crate::releases::Client as ReleaseClient;
use crate::task::{Kind, Manager, Workflow, WorkflowCtx, WorkflowFuture};
use serde::Serialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

fn workflow<F, Fut>(f: F) -> Workflow
where
    F: FnOnce(WorkflowCtx) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    Box::new(move |ctx| Box::pin(f(ctx)) as WorkflowFuture)
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

pub struct Lifecycle {
    cfg: Config,
    exec: Arc<dyn Executor>,
    releases: Arc<ReleaseClient>,
    manager: Arc<Manager>,
}

impl Lifecycle {
    pub fn new(
        cfg: &Config,
        exec: Arc<dyn Executor>,
        releases: Arc<ReleaseClient>,
        manager: Arc<Manager>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cfg: cfg.clone(),
            exec,
            releases,
            manager,
        })
    }

    pub async fn install(&self, requested: &str) -> ApiResult<crate::task::Task> {
        let version = self.releases.resolve(requested).await?;
        let params_version = version.clone();
        let exec = self.exec.clone();
        let cfg = self.cfg.clone();
        let wf = workflow(move |ctx: WorkflowCtx| async move {
            let emit = &ctx.emit;
            emit("info", &format!("开始安装 sing-box {version}"));
            check_cancel(&ctx)?;
            exec.download(&version, emit).await?;
            check_cancel(&ctx)?;
            if !exec.exists(&cfg.config_path).await {
                exec.write_file(&cfg.config_path, &exec.default_config())
                    .await?;
                emit("info", "已生成默认配置文件");
            } else {
                emit("info", "保留已有配置文件");
            }
            exec.write_file(&cfg.unit_path, &exec.systemd_unit()).await?;
            emit("info", "已写入 systemd unit");
            exec.run("daemon-reload", &["daemon-reload"], emit).await?;
            exec.run("enable", &["enable", "sing-box"], emit).await?;
            exec.run("start", &["start", "sing-box"], emit).await?;
            let v = exec.version(emit).await?;
            emit("info", &format!("服务状态: active, 版本 {v}"));
            emit("info", "安装完成");
            Ok(())
        });
        self.manager
            .submit(Kind::Install, json!({ "version": params_version }), wf)
    }

    pub async fn restart(&self) -> ApiResult<crate::task::Task> {
        let exec = self.exec.clone();
        let wf = workflow(move |ctx| async move {
            let emit = &ctx.emit;
            let state = exec.state().await;
            if !state.installed {
                return Err("sing-box 尚未安装，请先执行安装".into());
            }
            emit("info", "准备重启 sing-box 服务");
            check_cancel(&ctx)?;
            exec.run("daemon-reload", &["daemon-reload"], emit).await?;
            exec.run("restart", &["restart", "sing-box"], emit).await?;
            let s = exec.state().await;
            emit("info", &format!("服务状态: {}", s.state_label));
            emit("info", "重启完成");
            Ok(())
        });
        self.manager.submit(Kind::Restart, json!({}), wf)
    }

    pub async fn upgrade(&self, requested: &str) -> ApiResult<crate::task::Task> {
        let version = self.releases.resolve(requested).await?;
        let params_version = version.clone();
        let exec = self.exec.clone();
        let wf = workflow(move |ctx| async move {
            let emit = &ctx.emit;
            let state = exec.state().await;
            if !state.installed {
                return Err("sing-box 尚未安装，请先执行安装".into());
            }
            let current = exec.version(emit).await.unwrap_or_default();
            emit("info", &format!("当前版本 {current}，目标版本 {version}"));
            if current.trim().contains(version.trim()) {
                emit("info", &format!("already on {version}; nothing to do"));
                return Ok(());
            }
            check_cancel(&ctx)?;
            let backup = exec.backup_binary(emit).await?;
            emit("info", "开始下载新版本");
            if let Err(e) = exec.download(&version, emit).await {
                emit("error", &format!("下载失败: {e}"));
                rollback(&*exec, &backup, emit).await;
                return Err(format!("升级失败，已回滚: {e}"));
            }
            if let Ok(content) = exec.read_file(exec.config_path()).await {
                if let Err(e) = exec.check_config(&content, emit).await {
                    emit("error", &format!("配置校验失败: {e}"));
                    rollback(&*exec, &backup, emit).await;
                    return Err(format!("升级失败，已回滚: {e}"));
                }
            }
            check_cancel(&ctx)?;
            if let Err(e) = exec.run("restart", &["restart", "sing-box"], emit).await {
                emit("error", &format!("重启失败: {e}"));
                rollback(&*exec, &backup, emit).await;
                return Err(format!("升级失败，已回滚: {e}"));
            }
            let _ = exec.remove(&backup).await;
            emit("info", &format!("已升级到 {version}"));
            Ok(())
        });
        self.manager
            .submit(Kind::Upgrade, json!({ "version": params_version }), wf)
    }

    pub fn start(&self) -> ApiResult<crate::task::Task> {
        let exec = self.exec.clone();
        let wf = workflow(move |ctx| async move {
            let emit = &ctx.emit;
            if !exec.state().await.installed {
                return Err("sing-box 尚未安装".into());
            }
            exec.run("start", &["start", "sing-box"], emit).await?;
            emit("info", "服务已启动");
            Ok(())
        });
        self.manager.submit(Kind::Start, json!({}), wf)
    }

    pub fn stop(&self) -> ApiResult<crate::task::Task> {
        let exec = self.exec.clone();
        let wf = workflow(move |ctx| async move {
            let emit = &ctx.emit;
            if !exec.state().await.installed {
                return Err("sing-box 尚未安装".into());
            }
            exec.run("stop", &["stop", "sing-box"], emit).await?;
            emit("info", "服务已停止");
            Ok(())
        });
        self.manager.submit(Kind::Stop, json!({}), wf)
    }

    /// Apply config AND restart service in one task (single lock, no 409 race).
    pub fn apply_and_restart(&self, content: String, reason: String) -> ApiResult<crate::task::Task> {
        let params_reason = reason.clone();
        let exec = self.exec.clone();
        let wf = workflow(move |ctx| async move {
            let emit = &ctx.emit;
            emit("info", &format!("应用配置: {reason}"));
            emit("info", "$ sing-box check -c config.json");
            exec.check_config(&content, emit).await?;
            emit("info", "配置校验通过，写入文件");
            let backup = exec.backup(exec.config_path()).await.ok();
            if let Err(e) = exec.write_file(exec.config_path(), &content).await {
                emit("error", &format!("写入失败: {e}"));
                if let Some(b) = &backup {
                    let _ = exec.restore(b, exec.config_path()).await;
                }
                return Err(format!("写入配置失败，已回滚: {e}"));
            }
            emit("info", "$ systemctl daemon-reload");
            exec.run("daemon-reload", &["daemon-reload"], emit).await?;
            emit("info", "$ systemctl restart sing-box");
            exec.run("restart", &["restart", "sing-box"], emit).await?;
            let s = exec.state().await;
            emit("info", &format!("服务状态: {}", s.state_label));
            emit("info", "配置已应用并重启完成");
            Ok(())
        });
        self.manager
            .submit(Kind::Apply, json!({ "reason": params_reason }), wf)
    }
}

fn check_cancel(ctx: &WorkflowCtx) -> Result<(), String> {
    if ctx.cancelled() {
        return Err(format!("task {} canceled by user", ctx.task_id));
    }
    Ok(())
}

async fn rollback(exec: &dyn Executor, backup: &str, emit: &platform::Emit) {
    let bounded = Duration::from_secs(20);
    let fut = async {
        let _ = exec.restore_binary(backup, emit).await;
        let _ = exec.run("restart", &["restart", "sing-box"], emit).await;
    };
    if tokio::time::timeout(bounded, fut).await.is_err() {
        emit("warn", "回滚超时，请人工检查");
    }
}

// ---------------------------------------------------------------------------
// Raw config file
// ---------------------------------------------------------------------------

pub struct ConfigFile {
    exec: Arc<dyn Executor>,
    cfg: Config,
}

impl ConfigFile {
    pub fn new(cfg: &Config, exec: Arc<dyn Executor>) -> Arc<Self> {
        Arc::new(Self {
            exec,
            cfg: cfg.clone(),
        })
    }

    pub async fn get(&self) -> ApiResult<Value> {
        let path = self.cfg.config_path.clone();
        let content = match self.exec.read_file(&path).await {
            Ok(c) => c,
            Err(_) => self.exec.default_config(),
        };
        Ok(json!({
            "path": path,
            "content": content,
            "exists": self.exec.exists(&path).await,
            "size": content.len(),
        }))
    }

    pub async fn save(&self, content: &str) -> ApiResult<Value> {
        let parsed: Value = serde_json::from_str(content)
            .map_err(|e| ApiError::validation(format!("配置不是合法 JSON: {e}")))?;
        if !parsed.is_object() {
            return Err(ApiError::validation("配置根节点必须是 JSON 对象"));
        }
        let outbounds = parsed.get("outbounds");
        if outbounds.map(|v| v.as_array().map(|a| a.is_empty()).unwrap_or(true)).unwrap_or(true) {
            return Err(ApiError::validation("outbounds 不能为空"));
        }
        let noop: platform::Emit = Arc::new(|_: &str, _: &str| {});
        self.exec
            .check_config(content, &noop)
            .await
            .map_err(ApiError::validation)?;
        let path = self.cfg.config_path.clone();
        let backup = self.exec.backup(&path).await.ok();
        let pretty = serde_json::to_string_pretty(&parsed)
            .map_err(|e| ApiError::internal("cannot format config").caused_by(e))?;
        if let Err(e) = self.exec.write_file(&path, &format!("{pretty}\n")).await {
            if let Some(b) = &backup {
                let _ = self.exec.restore(b, &path).await;
            }
            return Err(ApiError::internal("写入配置失败，已回滚").caused_by(e));
        }
        Ok(json!({
            "message": "配置已保存",
            "backup": backup,
            "bytes": pretty.len(),
        }))
    }

    pub fn backups(&self) -> Vec<Value> {
        let path = &self.cfg.config_path;
        let parent = std::path::Path::new(path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        // In mock mode files live in the sandbox; expose the sandbox listing.
        let root = if self.exec.mode() == "mock" {
            self.cfg.data_dir.join("mockfs").join(
                path.trim_start_matches('/').rsplit_once('/').map(|(d, _)| d).unwrap_or(""),
            )
        } else {
            parent
        };
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let name_prefix = std::path::Path::new(path)
            .file_name()
            .map(|n| format!("{}.bak-", n.to_string_lossy()))
            .unwrap_or_default();
        let mut items: Vec<Value> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.starts_with(&name_prefix) {
                    return None;
                }
                let meta = e.metadata().ok()?;
                Some(json!({
                    "name": name,
                    "size": meta.len(),
                    "modified": chrono::DateTime::<chrono::Utc>::from(meta.modified().ok()?).to_rfc3339(),
                }))
            })
            .collect();
        items.sort_by(|a, b| b["name"].as_str().cmp(&a["name"].as_str()));
        items
    }

    pub async fn restore(&self, name: &str) -> ApiResult<Value> {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(ApiError::validation("备份名称不合法"));
        }
        let path = &self.cfg.config_path;
        let parent = if self.exec.mode() == "mock" {
            self.cfg.data_dir.join("mockfs").join(
                path.trim_start_matches('/').rsplit_once('/').map(|(d, _)| d).unwrap_or(""),
            )
        } else {
            std::path::Path::new(path).parent().unwrap_or(std::path::Path::new(".")).to_path_buf()
        };
        let backup = parent.join(name);
        let content = std::fs::read_to_string(&backup)
            .map_err(|_| ApiError::not_found("备份不存在"))?;
        let parsed: Value = serde_json::from_str(&content)
            .map_err(|_| ApiError::validation("备份内容不是合法 JSON"))?;
        let pretty = serde_json::to_string_pretty(&parsed).unwrap_or(content);
        // `save()` writes a trailing newline; keep restore byte-identical to
        // what save produces so a restore-then-read round trip is stable.
        self.exec
            .write_file(path, &format!("{pretty}\n"))
            .await
            .map_err(ApiError::internal)?;
        Ok(json!({ "message": "备份已恢复", "name": name }))
    }
}

// ---------------------------------------------------------------------------
// Dashboard read model
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct StatusSnapshot {
    pub installed: bool,
    pub version: Option<String>,
    pub active: bool,
    pub pid: Option<u32>,
    pub uptime_secs: Option<u64>,
    pub state_label: String,
    pub mode: String,
    pub latest_version: Option<String>,
    pub system: platform::SystemInfo,
    pub active_task: Option<crate::task::Task>,
    pub policy_summary: Value,
    pub config_path: String,
}

pub struct Status {
    exec: Arc<dyn Executor>,
    releases: Arc<ReleaseClient>,
    manager: Arc<Manager>,
    policy: Arc<PolicyStore>,
}

impl Status {
    pub fn new(
        exec: Arc<dyn Executor>,
        releases: Arc<ReleaseClient>,
        manager: Arc<Manager>,
        policy: Arc<PolicyStore>,
    ) -> Arc<Self> {
        Arc::new(Self {
            exec,
            releases,
            manager,
            policy,
        })
    }

    pub async fn get(&self) -> StatusSnapshot {
        let state = self.exec.state().await;
        let latest = self.releases.latest().await;
        let cfg = self.policy.get();
        StatusSnapshot {
            installed: state.installed,
            version: state.version.clone(),
            active: state.active,
            pid: state.pid,
            uptime_secs: state.uptime_secs,
            state_label: state.state_label.clone(),
            mode: self.exec.mode().to_string(),
            latest_version: latest,
            system: self.exec.info(),
            active_task: self.manager.current_task(),
            policy_summary: json!({
                "nodes": cfg.nodes.len(),
                "groups": cfg.groups.len(),
                "rules": cfg.rules.len(),
                "inbounds": cfg.inbounds.len(),
                "default_outbound": cfg.settings.default_outbound,
            }),
            config_path: self.exec.config_path().to_string(),
        }
    }
}
