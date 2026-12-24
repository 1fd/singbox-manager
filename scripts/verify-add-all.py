#!/usr/bin/env python3
"""End-to-end check that every policy entity can actually be added.

For each kind (node / group / rule / inbound / DNS rule) this creates one
record through the public API, then asserts the record survives into the
compiled sing-box config with the shape sing-box expects — not just that the
POST returned 200. Everything it creates is deleted again at the end.

Usage: python scripts/verify-add-all.py [base_url]
"""

import json
import sys
import urllib.error
import urllib.request
from http.cookiejar import CookieJar

BASE = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8080").rstrip("/")
PASSWORD = "password"

jar = CookieJar()
# The panel is local-only; bypass any ambient proxy so the cookie sticks.
opener = urllib.request.build_opener(
    urllib.request.ProxyHandler({}),
    urllib.request.HTTPCookieProcessor(jar),
)

passed = 0
failed = 0
created = []  # (kind, id) for cleanup


def check(name, ok, detail=""):
    global passed, failed
    if ok:
        passed += 1
        print(f"  PASS {name}")
    else:
        failed += 1
        print(f"  FAIL {name}" + (f" — {detail}" if detail else ""))


def call(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(BASE + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    try:
        with opener.open(req, timeout=20) as r:
            raw = r.read().decode()
            return r.status, (json.loads(raw) if raw.strip() else None)
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        try:
            return e.code, json.loads(raw)
        except json.JSONDecodeError:
            return e.code, raw


print(f"==> login {BASE}")
status, _ = call("POST", "/api/v1/auth/login", {"password": PASSWORD})
if status != 200:
    print(f"login failed: {status}")
    sys.exit(1)

status, policy = call("GET", "/api/v1/policy")
if status != 200:
    print(f"cannot read policy: {status}")
    sys.exit(1)

dns_servers = [s.get("tag") for s in (policy.get("dns") or {}).get("servers", [])]
dns_target = next((t for t in dns_servers if t and t != "local"), dns_servers[0] if dns_servers else "")

# ---------------------------------------------------------------- 1. node
print("==> 节点 / outbound")
node_body = {
    "tag": "verify-vless",
    "type": "vless",
    "server": "verify.example.com",
    "server_port": 8443,
    "enabled": True,
    "extra": {
        "uuid": "11111111-2222-3333-4444-555555555555",
        "flow": "xtls-rprx-vision",
        "tls": {"enabled": True, "server_name": "verify.example.com"},
    },
}
status, res = call("POST", "/api/v1/policy/nodes", node_body)
check("新增 vless 节点返回 200", status == 200, str(res)[:200])
node = next((n for n in (res or {}).get("nodes", []) if n.get("tag") == "verify-vless"), None)
check("节点写入策略文件", node is not None)
if node:
    created.append(("nodes", node["id"]))

# ---------------------------------------------------------------- 2. group
print("==> 策略组")
group_body = {
    "tag": "verify-group",
    "strategy": "selector",
    "members": ["verify-vless", "direct"],
    "default": "verify-vless",
    "url": "https://www.gstatic.com/generate_204",
    "interval": "3m",
    "enabled": True,
}
status, res = call("POST", "/api/v1/policy/groups", group_body)
check("新增 selector 策略组返回 200", status == 200, str(res)[:200])
group = next((g for g in (res or {}).get("groups", []) if g.get("tag") == "verify-group"), None)
check("策略组写入策略文件", group is not None)
if group:
    created.append(("groups", group["id"]))

# A default that is not a member must be rejected: this is the referential
# integrity check the UI hint promises.
status, res = call(
    "POST",
    "/api/v1/policy/groups",
    {**group_body, "tag": "verify-bad", "default": "node-a"},
)
check("默认成员不在成员列表时被拒绝", status in (400, 409, 422), f"got {status}")

# urltest carries the probe settings; selector must not (sing-box rejects them).
status, res = call(
    "POST",
    "/api/v1/policy/groups",
    {**group_body, "tag": "verify-urltest", "strategy": "urltest", "default": ""},
)
check("新增 urltest 策略组返回 200", status == 200, str(res)[:200])
urltest = next((g for g in (res or {}).get("groups", []) if g.get("tag") == "verify-urltest"), None)
if urltest:
    created.append(("groups", urltest["id"]))

# ---------------------------------------------------------------- 3. rule
print("==> 路由规则")
rule_body = {
    "name": "verify-rule",
    "outbound": "verify-group",
    "conditions": {"domain_suffix": [".verify.example"]},
    "invert": False,
    "enabled": True,
}
status, res = call("POST", "/api/v1/policy/rules", rule_body)
check("新增路由规则返回 200", status == 200, str(res)[:200])
rule = next((r for r in (res or {}).get("rules", []) if r.get("name") == "verify-rule"), None)
check("路由规则写入策略文件", rule is not None)
if rule:
    created.append(("rules", rule["id"]))

# ---------------------------------------------------------------- 4. inbound
print("==> 入站")
inbound_body = {
    "tag": "verify-in",
    "type": "mixed",
    "listen": "127.0.0.1",
    "listen_port": 17890,
    "enabled": True,
    "extra": None,
}
status, res = call("POST", "/api/v1/policy/inbounds", inbound_body)
check("新增 mixed 入站返回 200", status == 200, str(res)[:200])
inbound = next((i for i in (res or {}).get("inbounds", []) if i.get("tag") == "verify-in"), None)
check("入站写入策略文件", inbound is not None)
if inbound:
    created.append(("inbounds", inbound["id"]))

# ---------------------------------------------------------------- 5. dns rule
print("==> DNS 规则")
dns_body = {
    "name": "verify-dns",
    "server": dns_target,
    "conditions": {"domain_suffix": [".verify.example"]},
    "invert": False,
    "enabled": True,
}
status, res = call("POST", "/api/v1/policy/dns/rules", dns_body)
check("新增 DNS 规则返回 200", status == 200, str(res)[:200])
# This endpoint answers with the created rule plus the whole policy.
dns_rule = (res or {}).get("rule") if isinstance(res, dict) else None
check("DNS 规则写入策略文件", isinstance(dns_rule, dict) and dns_rule.get("name") == "verify-dns", str(res)[:200])
if isinstance(dns_rule, dict) and dns_rule.get("id"):
    created.append(("dns-rules", dns_rule["id"]))

# ------------------------------------------------------- compiled config
print("==> 编译结果")
status, compiled = call("GET", "/api/v1/policy/compiled")
check("编译接口返回 200", status == 200, str(compiled)[:200])
cfg = (compiled or {}).get("config") or {}
check("编译无校验错误", not (compiled or {}).get("errors"), str((compiled or {}).get("errors"))[:300])

outbounds = cfg.get("outbounds", [])
by_tag = {o.get("tag"): o for o in outbounds}

n = by_tag.get("verify-vless")
check("config.outbounds 含新节点", n is not None)
if n:
    check("节点类型/地址/端口正确", n.get("type") == "vless" and n.get("server") == "verify.example.com" and n.get("server_port") == 8443, json.dumps(n, ensure_ascii=False)[:200])
    check("协议参数 JSON 已展开到 outbound", n.get("uuid") == "11111111-2222-3333-4444-555555555555" and n.get("flow") == "xtls-rprx-vision", json.dumps(n, ensure_ascii=False)[:200])
    check("嵌套 TLS 对象保留", (n.get("tls") or {}).get("server_name") == "verify.example.com", json.dumps(n.get("tls"), ensure_ascii=False)[:200])

g = by_tag.get("verify-group")
check("config.outbounds 含新策略组", g is not None)
if g:
    check("策略组类型为 selector", g.get("type") == "selector", str(g.get("type")))
    check("策略组成员正确", g.get("outbounds") == ["verify-vless", "direct"], str(g.get("outbounds")))
    check("策略组默认成员正确", g.get("default") == "verify-vless", str(g.get("default")))
    # sing-box's selector schema has no url/interval; emitting them would make
    # the kernel reject the whole config, so dropping them is the right call.
    check("selector 不输出 url / interval", "url" not in g and "interval" not in g, json.dumps(g, ensure_ascii=False)[:200])

u = by_tag.get("verify-urltest")
check("config.outbounds 含 urltest 策略组", u is not None)
if u:
    check("urltest 输出测速 URL / 间隔", u.get("url") == "https://www.gstatic.com/generate_204" and u.get("interval") == "3m", json.dumps(u, ensure_ascii=False)[:200])

route_rules = (cfg.get("route") or {}).get("rules", [])
matched = [r for r in route_rules if r.get("outbound") == "verify-group"]
check("config.route.rules 含新规则", len(matched) == 1, f"{len(matched)} 条")
if matched:
    check("规则条件与目标正确", matched[0].get("domain_suffix") == [".verify.example"], json.dumps(matched[0], ensure_ascii=False)[:200])

inbounds = cfg.get("inbounds", [])
ib = next((i for i in inbounds if i.get("tag") == "verify-in"), None)
check("config.inbounds 含新入站", ib is not None)
if ib:
    check("入站类型/监听正确", ib.get("type") == "mixed" and ib.get("listen_port") == 17890 and ib.get("listen") == "127.0.0.1", json.dumps(ib, ensure_ascii=False)[:200])

dns_rules = (cfg.get("dns") or {}).get("rules", [])
dm = [r for r in dns_rules if r.get("server") == dns_target and r.get("domain_suffix") == [".verify.example"]]
check("config.dns.rules 含新 DNS 规则", len(dm) == 1, f"{len(dm)} 条")

# ------------------------------------------------------------- apply plan
print("==> 应用计划")
status, plan = call("GET", "/api/v1/policy/plan")
check("应用计划可生成", status == 200, str(plan)[:200])
# plan_id is nested: it identifies the compiled document the diff describes.
pid = ((plan or {}).get("plan") or {}).get("plan_id")
check("计划带 plan_id（乐观并发）", bool(pid), str(pid))

# ---------------------------------------------------------------- cleanup
print("==> 清理")
# DNS rules live under /policy/dns/rules, not /policy/dns-rules.
PATHS = {
    "nodes": "/api/v1/policy/nodes",
    "groups": "/api/v1/policy/groups",
    "rules": "/api/v1/policy/rules",
    "inbounds": "/api/v1/policy/inbounds",
    "dns-rules": "/api/v1/policy/dns/rules",
}
for kind, rid in reversed(created):
    status, _ = call("DELETE", f"{PATHS[kind]}/{rid}")
    check(f"删除 {kind} {rid}", status == 200, f"got {status}")

status, after = call("GET", "/api/v1/policy/compiled")
leftover = [
    t
    for t in ("verify-vless", "verify-group", "verify-in")
    if any(o.get("tag") == t for o in ((after or {}).get("config") or {}).get("outbounds", []))
]
check("清理后编译结果不含测试实体", not leftover, ", ".join(leftover))

print(f"\n{passed} passed, {failed} failed")
sys.exit(1 if failed else 0)
