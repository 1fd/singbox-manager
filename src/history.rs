//! Delay history — probe results appended to a small JSONL file, plus the
//! derived statistics the node cards render.
//!
//! Open-Box keeps a SQLite database for node scoring; that is the right call
//! when you also record bandwidth and unlock tests. Here the signal is just
//! "did the probe answer, and how fast", so an append-only file with a
//! per-tag ring cap is enough — no dependency, and it survives restarts so
//! "可用率" is not reset every time you reload the page.
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Keep the last N samples per tag; 288 = one probe every 5 minutes for a day.
pub const MAX_POINTS: usize = crate::meta::DELAY_HISTORY_POINTS;

pub struct Store {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Store {
    pub fn open(data_dir: &Path) -> Arc<Self> {
        let dir = data_dir.join("history");
        let _ = fs::create_dir_all(&dir);
        let store = Arc::new(Self {
            path: dir.join("delay.jsonl"),
            lock: Mutex::new(()),
        });
        store.compact();
        store
    }

    /// Append one probe. `None` means the probe failed (timeout / unreachable)
    /// which is the signal the availability ratio is built from.
    pub fn record(&self, tag: &str, delay: Option<u64>, url: &str) {
        if tag.trim().is_empty() {
            return;
        }
        let _guard = self.lock.lock();
        let line = json!({
            "ts": Utc::now().timestamp(),
            "tag": tag,
            "delay": delay,
            "url": url,
        });
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(file, "{line}");
        }
    }

    fn read_all(&self) -> Vec<Value> {
        let Ok(file) = fs::File::open(&self.path) else {
            return Vec::new();
        };
        BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
            .collect()
    }

    /// Rewrite the file keeping only the newest `MAX_POINTS` samples per tag.
    fn compact(&self) {
        let rows = self.read_all();
        if rows.is_empty() {
            return;
        }
        let mut by_tag: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for row in rows {
            let Some(tag) = row.get("tag").and_then(|t| t.as_str()) else {
                continue;
            };
            by_tag.entry(tag.to_string()).or_default().push(row);
        }
        let trimmed: usize = by_tag.values().map(|v| v.len().min(MAX_POINTS)).sum();
        let total: usize = by_tag.values().map(|v| v.len()).sum();
        if trimmed == total {
            return;
        }
        let mut out = String::new();
        for (_, rows) in by_tag {
            let start = rows.len().saturating_sub(MAX_POINTS);
            for row in &rows[start..] {
                out.push_str(&row.to_string());
                out.push('\n');
            }
        }
        let _ = fs::write(&self.path, out);
    }

    /// Series + stats for the requested window. `tags` empty = every tag.
    pub fn snapshot(&self, hours: i64, tags: &[String]) -> Value {
        let cutoff = Utc::now().timestamp() - hours.max(1) * 3600;
        let mut by_tag: BTreeMap<String, Vec<(i64, Option<u64>)>> = BTreeMap::new();
        for row in self.read_all() {
            let Some(tag) = row.get("tag").and_then(|t| t.as_str()) else {
                continue;
            };
            if !tags.is_empty() && !tags.iter().any(|t| t == tag) {
                continue;
            }
            let ts = row.get("ts").and_then(|t| t.as_i64()).unwrap_or(0);
            if ts < cutoff {
                continue;
            }
            let delay = row.get("delay").and_then(|d| d.as_u64());
            by_tag.entry(tag.to_string()).or_default().push((ts, delay));
        }

        let mut series = serde_json::Map::new();
        let mut stats = serde_json::Map::new();
        for (tag, mut points) in by_tag {
            points.sort_by_key(|(ts, _)| *ts);
            if points.len() > MAX_POINTS {
                points = points.split_off(points.len() - MAX_POINTS);
            }
            let series_points: Vec<Value> = points
                .iter()
                .map(|(ts, delay)| json!({ "ts": ts, "delay": delay }))
                .collect();
            stats.insert(tag.clone(), summarize(&points));
            series.insert(tag, Value::Array(series_points));
        }

        json!({
            "window_hours": hours.max(1),
            "points": series.values().map(|v| v.as_array().map(|a| a.len()).unwrap_or(0)).sum::<usize>(),
            "series": Value::Object(series),
            "stats": Value::Object(stats),
        })
    }
}

/// Nearest-rank percentile over an ascending slice.
fn percentile(sorted: &[u64], pct: f64) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[idx])
}

/// Score is deliberately simple and documented, because a black-box number
/// on a node card is worse than no number:
///   40% availability + 40% latency (p50 ≤100ms full marks, 800ms zero)
///   + 20% jitter (0ms full marks, 300ms zero)
pub fn summarize(points: &[(i64, Option<u64>)]) -> Value {
    let total = points.len();
    let mut ok: Vec<u64> = points.iter().filter_map(|(_, d)| *d).collect();
    let failures = total - ok.len();
    if total == 0 {
        return json!({
            "samples": 0,
            "ok": 0,
            "failures": 0,
            "availability": Value::Null,
            "p50": Value::Null,
            "p90": Value::Null,
            "jitter": Value::Null,
            "last": Value::Null,
            "score": Value::Null,
        });
    }
    let last = points.last().and_then(|(_, d)| *d);
    let availability = ok.len() as f64 / total as f64;

    ok.sort_unstable();
    let p50 = percentile(&ok, 50.0);
    let p90 = percentile(&ok, 90.0);
    let jitter = if ok.len() >= 2 {
        let mut sum = 0u64;
        for pair in ok.windows(2) {
            sum += pair[1].abs_diff(pair[0]);
        }
        Some(sum as f64 / (ok.len() - 1) as f64)
    } else {
        None
    };

    let score = match (p50, jitter) {
        (Some(p50), jitter) => {
            let lat = 1.0 - ((p50 as f64 - 100.0) / 700.0).clamp(0.0, 1.0);
            let jit = 1.0 - (jitter.unwrap_or(0.0) / 300.0).clamp(0.0, 1.0);
            Some((40.0 * availability + 40.0 * lat + 20.0 * jit).round() as u64)
        }
        // Never answered: availability is the only signal we have.
        _ => Some((40.0 * availability).round() as u64),
    };

    json!({
        "samples": total,
        "ok": ok.len(),
        "failures": failures,
        "availability": (availability * 1000.0).round() / 1000.0,
        "p50": p50,
        "p90": p90,
        "jitter": jitter.map(|j| (j * 10.0).round() / 10.0),
        "last": last,
        "score": score,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[Option<u64>]) -> Vec<(i64, Option<u64>)> {
        values
            .iter()
            .enumerate()
            .map(|(i, d)| (1_700_000_000 + i as i64, *d))
            .collect()
    }

    #[test]
    fn perfect_node_scores_100() {
        let s = summarize(&series(&[Some(100), Some(100), Some(100), Some(100)]));
        assert_eq!(s["availability"], 1.0);
        assert_eq!(s["p50"], 100);
        assert_eq!(s["jitter"], 0.0);
        assert_eq!(s["score"], 100);
    }

    #[test]
    fn failures_reduce_availability_and_score() {
        let s = summarize(&series(&[Some(100), None, Some(100), None]));
        assert_eq!(s["samples"], 4);
        assert_eq!(s["ok"], 2);
        assert_eq!(s["availability"], 0.5);
        assert_eq!(s["last"], Value::Null);
        // 40*0.5 + 40*1 + 20*1 = 80
        assert_eq!(s["score"], 80);
    }

    #[test]
    fn slow_and_jittery_nodes_score_lower() {
        let steady = summarize(&series(&[Some(60), Some(62), Some(61)]));
        let jittery = summarize(&series(&[Some(60), Some(600), Some(70)]));
        assert!(jittery["score"].as_u64() < steady["score"].as_u64());
        assert!(jittery["jitter"].as_f64().unwrap() > 100.0);
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        let sorted = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&sorted, 50.0), Some(30));
        assert_eq!(percentile(&sorted, 90.0), Some(50));
        assert_eq!(percentile(&[], 50.0), None);
    }

    #[test]
    fn never_answered_scores_on_availability_only() {
        let s = summarize(&series(&[None, None]));
        assert_eq!(s["availability"], 0.0);
        assert_eq!(s["p50"], Value::Null);
        assert_eq!(s["score"], 0);
    }

    #[test]
    fn record_and_snapshot_roundtrip() {
        let dir = std::env::temp_dir().join(format!("sbhist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::open(&dir);
        store.record("node-a", Some(42), "https://x/204");
        store.record("node-a", None, "https://x/204");
        store.record("node-b", Some(120), "https://x/204");

        let snap = store.snapshot(24, &[]);
        assert_eq!(snap["series"]["node-a"].as_array().unwrap().len(), 2);
        assert_eq!(snap["stats"]["node-a"]["samples"], 2);
        assert_eq!(snap["stats"]["node-b"]["p50"], 120);

        let only_b = store.snapshot(24, &["node-b".to_string()]);
        assert!(only_b["series"].get("node-a").is_none());
        assert_eq!(only_b["points"], 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
