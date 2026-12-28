//! Runtime observability through the sing-box Clash API.
//!
//! The panel never talks to the kernel's data plane directly: sing-box exposes
//! `experimental.clash_api` on localhost, and we aggregate its snapshots into
//! the shapes the dashboard needs (rates, history, domain stats).
//!
//! The HTTP client is built on `hyper`, which is already in the dependency
//! graph via axum. That keeps the Windows-GNU build free of new C libraries.
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::net::TcpStream;

const HISTORY_CAP: usize = 120;
const DOMAIN_CAP: usize = 2000;
const SEEN_CAP: usize = 20_000;
/// Default client-side deadline for ordinary Clash API calls.
const API_TIMEOUT: Duration = Duration::from_secs(5);
/// Extra time on top of a probe's own `timeout_ms`, so sing-box's 504 answer
/// arrives before our HTTP deadline fires.
const PROBE_GRACE: Duration = Duration::from_millis(2000);
/// Pause before the single retry of a timed-out probe.
const PROBE_RETRY_DELAY: Duration = Duration::from_millis(200);
/// The retry never waits longer than this, which bounds one target's worst
/// case at timeout + 0.2 s + 3 s instead of doubling the full timeout.
const PROBE_RETRY_CAP_MS: u64 = 3000;
/// Proxied targets are probed at most this many at a time: they all share one
/// node, and firing every handshake at once only adds queueing delay.
const MAX_CONCURRENT_PROXY_PROBES: usize = 2;

/// Join a small fixed-size set of futures without pulling in `futures-util`.
/// All probes share the same timeout, so order is preserved by polling the
/// same index every round.
async fn futures_join<F, T>(futures: Vec<F>) -> Vec<T>
where
    F: std::future::Future<Output = T>,
{
    let mut pending: Vec<Option<std::pin::Pin<Box<F>>>> = futures
        .into_iter()
        .map(|f| Some(Box::pin(f)))
        .collect();
    let mut done: Vec<Option<T>> = (0..pending.len()).map(|_| None).collect();
    let mut remaining = pending.len();
    while remaining > 0 {
        let mut ready: Option<(usize, T)> = None;
        {
            let mut i = 0;
            while i < pending.len() {
                if let Some(fut) = pending[i].as_mut() {
                    let waker = futures_waker();
                    let mut cx = std::task::Context::from_waker(&waker);
                    if let std::task::Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                        ready = Some((i, v));
                        break;
                    }
                }
                i += 1;
            }
        }
        match ready {
            Some((i, v)) => {
                pending[i] = None;
                done[i] = Some(v);
                remaining -= 1;
            }
            // No future is ready: yield so the reactor can make progress.
            None => tokio::task::yield_now().await,
        }
    }
    done.into_iter().flatten().collect()
}

fn futures_waker() -> std::task::Waker {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Flag(AtomicBool);
    impl std::task::Wake for Flag {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &std::sync::Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    std::task::Waker::from(std::sync::Arc::new(Flag(AtomicBool::new(false))))
}

/// Complete JSON values in a stream buffer. sing-box streams one JSON object
/// per line (`{"inuse":0,...}\n{"inuse":4882432,...}\n`); a pretty-printed
/// one-shot body only parses once the whole buffer is complete, which is
/// handled by the whole-buffer fallback.
fn parse_json_lines(buf: &[u8]) -> Vec<Value> {
    let Ok(text) = std::str::from_utf8(buf) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    if out.is_empty() {
        if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
            out.push(v);
        }
    }
    out
}

#[derive(Clone)]
pub struct ClashClient {
    addr: String,
    secret: String,
}

impl ClashClient {
    pub fn new(addr: &str, secret: &str) -> Self {
        Self {
            addr: addr.trim().to_string(),
            secret: secret.trim().to_string(),
        }
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    pub fn is_configured(&self) -> bool {
        !self.addr.is_empty()
    }

    async fn open(
        &self,
        method: &str,
        path: &str,
    ) -> Result<(StatusCode, hyper::body::Incoming), String> {
        self.open_with_budget(method, path, API_TIMEOUT).await
    }

    /// `budget` bounds the wait for the response headers. Delay probes pass
    /// their own timeout plus a grace period: sing-box holds the request for
    /// up to `timeout` ms and then answers 504, so a fixed 5 s deadline would
    /// race with a 5 s probe and turn a real 504 into "clash api request
    /// timeout".
    async fn open_with_budget(
        &self,
        method: &str,
        path: &str,
        budget: Duration,
    ) -> Result<(StatusCode, hyper::body::Incoming), String> {
        let stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&self.addr))
            .await
            .map_err(|_| "clash api connect timeout".to_string())?
            .map_err(|e| format!("clash api unreachable at {}: {e}", self.addr))?;

        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| format!("clash api handshake failed: {e}"))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", self.addr.clone())
            .header("Accept", "application/json");
        if !self.secret.is_empty() {
            builder = builder.header("Authorization", format!("Bearer {}", self.secret));
        }
        let req = builder
            .body(Empty::<Bytes>::new())
            .map_err(|e| e.to_string())?;

        let resp = tokio::time::timeout(budget, sender.send_request(req))
            .await
            .map_err(|_| "clash api request timeout".to_string())?
            .map_err(|e| format!("clash api request failed: {e}"))?;
        Ok((resp.status(), resp.into_body()))
    }

    fn decode_json(path: &str, status: StatusCode, bytes: &[u8]) -> Result<Value, String> {
        if status == StatusCode::NO_CONTENT {
            return Ok(Value::Null);
        }
        let text = String::from_utf8_lossy(bytes);
        if !status.is_success() {
            let brief: String = text.chars().take(200).collect();
            return Err(format!("clash api {path} -> {status}: {brief}"));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| format!("clash api returned invalid json: {e}"))
    }

    async fn send(&self, method: &str, path: &str) -> Result<Value, String> {
        self.send_with_budget(method, path, API_TIMEOUT).await
    }

    async fn send_with_budget(
        &self,
        method: &str,
        path: &str,
        budget: Duration,
    ) -> Result<Value, String> {
        let (status, mut body) = self.open_with_budget(method, path, budget).await?;
        if status == StatusCode::NO_CONTENT {
            return Ok(Value::Null);
        }
        // Bound the body read too: a streaming endpoint would otherwise pin
        // this request forever.
        let bytes = tokio::time::timeout(budget, body.collect())
            .await
            .map_err(|_| "clash api body timeout".to_string())?
            .map_err(|e| format!("clash api body error: {e}"))?
            .to_bytes();
        Self::decode_json(path, status, &bytes)
    }

    /// Send a request and return the first usable JSON value from a streaming
    /// response. sing-box's `/memory` emits a JSON line every second (the very
    /// first one has `inuse: 0`) and never closes the body, so waiting for EOF
    /// never returns.
    async fn send_first_json(
        &self,
        method: &str,
        path: &str,
        wait: Duration,
        need_nonzero_inuse: bool,
    ) -> Result<Value, String> {
        let (status, mut body) = self.open(method, path).await?;
        let deadline = tokio::time::Instant::now() + wait;
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let vals = parse_json_lines(&buf);
            if let Some(v) = vals.iter().find(|v| {
                !need_nonzero_inuse || v.get("inuse").and_then(Value::as_u64).unwrap_or(0) > 0
            }) {
                return Ok(v.clone());
            }
            let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remain.is_zero() {
                break;
            }
            match tokio::time::timeout(remain, body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    if let Some(data) = frame.data_ref() {
                        buf.extend_from_slice(data);
                    }
                }
                Ok(Some(Err(e))) => return Err(format!("clash api body error: {e}")),
                Ok(None) | Err(_) => break,
            }
        }
        if let Some(v) = parse_json_lines(&buf).into_iter().last() {
            return Ok(v);
        }
        Self::decode_json(path, status, &buf)
    }

    pub async fn connections(&self) -> Result<Value, String> {
        self.send("GET", "/connections").await
    }

    pub async fn memory(&self) -> Result<Value, String> {
        // Streaming endpoint: take the first populated snapshot instead of
        // waiting for EOF (see `send_first_json`). The first line reports 0,
        // the next tick arrives after 1 s; cap the wait so a slow/stuck stream
        // cannot delay the dashboard poll by seconds.
        self.send_first_json("GET", "/memory", Duration::from_millis(1200), true)
            .await
    }

    pub async fn proxies(&self) -> Result<Value, String> {
        self.send("GET", "/proxies").await
    }

    pub async fn version(&self) -> Result<Value, String> {
        self.send("GET", "/version").await
    }

    pub async fn delay(&self, name: &str, url: &str, timeout_ms: u64) -> Result<u64, String> {
        let path = format!(
            "/proxies/{}/delay?url={}&timeout={timeout_ms}",
            pct(name),
            pct(url)
        );
        // sing-box answers only when the probe finishes or its own deadline
        // expires, so the HTTP budget must outlive `timeout_ms`.
        let budget = Duration::from_millis(timeout_ms) + PROBE_GRACE;
        let v = self.send_with_budget("GET", &path, budget).await?;
        v.get("delay")
            .and_then(|d| d.as_u64())
            .ok_or_else(|| "delay response missing field".to_string())
    }

    pub async fn close_connection(&self, id: &str) -> Result<(), String> {
        self.send("DELETE", &format!("/connections/{}", pct(id)))
            .await
            .map(|_| ())
    }

    pub async fn close_all(&self) -> Result<(), String> {
        self.send("DELETE", "/connections").await.map(|_| ())
    }
}

/// True when a probe failure is a deadline miss rather than a refusal: the
/// Clash API answered `504 Gateway Timeout` (`{"message":"Timeout"}` from
/// sing-box's `context.WithTimeout`) or our own HTTP budget ran out. A 503
/// (`An error occurred in the delay test`) is a dial/HTTP error and is not
/// retried — it fails in milliseconds and would fail again the same way.
pub fn is_timeout_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    // sing-box's 504 body says {"message":"Timeout"}; 503 bodies carry the
    // probe URL instead — including its `timeout=3000` query — so a bare
    // "timeout" match would misclassify every 503 as a timeout.
    if lower.contains("504") || lower.contains("gateway timeout") || lower.contains("timed out") {
        return true;
    }
    // Our own HTTP budget messages.
    lower.contains("clash api request timeout")
        || lower.contains("clash api body timeout")
        || lower.contains("clash api connect timeout")
}

/// Probe one target, giving a timed-out attempt exactly one more chance. The
/// retry is capped at `PROBE_RETRY_CAP_MS` so a dead node cannot stretch the
/// round by another full timeout; if the retry fails too, the original error
/// (which names the configured timeout) is reported.
async fn delay_with_retry(
    client: &ClashClient,
    target: &str,
    url: &str,
    timeout_ms: u64,
) -> Result<u64, String> {
    match client.delay(target, url, timeout_ms).await {
        Ok(ms) => Ok(ms),
        Err(first) if is_timeout_error(&first) => {
            tokio::time::sleep(PROBE_RETRY_DELAY).await;
            let retry_ms = timeout_ms.min(PROBE_RETRY_CAP_MS);
            match client.delay(target, url, retry_ms).await {
                Ok(ms) => Ok(ms),
                Err(_) => Err(first),
            }
        }
        Err(e) => Err(e),
    }
}

/// Minimal percent-encoding for path segments / query values.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Default)]
struct Inner {
    history: VecDeque<Value>,
    last: Option<(Instant, u64, u64)>,
    /// Last latency probe round: `(when, target fingerprint, payload)`.
    latency: Option<(Instant, String, Value)>,
    domains: HashMap<String, u64>,
    seen: HashSet<String>,
    blocked: u64,
    queries: u64,
    /// Last non-zero memory sample. `/memory` streams on a ~1s tick, so the
    /// first populated line costs ~2s; reuse it briefly across polls.
    mem: Option<(Instant, u64)>,
    /// Previous (upload, download) byte counters per connection id, used to
    /// derive per-connection rates for the dashboard's live connection list.
    conn_last: HashMap<String, (Instant, u64, u64)>,
}

pub struct Runtime {
    cfg: crate::config::Config,
    client: ClashClient,
    inner: Mutex<Inner>,
    /// Serializes explicit latency probe rounds so an auto refresh and a
    /// manual click cannot stack probes on the kernel.
    probe_lock: tokio::sync::Mutex<()>,
    /// Maps LAN source IPs to device names (DHCP leases / hosts / PTR).
    devnames: crate::devnames::DeviceNames,
}

impl Runtime {
    pub fn new(cfg: &crate::config::Config, secret: &str) -> Arc<Self> {
        Arc::new(Self {
            cfg: cfg.clone(),
            client: ClashClient::new(&cfg.clash_api, secret),
            inner: Mutex::new(Inner::default()),
            probe_lock: tokio::sync::Mutex::new(()),
            devnames: crate::devnames::DeviceNames::new(),
        })
    }

    pub fn client(&self) -> &ClashClient {
        &self.client
    }

    pub fn is_mock(&self) -> bool {
        !self.cfg.is_real()
    }

    /// Aggregated dashboard payload. Never fails: an unreachable Clash API is
    /// reported as `available: false` so the UI can show a precise hint.
    pub async fn snapshot(self: &Arc<Self>, targets: &[crate::latency::Target]) -> Value {
        if self.is_mock() {
            // Same rule as the live path: the overview never starts a probe
            // round; it only reports the last cached latency block so the
            // panel's own refresh interval stays in control.
            let mut v = self.mock_snapshot();
            v["latency"] = self.cached_latency();
            return v;
        }
        if !self.client.is_configured() {
            return json!({
                "available": false,
                "mock": false,
                "error": "Clash API 未配置：请先在“设置 → 内核”中填写监听地址",
                "clash_api": "",
                "connections": 0,
                "memory_bytes": 0,
                "upload_total": 0,
                "download_total": 0,
                "upload_rate": 0,
                "download_rate": 0,
                "history": [],
                "dns": { "source": "none", "queries": 0, "blocked": 0, "avg_ms": Value::Null, "top_blocked": [] },
                "latency": Value::Null,
            });
        }
        match self.live_snapshot().await {
            Ok(mut v) => {
                // Probes are driven explicitly by the UI (`refresh_latency`),
                // so the overview never blocks on — or starts — a probe round;
                // it just serves whatever was measured last.
                v["latency"] = self.cached_latency();
                v
            }
            Err(e) => json!({
                "available": false,
                "mock": false,
                "error": e,
                "clash_api": self.client.addr(),
                "connections": 0,
                "memory_bytes": 0,
                "upload_total": 0,
                "download_total": 0,
                "upload_rate": 0,
                "download_rate": 0,
                "history": [],
                "dns": { "source": "none", "queries": 0, "blocked": 0, "avg_ms": Value::Null, "top_blocked": [] },
                "latency": Value::Null,
            }),
        }
    }

    async fn live_snapshot(&self) -> Result<Value, String> {
        let conns = self.client.connections().await?;
        let cached_mem = {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.mem
                .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
                .map(|(_, v)| v)
        };
        let mem_bytes = match cached_mem {
            Some(v) => v,
            None => {
                let mem = self.client.memory().await.unwrap_or(Value::Null);
                let v = mem.get("inuse").and_then(|x| x.as_u64()).unwrap_or(0);
                // Cache the reading even when it is 0 (stream gave no second
                // line): otherwise every 3 s dashboard poll pays the timeout.
                let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                g.mem = Some((Instant::now(), v));
                v
            }
        };

        let mut count = 0u64;
        // Sum over flows that are still open. Only a fallback: a closed flow
        // drops out of this sum, so it under-reports (often to 0) while
        // traffic is flowing.
        let mut open_up = 0u64;
        let mut open_down = 0u64;
        let mut new_domains: Vec<(String, String, bool)> = Vec::new();

        if let Some(items) = conns.get("connections").and_then(|v| v.as_array()) {
            count = items.len() as u64;
            for c in items {
                open_up += c.get("upload").and_then(|v| v.as_u64()).unwrap_or(0);
                open_down += c.get("download").and_then(|v| v.as_u64()).unwrap_or(0);

                let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let host = c
                    .get("metadata")
                    .and_then(|m| m.get("host"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if host.is_empty() || id.is_empty() {
                    continue;
                }
                let rejected = c
                    .get("chains")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter().any(|x| {
                            let s = x.as_str().unwrap_or("").to_ascii_lowercase();
                            s == "block" || s == "reject" || s == "reject-drop"
                        })
                    })
                    .unwrap_or(false);
                new_domains.push((id.to_string(), host.to_string(), rejected));
            }
        }

        // `uploadTotal` / `downloadTotal` are sing-box's cumulative counters
        // over every flow since the kernel started, closed ones included, so a
        // delta between two polls is the real throughput. Older kernels that
        // omit them fall back to the open-flow sum.
        let (up_total, down_total, cumulative) = match (
            conns.get("uploadTotal").and_then(|v| v.as_u64()),
            conns.get("downloadTotal").and_then(|v| v.as_u64()),
        ) {
            (Some(u), Some(d)) => (u, d, true),
            _ => (open_up, open_down, false),
        };

        let (up_rate, down_rate) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            let rates = traffic_rate(g.last, now, up_total, down_total, cumulative);
            g.last = Some((now, up_total, down_total));
            rates
        };

        {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            for (id, host, rejected) in new_domains {
                // One connection is counted once, no matter how many polls it
                // survives; otherwise long-lived flows inflate the numbers.
                if !g.seen.insert(id) {
                    continue;
                }
                g.queries += 1;
                if rejected {
                    g.blocked += 1;
                }
                *g.domains.entry(host).or_insert(0) += 1;
            }
            if g.seen.len() > SEEN_CAP {
                g.seen.clear();
            }
            if g.domains.len() > DOMAIN_CAP {
                let mut v: Vec<(String, u64)> = g.domains.drain().collect();
                v.sort_by(|a, b| b.1.cmp(&a.1));
                v.truncate(DOMAIN_CAP / 2);
                g.domains = v.into_iter().collect();
            }
            let point = json!({
                "t": chrono::Utc::now().timestamp(),
                "up": up_rate,
                "down": down_rate,
                "conns": count,
                "mem": mem_bytes,
            });
            g.history.push_back(point);
            while g.history.len() > HISTORY_CAP {
                g.history.pop_front();
            }
        }

        let (history, dns) = {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let mut top: Vec<(&String, &u64)> = g.domains.iter().collect();
            top.sort_by(|a, b| b.1.cmp(a.1));
            let top_blocked: Vec<Value> = top
                .iter()
                .take(5)
                .map(|(d, c)| json!({ "domain": d, "count": c }))
                .collect();
            (
                Value::Array(g.history.iter().cloned().collect()),
                json!({
                    "source": "connections",
                    "queries": g.queries,
                    "blocked": g.blocked,
                    "avg_ms": Value::Null,
                    "top_blocked": top_blocked,
                }),
            )
        };

        Ok(json!({
            "available": true,
            "mock": false,
            "clash_api": self.client.addr(),
            "connections": count,
            "memory_bytes": mem_bytes,
            "upload_total": up_total,
            "download_total": down_total,
            "upload_rate": up_rate,
            "download_rate": down_rate,
            "history": history,
            "dns": dns,
        }))
    }

    /// Last measured latency block, or `null` before the first probe round.
    pub fn cached_latency(&self) -> Value {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.latency
            .as_ref()
            .map(|(_, _, v)| v.clone())
            .unwrap_or(Value::Null)
    }

    /// Drop the cached latency block (called after the target list changes so
    /// the next refresh cannot be deduplicated against an older fingerprint).
    pub fn invalidate_latency(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.latency = None;
    }

    /// Probe every configured target right now. Serialized so an auto refresh
    /// and a manual click share one round of probes; a round started less than
    /// 2 s ago for the exact same target list is reused.
    pub async fn refresh_latency(
        &self,
        default_outbound: &str,
        targets: &[crate::latency::Target],
    ) -> Value {
        self.refresh_latency_inner(default_outbound, targets, false).await
    }

    /// Manual refresh (user clicked / saved targets): skip the short reuse
    /// window so the click always produces fresh readings.
    pub async fn refresh_latency_force(
        &self,
        default_outbound: &str,
        targets: &[crate::latency::Target],
    ) -> Value {
        self.refresh_latency_inner(default_outbound, targets, true).await
    }

    async fn refresh_latency_inner(
        &self,
        default_outbound: &str,
        targets: &[crate::latency::Target],
        force: bool,
    ) -> Value {
        let _guard = self.probe_lock.lock().await;
        let fp = latency_fingerprint(default_outbound, targets);
        if !force {
            let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((at, cached_fp, v)) = &g.latency {
                if cached_fp == &fp && at.elapsed() < Duration::from_millis(2000) {
                    return v.clone();
                }
            }
        }
        let value = self.probe_latency(default_outbound, targets).await;
        if !value.is_null() {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.latency = Some((Instant::now(), fp, value.clone()));
        }
        value
    }

    /// One probe round: targets run concurrently, `via == "direct"` through the
    /// built-in `direct` outbound and `via == "proxy"` through the policy's
    /// default outbound. Each target has its own timeout, so a single
    /// unreachable site costs at most its own timeout.
    ///
    /// Two guard rails keep a slow node from painting the strip red: proxied
    /// targets share at most `MAX_CONCURRENT_PROXY_PROBES` slots, and a probe
    /// that times out (sing-box 504) is retried once — the handshake through a
    /// flaky tunnel is bimodal, so a second attempt usually lands in 0.5–1.5 s.
    async fn probe_latency(
        &self,
        default_outbound: &str,
        targets: &[crate::latency::Target],
    ) -> Value {
        if self.is_mock() {
            return mock_latency(targets);
        }
        if targets.is_empty() {
            return Value::Null;
        }
        let proxy_slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PROXY_PROBES));
        let futures = targets
            .iter()
            .map(|t| {
                let proxied = t.via != crate::latency::VIA_DIRECT;
                let target = if proxied {
                    default_outbound.trim().to_string()
                } else {
                    "direct".to_string()
                };
                let slots = proxy_slots.clone();
                async move {
                    let (value, error) = if target.is_empty() {
                        (Value::Null, Some("没有可用的出站".to_string()))
                    } else {
                        // Held across the probe; dropped (releasing the slot)
                        // when this target finishes.
                        let _permit = if proxied {
                            slots.acquire().await.ok()
                        } else {
                            None
                        };
                        match delay_with_retry(&self.client, &target, &t.url, t.timeout_ms).await {
                            Ok(ms) => (json!(ms), None),
                            Err(e) => (Value::Null, Some(e.chars().take(140).collect::<String>())),
                        }
                    };
                    json!({
                        "key": t.key,
                        "label": t.label,
                        "url": t.url,
                        "via": t.via,
                        "timeout_ms": t.timeout_ms,
                        "value": value,
                        "error": error,
                    })
                }
            })
            .collect::<Vec<_>>();
        let items = futures_join(futures).await;
        json!({
            "measured_at": chrono::Utc::now().timestamp_millis(),
            "items": items,
        })
    }

    /// Single-target delay probe used by the proxy table. Distinct from
    /// `latency()`, which probes four well-known sites for the dashboard.
    /// Mock mode returns a deterministic value so the UI stays usable.
    pub async fn probe(&self, target: &str, url: &str, timeout_ms: u64) -> Result<u64, String> {
        if self.is_mock() {
            let seed = target
                .bytes()
                .fold(7u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
            return Ok(12 + seed % 220);
        }
        self.client.delay(target, url, timeout_ms).await
    }

    /// Live connections, flattened for the table view.
    pub async fn connections(&self) -> Result<Value, String> {
        if self.is_mock() {
            return Ok(mock_connections());
        }
        let v = self.client.connections().await?;
        let mut rows = Vec::new();
        if let Some(items) = v.get("connections").and_then(|x| x.as_array()) {
            for c in items {
                let meta = c.get("metadata").cloned().unwrap_or(Value::Null);
                rows.push(json!({
                    "id": c.get("id").cloned().unwrap_or(Value::Null),
                    "host": meta.get("host").cloned().unwrap_or(Value::Null),
                    "source_ip": meta.get("sourceIP").cloned().unwrap_or(Value::Null),
                    "device_name": Value::Null,
                    "destination": format!(
                        "{}:{}",
                        meta.get("destinationIP").and_then(|x| x.as_str()).unwrap_or("-"),
                        meta.get("destinationPort").and_then(|x| x.as_str()).unwrap_or("-"),
                    ),
                    "network": meta.get("network").cloned().unwrap_or(Value::Null),
                    "rule": c.get("rule").cloned().unwrap_or(Value::Null),
                    "rule_payload": c.get("rulePayload").cloned().unwrap_or(Value::Null),
                    "chains": c.get("chains").cloned().unwrap_or(Value::Null),
                    "upload": c.get("upload").cloned().unwrap_or(json!(0)),
                    "download": c.get("download").cloned().unwrap_or(json!(0)),
                    "start": c.get("start").cloned().unwrap_or(Value::Null),
                }));
            }
        }
        rows.sort_by(|a, b| {
            let x = b["download"].as_u64().unwrap_or(0) + b["upload"].as_u64().unwrap_or(0);
            let y = a["download"].as_u64().unwrap_or(0) + a["upload"].as_u64().unwrap_or(0);
            x.cmp(&y)
        });
        let payload = json!({ "items": rows, "total": rows.len(), "mock": false });
        let mut payload = self.with_connection_rates(payload);
        if let Some(items) = payload.get_mut("items").and_then(|v| v.as_array_mut()) {
            self.devnames.annotate(items.as_mut_slice()).await;
        }
        Ok(payload)
    }

    /// Adds `upload_rate` / `download_rate` (bytes per second) to every row by
    /// diffing the byte counters against the previous poll of the same
    /// connection id. A connection seen for the first time reports 0 — its
    /// totals are still shown — and rates appear on the next poll. Ids that
    /// vanished from the response are dropped so the map cannot grow forever.
    fn with_connection_rates(&self, mut payload: Value) -> Value {
        let now = Instant::now();
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(items) = payload.get_mut("items").and_then(|v| v.as_array_mut()) {
            for row in items.iter_mut() {
                let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                let up = row.get("upload").and_then(|v| v.as_u64()).unwrap_or(0);
                let down = row.get("download").and_then(|v| v.as_u64()).unwrap_or(0);
                let (up_rate, down_rate) =
                    rate_from_delta(g.conn_last.get(&id).copied(), now, up, down);
                g.conn_last.insert(id.clone(), (now, up, down));
                seen.insert(id);
                row["upload_rate"] = json!(up_rate);
                row["download_rate"] = json!(down_rate);
            }
        }
        g.conn_last.retain(|k, _| seen.contains(k));
        payload
    }

    /// Proxy/group listing for the "代理" page, including the current
    /// selection of every selector.
    pub async fn proxies(&self) -> Result<Value, String> {
        if self.is_mock() {
            return Ok(mock_proxies());
        }
        let v = self.client.proxies().await?;
        let proxies = v.get("proxies").cloned().unwrap_or(json!({}));
        let mut groups = Vec::new();
        let mut nodes = Vec::new();
        if let Some(map) = proxies.as_object() {
            for (name, p) in map {
                let kind = p.get("type").and_then(|x| x.as_str()).unwrap_or("");
                let item = json!({
                    "name": name,
                    "type": kind,
                    "now": p.get("now").cloned().unwrap_or(Value::Null),
                    "all": p.get("all").cloned().unwrap_or(json!([])),
                    "history": p.get("history").cloned().unwrap_or(json!([])),
                });
                let group_like = matches!(
                    kind.to_ascii_lowercase().as_str(),
                    "selector" | "urltest" | "fallback" | "loadbalance"
                );
                if group_like {
                    groups.push(item);
                } else {
                    nodes.push(item);
                }
            }
        }
        Ok(json!({ "groups": groups, "nodes": nodes, "mock": false }))
    }

    /// Closes every connection, or one by id.
    pub async fn close(&self, id: Option<&str>) -> Result<(), String> {
        if self.is_mock() {
            return Ok(());
        }
        match id {
            Some(id) => self.client.close_connection(id).await,
            None => self.client.close_all().await,
        }
    }

    fn mock_snapshot(&self) -> Value {
        let now = chrono::Utc::now().timestamp();
        let base = (now / 3) as f64;
        let mut history = Vec::with_capacity(HISTORY_CAP);
        for i in (0..HISTORY_CAP).rev() {
            let t = now - (i as i64) * 2;
            let wave = (t as f64 / 7.0).sin().abs();
            history.push(json!({
                "t": t,
                "up": ((wave * 7_400.0) + 400.0 + (base % 17.0)) as u64,
                "down": ((wave * 22_000.0) + 1_200.0 + (base % 31.0)) as u64,
                "conns": (96.0 + wave * 28.0) as u64,
                "mem": (98.0 * 1024.0 * 1024.0 + wave * 4.0 * 1024.0 * 1024.0) as u64,
            }));
        }
        // Derive the headline numbers from the newest history point so the
        // cards and the right edge of the charts agree, exactly like the live
        // path where both come from the same poll.
        let last = history.last().cloned().unwrap_or(Value::Null);
        let pick = |k: &str| last.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        let domains = [
            "api.example.com",
            "cdn.example.net",
            "static.example.org",
            "telemetry.example.com",
            "update.example.net",
        ];
        let top_blocked: Vec<Value> = domains
            .iter()
            .enumerate()
            .map(|(i, d)| json!({ "domain": d, "count": 21_000u64.saturating_sub(i as u64 * 4_000) }))
            .collect();
        json!({
            "available": true,
            "mock": true,
            "clash_api": self.client.addr(),
            "connections": pick("conns"),
            "memory_bytes": pick("mem"),
            "upload_total": 576u64 * 1024 * 1024,
            "download_total": 924u64 * 1024 * 1024,
            "upload_rate": pick("up"),
            "download_rate": pick("down"),
            "history": history,
            "dns": {
                "source": "mock",
                "queries": 217_175u64,
                "blocked": 90_463u64,
                "avg_ms": 7,
                "top_blocked": top_blocked,
            },
        })
    }
}

/// Bytes-per-second between two polls of the aggregate traffic counters.
///
/// `cumulative` is true for sing-box's kernel-wide `uploadTotal` /
/// `downloadTotal`: those only ever grow until the kernel restarts, so a
/// decrease means a restart and the new value is the whole delta. When the
/// totals are missing we fall back to the sum over open flows, where a
/// decrease is just a flow closing and must clamp to zero.
fn traffic_rate(
    prev: Option<(Instant, u64, u64)>,
    now: Instant,
    up: u64,
    down: u64,
    cumulative: bool,
) -> (u64, u64) {
    match prev {
        Some((at, pu, pd)) => {
            let secs = now.duration_since(at).as_secs_f64().max(0.001);
            let du = delta(up, pu, cumulative);
            let dd = delta(down, pd, cumulative);
            ((du as f64 / secs) as u64, (dd as f64 / secs) as u64)
        }
        None => (0, 0),
    }
}

fn delta(cur: u64, prev: u64, cumulative: bool) -> u64 {
    if cur >= prev {
        cur - prev
    } else if cumulative {
        cur
    } else {
        0
    }
}

/// Bytes-per-second between two polls of one connection. The first sighting
/// of an id has no previous counter, so it reports zero.
fn rate_from_delta(prev: Option<(Instant, u64, u64)>, now: Instant, up: u64, down: u64) -> (u64, u64) {
    match prev {
        Some((at, prev_up, prev_down)) => {
            let secs = now.duration_since(at).as_secs_f64().max(0.001);
            (
                (up.saturating_sub(prev_up) as f64 / secs) as u64,
                (down.saturating_sub(prev_down) as f64 / secs) as u64,
            )
        }
        None => (0, 0),
    }
}

fn latency_fingerprint(default_outbound: &str, targets: &[crate::latency::Target]) -> String {
    let mut s = default_outbound.to_string();
    for t in targets {
        s.push('|');
        s.push_str(&t.key);
        s.push(',');
        s.push_str(&t.label);
        s.push(',');
        s.push_str(&t.url);
        s.push(',');
        s.push_str(&t.via);
        s.push(',');
        s.push_str(&t.timeout_ms.to_string());
    }
    s
}

/// Deterministic per-target readings for mock mode. Values jitter once per
/// second so a 3 s / 5 s refresh is visibly doing work in local demos; direct
/// targets land in the "fast" band and proxied ones in the "normal" band.
fn mock_latency(targets: &[crate::latency::Target]) -> Value {
    let now = chrono::Utc::now().timestamp();
    let items: Vec<Value> = targets
        .iter()
        .map(|t| {
            let seed = t
                .key
                .bytes()
                .fold(7u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
            let base = if t.via == crate::latency::VIA_DIRECT {
                24 + seed % 24
            } else {
                150 + seed % 130
            };
            let jitter = (now.wrapping_add(seed as i64).rem_euclid(13)) - 6;
            let value = (base as i64 + jitter).max(8) as u64;
            json!({
                "key": t.key,
                "label": t.label,
                "url": t.url,
                "via": t.via,
                "timeout_ms": t.timeout_ms,
                "value": value,
                "error": null,
            })
        })
        .collect();
    json!({
        "measured_at": chrono::Utc::now().timestamp_millis(),
        "items": items,
    })
}

fn mock_connections() -> Value {
    struct Tpl {
        host: Option<&'static str>,
        ip: &'static str,
        port: u16,
        network: &'static str,
        rule: &'static str,
        payload: &'static str,
        chains: &'static [&'static str],
        up_bps: f64,
        down_bps: f64,
        age: u64,
    }
    let templates = [
        Tpl { host: Some("youtube.com"), ip: "142.250.72.206", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 24_000.0, down_bps: 1_650_000.0, age: 412 },
        Tpl { host: Some("googlevideo.com"), ip: "142.250.72.214", port: 443, network: "udp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 8_000.0, down_bps: 860_000.0, age: 186 },
        Tpl { host: Some("ytimg.com"), ip: "142.250.72.230", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 5_000.0, down_bps: 420_000.0, age: 92 },
        Tpl { host: Some("github.com"), ip: "140.82.113.6", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 12_000.0, down_bps: 180_000.0, age: 240 },
        Tpl { host: Some("openai.com"), ip: "104.18.32.47", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 18_000.0, down_bps: 240_000.0, age: 65 },
        Tpl { host: Some("baidu.com"), ip: "110.242.68.66", port: 443, network: "tcp", rule: "rule_set", payload: "geosite-cn", chains: &["direct"], up_bps: 4_000.0, down_bps: 96_000.0, age: 520 },
        Tpl { host: Some("steamcommunity.com"), ip: "23.45.78.10", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 14_000.0, down_bps: 520_000.0, age: 210 },
        Tpl { host: Some("doubleclick.net"), ip: "142.250.72.166", port: 443, network: "tcp", rule: "rule_set", payload: "geosite-category-ads-all", chains: &["block"], up_bps: 0.0, down_bps: 0.0, age: 45 },
        Tpl { host: None, ip: "192.168.1.5", port: 5353, network: "udp", rule: "ip_is_private", payload: "", chains: &["direct"], up_bps: 6_000.0, down_bps: 11_000.0, age: 300 },
        Tpl { host: Some("googleapis.com"), ip: "142.250.72.142", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 2_000.0, down_bps: 48_000.0, age: 610 },
        Tpl { host: Some("spotify.com"), ip: "35.186.224.25", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 11_000.0, down_bps: 380_000.0, age: 160 },
        Tpl { host: Some("twitch.tv"), ip: "151.101.2.167", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 16_000.0, down_bps: 610_000.0, age: 120 },
        Tpl { host: Some("wikipedia.org"), ip: "208.80.154.224", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 3_000.0, down_bps: 32_000.0, age: 430 },
        Tpl { host: Some("reddit.com"), ip: "151.101.1.140", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 7_000.0, down_bps: 150_000.0, age: 280 },
        Tpl { host: Some("discord.com"), ip: "162.159.128.233", port: 443, network: "udp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 9_000.0, down_bps: 88_000.0, age: 350 },
        Tpl { host: Some("telegram.org"), ip: "149.154.167.99", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 5_000.0, down_bps: 54_000.0, age: 490 },
        Tpl { host: Some("apple.com"), ip: "17.253.144.10", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 2_000.0, down_bps: 26_000.0, age: 670 },
        Tpl { host: Some("microsoft.com"), ip: "20.76.201.171", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 6_000.0, down_bps: 72_000.0, age: 540 },
        Tpl { host: Some("netflix.com"), ip: "45.57.0.1", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 20_000.0, down_bps: 1_250_000.0, age: 95 },
        Tpl { host: Some("amazon.com"), ip: "176.32.98.166", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 4_000.0, down_bps: 65_000.0, age: 380 },
        Tpl { host: Some("cloudflare.com"), ip: "104.16.132.229", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 3_000.0, down_bps: 44_000.0, age: 310 },
        Tpl { host: Some("instagram.com"), ip: "157.240.1.63", port: 443, network: "tcp", rule: "default", payload: "", chains: &["proxy", "node-a"], up_bps: 8_000.0, down_bps: 210_000.0, age: 150 },
        Tpl { host: Some("qq.com"), ip: "121.51.130.50", port: 443, network: "tcp", rule: "rule_set", payload: "geosite-cn", chains: &["direct"], up_bps: 5_000.0, down_bps: 120_000.0, age: 260 },
        Tpl { host: Some("bilibili.com"), ip: "119.3.70.188", port: 443, network: "tcp", rule: "rule_set", payload: "geosite-cn", chains: &["direct"], up_bps: 10_000.0, down_bps: 340_000.0, age: 175 },
    ];
    // Subdomain prefixes make the ~100 generated rows look like distinct flows
    // instead of the same host repeated once per cycle through the templates.
    let prefixes = ["", "www.", "m.", "api.", "cdn.", "static.", "img.", "ad."];
    let client_ips = [
        ("192.168.101.101", "Apple TV 4K"),
        ("192.168.101.102", "NAS-Server"),
        ("192.168.101.105", "MacBook Pro"),
        ("192.168.101.110", "Desktop-PC"),
        ("192.168.101.108", "iPhone 16 Pro"),
        ("192.168.101.112", "iPad Air"),
    ];
    let now = chrono::Utc::now();
    let secs = now.timestamp() as f64;
    // Same formula as `mock_snapshot`'s newest history point so the overview
    // KPI and the connection list agree on the active connection count.
    let wave = (secs / 7.0).sin().abs();
    let count = (96.0 + wave * 28.0) as usize;
    let mut rows: Vec<Value> = (0..count)
        .map(|i| {
            let t = &templates[i % templates.len()];
            let cycle = i / templates.len();
            let jitter = 0.55 + 0.45 * (((i * 37) % 23) as f64 / 23.0);
            let live = 0.72 + 0.28 * (secs / 5.0 + i as f64 * 1.7).sin().abs();
            let up_rate = (t.up_bps * jitter * live) as u64;
            let down_rate = (t.down_bps * jitter * live) as u64;
            let age = (t.age as f64 * jitter).max(1.0);
            let host = t
                .host
                .map(|h| format!("{}{}", prefixes[cycle % prefixes.len()], h));
            let destination = if t.host.is_none() {
                format!("192.168.1.{}:{}", 20 + (cycle % 40), t.port)
            } else {
                // Nudge the last octet per cycle so rows with the same template
                // do not all share one destination address.
                let (head, last) = t.ip.rsplit_once('.').unwrap_or((t.ip, "1"));
                let octet = last.parse::<usize>().unwrap_or(1);
                format!("{head}.{}:{}", 1 + (octet + cycle * 13) % 250, t.port)
            };
            let client = client_ips[(i / 3) % client_ips.len()];
            json!({
                "id": format!("mock-{i}"),
                "host": host,
                "source_ip": client.0,
                "device_name": client.1,
                "destination": destination,
                "network": t.network,
                "rule": t.rule,
                "rule_payload": t.payload,
                "chains": t.chains,
                "upload": (up_rate as f64 * age) as u64,
                "download": (down_rate as f64 * age) as u64,
                "upload_rate": up_rate,
                "download_rate": down_rate,
                "start": (now - chrono::Duration::seconds(age as i64)).to_rfc3339(),
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        let x = b["download"].as_u64().unwrap_or(0) + b["upload"].as_u64().unwrap_or(0);
        let y = a["download"].as_u64().unwrap_or(0) + a["upload"].as_u64().unwrap_or(0);
        x.cmp(&y)
    });
    json!({ "items": rows, "total": count, "mock": true })
}

fn mock_proxies() -> Value {
    json!({
        "groups": [
            { "name": "proxy", "type": "selector", "now": "node-a", "all": ["node-a", "node-b", "node-c"], "history": [] },
            { "name": "auto", "type": "urltest", "now": "node-b", "all": ["node-a", "node-b", "node-c"], "history": [] }
        ],
        "nodes": [
            { "name": "node-a", "type": "vless", "now": null, "all": [], "history": [{ "delay": 42 }] },
            { "name": "node-b", "type": "trojan", "now": null, "all": [], "history": [{ "delay": 88 }] },
            { "name": "node-c", "type": "hysteria2", "now": null, "all": [], "history": [{ "delay": 131 }] }
        ],
        "mock": true
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_json_lines, pct, rate_from_delta, traffic_rate};
    use std::time::{Duration, Instant};

    #[test]
    fn aggregate_rate_uses_cumulative_totals_and_handles_restart() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(3);
        // First poll has no previous sample.
        assert_eq!(traffic_rate(None, t1, 1_000, 9_000, true), (0, 0));
        // +3000 up / +300000 down in 3 s -> 1000 / 100000 B/s, even though the
        // flows that carried those bytes may already have closed.
        assert_eq!(
            traffic_rate(Some((t0, 500, 900)), t1, 3_500, 300_900, true),
            (1000, 100_000)
        );
        // Kernel restarted: counters went backwards, so the new value is the
        // whole delta for this interval (not a clamped zero).
        assert_eq!(
            traffic_rate(Some((t0, 9_000_000, 90_000_000)), t1, 3_000, 300_000, true),
            (1000, 100_000)
        );
        // Fallback path (open-flow sum): a drop is a closed flow, clamp at 0.
        assert_eq!(
            traffic_rate(Some((t0, 5_000, 9_000)), t1, 100, 200, false),
            (0, 0)
        );
    }

    #[test]
    fn connection_rate_is_a_delta_over_elapsed_time() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(3);
        // First sighting: no previous counter -> zero rate, never a spike.
        assert_eq!(rate_from_delta(None, t1, 900, 9000), (0, 0));
        // 3s later: +3000 up, +300000 down -> ~1000 / 100000 B/s.
        assert_eq!(
            rate_from_delta(Some((t0, 0, 0)), t1, 3000, 300_000),
            (1000, 100_000)
        );
        // Counters that reset (connection replaced under the same id) clamp at 0.
        assert_eq!(rate_from_delta(Some((t0, 5000, 9000)), t1, 100, 200), (0, 0));
    }

    #[test]
    fn mock_connections_carry_live_rates_and_addresses() {
        let v = super::mock_connections();
        let items = v["items"].as_array().unwrap();
        assert_eq!(v["total"].as_u64().unwrap() as usize, items.len());
        assert!(items.len() >= 96, "matches the overview's active connection count");
        // Every row has an address, a network and both rate fields.
        for row in items {
            assert!(row["destination"].as_str().unwrap().contains(':'));
            assert!(row["network"].is_string());
            assert!(row["upload_rate"].is_u64() && row["download_rate"].is_u64());
        }
        assert!(items.iter().any(|r| r["host"].is_null()), "an IP-only row exists");
        assert!(items.iter().any(|r| r["download_rate"].as_u64().unwrap() > 0));
        // Sorted by total bytes, heaviest first.
        assert!(items.windows(2).all(|w| {
            let a = w[0]["download"].as_u64().unwrap_or(0) + w[0]["upload"].as_u64().unwrap_or(0);
            let b = w[1]["download"].as_u64().unwrap_or(0) + w[1]["upload"].as_u64().unwrap_or(0);
            a >= b
        }));
    }

    #[test]
    fn timeout_errors_are_recognised_and_dial_errors_are_not() {
        use super::is_timeout_error;
        // Real sing-box answers seen in production.
        assert!(is_timeout_error(
            "clash api /proxies/proxy/delay?url=https%3A%2F%2Fgithub.com&timeout=3000 -> 504 Gateway Timeout: {\"message\":\"Timeout\"}"
        ));
        assert!(is_timeout_error("clash api request timeout"));
        assert!(is_timeout_error("operation timed out"));
        // 503 is a dial/HTTP error: retrying would just burn another timeout.
        assert!(!is_timeout_error(
            "clash api /proxies/proxy/delay?url=https%3A%2F%2Fwww.baidu.com&timeout=3000 -> 503 Service Unavailable: {\"message\":\"An error occurred in the delay test\"}"
        ));
        assert!(!is_timeout_error("clash api request failed: connection closed"));
        assert!(!is_timeout_error("delay response missing field"));
    }

    #[test]
    fn percent_encoding_keeps_unreserved() {
        assert_eq!(pct("node-a_1.2~x"), "node-a_1.2~x");
        assert_eq!(pct("a b/c"), "a%20b%2Fc");
        assert_eq!(pct("https://x/y?z=1"), "https%3A%2F%2Fx%2Fy%3Fz%3D1");
    }

    #[test]
    fn json_lines_of_a_stream() {
        let buf = b"{\"inuse\":0,\"oslimit\":0}\n{\"inuse\":4882432,\"oslimit\":0}\n";
        let vals = parse_json_lines(buf);
        assert_eq!(vals.len(), 2);
        assert_eq!(vals[0]["inuse"], 0);
        assert_eq!(vals[1]["inuse"], 4882432);
        // Incomplete object -> nothing yet.
        assert!(parse_json_lines(b"{\"inuse\":4").is_empty());
        // A pretty-printed body still parses once complete.
        let pretty = b"{\n  \"inuse\": 7\n}";
        assert_eq!(parse_json_lines(pretty)[0]["inuse"], 7);
    }
}
