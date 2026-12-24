//! Async task engine.
//!
//! - Append-only JSONL event log + in-memory index (replay on boot).
//! - Restart reconciliation: tasks left `pending`/`running` become `failed`.
//! - A single workflow may run at a time (duplicate submit -> 409).
//! - Non-blocking SSE broker: slow subscribers never block a workflow.
use crate::error::{ApiError, ApiResult};
use crate::platform::Emit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::broadcast;
use crate::ids;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Running,
    Succeeded,
    Failed,
    Canceled,
}

impl Status {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Status::Succeeded | Status::Failed | Status::Canceled)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Install,
    Restart,
    Upgrade,
    Start,
    Stop,
    Apply,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    pub seq: u64,
    pub ts: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub kind: Kind,
    pub status: Status,
    pub params: Value,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
    pub logs: Vec<LogLine>,
}

impl Task {
    fn new(kind: Kind, params: Value) -> Self {
        Self {
            id: format!("t_{}", ids::simple()),
            kind,
            status: Status::Pending,
            params,
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            finished_at: None,
            duration_ms: None,
            error: None,
            logs: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
enum Event {
    Schema { version: u32 },
    Create { task: Task },
    Log { id: String, line: LogLine },
    Status {
        id: String,
        status: Status,
        error: Option<String>,
        finished_at: Option<String>,
        duration_ms: Option<u64>,
        started_at: Option<String>,
    },
    Snapshot { tasks: Vec<Task> },
}

// ---------------------------------------------------------------------------
// Repository
// ---------------------------------------------------------------------------

pub struct Repository {
    path: PathBuf,
    tasks: RwLock<HashMap<String, Task>>,
    write_lock: Mutex<()>,
    line_count: AtomicU64,
    retention: usize,
    log_limit: usize,
}

impl Repository {
    pub fn open(dir: &PathBuf, retention: usize, log_limit: usize) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create task dir: {e}"))?;
        let path = dir.join("tasks.jsonl");
        let repo = Arc::new(Self {
            path,
            tasks: RwLock::new(HashMap::new()),
            write_lock: Mutex::new(()),
            line_count: AtomicU64::new(0),
            retention: retention.max(10),
            log_limit: log_limit.max(10),
        });
        repo.replay()?;
        Ok(repo)
    }

    fn append(&self, event: &Event) -> Result<(), String> {
        let _guard = self.write_lock.lock().map_err(|e| e.to_string())?;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("open event log: {e}"))?;
        let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| format!("append event: {e}"))?;
        self.line_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn apply(&self, event: Event) {
        let mut tasks = self.tasks.write().unwrap_or_else(|p| p.into_inner());
        match event {
            Event::Create { task } => {
                if task.logs.len() > self.log_limit {
                    let mut t = task;
                    t.logs = t.logs[t.logs.len() - self.log_limit..].to_vec();
                    tasks.insert(t.id.clone(), t);
                } else {
                    tasks.insert(task.id.clone(), task);
                }
            }
            Event::Log { id, line } => {
                if let Some(t) = tasks.get_mut(&id) {
                    t.logs.push(line);
                    if t.logs.len() > self.log_limit {
                        let drain = t.logs.len() - self.log_limit;
                        t.logs.drain(..drain);
                    }
                }
            }
            Event::Status {
                id,
                status,
                error,
                finished_at,
                duration_ms,
                started_at,
            } => {
                if let Some(t) = tasks.get_mut(&id) {
                    t.status = status;
                    t.error = error;
                    t.finished_at = finished_at;
                    t.duration_ms = duration_ms;
                    if started_at.is_some() {
                        t.started_at = started_at;
                    }
                }
            }
            Event::Snapshot { tasks: snap } => {
                tasks.clear();
                for t in snap {
                    tasks.insert(t.id.clone(), t);
                }
            }
            Event::Schema { .. } => {}
        }
    }

    fn replay(&self) -> Result<(), String> {
        if !self.path.exists() {
            self.append(&Event::Schema { version: 1 })?;
            return Ok(());
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| e.to_string())?;
        let mut n = 0u64;
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            n += 1;
            match serde_json::from_str::<Event>(line) {
                Ok(ev) => self.apply(ev),
                Err(e) => crate::logging::warn(
                    "skipping corrupt event-log line",
                    json!({ "line": n, "error": e.to_string() }),
                ),
            }
        }
        self.line_count.store(n, Ordering::Relaxed);

        // Restart reconciliation: an interrupted workflow can never resume.
        let mut reconciled = 0;
        {
            let mut tasks = self.tasks.write().unwrap_or_else(|p| p.into_inner());
            let now = chrono::Utc::now().to_rfc3339();
            for t in tasks.values_mut() {
                if !t.status.is_terminal() {
                    t.status = Status::Failed;
                    t.error = Some("interrupted by service restart".into());
                    t.finished_at = Some(now.clone());
                    reconciled += 1;
                }
            }
        }
        if reconciled > 0 {
            crate::logging::warn(
                "reconciled interrupted tasks",
                json!({ "count": reconciled }),
            );
            let tasks: Vec<Task> = self
                .tasks
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .values()
                .cloned()
                .collect();
            self.append(&Event::Snapshot { tasks })?;
        }
        self.maybe_compact()?;
        Ok(())
    }

    fn maybe_compact(&self) -> Result<(), String> {
        let snap: Vec<Task> = self
            .tasks
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        let threshold = (self.retention as u64).saturating_mul(12).max(500);
        if self.line_count.load(Ordering::Relaxed) < threshold && snap.len() <= self.retention {
            return Ok(());
        }
        let _guard = self.write_lock.lock().map_err(|e| e.to_string())?;
        let mut kept: Vec<Task> = snap
            .into_iter()
            .collect::<Vec<_>>()
            .into_iter()
            .collect();
        kept.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        kept.truncate(self.retention);
        let mut tmp = self.path.clone();
        tmp.set_extension("jsonl.compacting");
        let mut out = String::new();
        out.push_str(&serde_json::to_string(&Event::Schema { version: 1 }).map_err(|e| e.to_string())?);
        out.push('\n');
        out.push_str(&serde_json::to_string(&Event::Snapshot { tasks: kept }).map_err(|e| e.to_string())?);
        out.push('\n');
        std::fs::write(&tmp, out).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        self.line_count.store(2, Ordering::Relaxed);
        Ok(())
    }

    pub fn create(&self, task: &Task) -> Result<(), String> {
        self.append(&Event::Create { task: task.clone() })?;
        self.apply(Event::Create { task: task.clone() });
        Ok(())
    }

    pub fn append_log(&self, id: &str, line: LogLine) {
        if self.append(&Event::Log { id: id.to_string(), line: line.clone() }).is_err() {
            return;
        }
        self.apply(Event::Log { id: id.to_string(), line });
    }

    pub fn set_status(&self, id: &str, status: Status, error: Option<String>, duration_ms: Option<u64>, started_at: Option<String>) {
        let finished_at = status.is_terminal().then(|| chrono::Utc::now().to_rfc3339());
        let ev = Event::Status {
            id: id.to_string(),
            status,
            error,
            finished_at,
            duration_ms,
            started_at,
        };
        if self.append(&ev).is_ok() {
            self.apply(ev);
        }
    }

    pub fn get(&self, id: &str) -> Option<Task> {
        self.tasks
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    pub fn list(&self, limit: usize, offset: usize) -> (Vec<Task>, usize) {
        let tasks = self.tasks.read().unwrap_or_else(|p| p.into_inner());
        let mut all: Vec<Task> = tasks.values().cloned().collect();
        all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let total = all.len();
        let items = all.into_iter().skip(offset).take(limit).collect();
        (items, total)
    }
}

// ---------------------------------------------------------------------------
// SSE broker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct TaskEvent {
    pub seq: i64,
    pub kind: String, // log | status | done
    pub payload: Value,
}

pub struct Broker {
    channels: Mutex<HashMap<String, broadcast::Sender<TaskEvent>>>,
}

impl Broker {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            channels: Mutex::new(HashMap::new()),
        })
    }

    pub fn subscribe(&self, id: &str) -> broadcast::Receiver<TaskEvent> {
        let mut map = self.channels.lock().unwrap_or_else(|p| p.into_inner());
        let tx = map
            .entry(id.to_string())
            .or_insert_with(|| broadcast::channel(512).0);
        tx.subscribe()
    }

    pub fn publish(&self, id: &str, event: TaskEvent) {
        let map = self.channels.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = map.get(id) {
            // Non-blocking: dropped if there are no subscribers.
            let _ = tx.send(event);
        }
    }

    pub fn drop_channel(&self, id: &str) {
        let mut map = self.channels.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(id);
    }
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

pub struct WorkflowCtx {
    pub task_id: String,
    pub emit: Emit,
    pub cancelled: Arc<AtomicBool>,
}

impl WorkflowCtx {
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

pub type WorkflowFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'static>>;
pub type Workflow = Box<dyn FnOnce(WorkflowCtx) -> WorkflowFuture + Send + 'static>;

pub struct Manager {
    repo: Arc<Repository>,
    broker: Arc<Broker>,
    current: Mutex<Option<String>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Manager {
    pub fn new(repo: Arc<Repository>, broker: Arc<Broker>) -> Arc<Self> {
        Arc::new(Self {
            repo,
            broker,
            current: Mutex::new(None),
            cancels: Mutex::new(HashMap::new()),
        })
    }

    pub fn current_task(&self) -> Option<Task> {
        let id = self.current.lock().ok().and_then(|c| c.clone());
        id.and_then(|i| self.repo.get(&i)).filter(|t| !t.status.is_terminal())
    }

    pub fn submit(self: &Arc<Self>, kind: Kind, params: Value, workflow: Workflow) -> ApiResult<Task> {
        {
            let cur = self.current.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(id) = cur.as_ref() {
                if let Some(t) = self.repo.get(id) {
                    if !t.status.is_terminal() {
                        return Err(ApiError::conflict(format!(
                            "a task is already running: {id}"
                        ))
                        .with_details(vec![json!({ "task_id": id, "kind": t.kind })]));
                    }
                }
            }
        }

        let task = Task::new(kind, params);
        self.repo
            .create(&task)
            .map_err(|e| ApiError::internal("cannot persist task").caused_by(e))?;
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = Some(task.id.clone());

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(task.id.clone(), cancel.clone());

        let seq = Arc::new(AtomicU64::new(0));
        let emit: Emit = {
            let repo = self.repo.clone();
            let broker = self.broker.clone();
            let id = task.id.clone();
            Arc::new(move |level: &str, message: &str| {
                let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
                let line = LogLine {
                    seq: n,
                    ts: chrono::Utc::now().to_rfc3339(),
                    level: level.to_string(),
                    message: message.to_string(),
                };
                repo.append_log(&id, line.clone());
                broker.publish(
                    &id,
                    TaskEvent {
                        seq: n as i64,
                        kind: "log".into(),
                        payload: serde_json::to_value(&line).unwrap_or(Value::Null),
                    },
                );
            })
        };

        let ctx = WorkflowCtx {
            task_id: task.id.clone(),
            emit,
            cancelled: cancel,
        };

        let manager = self.clone();
        let id = task.id.clone();
        tokio::spawn(async move {
            manager
                .repo
                .set_status(&id, Status::Running, None, None, Some(chrono::Utc::now().to_rfc3339()));
            manager.broker.publish(
                &id,
                TaskEvent {
                    seq: 0,
                    kind: "status".into(),
                    payload: json!({ "status": "running" }),
                },
            );

            let started = Instant::now();
            let result = workflow(ctx).await;
            let elapsed = started.elapsed().as_millis() as u64;

            let final_status = if manager.is_cancelled(&id) && !matches!(result, Ok(())) {
                Status::Canceled
            } else {
                match &result {
                    Ok(()) => Status::Succeeded,
                    Err(_) => Status::Failed,
                }
            };
            let error = match &result {
                Ok(()) => None,
                Err(e) => Some(e.clone()),
            };
            manager
                .repo
                .set_status(&id, final_status, error.clone(), Some(elapsed), None);
            manager.broker.publish(
                &id,
                TaskEvent {
                    seq: i64::MAX - 1,
                    kind: "status".into(),
                    payload: json!({ "status": final_status, "error": error }),
                },
            );
            manager.broker.publish(
                &id,
                TaskEvent {
                    seq: i64::MAX,
                    kind: "done".into(),
                    payload: json!({ "status": final_status }),
                },
            );
            // Release the broadcast ring buffer once the terminal event is in
            // flight. Receivers already subscribed still drain buffered events
            // (including `done`) before observing `RecvError::Closed`; without
            // this, every finished task would retain a 512-slot buffer forever.
            manager.broker.drop_channel(&id);
            {
                let mut cur = manager.current.lock().unwrap_or_else(|p| p.into_inner());
                if cur.as_deref() == Some(id.as_str()) {
                    *cur = None;
                }
            }
            manager
                .cancels
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            let _ = manager.repo.maybe_compact();
            let status_label = serde_json::to_string(&final_status).unwrap_or_default();
            crate::logging::info(
                "task finished",
                json!({ "task_id": id, "status": status_label, "duration_ms": elapsed }),
            );
        });

        Ok(task)
    }

    fn is_cancelled(&self, id: &str) -> bool {
        self.cancels
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned())
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    pub fn cancel(&self, id: &str) -> ApiResult<Task> {
        let task = self.repo.get(id).ok_or_else(|| ApiError::not_found("task not found"))?;
        if task.status.is_terminal() {
            return Err(ApiError::conflict("task has already finished"));
        }
        if let Some(c) = self.cancels.lock().ok().and_then(|m| m.get(id).cloned()) {
            c.store(true, Ordering::Relaxed);
        }
        Ok(self.repo.get(id).unwrap_or(task))
    }

    pub async fn shutdown(&self, timeout: Duration) {
        for c in self
            .cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
        {
            c.store(true, Ordering::Relaxed);
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.current_task().is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        crate::logging::warn("shutdown timeout: a workflow is still running", json!({}));
    }
}
