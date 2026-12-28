//! Resolve LAN client addresses to device names.
//!
//! sing-box's Clash API only exposes `metadata.sourceIP` for a connection — it
//! has no idea which device owns that address. To show something friendlier
//! than `192.168.1.23` on the dashboard we enrich each row with a best-effort
//! `device_name` from, in order of preference:
//!
//! 1. DHCP leases written by common servers (dnsmasq / udhcpd / OpenWrt,
//!    ISC dhcpd, systemd-networkd, NetworkManager shared mode);
//! 2. static `/etc/hosts` entries;
//! 3. reverse DNS (PTR) for private addresses, sent directly to the resolver
//!    listed in `/etc/resolv.conf`.
//!
//! All lookups are cached: the file scan is refreshed at most every 30 s and
//! PTR answers are kept for 5 minutes (negative answers for 1 minute). The
//! whole enrichment is bounded by a short deadline so a slow resolver can
//! never delay the connections poll.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a lease/hosts scan is reused before re-reading the files.
const FILE_TTL: Duration = Duration::from_secs(30);
/// How long a positive PTR answer is reused.
const PTR_TTL: Duration = Duration::from_secs(300);
/// How long a failed PTR lookup is remembered (avoids re-asking every poll).
const PTR_MISS_TTL: Duration = Duration::from_secs(60);
/// Overall deadline for one round of PTR lookups.
const PTR_DEADLINE: Duration = Duration::from_millis(800);
/// Per-query UDP timeout (each server is tried in turn until the deadline).
const PTR_QUERY_TIMEOUT: Duration = Duration::from_millis(500);
/// Upper bound on parallel PTR lookups per round.
const PTR_MAX_IPS: usize = 32;

#[derive(Default)]
struct Cache {
    scanned_at: Option<Instant>,
    local: HashMap<IpAddr, String>,
    /// `(stored_at, answer)` — `None` caches a negative result.
    ptr: HashMap<IpAddr, (Instant, Option<String>)>,
}

#[derive(Default)]
pub struct DeviceNames {
    cache: Mutex<Cache>,
}

impl DeviceNames {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fill `device_name` on connection rows whose `source_ip` resolves to a
    /// known device. Rows that already carry a name (mock data) are kept as-is.
    pub async fn annotate(&self, rows: &mut [Value]) {
        let mut ips: Vec<IpAddr> = Vec::new();
        let mut seen: HashSet<IpAddr> = HashSet::new();
        for row in rows.iter() {
            let Some(ip) = row
                .get("source_ip")
                .and_then(|v| v.as_str())
                .and_then(|s| s.trim().parse::<IpAddr>().ok())
            else {
                continue;
            };
            if !is_private(&ip) {
                continue;
            }
            if seen.insert(ip) {
                ips.push(ip);
            }
        }
        if ips.is_empty() {
            return;
        }

        // 1. Refresh the local lease/hosts map when stale.
        self.refresh_local_if_stale();

        // 2. Collect private IPv4 addresses still missing a name whose PTR
        //    cache entry is stale or absent.
        let now = Instant::now();
        let mut need_ptr: Vec<Ipv4Addr> = Vec::new();
        {
            let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            for ip in &ips {
                if g.local.contains_key(ip) {
                    continue;
                }
                let fresh = g
                    .ptr
                    .get(ip)
                    .map(|entry| now.duration_since(entry.0) < ptr_ttl_for(entry))
                    .unwrap_or(false);
                if fresh {
                    continue;
                }
                if let IpAddr::V4(v4) = ip {
                    need_ptr.push(*v4);
                }
            }
        }
        need_ptr.truncate(PTR_MAX_IPS);
        if !need_ptr.is_empty() {
            let servers = read_resolvers();
            if !servers.is_empty() {
                let mut set = tokio::task::JoinSet::new();
                for ip in need_ptr {
                    let servers = servers.clone();
                    set.spawn(async move { (ip, ptr_lookup(&servers, ip).await) });
                }
                let deadline = tokio::time::sleep(PTR_DEADLINE);
                tokio::pin!(deadline);
                let mut results: Vec<(Ipv4Addr, Option<String>)> = Vec::new();
                loop {
                    tokio::select! {
                        _ = &mut deadline => break,
                        joined = set.join_next() => {
                            match joined {
                                Some(Ok((ip, name))) => results.push((ip, name)),
                                Some(Err(_)) => {}
                                None => break,
                            }
                        }
                    }
                }
                set.abort_all();
                let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
                let at = Instant::now();
                for (ip, name) in results {
                    g.ptr.insert(IpAddr::V4(ip), (at, name));
                }
            }
        }

        // 3. Apply resolved names to the rows.
        let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        for row in rows.iter_mut() {
            let has_name = row
                .get("device_name")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if has_name {
                continue;
            }
            let Some(ip) = row
                .get("source_ip")
                .and_then(|v| v.as_str())
                .and_then(|s| s.trim().parse::<IpAddr>().ok())
            else {
                continue;
            };
            let name = g.local.get(&ip).cloned().or_else(|| {
                g.ptr
                    .get(&ip)
                    .and_then(|(_, v)| v.clone())
            });
            if let Some(name) = name {
                row["device_name"] = Value::String(name);
            }
        }
    }

    fn refresh_local_if_stale(&self) {
        let stale = {
            let g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            g.scanned_at
                .map(|at| at.elapsed() >= FILE_TTL)
                .unwrap_or(true)
        };
        if !stale {
            return;
        }
        let map = scan_local_files();
        let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        g.local = map;
        g.scanned_at = Some(Instant::now());
    }
}

fn ptr_ttl_for(entry: &(Instant, Option<String>)) -> Duration {
    if entry.1.is_some() {
        PTR_TTL
    } else {
        PTR_MISS_TTL
    }
}

/// Private / link-local / loopback ranges where a device name can exist.
fn is_private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private() || v4.is_link_local() || v4.is_loopback() || is_cgnat(*v4)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            v6.is_loopback()
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local
                || (seg[0] & 0xffc0) == 0xfe80 // fe80::/10 link local
        }
    }
}

fn is_cgnat(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (o[1] & 0xc0) == 64
}

/// Reject junk hostnames such as `*` (dnsmasq's placeholder), `localhost`
/// aliases and names with control characters.
fn clean_name(raw: &str) -> Option<String> {
    let name = raw.trim().trim_matches('"').trim();
    if name.is_empty() || name == "*" || name == "-" || name.eq_ignore_ascii_case("localhost") {
        return None;
    }
    if name.chars().any(|c| c.is_control()) {
        return None;
    }
    if name.len() > 64 {
        return None;
    }
    // Reject bare addresses accidentally placed in the hostname column.
    if name.parse::<IpAddr>().is_ok() {
        return None;
    }
    Some(name.to_string())
}

fn scan_local_files() -> HashMap<IpAddr, String> {
    let mut out = HashMap::new();
    // Lowest priority first: /etc/hosts, then leases (later sources overwrite).
    if let Ok(text) = std::fs::read_to_string("/etc/hosts") {
        parse_hosts(&text, &mut out);
    }
    let lease_files = [
        "/tmp/dhcp.leases",
        "/var/lib/misc/dnsmasq.leases",
        "/var/lib/misc/udhcpd.leases",
        "/data/udhcpd/udhcpd.leases",
        "/tmp/dhcpd.leases",
    ];
    for path in lease_files {
        if let Ok(text) = std::fs::read_to_string(path) {
            parse_dnsmasq_leases(&text, &mut out);
        }
    }
    if let Ok(text) = std::fs::read_to_string("/var/lib/dhcp/dhcpd.leases") {
        parse_isc_leases(&text, &mut out);
    }
    // NetworkManager shared-mode dnsmasq leases: /var/lib/NetworkManager/dnsmasq-*.leases
    if let Ok(rd) = std::fs::read_dir("/var/lib/NetworkManager") {
        for entry in rd.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with("dnsmasq") && name.ends_with(".leases") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    parse_dnsmasq_leases(&text, &mut out);
                }
            }
        }
    }
    // systemd-networkd server leases: /run/systemd/netif/leases/<ifindex>
    if let Ok(rd) = std::fs::read_dir("/run/systemd/netif/leases") {
        for entry in rd.flatten() {
            if let Ok(text) = std::fs::read_to_string(entry.path()) {
                parse_networkd_lease(&text, &mut out);
            }
        }
    }
    out
}

fn insert_name(out: &mut HashMap<IpAddr, String>, ip: IpAddr, raw: &str) {
    if !is_private(&ip) {
        return;
    }
    if let Some(name) = clean_name(raw) {
        out.insert(ip, name);
    }
}

/// `/etc/hosts`: `<ip> <name> [aliases...]`.
fn parse_hosts(text: &str, out: &mut HashMap<IpAddr, String>) {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split_whitespace();
        let Some(ip) = cols.next().and_then(|s| s.parse::<IpAddr>().ok()) else {
            continue;
        };
        for name in cols {
            let lower = name.to_ascii_lowercase();
            if lower == "localhost" || lower == "localhost.localdomain" || lower == "ip6-localhost"
                || lower == "ip6-loopback" || lower.starts_with("localhost.")
            {
                continue;
            }
            insert_name(out, ip, name);
            break;
        }
    }
}

/// dnsmasq / udhcpd / OpenWrt lease line:
/// `<expiry> <mac> <ip> <hostname> <client-id>`.
fn parse_dnsmasq_leases(text: &str, out: &mut HashMap<IpAddr, String>) {
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let Ok(ip) = cols[2].parse::<IpAddr>() else {
            continue;
        };
        insert_name(out, ip, cols[3]);
    }
}

/// ISC dhcpd lease blocks:
/// `lease 192.168.1.10 { ... client-hostname "laptop"; ... }`.
fn parse_isc_leases(text: &str, out: &mut HashMap<IpAddr, String>) {
    let mut cur_ip: Option<IpAddr> = None;
    let mut cur_name: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("lease ") {
            cur_ip = rest
                .trim_end_matches('{')
                .trim()
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<IpAddr>().ok());
            cur_name = None;
        } else if let Some(rest) = t.strip_prefix("client-hostname") {
            let raw = rest.trim().trim_end_matches(';').trim();
            cur_name = clean_name(raw);
        } else if t == "}" {
            if let (Some(ip), Some(name)) = (cur_ip, cur_name.take()) {
                insert_name(out, ip, &name);
            }
            cur_ip = None;
        }
    }
}

/// systemd-networkd lease file: `KEY=VALUE` lines with `ADDRESS` and
/// (optionally) `HOSTNAME`.
fn parse_networkd_lease(text: &str, out: &mut HashMap<IpAddr, String>) {
    let mut ip: Option<IpAddr> = None;
    let mut name: Option<String> = None;
    for line in text.lines() {
        let Some((k, v)) = line.trim().split_once('=') else {
            continue;
        };
        match k.trim() {
            "ADDRESS" => ip = v.trim().parse::<IpAddr>().ok(),
            "HOSTNAME" => name = clean_name(v),
            _ => {}
        }
    }
    if let (Some(ip), Some(name)) = (ip, name) {
        insert_name(out, ip, &name);
    }
}

/* ------------------------------ reverse DNS ------------------------------ */

/// Nameservers from `/etc/resolv.conf` as UDP socket addresses.
fn read_resolvers() -> Vec<SocketAddr> {
    let mut out = Vec::new();
    let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") else {
        return out;
    };
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        let Some(rest) = t.strip_prefix("nameserver") else {
            continue;
        };
        let ns = rest.trim().split_whitespace().next().unwrap_or("");
        if ns.is_empty() {
            continue;
        }
        // Strip an IPv6 zone id (fe80::1%eth0) which SocketAddr cannot parse.
        let bare = ns.split('%').next().unwrap_or(ns);
        let addr = if bare.contains(':') {
            format!("[{bare}]:53").parse::<SocketAddr>()
        } else {
            format!("{bare}:53").parse::<SocketAddr>()
        };
        if let Ok(a) = addr {
            if !out.contains(&a) {
                out.push(a);
            }
        }
    }
    out
}

static DNS_TXID: AtomicU16 = AtomicU16::new(0x5a31);

fn reverse_qname(ip: Ipv4Addr) -> String {
    let o = ip.octets();
    format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0])
}

fn encode_qname(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 2);
    for label in name.split('.') {
        if label.is_empty() {
            continue;
        }
        let bytes = label.as_bytes();
        let len = bytes.len().min(63);
        out.push(len as u8);
        out.extend_from_slice(&bytes[..len]);
    }
    out.push(0);
    out
}

fn build_ptr_query(id: u16, ip: Ipv4Addr) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&id.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // standard query, recursion desired
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    pkt.extend_from_slice(&encode_qname(&reverse_qname(ip)));
    pkt.extend_from_slice(&12u16.to_be_bytes()); // QTYPE = PTR
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    pkt
}

/// Decode a DNS name starting at `offset`; returns `(name, next_offset)`.
/// Compression pointers are followed relative to the start of the packet.
fn decode_name(pkt: &[u8], offset: usize) -> Option<(String, usize)> {
    let mut labels: Vec<String> = Vec::new();
    let mut pos = offset;
    let mut end = offset;
    let mut jumped = false;
    let mut hops = 0;
    loop {
        if pos >= pkt.len() || hops > 32 {
            return None;
        }
        let len = pkt[pos];
        if len == 0 {
            if !jumped {
                end = pos + 1;
            }
            break;
        }
        if len & 0xc0 == 0xc0 {
            if pos + 1 >= pkt.len() {
                return None;
            }
            let ptr = (((len & 0x3f) as usize) << 8) | pkt[pos + 1] as usize;
            if !jumped {
                end = pos + 2;
                jumped = true;
            }
            if ptr >= pkt.len() || ptr == pos {
                return None;
            }
            pos = ptr;
            hops += 1;
            continue;
        }
        let len = len as usize;
        let start = pos + 1;
        if start + len > pkt.len() {
            return None;
        }
        let label = String::from_utf8_lossy(&pkt[start..start + len]).to_string();
        labels.push(label);
        pos = start + len;
    }
    if labels.is_empty() {
        return None;
    }
    Some((labels.join("."), end))
}

/// Extract the first PTR answer from a DNS response packet.
fn parse_ptr_response(pkt: &[u8], expect_id: u16) -> Option<String> {
    if pkt.len() < 12 {
        return None;
    }
    let id = u16::from_be_bytes([pkt[0], pkt[1]]);
    if id != expect_id {
        return None;
    }
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    if flags & 0x8000 == 0 || (flags & 0x000f) != 0 {
        return None;
    }
    let qd = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let an = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    if an == 0 {
        return None;
    }
    let mut pos = 12usize;
    for _ in 0..qd {
        let (_, next) = decode_name(pkt, pos)?;
        pos = next + 4; // QTYPE + QCLASS
        if pos > pkt.len() {
            return None;
        }
    }
    for _ in 0..an {
        let (_, next) = decode_name(pkt, pos)?;
        pos = next;
        if pos + 10 > pkt.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([pkt[pos], pkt[pos + 1]]);
        let rdlen = u16::from_be_bytes([pkt[pos + 8], pkt[pos + 9]]) as usize;
        pos += 10;
        if pos + rdlen > pkt.len() {
            return None;
        }
        if rtype == 12 {
            let (name, _) = decode_name(pkt, pos)?;
            let name = name.trim_end_matches('.').to_string();
            return clean_name(&name);
        }
        pos += rdlen;
    }
    None
}

async fn ptr_lookup(servers: &[SocketAddr], ip: Ipv4Addr) -> Option<String> {
    let id = DNS_TXID.fetch_add(1, Ordering::Relaxed);
    let query = build_ptr_query(id, ip);
    let bind = if ip.is_loopback() { "127.0.0.1:0" } else { "0.0.0.0:0" };
    let Ok(sock) = tokio::net::UdpSocket::bind(bind).await else {
        return None;
    };
    let mut buf = [0u8; 512];
    for server in servers {
        if sock.send_to(&query, *server).await.is_err() {
            continue;
        }
        let deadline = tokio::time::Instant::now() + PTR_QUERY_TIMEOUT;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            match tokio::time::timeout(deadline - now, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, from))) if from == *server => {
                    if let Some(name) = parse_ptr_response(&buf[..n], id) {
                        return Some(name);
                    }
                    // A valid response with no PTR record: stop asking this server.
                    break;
                }
                Ok(Ok(_)) => continue, // stray packet from another peer
                Ok(Err(_)) => break,
                Err(_) => break, // timed out on this server
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn dnsmasq_leases_map_ip_to_hostname() {
        let mut out = HashMap::new();
        parse_dnsmasq_leases(
            "1767225600 aa:bb:cc:dd:ee:ff 192.168.101.108 iPhone-Air 01:aa:bb:cc:dd:ee:ff\n\
             1767225600 aa:bb:cc:dd:ee:00 192.168.101.120 * *\n\
             garbage line\n",
            &mut out,
        );
        assert_eq!(out.get(&ip("192.168.101.108")).map(String::as_str), Some("iPhone-Air"));
        assert!(!out.contains_key(&ip("192.168.101.120")));
    }

    #[test]
    fn isc_leases_pick_client_hostname() {
        let mut out = HashMap::new();
        parse_isc_leases(
            "lease 192.168.1.50 {\n  starts 1 2026/01/01 00:00:00;\n  hardware ethernet aa:bb:cc:dd:ee:ff;\n  client-hostname \"livingroom-tv\";\n}\nlease 192.168.1.51 {\n}\n",
            &mut out,
        );
        assert_eq!(out.get(&ip("192.168.1.50")).map(String::as_str), Some("livingroom-tv"));
        assert!(!out.contains_key(&ip("192.168.1.51")));
    }

    #[test]
    fn networkd_lease_reads_address_and_hostname() {
        let mut out = HashMap::new();
        parse_networkd_lease("ADDRESS=192.168.1.77\nROUTER=192.168.1.1\nHOSTNAME=nas\n", &mut out);
        assert_eq!(out.get(&ip("192.168.1.77")).map(String::as_str), Some("nas"));
    }

    #[test]
    fn hosts_entries_skip_localhost_and_public_ips() {
        let mut out = HashMap::new();
        parse_hosts(
            "127.0.0.1 localhost\n::1 localhost ip6-localhost\n192.168.1.9 pc.lan # desk\n8.8.8.8 dns.google\n",
            &mut out,
        );
        assert_eq!(out.get(&ip("192.168.1.9")).map(String::as_str), Some("pc.lan"));
        assert!(!out.contains_key(&ip("127.0.0.1")));
        assert!(!out.contains_key(&ip("8.8.8.8")));
    }

    #[test]
    fn ptr_response_with_compression_is_decoded() {
        let id = 0x1234u16;
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&id.to_be_bytes());
        pkt.extend_from_slice(&0x8180u16.to_be_bytes()); // response, no error
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        // Question: 108.101.168.192.in-addr.arpa PTR IN
        let q = encode_qname("108.101.168.192.in-addr.arpa");
        pkt.extend_from_slice(&q);
        pkt.extend_from_slice(&12u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes());
        // Answer: name = pointer to question (0xC00C), type PTR, class IN, ttl, rdlen
        pkt.extend_from_slice(&[0xc0, 0x0c]);
        pkt.extend_from_slice(&12u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&300u32.to_be_bytes());
        let rdata = encode_qname("iPhone-16-Pro.lan");
        pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&rdata);
        assert_eq!(parse_ptr_response(&pkt, id).as_deref(), Some("iPhone-16-Pro.lan"));
        assert_eq!(parse_ptr_response(&pkt, id.wrapping_add(1)), None);
    }

    #[test]
    fn ptr_nxdomain_returns_none() {
        let id = 7u16;
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&id.to_be_bytes());
        pkt.extend_from_slice(&0x8183u16.to_be_bytes()); // NXDOMAIN
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        let q = encode_qname("1.168.192.in-addr.arpa");
        pkt.extend_from_slice(&q);
        pkt.extend_from_slice(&12u16.to_be_bytes());
        pkt.extend_from_slice(&1u16.to_be_bytes());
        assert_eq!(parse_ptr_response(&pkt, id), None);
    }

    #[test]
    fn reverse_qname_orders_octets_backwards() {
        assert_eq!(reverse_qname(Ipv4Addr::new(192, 168, 1, 20)), "20.1.168.192.in-addr.arpa");
    }

    #[test]
    fn private_ranges() {
        assert!(is_private(&ip("192.168.1.5")));
        assert!(is_private(&ip("10.0.0.2")));
        assert!(is_private(&ip("172.16.4.4")));
        assert!(is_private(&ip("100.64.1.1")));
        assert!(is_private(&ip("fd00::1")));
        assert!(!is_private(&ip("8.8.8.8")));
        assert!(!is_private(&ip("2001:db8::1")));
    }
}
