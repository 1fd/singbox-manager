//! sing-box config compatibility.
//!
//! The panel stores a UI-friendly model and emits real sing-box JSON. Upstream
//! keeps moving that schema, and a config that merely *looks* right fails at
//! `sing-box check`:
//!
//! - 1.11 replaced the special `block`/`dns` outbounds and the inbound `sniff`
//!   field with route **rule actions**.
//! - 1.12 rebuilt DNS servers as `type` + `server` + `path` (a full URL in
//!   `server` is no longer an address), made `domain_resolver` mandatory for
//!   hostname-based servers, and removed `route.geoip` / `route.geosite`.
//!
//! Everything that rewrites a stored value into today's shape lives here, so
//! `policy.rs` can stay a plain compiler and the rules stay testable on their
//! own.

use serde_json::{json, Map, Value};
use std::net::IpAddr;

/// A DNS server address after parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsTarget {
    pub kind: String,
    pub server: String,
    pub port: Option<u16>,
    pub path: Option<String>,
}

/// Parse a DNS server value into the 1.12 `type` / `server` / `path` triple.
///
/// Handles both what the UI writes today (`1.1.1.1`, `dns.google`) and the
/// legacy URL form still sitting in older `policy.json` files
/// (`https://1.1.1.1/dns-query`, `tls://8.8.8.8`, `quic://…`).
pub fn parse_dns_address(kind: &str, server: &str) -> DnsTarget {
    let raw = server.trim();
    let mut out = DnsTarget {
        kind: kind.trim().to_string(),
        server: raw.to_string(),
        port: None,
        path: None,
    };

    let (scheme, rest) = match raw.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => {
            // `local` / `fakeip` / `hosts` carry no address at all.
            if matches!(out.kind.as_str(), "local" | "hosts" | "fakeip") {
                out.server.clear();
            }
            return out;
        }
    };

    // The scheme is authoritative: it survives a user who left the type on its
    // default, and it is what the legacy server actually dialled.
    let mapped = match scheme.as_str() {
        "https" => "https",
        "h3" => "h3",
        "http" => "https",
        "tls" => "tls",
        "quic" | "doq" => "quic",
        "tcp" => "tcp",
        "udp" => "udp",
        "dhcp" => "dhcp",
        _ => return out,
    };
    if matches!(out.kind.as_str(), "" | "udp") || out.kind == mapped {
        out.kind = mapped.to_string();
    }

    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, Some(format!("/{p}"))),
        None => (rest, None),
    };
    // `https://host/` means "default path", not an empty one.
    out.path = path.filter(|p| p != "/");
    out.server = authority.to_string();

    // host:port — but not an unbracketed IPv6 literal.
    if let Some((host, port)) = authority.rsplit_once(':') {
        if !host.contains(':') {
            if let Ok(p) = port.parse::<u16>() {
                out.server = host.to_string();
                out.port = Some(p);
            }
        }
    }
    out
}

/// True when the value is a literal address and therefore needs no resolver.
pub fn is_ip_literal(s: &str) -> bool {
    let s = s.trim().trim_start_matches('[').trim_end_matches(']');
    s.parse::<IpAddr>().is_ok()
}

/// True when a server of this type must resolve its own hostname first.
pub fn needs_domain_resolver(kind: &str, server: &str) -> bool {
    if server.trim().is_empty() || is_ip_literal(server) {
        return false;
    }
    !matches!(kind, "local" | "hosts" | "fakeip" | "dhcp" | "mdns")
}

/// Build a `route.rule_set` entry for a tag the user referenced but never
/// installed. The two SagerNet rule-set repos are the canonical source for
/// `geosite-*` / `geoip-*`, and are what the 1.8 migration pointed at.
pub fn remote_rule_set(tag: &str, detour: &str) -> Option<Value> {
    let (repo, name) = if let Some(n) = tag.strip_prefix("geosite-") {
        ("sing-geosite", n)
    } else if let Some(n) = tag.strip_prefix("geoip-") {
        ("sing-geoip", n)
    } else {
        return None;
    };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let mut o = Map::new();
    o.insert("type".into(), json!("remote"));
    o.insert("tag".into(), json!(tag));
    o.insert("format".into(), json!("binary"));
    o.insert(
        "url".into(),
        json!(format!(
            "https://raw.githubusercontent.com/SagerNet/{repo}/rule-set/{tag}.srs"
        )),
    );
    if !detour.is_empty() {
        o.insert("download_detour".into(), json!(detour));
    }
    Some(Value::Object(o))
}

/// Rewrite the removed `geosite` / `geoip` rule fields into `rule_set` tags.
///
/// The fields are gone from 1.12 (`route.geoip` / `route.geosite` are listed as
/// removed), so a stored rule that still uses them would make the whole config
/// fail to load. Doing this at compile time keeps old `policy.json` files
/// working without a destructive migration.
pub fn migrate_legacy_conditions(conditions: &Value) -> Value {
    let Some(map) = conditions.as_object() else {
        return conditions.clone();
    };
    if !map.contains_key("geosite") && !map.contains_key("geoip") {
        return conditions.clone();
    }

    let mut out = map.clone();
    let mut tags: Vec<String> = out
        .get("rule_set")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();

    for (field, prefix) in [("geosite", "geosite-"), ("geoip", "geoip-")] {
        if let Some(list) = out.remove(field) {
            for item in list.as_array().into_iter().flatten() {
                if let Some(name) = item.as_str() {
                    let tag = format!("{prefix}{name}");
                    if !tags.contains(&tag) {
                        tags.push(tag);
                    }
                }
            }
        }
    }

    if tags.is_empty() {
        out.remove("rule_set");
    } else {
        out.insert("rule_set".into(), json!(tags));
    }
    Value::Object(out)
}

/// Every `rule_set` tag a rule (route or DNS) references.
pub fn referenced_rule_sets(rule: &Value) -> Vec<String> {
    rule.get("rule_set")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_plain_address() {
        let t = parse_dns_address("udp", "223.5.5.5");
        assert_eq!(t.kind, "udp");
        assert_eq!(t.server, "223.5.5.5");
        assert_eq!(t.port, None);
        assert_eq!(t.path, None);
    }

    #[test]
    fn strips_a_legacy_doh_url() {
        let t = parse_dns_address("https", "https://1.1.1.1/dns-query");
        assert_eq!(t.kind, "https");
        assert_eq!(t.server, "1.1.1.1");
        assert_eq!(t.path.as_deref(), Some("/dns-query"));
        assert_eq!(t.port, None);
    }

    #[test]
    fn default_path_is_dropped() {
        let t = parse_dns_address("https", "https://dns.google/");
        assert_eq!(t.server, "dns.google");
        assert_eq!(t.path, None);
    }

    #[test]
    fn a_custom_path_survives() {
        let t = parse_dns_address("https", "https://doh.example.com/custom/path");
        assert_eq!(t.server, "doh.example.com");
        assert_eq!(t.path.as_deref(), Some("/custom/path"));
    }

    #[test]
    fn splits_an_explicit_port() {
        let t = parse_dns_address("https", "https://dns.example.com:8443/dns-query");
        assert_eq!(t.server, "dns.example.com");
        assert_eq!(t.port, Some(8443));
    }

    #[test]
    fn scheme_overrides_a_default_type() {
        let t = parse_dns_address("", "tls://8.8.8.8");
        assert_eq!(t.kind, "tls");
        assert_eq!(t.server, "8.8.8.8");
    }

    #[test]
    fn local_and_fakeip_carry_no_address() {
        assert_eq!(parse_dns_address("local", "").server, "");
        assert_eq!(parse_dns_address("fakeip", "").kind, "fakeip");
    }

    #[test]
    fn hostnames_need_a_resolver_but_addresses_do_not() {
        assert!(needs_domain_resolver("https", "dns.google"));
        assert!(!needs_domain_resolver("https", "1.1.1.1"));
        assert!(!needs_domain_resolver("https", "2606:4700::1111"));
        assert!(!needs_domain_resolver("local", ""));
    }

    #[test]
    fn legacy_geosite_becomes_a_rule_set() {
        let out = migrate_legacy_conditions(&json!({ "geosite": ["cn"], "port": [443] }));
        assert_eq!(out["rule_set"], json!(["geosite-cn"]));
        assert_eq!(out["port"], json!([443]));
        assert!(out.get("geosite").is_none());
    }

    #[test]
    fn legacy_geoip_and_existing_rule_sets_merge() {
        let out = migrate_legacy_conditions(&json!({
            "geoip": ["cn", "private"],
            "rule_set": ["geosite-cn"],
        }));
        assert_eq!(out["rule_set"], json!(["geosite-cn", "geoip-cn", "geoip-private"]));
    }

    #[test]
    fn conditions_without_legacy_fields_are_untouched() {
        let input = json!({ "domain_suffix": [".cn"] });
        assert_eq!(migrate_legacy_conditions(&input), input);
    }

    #[test]
    fn remote_rule_sets_point_at_the_sagernet_repos() {
        let v = remote_rule_set("geosite-cn", "direct").unwrap();
        assert_eq!(v["type"], "remote");
        assert_eq!(v["format"], "binary");
        assert_eq!(v["download_detour"], "direct");
        assert!(v["url"]
            .as_str()
            .unwrap()
            .ends_with("/sing-geosite/rule-set/geosite-cn.srs"));

        let v = remote_rule_set("geoip-private", "direct").unwrap();
        assert!(v["url"]
            .as_str()
            .unwrap()
            .ends_with("/sing-geoip/rule-set/geoip-private.srs"));
    }

    #[test]
    fn unknown_tags_get_no_definition() {
        assert!(remote_rule_set("my-own-list", "direct").is_none());
        assert!(remote_rule_set("geosite-", "direct").is_none());
        assert!(remote_rule_set("geosite-../etc", "direct").is_none());
    }
}
