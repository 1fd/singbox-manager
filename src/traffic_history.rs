//! Persistent traffic samples (one per minute) backing the 今日 / 7 天 chart
//! tabs on the overview dashboard. `15 分钟` uses the in-memory Clash history.
//! Mock mode synthesises a plausible series so the demo looks complete.
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_AGE_SECS: i64 = 7 * 24 * 3600;
const MAX_SAMPLES: usize = 7 * 24 * 60 + 120;

pub struct Store {
    path: PathBuf,
    mock: bool,
    samples: Mutex<VecDeque<(i64, u64, u64)>>,
}

impl Store {
    pub fn open(dir: &Path, mock: bool) -> Arc<Self> {
        let path = dir.join("traffic-history.jsonl");
        let mut samples: VecDeque<(i64, u64, u64)> = VecDeque::new();
        let now = now_secs();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let t = v.get("t").and_then(Value::as_i64).unwrap_or(0);
                if t < now - MAX_AGE_SECS {
                    continue;
                }
                samples.push_back((
                    t,
                    v.get("down").and_then(Value::as_u64).unwrap_or(0),
                    v.get("up").and_then(Value::as_u64).unwrap_or(0),
                ));
            }
        }
        while samples.len() > MAX_SAMPLES {
            samples.pop_front();
        }
        Arc::new(Self {
            path,
            mock,
            samples: Mutex::new(samples),
        })
    }

    /// Append one sample (rates in bytes/s). Samples closer than 30 s to the
    /// previous one are dropped so a fast polling loop cannot flood the file.
    pub fn record(&self, down: u64, up: u64) {
        if self.mock {
            return;
        }
        let now = now_secs();
        let mut samples = self
            .samples
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some((last_t, _, _)) = samples.back() {
            if now - *last_t < 30 {
                return;
            }
        }
        samples.push_back((now, down, up));
        while let Some((t, _, _)) = samples.front() {
            if *t < now - MAX_AGE_SECS {
                samples.pop_front();
            } else {
                break;
            }
        }
        while samples.len() > MAX_SAMPLES {
            samples.pop_front();
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "{}", json!({ "t": now, "down": down, "up": up }));
        }
    }

    pub fn series(&self, range: &str) -> Value {
        if self.mock {
            return mock_series(range);
        }
        let now = now_secs();
        let (window, bucket) = if range == "week" {
            (7 * 24 * 3600i64, 7200i64)
        } else {
            (24 * 3600i64, 600i64)
        };
        let samples = self
            .samples
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut buckets: BTreeMap<i64, (u64, u64, u64)> = BTreeMap::new();
        for (t, d, u) in samples.iter().filter(|(t, _, _)| *t >= now - window) {
            let key = (t / bucket) * bucket;
            let e = buckets.entry(key).or_insert((0, 0, 0));
            e.0 += d;
            e.1 += u;
            e.2 += 1;
        }
        let points: Vec<Value> = buckets
            .into_iter()
            .map(|(t, (d, u, n))| {
                let n = n.max(1);
                json!({ "t": t, "down": d / n, "up": u / n })
            })
            .collect();
        json!({
            "range": range,
            "bucket_secs": bucket,
            "points": points,
            "mock": false,
        })
    }
}

fn mock_series(range: &str) -> Value {
    let now = now_secs();
    let (count, step) = if range == "week" {
        (84i64, 7200i64)
    } else {
        (144i64, 600i64)
    };
    let mut points = Vec::with_capacity(count as usize);
    for i in 0..count {
        let t = now - (count - 1 - i) * step;
        let tf = t as f64;
        let wave = (tf / 300.0).sin().abs();
        let slow = (tf / 1900.0 + 1.3).sin().abs();
        let day = (tf / 86400.0).sin().abs();
        let spike = ((t / step * 37) % 13) as f64 * 0.55;
        let down_mbps = 3.5 + wave * 16.0 + slow * 24.0 + day * 6.0 + spike;
        let up_mbps = 1.0 + wave * 2.6 + slow * 2.2;
        points.push(json!({
            "t": t,
            "down": (down_mbps * 1_000_000.0 / 8.0) as u64,
            "up": (up_mbps * 1_000_000.0 / 8.0) as u64,
        }));
    }
    json!({
        "range": range,
        "bucket_secs": step,
        "points": points,
        "mock": true,
    })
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
    fn records_and_buckets_real_samples() {
        let dir = std::env::temp_dir().join(format!("sb-traffic-{}", crate::ids::simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir, false);
        let now = now_secs();
        {
            let mut s = store.samples.lock().unwrap();
            s.push_back((now - 120, 1000, 100));
            s.push_back((now - 60, 2000, 200));
            s.push_back((now - 5, 3000, 300));
        }
        let today = store.series("today");
        let pts = today["points"].as_array().unwrap();
        assert!(!pts.is_empty());
        assert_eq!(today["mock"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mock_series_has_points() {
        let dir = std::env::temp_dir().join(format!("sb-traffic-m-{}", crate::ids::simple()));
        let store = Store::open(&dir, true);
        let week = store.series("week");
        assert_eq!(week["points"].as_array().unwrap().len(), 84);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
