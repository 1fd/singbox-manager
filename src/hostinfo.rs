//! Host + network telemetry for the overview dashboard: WAN/gateway info,
//! public IP, host CPU/memory/disk/temperature and a lightweight STUN probe
//! for the NAT type. All probes are best-effort and cached; mock mode returns
//! deterministic demo values so the dashboard is complete without a router.
use crate::config::Config;
use crate::traffic_history::Store as TrafficStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PUBLIC_IP_TTL: Duration = Duration::from_secs(600);
/// After a failed public-IP probe, wait this long before retrying so a
/// blocked/offline endpoint cannot spam DNS queries every 10 seconds.
const PUBLIC_IP_RETRY: Duration = Duration::from_secs(60);
const RTT_TTL: Duration = Duration::from_secs(15);
const NAT_TTL: Duration = Duration::from_secs(600);
const NAT_FAIL_TTL: Duration = Duration::from_secs(30);
const STUN_SERVERS: &[(&str, u16)] = &[
    ("stun.qq.com", 3478),
    ("stun.miwifi.com", 3478),
    ("stun.l.google.com", 19302),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NatResult {
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub ok: bool,
    pub checked_at: i64,
    #[serde(default)]
    pub error: Option<String>,
}

impl NatResult {
    fn unknown(msg: &str) -> Self {
        Self {
            kind: "未知".into(),
            label: "检测失败".into(),
            ok: false,
            checked_at: now_secs(),
            error: Some(msg.to_string()),
        }
    }
}

#[derive(Default)]
struct Cache {
    public_ip: Option<(Instant, String)>,
    /// Time of the most recent public-IP attempt (success or failure).
    public_ip_attempt: Option<Instant>,
    rtt: Option<(Instant, Option<u16>)>,
    nat: Option<(Instant, NatResult)>,
}

impl Cache {
    /// True when the cached public IP is stale/missing AND the last attempt is
    /// either absent or older than `PUBLIC_IP_RETRY`.
    fn public_ip_due(&self) -> bool {
        match &self.public_ip {
            Some((at, _)) if at.elapsed() < PUBLIC_IP_TTL => false,
            _ => self
                .public_ip_attempt
                .map(|at| at.elapsed() >= PUBLIC_IP_RETRY)
                .unwrap_or(true),
        }
    }
}

pub struct HostInfo {
    mock: bool,
    cache: Mutex<Cache>,
    nat_lock: tokio::sync::Mutex<()>,
    ip_lock: tokio::sync::Mutex<()>,
    traffic: Arc<TrafficStore>,
}

impl HostInfo {
    pub fn open(cfg: &Config) -> Arc<Self> {
        Arc::new(Self {
            mock: !cfg.is_real(),
            cache: Mutex::new(Cache::default()),
            nat_lock: tokio::sync::Mutex::new(()),
            ip_lock: tokio::sync::Mutex::new(()),
            traffic: TrafficStore::open(&cfg.data_dir, !cfg.is_real()),
        })
    }

    pub fn traffic_series(&self, range: &str) -> Value {
        self.traffic.series(range)
    }

    /// Full dashboard telemetry payload (handler adds `dns` + `tun_active`).
    pub async fn snapshot(self: &Arc<Self>) -> Value {
        if self.mock {
            return self.mock_snapshot();
        }
        self.real_snapshot().await
    }

    fn mock_snapshot(&self) -> Value {
        let now = now_secs();
        let secs = now as f64;
        let wave = (secs / 7.0).sin().abs();
        let cpu = 8.0 + wave * 8.0;
        let mem_total = 1024u64 * 1024 * 1024;
        let mem_used = ((360.0 + wave * 60.0) * 1024.0 * 1024.0) as u64;
        let disk_total = 24u64 * 1024 * 1024 * 1024;
        let disk_used = ((5.2 + wave * 0.4) * 1024.0 * 1024.0 * 1024.0) as u64;
        let temp = 46.0 + wave * 4.0;
        json!({
            "mock": true,
            "hostname": "NanoPC-T4",
            "kernel": "6.18.43",
            "uptime_secs": 86_400 + (now % 400_000),
            "wan_ipv4": "203.0.113.88",
            "public_ipv4": "203.0.113.88",
            "gateway": "203.0.113.1",
            "gateway_rtt_ms": 3,
            "gateway_rtt_ok": true,
            "ipv6": "240e:390:4a10::1",
            "ipv6_prefix": "56",
            "nat": {
                "type": "NAT1",
                "label": "全锥形",
                "ok": true,
                "checked_at": now,
                "error": null,
            },
            "host": {
                "cpu_percent": cpu,
                "cpu_cores": 4,
                "cpu_model": "Cortex-A72 × 4",
                "cpu_freq_mhz": 2000,
                "mem_used": mem_used,
                "mem_total": mem_total,
                "disk_used": disk_used,
                "disk_total": disk_total,
                "disk_free": disk_total.saturating_sub(disk_used),
                "temp_c": temp,
                "tcp_congestion": "bbr",
            },
        })
    }

    async fn real_snapshot(self: &Arc<Self>) -> Value {
        let host = host_stats().await;
        let (iface, gateway) = default_route().unwrap_or_default();
        let wan_ipv4 = if iface.is_empty() {
            String::new()
        } else {
            iface_ipv4(&iface).unwrap_or_default()
        };
        let (ipv6, ipv6_prefix) = iface_ipv6();

        // Public IP / gateway RTT are warmed by the background task; if the
        // cache is still cold, kick a refresh and report what we have.
        let (public_ipv4, gateway_rtt, need_ip) = {
            let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            let ip = g
                .public_ip
                .as_ref()
                .filter(|(at, _)| at.elapsed() < PUBLIC_IP_TTL)
                .map(|(_, v)| v.clone());
            let rtt = g
                .rtt
                .as_ref()
                .filter(|(at, _)| at.elapsed() < RTT_TTL)
                .and_then(|(_, v)| *v);
            (ip, rtt, g.public_ip_due())
        };
        let need_rtt = gateway_rtt.is_none() && !gateway.is_empty();
        if need_ip || need_rtt {
            let me = self.clone();
            let gw = gateway.clone();
            tokio::spawn(async move {
                if need_ip {
                    me.refresh_public_ip().await;
                }
                if need_rtt && !gw.is_empty() {
                    let _ = me.refresh_rtt(&gw).await;
                }
            });
        }

        // Kick a NAT probe if none is cached yet; the next poll picks it up.
        let nat = self.cached_nat();
        if nat.is_none() {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.probe_nat(true).await;
            });
        }

        json!({
            "mock": false,
            "hostname": hostname(),
            "kernel": kernel_release(),
            "uptime_secs": uptime_secs(),
            "wan_ipv4": wan_ipv4,
            "public_ipv4": public_ipv4.unwrap_or_default(),
            "gateway": gateway,
            "gateway_rtt_ms": gateway_rtt,
            "gateway_rtt_ok": gateway_rtt.is_some(),
            "ipv6": ipv6,
            "ipv6_prefix": ipv6_prefix,
            "nat": nat,
            "host": host,
        })
    }

    fn cached_nat(&self) -> Option<NatResult> {
        if self.mock {
            return Some(NatResult {
                kind: "NAT1".into(),
                label: "全锥形".into(),
                ok: true,
                checked_at: now_secs(),
                error: None,
            });
        }
        let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        g.nat.as_ref().and_then(|(at, r)| {
            let ttl = if r.ok { NAT_TTL } else { NAT_FAIL_TTL };
            (at.elapsed() < ttl).then(|| r.clone())
        })
    }

    pub async fn probe_nat(&self, force: bool) -> NatResult {
        if self.mock {
            return self.cached_nat().unwrap_or_else(|| NatResult::unknown("mock"));
        }
        if !force {
            if let Some(r) = self.cached_nat() {
                return r;
            }
        }
        let _guard = self.nat_lock.lock().await;
        if !force {
            if let Some(r) = self.cached_nat() {
                return r;
            }
        }
        let result = match stun_nat().await {
            Ok(r) => r,
            Err(e) => NatResult::unknown(&e),
        };
        {
            let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            g.nat = Some((Instant::now(), result.clone()));
        }
        result
    }

    async fn refresh_public_ip(&self) {
        if self.mock {
            return;
        }
        // Single-flight: the warm loop and dashboard polls must not each spawn
        // a curl round for the same stale value.
        let _guard = self.ip_lock.lock().await;
        {
            let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if !g.public_ip_due() {
                return;
            }
        }
        // Mark the attempt before the network call so failures back off too.
        {
            let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            g.public_ip_attempt = Some(Instant::now());
        }
        if let Some(ip) = fetch_public_ip().await {
            let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            g.public_ip = Some((Instant::now(), ip));
        }
    }

    async fn refresh_rtt(&self, gateway: &str) -> Option<u16> {
        let rtt = ping_gateway(gateway).await;
        let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        g.rtt = Some((Instant::now(), rtt));
        rtt
    }

    /// Background warm-up: public IP, gateway RTT and (once) NAT type.
    async fn warm(self: &Arc<Self>) {
        if self.mock {
            return;
        }
        // NOTE: `cached_nat()` takes `self.cache` itself, so it must run
        // before acquiring the lock below — locking twice on the same
        // std::sync::Mutex deadlocks the worker thread and wedges the server.
        let need_nat = self.cached_nat().is_none();
        let (need_ip, need_rtt, gateway) = {
            let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            let need_ip = g.public_ip_due();
            let need_rtt = g
                .rtt
                .as_ref()
                .map(|(at, _)| at.elapsed() >= RTT_TTL)
                .unwrap_or(true);
            let gateway = default_route().map(|(_, gw)| gw).unwrap_or_default();
            (need_ip, need_rtt, gateway)
        };
        if need_ip {
            self.refresh_public_ip().await;
        }
        if need_rtt && !gateway.is_empty() {
            let _ = self.refresh_rtt(&gateway).await;
        }
        if need_nat {
            let _ = self.probe_nat(false).await;
        }
    }
}

/// Background task: warms host/network probes and records one traffic sample
/// per minute into `data/traffic-history.jsonl` for the 今日 / 7 天 tabs.
pub fn spawn(state: crate::state::AppState) {
    tokio::spawn(async move {
        let mut last_traffic = Instant::now() - Duration::from_secs(60);
        loop {
            state.hostinfo.warm().await;
            if last_traffic.elapsed() >= Duration::from_secs(60) {
                last_traffic = Instant::now();
                let snap = state.runtime.snapshot(&[]).await;
                let down = snap.get("download_rate").and_then(Value::as_u64).unwrap_or(0);
                let up = snap.get("upload_rate").and_then(Value::as_u64).unwrap_or(0);
                state.hostinfo.traffic.record(down, up);
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
}

/* ------------------------------ host stats -------------------------------- */

async fn host_stats() -> Value {
    let (cores, model) = cpu_info();
    let freq = cpu_freq_mhz();
    let cpu_percent = cpu_usage().await;
    let (mem_used, mem_total) = mem_info();
    let (disk_used, disk_total, disk_free) = disk_info().await;
    let temp_c = temperature_c();
    let tcp_congestion = std::fs::read_to_string("/proc/sys/net/ipv4/tcp_congestion_control")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    json!({
        "cpu_percent": cpu_percent,
        "cpu_cores": cores,
        "cpu_model": model,
        "cpu_freq_mhz": freq,
        "mem_used": mem_used,
        "mem_total": mem_total,
        "disk_used": disk_used,
        "disk_total": disk_total,
        "disk_free": disk_free,
        "temp_c": temp_c,
        "tcp_congestion": tcp_congestion,
    })
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "sing-box".into())
}

fn kernel_release() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn uptime_secs() -> u64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(|v| v as u64)
        .unwrap_or(0)
}

fn cpu_info() -> (u32, String) {
    let text = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut cores = 0u32;
    let mut model = String::new();
    let mut hardware = String::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k == "processor" {
                cores += 1;
            } else if model.is_empty() && (k == "model name" || k == "Model") {
                model = v.to_string();
            } else if hardware.is_empty() && k == "Hardware" {
                hardware = v.to_string();
            }
        }
    }
    if cores == 0 {
        cores = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
    }
    if model.is_empty() {
        model = hardware;
    }
    if model.is_empty() {
        model = format!("{cores} 核处理器");
    }
    (cores, model)
}

fn cpu_freq_mhz() -> u32 {
    for path in [
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_max_freq",
        "/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq",
    ] {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(khz) = text.trim().parse::<u64>() {
                if khz > 0 {
                    return (khz / 1000) as u32;
                }
            }
        }
    }
    0
}

fn read_cpu_times() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|x| x.parse::<u64>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let total: u64 = nums.iter().sum();
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    Some((total, idle))
}

async fn cpu_usage() -> f64 {
    let Some((t1, i1)) = read_cpu_times() else {
        return 0.0;
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    let Some((t2, i2)) = read_cpu_times() else {
        return 0.0;
    };
    let dt = t2.saturating_sub(t1);
    if dt == 0 {
        return 0.0;
    }
    let di = i2.saturating_sub(i1);
    let busy = dt.saturating_sub(di) as f64 / dt as f64 * 100.0;
    (busy.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

fn mem_info() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total = 0u64;
    let mut available = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest
                .split_whitespace()
                .next()
                .and_then(|x| x.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = rest
                .split_whitespace()
                .next()
                .and_then(|x| x.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024;
        }
    }
    (total.saturating_sub(available), total)
}

async fn disk_info() -> (u64, u64, u64) {
    let out = tokio::process::Command::new("df")
        .args(["-kP", "/"])
        .output()
        .await;
    if let Ok(out) = out {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(line) = text.lines().nth(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 4 {
                    let kb = |s: &str| s.parse::<u64>().unwrap_or(0).saturating_mul(1024);
                    let total = kb(cols[1]);
                    let used = kb(cols[2]);
                    let avail = kb(cols[3]);
                    if total > 0 {
                        return (used, total, avail);
                    }
                }
            }
        }
    }
    (0, 0, 0)
}

fn temperature_c() -> Option<f64> {
    fn consider(best: &mut Option<f64>, raw: i64) {
        let c = raw as f64 / 1000.0;
        if c > 1.0 && c < 150.0 {
            *best = Some(best.map(|b: f64| b.max(c)).unwrap_or(c));
        }
    }
    let mut best: Option<f64> = None;
    if let Ok(rd) = std::fs::read_dir("/sys/class/thermal") {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("thermal_zone") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(entry.path().join("temp")) {
                if let Ok(v) = text.trim().parse::<i64>() {
                    consider(&mut best, v);
                }
            }
        }
    }
    if best.is_none() {
        if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
            for entry in rd.flatten() {
                if let Ok(text) = std::fs::read_to_string(entry.path().join("temp1_input")) {
                    if let Ok(v) = text.trim().parse::<i64>() {
                        consider(&mut best, v);
                    }
                }
            }
        }
    }
    best.map(|v| (v * 10.0).round() / 10.0)
}

/* ------------------------------ network info ------------------------------ */

fn default_route() -> Option<(String, String)> {
    let text = std::fs::read_to_string("/proc/net/route").ok()?;
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 8 {
            continue;
        }
        // Iface Destination Gateway Flags ... Mask
        if cols[1] == "00000000" && cols[3] != "0000" && cols[7] == "00000000" {
            let gw_hex = u32::from_str_radix(cols[2], 16).ok()?;
            let b = gw_hex.to_le_bytes();
            return Some((
                cols[0].to_string(),
                format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]),
            ));
        }
    }
    None
}

fn iface_ipv4(iface: &str) -> Option<String> {
    let out = std::process::Command::new("ip")
        .args(["-4", "-o", "addr", "show", "dev", iface, "scope", "global"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        for i in 0..toks.len() {
            if toks[i] == "inet" {
                if let Some(tok) = toks.get(i + 1) {
                    let addr = tok.split('/').next().unwrap_or("");
                    if addr.parse::<Ipv4Addr>().is_ok() {
                        return Some(addr.to_string());
                    }
                }
            }
        }
    }
    None
}

fn iface_ipv6() -> (String, String) {
    let Ok(out) = std::process::Command::new("ip")
        .args(["-6", "-o", "addr", "show", "scope", "global"])
        .output()
    else {
        return (String::new(), String::new());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        // Skip tunnel devices managed by sing-box (e.g. `tun-in` with its
        // private ULA fdfe:...); the overview should show the physical WAN.
        let dev = toks
            .iter()
            .position(|t| *t == "dev")
            .and_then(|i| toks.get(i + 1))
            .copied()
            .unwrap_or("");
        if dev.starts_with("tun") || dev.starts_with("utun") || dev.starts_with("sing") {
            continue;
        }
        for i in 0..toks.len() {
            if toks[i] == "inet6" {
                if let Some(tok) = toks.get(i + 1) {
                    let (addr, prefix) = tok.split_once('/').unwrap_or((tok, ""));
                    if addr.starts_with("fe80") || addr.starts_with("::") || addr.starts_with("fd") {
                        continue;
                    }
                    return (addr.to_string(), prefix.to_string());
                }
            }
        }
    }
    (String::new(), String::new())
}

async fn fetch_public_ip() -> Option<String> {
    let fut = async {
        for url in ["https://4.ipw.cn", "https://api.ipify.org"] {
            let out = tokio::process::Command::new("curl")
                .args(["-4", "-fsSL", "--max-time", "3", url])
                .output()
                .await;
            if let Ok(out) = out {
                if out.status.success() {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if text.parse::<Ipv4Addr>().is_ok() {
                        return Some(text);
                    }
                }
            }
        }
        None
    };
    // Never let the probe chain stall the warm loop for long.
    tokio::time::timeout(Duration::from_secs(7), fut)
        .await
        .ok()
        .flatten()
}

async fn ping_gateway(gateway: &str) -> Option<u16> {
    let out = tokio::process::Command::new("ping")
        .args(["-c", "1", "-W", "1", gateway])
        .output()
        .await
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    parse_ping_ms(&text)
}

fn parse_ping_ms(text: &str) -> Option<u16> {
    if let Some(i) = text.find("time=") {
        let rest = &text[i + 5..];
        let num: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if let Ok(v) = num.parse::<f64>() {
            return Some((v.round() as u16).max(1));
        }
    }
    if text.contains("time<1") || text.contains("time<0") {
        return Some(1);
    }
    None
}

/* ------------------------------- NAT (STUN) ------------------------------- */

async fn stun_nat() -> Result<NatResult, String> {
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("无法创建 UDP 套接字：{e}"))?;
    let mut mapped: Vec<SocketAddr> = Vec::new();
    for (host, port) in STUN_SERVERS {
        if mapped.len() >= 2 {
            break;
        }
        let Ok(mut addrs) = tokio::net::lookup_host((*host, *port)).await else {
            continue;
        };
        let Some(addr) = addrs.next() else {
            continue;
        };
        let mut txid = [0u8; 12];
        for (i, b) in txid.iter_mut().enumerate() {
            *b = (now_secs() as u64).wrapping_mul(31).wrapping_add(i as u64) as u8
                ^ (std::process::id() as u8).wrapping_add((i as u8).wrapping_mul(17));
        }
        if let Some(m) = stun_query(&sock, addr, &txid).await {
            mapped.push(m);
        }
    }
    if mapped.is_empty() {
        return Err("STUN 服务器无响应".into());
    }
    let first = mapped[0];
    let same_ip = mapped.iter().all(|m| m.ip() == first.ip());
    let same_port = mapped.iter().all(|m| m.port() == first.port());
    let (kind, label, ok) = if mapped.len() >= 2 {
        if same_ip && same_port {
            ("NAT1", "全锥形", true)
        } else if same_ip {
            ("NAT3", "端口受限 / 对称型", true)
        } else {
            ("NAT3", "对称型", true)
        }
    } else {
        // Only one STUN server answered: we can still tell whether the mapped
        // address differs from a private address, but not the filtering mode.
        let ip = first.ip();
        let private = match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
            IpAddr::V6(v6) => v6.is_loopback(),
        };
        if private {
            return Err("无法识别公网映射地址".into());
        }
        ("NAT1", "全锥形", true)
    };
    Ok(NatResult {
        kind: kind.into(),
        label: label.into(),
        ok,
        checked_at: now_secs(),
        error: None,
    })
}

async fn stun_query(
    sock: &tokio::net::UdpSocket,
    server: SocketAddr,
    txid: &[u8; 12],
) -> Option<SocketAddr> {
    let mut req = [0u8; 20];
    req[0] = 0x00;
    req[1] = 0x01;
    req[4] = 0x21;
    req[5] = 0x12;
    req[6] = 0xA4;
    req[7] = 0x42;
    req[8..20].copy_from_slice(txid);
    sock.send_to(&req, server).await.ok()?;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    let mut buf = [0u8; 256];
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let (n, _) = match tokio::time::timeout(remaining, sock.recv_from(&mut buf)).await {
            Ok(Ok(v)) => v,
            _ => return None,
        };
        if n < 20 || buf[0] != 0x01 || buf[1] != 0x01 {
            continue;
        }
        let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        let end = (20 + len).min(n);
        let mut pos = 20;
        while pos + 4 <= end {
            let typ = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
            let alen = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) as usize;
            let start = pos + 4;
            if start + alen > end {
                break;
            }
            let val = &buf[start..start + alen];
            if typ == 0x0020 && alen >= 8 {
                let family = val[1];
                let port = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
                if family == 0x01 {
                    let ip = [
                        val[4] ^ 0x21,
                        val[5] ^ 0x12,
                        val[6] ^ 0xA4,
                        val[7] ^ 0x42,
                    ];
                    return Some(SocketAddr::from((ip, port)));
                }
                if family == 0x02 && alen >= 20 {
                    let mask = [
                        0x21, 0x12, 0xA4, 0x42, txid[0], txid[1], txid[2], txid[3], txid[4],
                        txid[5], txid[6], txid[7], txid[8], txid[9], txid[10], txid[11],
                    ];
                    let mut ip = [0u8; 16];
                    for i in 0..16 {
                        ip[i] = val[4 + i] ^ mask[i];
                    }
                    return Some(SocketAddr::new(IpAddr::from(ip), port));
                }
            } else if typ == 0x0001 && alen >= 8 {
                let family = val[1];
                let port = u16::from_be_bytes([val[2], val[3]]);
                if family == 0x01 {
                    return Some(SocketAddr::from(([val[4], val[5], val[6], val[7]], port)));
                }
            }
            pos = start + alen + ((4 - (alen % 4)) % 4);
        }
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ping_rtt() {
        assert_eq!(parse_ping_ms("64 bytes from 192.168.1.1: icmp_seq=1 ttl=64 time=0.42 ms"), Some(1));
        assert_eq!(parse_ping_ms("64 bytes from 192.168.1.1: icmp_seq=1 ttl=64 time=3.6 ms"), Some(4));
        assert_eq!(parse_ping_ms("64 bytes from 192.168.1.1: time<1 ms"), Some(1));
        assert_eq!(parse_ping_ms("100% packet loss"), None);
    }

    #[test]
    fn mock_snapshot_has_dashboard_fields() {
        let dir = std::env::temp_dir().join(format!("sb-host-{}", crate::ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::load().unwrap().0;
        cfg.data_dir = dir.clone();
        let host = HostInfo::open(&cfg);
        let v = host.mock_snapshot();
        assert_eq!(v["nat"]["type"], "NAT1");
        assert_eq!(v["wan_ipv4"], "203.0.113.88");
        assert!(v["host"]["cpu_percent"].as_f64().unwrap() > 0.0);
        assert!(host.traffic_series("today")["points"].as_array().unwrap().len() > 10);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
