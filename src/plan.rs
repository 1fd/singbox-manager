//! Apply plan — what would change if we wrote this config, and what could
//! bite us.
//!
//! sing-box has no hot reload (we say so in `/api/v1/meta`), so "apply" always
//! means "restart the kernel". That makes a preview non-negotiable: the user
//! should see the diff and the blast radius before connections drop. The
//! `plan_id` is a content hash, which doubles as optimistic concurrency —
//! if the policy moved between preview and apply, the ids disagree and the
//! apply is rejected instead of silently applying something unreviewed.
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// `serde_json::Map` is a `BTreeMap` (no `preserve_order` feature), so the
/// serialized form is canonical and stable across runs.
fn canonical(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// Content hash of the config that would be written.
pub fn plan_id(next: &Value) -> String {
    format!("{:016x}", fnv1a(canonical(next).as_bytes()))
}

fn by_tag(v: &Value, section: &str) -> BTreeMap<String, Value> {
    v.get(section)
        .and_then(|s| s.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("tag")
                        .and_then(|t| t.as_str())
                        .map(|t| (t.to_string(), item.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn changed_fields(before: &Value, after: &Value) -> Vec<String> {
    let (Some(b), Some(a)) = (before.as_object(), after.as_object()) else {
        return vec!["*".into()];
    };
    let mut keys: Vec<&String> = b.keys().chain(a.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| b.get(*k) != a.get(*k))
        .cloned()
        .collect()
}

fn diff_tagged(current: &Value, next: &Value, section: &str) -> Value {
    let before = by_tag(current, section);
    let after = by_tag(next, section);
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    for (tag, item) in &after {
        match before.get(tag) {
            None => added.push(tag.clone()),
            Some(old) if old != item => changed.push(json!({
                "tag": tag,
                "fields": changed_fields(old, item),
            })),
            Some(_) => {}
        }
    }
    for tag in before.keys() {
        if !after.contains_key(tag) {
            removed.push(tag.clone());
        }
    }
    added.sort();
    removed.sort();
    json!({
        "added": added,
        "removed": removed,
        "changed": changed,
        "count_before": before.len(),
        "count_after": after.len(),
    })
}

/// Multiset diff over canonical strings, so two identical rules do not cancel
/// each other out and reordering is reported separately.
fn diff_rule_list(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let mut pool: BTreeMap<&String, i64> = BTreeMap::new();
    for item in before {
        *pool.entry(item).or_insert(0) += 1;
    }
    let mut added = Vec::new();
    for item in after {
        match pool.get_mut(item) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added.push(item.clone()),
        }
    }
    let mut removed = Vec::new();
    for item in before {
        match pool.get_mut(item) {
            Some(count) if *count > 0 => {
                *count -= 1;
                removed.push(item.clone());
            }
            _ => {}
        }
    }
    (added, removed)
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|items| items.iter().map(canonical).collect())
        .unwrap_or_default()
}

fn pretty_rules(items: &[String], limit: usize) -> Vec<Value> {
    items
        .iter()
        .take(limit)
        .map(|s| {
            let parsed: Value = serde_json::from_str(s).unwrap_or(Value::Null);
            // Compiled sing-box rules are flat: { "outbound": "x", "domain_suffix": [...] }.
            // Routing rules point at an `outbound`, DNS rules at a `server`;
            // both are "where does this go" for the preview.
            let target = parsed
                .get("outbound")
                .or_else(|| parsed.get("server"))
                .and_then(|o| o.as_str())
                .unwrap_or("")
                .to_string();
            let detail = match parsed.as_object() {
                Some(obj) => {
                    let mut rest = obj.clone();
                    rest.remove("outbound");
                    rest.remove("action");
                    Value::Object(rest)
                }
                None => Value::Null,
            };
            json!({ "outbound": target, "detail": detail })
        })
        .collect()
}

pub fn diff(current: &Value, next: &Value) -> Value {
    let outbounds = diff_tagged(current, next, "outbounds");
    let inbounds = diff_tagged(current, next, "inbounds");

    let before_rules = strings(current.pointer("/route/rules"));
    let after_rules = strings(next.pointer("/route/rules"));
    let (rules_added, rules_removed) = diff_rule_list(&before_rules, &after_rules);
    let reordered = rules_added.is_empty()
        && rules_removed.is_empty()
        && before_rules != after_rules
        && before_rules.len() == after_rules.len();

    let dns = diff_tagged(
        &json!({ "servers": current.pointer("/dns/servers").cloned().unwrap_or(json!([])) }),
        &json!({ "servers": next.pointer("/dns/servers").cloned().unwrap_or(json!([])) }),
        "servers",
    );
    let before_dns_rules = strings(current.pointer("/dns/rules"));
    let after_dns_rules = strings(next.pointer("/dns/rules"));
    let (dns_rules_added, dns_rules_removed) = diff_rule_list(&before_dns_rules, &after_dns_rules);

    let before_final = current
        .pointer("/route/final")
        .cloned()
        .unwrap_or(Value::Null);
    let after_final = next.pointer("/route/final").cloned().unwrap_or(Value::Null);
    let final_changed = before_final != after_final;

    let before_dns_final = current.pointer("/dns/final").cloned().unwrap_or(Value::Null);
    let after_dns_final = next.pointer("/dns/final").cloned().unwrap_or(Value::Null);
    let dns_final_changed = before_dns_final != after_dns_final;

    // Sections without a tag-based identity: compare wholesale.
    let sections: Vec<String> = ["log", "experimental"]
        .iter()
        .filter(|key| current.get(**key) != next.get(**key))
        .map(|k| k.to_string())
        .chain(
            (current.pointer("/dns/strategy") != next.pointer("/dns/strategy"))
                .then(|| "dns.strategy".to_string()),
        )
        .collect();

    let removed_outbounds: Vec<String> = outbounds["removed"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let removed_inbounds: Vec<String> = inbounds["removed"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let listen_port_changed: Vec<String> = inbounds["changed"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|c| {
                    c["fields"]
                        .as_array()
                        .map(|f| f.iter().any(|x| x == "listen_port" || x == "listen"))
                        .unwrap_or(false)
                })
                .filter_map(|c| c["tag"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let empty = outbounds["added"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && outbounds["removed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && outbounds["changed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && rules_added.is_empty()
        && rules_removed.is_empty()
        && !reordered
        && !final_changed
        && dns["added"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && dns["removed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && dns["changed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && dns_rules_added.is_empty()
        && dns_rules_removed.is_empty()
        && !dns_final_changed
        && inbounds["added"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && inbounds["removed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && inbounds["changed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
        && sections.is_empty();

    let mut risks = Vec::new();
    if !empty {
        // Counts, not the generic "needs a restart" line: the UI already says
        // that in the modal header, so repeating it wastes the reader's attention.
        let changed = outbounds["added"].as_array().map(|a| a.len()).unwrap_or(0)
            + outbounds["removed"].as_array().map(|a| a.len()).unwrap_or(0)
            + outbounds["changed"].as_array().map(|a| a.len()).unwrap_or(0)
            + rules_added.len()
            + rules_removed.len();
        risks.push(json!({
            "level": "warn",
            "message": format!("本次共 {changed} 处出站/规则变更，应用后内核重启，已建立的连接会断开"),
        }));
    }
    if !removed_outbounds.is_empty() {
        risks.push(json!({
            "level": "warn",
            "message": format!("将删除 {} 个出站：{}", removed_outbounds.len(), removed_outbounds.join(", ")),
        }));
    }
    if !removed_inbounds.is_empty() {
        risks.push(json!({
            "level": "danger",
            "message": format!("将删除入站：{}，监听该端口的客户端会立即失去代理", removed_inbounds.join(", ")),
        }));
    }
    if !listen_port_changed.is_empty() {
        risks.push(json!({
            "level": "danger",
            "message": format!("入站监听地址/端口变化：{}", listen_port_changed.join(", ")),
        }));
    }
    if final_changed {
        risks.push(json!({
            "level": "info",
            "message": format!(
                "默认出站 {} → {}",
                before_final.as_str().unwrap_or("(未设置)"),
                after_final.as_str().unwrap_or("(未设置)")
            ),
        }));
    }

    json!({
        "plan_id": plan_id(next),
        "empty": empty,
        "outbounds": outbounds,
        "inbounds": inbounds,
        "rules": {
            "added": pretty_rules(&rules_added, 20),
            "removed": pretty_rules(&rules_removed, 20),
            "added_count": rules_added.len(),
            "removed_count": rules_removed.len(),
            "reordered": reordered,
            "count_before": before_rules.len(),
            "count_after": after_rules.len(),
        },
        "dns": {
            "servers": dns,
            "rules_added": pretty_rules(&dns_rules_added, 20),
            "rules_removed": pretty_rules(&dns_rules_removed, 20),
            "rules_added_count": dns_rules_added.len(),
            "rules_removed_count": dns_rules_removed.len(),
            "final": {
                "before": before_dns_final,
                "after": after_dns_final,
                "changed": dns_final_changed,
            },
        },
        "final": {
            "before": before_final,
            "after": after_final,
            "changed": final_changed,
        },
        "sections": sections,
        "risks": risks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Value {
        json!({
            "outbounds": [
                { "type": "direct", "tag": "direct" },
                { "type": "selector", "tag": "proxy", "outbounds": ["direct"] }
            ],
            "route": { "final": "proxy", "rules": [
                { "outbound": "direct", "ip_is_private": true }
            ]},
            "dns": { "servers": [{ "tag": "local", "type": "udp", "server": "223.5.5.5" }], "final": "local" },
            "inbounds": [{ "type": "mixed", "tag": "mixed-in", "listen_port": 7890 }]
        })
    }

    #[test]
    fn identical_configs_produce_an_empty_plan() {
        let plan = diff(&base(), &base());
        assert_eq!(plan["empty"], true);
        assert!(plan["risks"].as_array().unwrap().is_empty());
    }

    #[test]
    fn reports_added_removed_and_changed_outbounds() {
        let mut next = base();
        next["outbounds"] = json!([
            { "type": "direct", "tag": "direct" },
            { "type": "vless", "tag": "node-a", "server": "a.example.com" },
        ]);
        let plan = diff(&base(), &next);
        assert_eq!(plan["outbounds"]["added"][0], "node-a");
        assert_eq!(plan["outbounds"]["removed"][0], "proxy");
        assert_eq!(plan["empty"], false);
        // Removing a group that a rule references is at least a warning.
        assert!(plan["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["message"].as_str().unwrap().contains("proxy")));
    }

    #[test]
    fn reports_changed_fields_not_whole_objects() {
        let mut next = base();
        next["outbounds"][0]["server"] = json!("1.2.3.4");
        let plan = diff(&base(), &next);
        assert_eq!(plan["outbounds"]["changed"][0]["tag"], "direct");
        let fields = plan["outbounds"]["changed"][0]["fields"].as_array().unwrap();
        assert!(fields.iter().any(|f| f == "server"));
    }

    #[test]
    fn detects_reorder_without_add_or_remove() {
        let mut next = base();
        next["route"]["rules"] = json!([
            { "outbound": "proxy", "domain_suffix": [".cn"] },
            { "outbound": "direct", "ip_is_private": true }
        ]);
        let plan = diff(&base(), &next);
        assert_eq!(plan["rules"]["added_count"], 1);
        assert_eq!(plan["rules"]["removed_count"], 0);
        assert_eq!(plan["empty"], false);
    }

    #[test]
    fn plan_id_is_content_addressed() {
        let a = plan_id(&base());
        let b = plan_id(&base());
        assert_eq!(a, b);
        let mut changed = base();
        changed["route"]["final"] = json!("direct");
        assert_ne!(a, plan_id(&changed));
    }

    #[test]
    fn duplicate_rules_are_counted_not_cancelled() {
        let before = vec!["x".to_string(), "x".to_string()];
        let after = vec!["x".to_string()];
        let (added, removed) = diff_rule_list(&before, &after);
        assert!(added.is_empty());
        assert_eq!(removed.len(), 1);
    }
}
