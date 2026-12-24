#!/usr/bin/env bash
# End-to-end smoke test against a running server (mock mode recommended).
# Requires: curl, node. Usage: SB_BASE=http://127.0.0.1:8080 ./scripts/smoke.sh
#
# Note: use a repo-local relative cookie jar. On Windows, curl.exe is a native
# binary and cannot resolve Git Bash /tmp paths reliably.
set -euo pipefail

BASE="${SB_BASE:-http://127.0.0.1:8080}"
USER="${SB_ADMIN_USER:-admin}"
PASS="${SB_ADMIN_PASSWORD:-password}"
# `$$` differs inside `$(...)` (command substitution forks), so capture the run
# id once and use it everywhere a tag must stay stable across subshells.
RUN_ID="$$"
TAG="smoke-node-$RUN_ID"
RULE_NAME="smoke-rule-$RUN_ID"
JAR="./.smoke-cookies"
rm -f "$JAR"
trap 'rm -f "$JAR"' EXIT

pass() { printf '  \033[32mPASS\033[0m %s\n' "$1"; }
note() { printf '  \033[33mNOTE\033[0m %s\n' "$1"; }
fail() { printf '  \033[31mFAIL\033[0m %s\n' "$1" >&2; exit 1; }

req() {
  curl -sS -b "$JAR" -c "$JAR" -H 'Content-Type: application/json' "$@"
}

# Extract a dotted path from JSON on stdin.
jget() {
  node -e '
    let s = "";
    process.stdin.on("data", d => s += d).on("end", () => {
      const o = JSON.parse(s);
      const v = process.argv[1].split(".").reduce((a, k) => (a == null ? a : a[k]), o);
      if (v === undefined || v === null) process.stdout.write("");
      else process.stdout.write(typeof v === "object" ? JSON.stringify(v) : String(v));
    });
  ' "$1"
}

# Read a value from the policy document on stdin.
# Read a node by tag from stdin. `GET /policy` returns the document at the top
# level, while write endpoints wrap it as `{ rule|node: ..., policy: {...} }`, so
# the optional second argument selects where to look.
policy_nodes() {
  node -e '
    let s = "";
    process.stdin.on("data", d => s += d).on("end", () => {
      const root = JSON.parse(s);
      const o = process.argv[2] === "policy" ? root.policy || {} : root;
      const n = (o.nodes || []).find(x => x.tag === process.argv[1]);
      process.stdout.write(n ? JSON.stringify(n) : "");
    });
  ' "$1" "${2:-}"
}

echo "==> health / ready"
[ "$(curl -sS -o /dev/null -w '%{http_code}' "$BASE/health")" = "200" ] || fail "/health"
[ "$(curl -sS -o /dev/null -w '%{http_code}' "$BASE/ready")" = "200" ] || fail "/ready"
SPA_CODE="$(curl -sS -o /dev/null -w '%{http_code}' "$BASE/")"
[ "$SPA_CODE" = "200" ] || fail "SPA index returned $SPA_CODE"
pass "health + ready + SPA"

echo "==> auth"
LOGIN="$(req -X POST -d "{\"username\":\"$USER\",\"password\":\"$PASS\"}" "$BASE/api/v1/auth/login")"
[ "$(printf '%s' "$LOGIN" | jget user)" = "$USER" ] || fail "login: $LOGIN"
[ "$(req "$BASE/api/v1/auth/me" | jget user)" = "$USER" ] || fail "/auth/me"
pass "login + me (HttpOnly cookie)"

# Local console sends only the password; the server defaults the username to
# SB_ADMIN_USER. Keep the explicit-username form above for API compatibility.
PW_ONLY="$(req -X POST -d "{\"password\":\"$PASS\"}" "$BASE/api/v1/auth/login")"
[ "$(printf '%s' "$PW_ONLY" | jget user)" = "$USER" ] || fail "password-only login: $PW_ONLY"
pass "password-only login (username defaults to SB_ADMIN_USER)"

# The login form must not claim a password it cannot verify. Only the still-default
# dev password earns a hint; a custom SB_ADMIN_PASSWORD gets a plain rejection.
BAD="$(curl -sS --noproxy '*' -X POST -H 'Content-Type: application/json' \
  -d '{"password":"definitely-not-the-password"}' "$BASE/api/v1/auth/login")"
if [ "$PASS" = "password" ]; then
  case "$BAD" in
    *password*) ;;
    *) fail "wrong password should mention the default password: $BAD" ;;
  esac
else
  case "$BAD" in
    *password*) fail "wrong password must not leak a custom-password hint: $BAD" ;;
    *) ;;
  esac
fi
pass "wrong password hint matches the configured password"

echo "==> unauthenticated guard"
CODE="$(curl -sS -o /dev/null -w '%{http_code}' "$BASE/api/v1/status")"
[ "$CODE" = "401" ] || fail "expected 401 without cookie, got $CODE"
pass "protected routes reject anonymous"

echo "==> policy CRUD"
POLICY="$(req "$BASE/api/v1/policy")"
[ -n "$(printf '%s' "$POLICY" | jget schema_version)" ] || fail "GET /policy"
CATALOG="$(req "$BASE/api/v1/policy/catalog")"
[ -n "$(printf '%s' "$CATALOG" | jget node_types)" ] || fail "GET /policy/catalog"

CREATED="$(req -X POST -d "{\"tag\":\"$TAG\",\"type\":\"vless\",\"server\":\"example.com\",\"server_port\":443,\"enabled\":true,\"extra\":{\"uuid\":\"00000000-0000-0000-0000-000000000000\"}}" "$BASE/api/v1/policy/nodes")"
NODE_ID="$(printf '%s' "$CREATED" | policy_nodes "$TAG" | jget id)"
[ -n "$NODE_ID" ] || fail "create node: $CREATED"

RULE="$(req -X POST -d "{\"name\":\"$RULE_NAME\",\"outbound\":\"$TAG\",\"conditions\":{\"domain_suffix\":[\"example.com\"]},\"enabled\":true}" "$BASE/api/v1/policy/rules")"
RULE_ID="$(printf '%s' "$RULE" | node -e '
  let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{
    const o=JSON.parse(s);
    process.stdout.write((o.rules||[]).find(r=>r.name===process.argv[1])?.id||"");
  })' "$RULE_NAME")"
[ -n "$RULE_ID" ] || fail "create rule: $RULE"

UPDATED="$(req -X PUT -d "{\"tag\":\"$TAG\",\"type\":\"vless\",\"server\":\"example.org\",\"server_port\":8443,\"enabled\":true,\"extra\":{}}" "$BASE/api/v1/policy/nodes/$NODE_ID")"
[ "$(printf '%s' "$UPDATED" | policy_nodes "$TAG" | jget server_port)" = "8443" ] || fail "update node"
pass "create/update node + create rule"

echo "==> validation + compile"
COMPILED="$(req "$BASE/api/v1/policy/compiled")"
[ "$(printf '%s' "$COMPILED" | jget errors)" = "[]" ] || fail "compile errors: $(printf '%s' "$COMPILED" | jget errors)"
printf '%s' "$COMPILED" | node -e '
  let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{
    const c=JSON.parse(JSON.parse(s).content);
    if(!c.outbounds.some(o=>o.tag===process.argv[1])) process.exit(1);
  })' "$TAG" || fail "compiled config missing node"
BAD="$(req -X POST -d '{"tag":"bad node!","type":"vless","server":"x","server_port":443}' "$BASE/api/v1/policy/nodes")"
[ -n "$(printf '%s' "$BAD" | jget error.code)" ] || fail "invalid tag should be rejected: $BAD"
pass "compile + server-side validation"

echo "==> DNS servers + routing rules"
# The default policy ships a local/remote pair; a rule pointing at a missing
# server must be rejected by the referential-integrity check.
DNSR="$(req -X POST -d '{"name":"smoke-dns","server":"does-not-exist","conditions":{"domain_suffix":["smoke.test"]},"enabled":true}' "$BASE/api/v1/policy/dns/rules")"
[ -n "$(printf '%s' "$DNSR" | jget error.code)" ] || fail "DNS rule with unknown server accepted: $DNSR"
DNS_OK="$(req -X POST -d '{"name":"smoke-dns","server":"local","conditions":{"domain_suffix":["smoke.test"]},"enabled":true}' "$BASE/api/v1/policy/dns/rules")"
DNS_RULE_ID="$(printf '%s' "$DNS_OK" | jget rule.id)"
[ -n "$DNS_RULE_ID" ] || fail "create DNS rule: $DNS_OK"
DNS_PUT="$(req -X PUT -d '{"name":"smoke-dns-2","server":"local","conditions":{"domain_keyword":["smoke"]},"invert":false,"enabled":true}' "$BASE/api/v1/policy/dns/rules/$DNS_RULE_ID")"
[ "$(printf '%s' "$DNS_PUT" | jget rule.name)" = "smoke-dns-2" ] || fail "update DNS rule: $DNS_PUT"
# The new rule must survive compilation into dns.rules.
COMPILED2="$(req "$BASE/api/v1/policy/compiled")"
printf '%s' "$COMPILED2" | node -e '
  let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{
    const c=JSON.parse(JSON.parse(s).content);
    const r=(c.dns&&c.dns.rules)||[];
    if(!r.some(x=>x.server==="local"&&x.domain_keyword)) process.exit(1);
  })' || fail "compiled config missing DNS rule"
pass "DNS rule CRUD + compile"

echo "==> node import (paste / rejected / dedupe)"
IMPORT_LINK="ss://$(printf 'aes-128-gcm:smoke-import-pass' | base64 -w0 | tr -d '=')@127.0.0.1:18443#smoke-import-$RUN_ID"
IMPORTED="$(req -X POST -d "{\"content\":\"$IMPORT_LINK\",\"format\":\"auto\",\"prefix\":\"imp-\"}" "$BASE/api/v1/policy/nodes/import")"
[ "$(printf '%s' "$IMPORTED" | jget parsed)" = "1" ] || fail "import parsed != 1: $IMPORTED"
[ "$(printf '%s' "$IMPORTED" | jget added)" = "1" ] || fail "import added != 1: $IMPORTED"
[ "$(printf '%s' "$IMPORTED" | jget rejected_count)" = "0" ] || fail "unexpected rejects: $IMPORTED"
# The prefix is applied to the parsed tag; the imported document is nested
# under `policy` in the import response.
IMP_TAG="imp-smoke-import-$RUN_ID"
IMP_MATCHED="$(printf '%s' "$IMPORTED" | policy_nodes "$IMP_TAG" policy)"
[ -n "$IMP_MATCHED" ] || fail "prefix not applied: $IMPORTED"
# Re-importing the same link is idempotent (fingerprint dedupe).
IMPORTED2="$(req -X POST -d "{\"content\":\"$IMPORT_LINK\",\"format\":\"auto\",\"prefix\":\"imp-\"}" "$BASE/api/v1/policy/nodes/import")"
[ "$(printf '%s' "$IMPORTED2" | jget added)" = "0" ] || fail "import not idempotent: $IMPORTED2"
# Garbage input is rejected rather than silently dropped.
BAD_IMPORT="$(req -X POST -d '{"content":"not a subscription","format":"auto"}' "$BASE/api/v1/policy/nodes/import")"
[ -n "$(printf '%s' "$BAD_IMPORT" | jget error.code)" ] || fail "garbage import accepted: $BAD_IMPORT"
IMP_NODE_ID="$(req "$BASE/api/v1/policy" | policy_nodes "$IMP_TAG" | jget id)"
pass "import paste + idempotent dedupe + reject garbage"

echo "==> apply (write only, no restart)"
APPLY="$(req -X POST -d '{"reason":"smoke test","restart":false}' "$BASE/api/v1/policy/apply")"
[ -n "$(printf '%s' "$APPLY" | jget saved)" ] || fail "apply: $APPLY"
CFG="$(req "$BASE/api/v1/config")"
printf '%s' "$CFG" | node -e '
  let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{
    const c=JSON.parse(JSON.parse(s).content);
    if(!c.outbounds.some(o=>o.tag===process.argv[1])) process.exit(1);
  })' "$TAG" || fail "config.json does not contain compiled node"
pass "policy compiled into config.json"

echo "==> lifecycle task + SSE replay"
TASK="$(req -X POST -d '{"version":""}' "$BASE/api/v1/lifecycle/install")"
# Fire the competing request immediately, before spawning node for JSON
# parsing — otherwise a fast mock task can finish inside the contention window.
CONFLICT="$(curl -sS -o /dev/null -w '%{http_code}' -b "$JAR" -c "$JAR" -H 'Content-Type: application/json' -X POST -d '{}' "$BASE/api/v1/lifecycle/restart")"
TASK_ID="$(printf '%s' "$TASK" | jget id)"
[ -n "$TASK_ID" ] || fail "install: $TASK"
if [ "$CONFLICT" = "409" ]; then pass "single-task mutual exclusion (409)"; else note "task finished before conflict check (got $CONFLICT)"; fi

ST=""
for _ in $(seq 1 60); do
  ST="$(req "$BASE/api/v1/tasks/$TASK_ID" | jget status)"
  [ "$ST" = "succeeded" ] && break
  [ "$ST" = "failed" ] && break
  sleep 0.3
done
[ "$ST" = "succeeded" ] || fail "install task did not succeed: $ST"

SSE="$(curl -sS -N --max-time 8 -b "$JAR" "$BASE/api/v1/tasks/$TASK_ID/stream" || true)"
printf '%s' "$SSE" | grep -q 'event: log' || fail "SSE log replay missing"
printf '%s' "$SSE" | grep -q 'event: done' || fail "SSE done event missing"
pass "install task + log replay"

echo "==> live SSE (subscribe while task is running)"
LIVE_TASK="$(req -X POST -d '{}' "$BASE/api/v1/lifecycle/restart")"
LIVE_ID="$(printf '%s' "$LIVE_TASK" | jget id)"
[ -n "$LIVE_ID" ] || fail "restart: $LIVE_TASK"
# Exercises the broker path (not just repository replay): the stream must
# terminate with `done` even though the channel is released on completion.
LIVE_SSE="$(curl -sS -N --max-time 8 -b "$JAR" "$BASE/api/v1/tasks/$LIVE_ID/stream" || true)"
printf '%s' "$LIVE_SSE" | grep -q 'event: log' || fail "live SSE log event missing"
printf '%s' "$LIVE_SSE" | grep -q 'event: done' || fail "live SSE done event missing (stream hung?)"
pass "live SSE terminates with done"

echo "==> runtime overview (Clash API client)"
OVERVIEW="$(req "$BASE/api/v1/runtime/overview")"
[ -n "$(printf '%s' "$OVERVIEW" | jget available)" ] || fail "GET /runtime/overview: $OVERVIEW"
printf '%s' "$OVERVIEW" | node -e '
  let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{
    const o=JSON.parse(s);
    for (const k of ["connections","memory_bytes","upload_total","download_total","history","dns"]) {
      if (!(k in o)) { console.error("missing field: "+k); process.exit(1); }
    }
    if (!Array.isArray(o.history)) process.exit(1);
    if (!o.dns || typeof o.dns.queries !== "number") process.exit(1);
  })' || fail "overview payload shape"
CONNS="$(req "$BASE/api/v1/runtime/connections")"
[ -n "$(printf '%s' "$CONNS" | jget items)" ] || fail "GET /runtime/connections: $CONNS"
PROXIES="$(req "$BASE/api/v1/runtime/proxies")"
[ -n "$(printf '%s' "$PROXIES" | jget groups)" ] || fail "GET /runtime/proxies: $PROXIES"
DELAY="$(req -X POST -d '{"target":"direct","url":"https://www.gstatic.com/generate_204","timeout_ms":3000}' "$BASE/api/v1/runtime/delay")"
[ -n "$(printf '%s' "$DELAY" | jget delay)" ] || fail "POST /runtime/delay: $DELAY"
pass "overview + connections + proxies + delay probe"

echo "==> geo assets"
GEO="$(req "$BASE/api/v1/geo")"
[ -n "$(printf '%s' "$GEO" | jget dir)" ] || fail "GET /geo: $GEO"
printf '%s' "$GEO" | node -e '
  let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{
    const o=JSON.parse(s);
    if (!Array.isArray(o.assets)) process.exit(1);
    if (!Array.isArray(o.rule_sets)) process.exit(1);
    if (!o.defaults || !o.defaults.geoip) process.exit(1);
  })' || fail "geo payload shape"
pass "geo status (dir + assets + rule_sets)"

echo "==> firewall plan / apply / stop"
FW="$(req "$BASE/api/v1/firewall")"
[ -n "$(printf '%s' "$FW" | jget backend)" ] || fail "GET /firewall: $FW"
PLAN="$(req -X POST -d '{"mode":"tproxy","port":7895,"allow_ports":[22]}' "$BASE/api/v1/firewall/plan")"
printf '%s' "$PLAN" | grep -q 'table inet sbpanel' || fail "plan missing table header"
printf '%s' "$PLAN" | grep -q 'tproxy to :7895' || fail "plan missing tproxy rule"
printf '%s' "$PLAN" | grep -q 'ip rule add fwmark 1 table 100' || fail "plan missing policy routing"
REDIRECT="$(req -X POST -d '{"mode":"redirect","port":7895}' "$BASE/api/v1/firewall/plan")"
printf '%s' "$REDIRECT" | grep -q 'type nat hook prerouting' || fail "redirect plan missing nat hook"
BADMODE="$(req -X POST -d '{"mode":"nope","port":7895}' "$BASE/api/v1/firewall/plan")"
[ -n "$(printf '%s' "$BADMODE" | jget error.code)" ] || fail "invalid firewall mode accepted: $BADMODE"
APPLIED="$(req -X POST -d '{"mode":"tproxy","port":7895,"allow_ports":[22]}' "$BASE/api/v1/firewall/apply")"
[ "$(printf '%s' "$APPLIED" | jget applied)" = "true" ] || fail "apply: $APPLIED"
# Applying tproxy must also create the matching sing-box inbound, otherwise the
# nftables rules point at a port nothing listens on.
[ "$(printf '%s' "$APPLIED" | jget inbound.present)" = "true" ] || fail "apply did not sync inbound: $APPLIED"
[ "$(printf '%s' "$APPLIED" | jget inbound.port)" = "7895" ] || fail "inbound port mismatch: $APPLIED"
[ -n "$(printf '%s' "$APPLIED" | jget task.id)" ] || fail "apply did not restart the core: $APPLIED"
# In mock mode the policy-routing probe follows `active`.
[ "$(req "$BASE/api/v1/firewall" | jget policy_route)" = "true" ] || fail "policy_route not reported active"
STOPPED="$(req -X POST "$BASE/api/v1/firewall/stop")"
[ "$(printf '%s' "$STOPPED" | jget applied)" = "false" ] || fail "stop: $STOPPED"
# Turning transparent mode off removes the inbound the panel created.
[ -n "$(printf '%s' "$STOPPED" | jget removed_inbounds)" ] || fail "stop did not remove managed inbound: $STOPPED"
[ "$(req "$BASE/api/v1/firewall" | jget policy_route)" = "false" ] || fail "policy_route still active after stop"
pass "plan preview (tproxy + redirect) + apply(inbound+task) + stop(cleanup)"

echo "==> subscription fetch / parse / merge"
# `pwd -W` is Git Bash only; fall back to plain pwd elsewhere.
ABS_DIR="$(pwd -W 2>/dev/null || pwd)"
SUB_FILE="$ABS_DIR/.smoke-sub.yaml"
SUB_TAG="smoke-sub-node-$RUN_ID"
SUB_SERVER="203.0.113.77"
cat > "$SUB_FILE" <<YAML
proxies:
  - name: $SUB_TAG
    type: ss
    server: $SUB_SERVER
    port: 8388
    cipher: aes-256-gcm
    password: smoke-pass
YAML

TEST="$(req -X POST -d "{\"url\":\"file://$SUB_FILE\",\"format\":\"auto\",\"user_agent\":\"\"}" "$BASE/api/v1/subscriptions/test")"
[ "$(printf '%s' "$TEST" | jget count)" = "1" ] || fail "subscription test parsed != 1: $TEST"

SUB="$(req -X POST -d "{\"name\":\"smoke-sub-$RUN_ID\",\"url\":\"file://$SUB_FILE\",\"enabled\":true,\"format\":\"auto\",\"interval_secs\":0,\"user_agent\":\"\",\"prune\":true}" "$BASE/api/v1/subscriptions")"
SUB_ID="$(printf '%s' "$SUB" | jget id)"
[ -n "$SUB_ID" ] || fail "create subscription: $SUB"
[ "$(req "$BASE/api/v1/subscriptions" | jget items | grep -c "$SUB_ID")" -ge 1 ] || fail "subscription not listed"

REF="$(req -X POST "$BASE/api/v1/subscriptions/$SUB_ID/refresh")"
[ "$(printf '%s' "$REF" | jget nodes)" = "1" ] || fail "refresh parsed != 1: $REF"
[ "$(printf '%s' "$REF" | jget merged.added)" = "1" ] || fail "first refresh should add 1 node: $REF"
MERGED="$(req "$BASE/api/v1/policy" | policy_nodes "$SUB_TAG")"
printf '%s' "$MERGED" | grep -q "$SUB_SERVER" || fail "merged node missing from policy"

# Re-refreshing must be idempotent: same fingerprint, tag preserved.
REF2="$(req -X POST "$BASE/api/v1/subscriptions/$SUB_ID/refresh")"
[ "$(printf '%s' "$REF2" | jget merged.added)" = "0" ] || fail "refresh is not idempotent: $REF2"
[ "$(printf '%s' "$REF2" | jget merged.updated)" = "1" ] || fail "expected 1 updated node: $REF2"
pass "test parse + create + refresh + idempotent merge"

echo "==> cleanup + logout"
# Subscription-owned node first, then the subscription itself.
SUB_NODE_ID="$(req "$BASE/api/v1/policy" | policy_nodes "$SUB_TAG" | jget id)"
req -X DELETE "$BASE/api/v1/subscriptions/$SUB_ID" > /dev/null
if [ -n "$(req "$BASE/api/v1/subscriptions" | jget items | grep "$SUB_ID" || true)" ]; then
  fail "subscription still listed after delete"
fi
if [ -n "$SUB_NODE_ID" ]; then
  req -X DELETE "$BASE/api/v1/policy/nodes/$SUB_NODE_ID" > /dev/null
fi
rm -f "$SUB_FILE"
if [ -n "${IMP_NODE_ID:-}" ]; then
  req -X DELETE "$BASE/api/v1/policy/nodes/$IMP_NODE_ID" > /dev/null
fi
if [ -n "${DNS_RULE_ID:-}" ]; then
  req -X DELETE "$BASE/api/v1/policy/dns/rules/$DNS_RULE_ID" > /dev/null
fi
req -X DELETE "$BASE/api/v1/policy/rules/$RULE_ID" > /dev/null
CLEAN="$(req -X DELETE "$BASE/api/v1/policy/nodes/$NODE_ID")"
# policy_nodes prints "" when the tag is absent — do not pipe that into jget,
# which would try to JSON.parse an empty string.
REMAINING="$(printf '%s' "$CLEAN" | policy_nodes "$TAG")"
[ -z "$REMAINING" ] || fail "cleanup node still present: $CLEAN"
[ "$(curl -sS -o /dev/null -w '%{http_code}' -b "$JAR" -c "$JAR" -X POST "$BASE/api/v1/auth/logout")" = "204" ] || fail "logout"
[ "$(curl -sS -o /dev/null -w '%{http_code}' -b "$JAR" "$BASE/api/v1/status")" = "401" ] || fail "revoked session still valid"
pass "cleanup + logout + revocation"

echo "==> ALL CHECKS PASSED"
