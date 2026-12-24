#!/usr/bin/env bash
# Smoke test for the redesign endpoints: capability contract, apply plan +
# plan_id guard, and probe history.
#
# Usage: BASE=http://127.0.0.1:8080 PASSWORD=password bash scripts/smoke-redesign.sh
set -uo pipefail

BASE="${BASE:-http://127.0.0.1:8080}"
PASSWORD="${PASSWORD:-password}"
JAR="$(mktemp)"
FAILED=0

cleanup() { rm -f "$JAR"; }
trap cleanup EXIT

pass() { printf '  PASS %s\n' "$1"; }
fail() { printf '  FAIL %s\n' "$1"; FAILED=$((FAILED + 1)); }

check() { # check <label> <python expression over d>
  local label="$1" expr="$2" body="$3"
  if printf '%s' "$body" | python -c "
import json,sys
try:
    d=json.load(sys.stdin)
except Exception as e:
    print('not json:', e); sys.exit(1)
sys.exit(0 if ($expr) else 1)
" >/dev/null 2>&1; then
    pass "$label"
  else
    fail "$label"
  fi
}

status_of() { curl -s --noproxy '*' -o /dev/null -w '%{http_code}' "$@"; }

echo "==> login"
code=$(curl -s --noproxy '*' -o /dev/null -w '%{http_code}' -c "$JAR" \
  -X POST -H 'Content-Type: application/json' -d "{\"password\":\"$PASSWORD\"}" \
  "$BASE/api/v1/auth/login")
[ "$code" = "200" ] && pass "password login" || { fail "password login ($code)"; exit 1; }

echo "==> capability contract"
meta=$(curl -s --noproxy '*' -b "$JAR" "$BASE/api/v1/meta")
check "meta exposes api_version" 'd["api_version"] == "1"' "$meta"
check "meta exposes contract id" 'len(d["contract"]) >= 8' "$meta"
check "diagnose removed from the contract" '"diagnose.route" not in d["features"]' "$meta"
check "plan advertised as available" 'd["features"]["policy.plan"]["available"] is True' "$meta"
check "hot reload advertised as unavailable" 'd["features"]["policy.hot_reload"]["available"] is False' "$meta"
check "unavailable feature carries a reason" 'len(d["features"]["policy.hot_reload"]["reason"]) > 0' "$meta"
check "kernel snapshot present" '{"installed","active","mode","state_label"} <= set(d["kernel"])' "$meta"

echo "==> download mirror settings"
# Reset first: the persisted preference may be anything from a previous run.
curl -s --noproxy '*' -b "$JAR" -X PUT -H 'Content-Type: application/json' \
  -d '{"preset":"direct","prefix":""}' "$BASE/api/v1/settings/download" >/dev/null
dl=$(curl -s --noproxy '*' -b "$JAR" "$BASE/api/v1/settings/download")
check "presets include a custom prefix option" 'any(p["key"] == "custom" for p in d["presets"])' "$dl"
check "direct mode does not rewrite" 'd["effective"] == "" and d["sample"]["kernel"].startswith("https://github.com/")' "$dl"
mirror=$(curl -s --noproxy '*' -b "$JAR" -X PUT -H 'Content-Type: application/json' \
  -d '{"preset":"ghfast","prefix":""}' "$BASE/api/v1/settings/download")
check "mirror rewrites the kernel archive URL" 'd["sample"]["kernel"].startswith("https://ghfast.top/https://github.com/")' "$mirror"
check "mirror rewrites the geo asset URL" 'd["sample"]["geo"].startswith("https://ghfast.top/https://github.com/")' "$mirror"
bad_mirror=$(status_of --noproxy '*' -b "$JAR" -X PUT -H 'Content-Type: application/json' \
  -d '{"preset":"custom","prefix":"ftp://x"}' "$BASE/api/v1/settings/download")
case "$bad_mirror" in
  400|422) pass "invalid custom prefix rejected ($bad_mirror)" ;;
  *) fail "invalid custom prefix rejected (got $bad_mirror)" ;;
esac
# Restore direct mode so the running instance is not left pointing at a mirror.
curl -s --noproxy '*' -b "$JAR" -X PUT -H 'Content-Type: application/json' \
  -d '{"preset":"direct","prefix":""}' "$BASE/api/v1/settings/download" >/dev/null

echo "==> apply plan"
plan=$(curl -s --noproxy '*' -b "$JAR" "$BASE/api/v1/policy/plan")
check "plan has a content-addressed id" 'len(d["plan"]["plan_id"]) == 16 and all(c in "0123456789abcdef" for c in d["plan"]["plan_id"])' "$plan"
check "plan reports per-section diffs" '{"outbounds","rules","dns","inbounds","final"} <= set(d["plan"])' "$plan"
check "plan reports risk entries" 'isinstance(d["plan"]["risks"], list)' "$plan"

stale=$(status_of --noproxy '*' -b "$JAR" -X POST -H 'Content-Type: application/json' \
  -d '{"reason":"smoke","restart":false,"plan_id":"deadbeefdeadbeef"}' "$BASE/api/v1/policy/apply")
[ "$stale" = "409" ] && pass "stale plan_id rejected (409)" || fail "stale plan_id rejected (got $stale)"

echo "==> probe history"
curl -s --noproxy '*' -b "$JAR" -X POST -H 'Content-Type: application/json' \
  -d '{"target":"node-a"}' "$BASE/api/v1/runtime/delay" >/dev/null
hist=$(curl -s --noproxy '*' -b "$JAR" "$BASE/api/v1/runtime/delay/history?hours=24&tags=node-a")
check "history records the probe" 'd["stats"]["node-a"]["samples"] >= 1' "$hist"
check "history computes a score" 'isinstance(d["stats"]["node-a"]["score"], int)' "$hist"
check "history filters by tag" '"node-b" not in d["stats"]' "$hist"
check "history exposes a series" 'len(d["series"]["node-a"]) >= 1' "$hist"

echo
if [ "$FAILED" -eq 0 ]; then
  echo "==> ALL CHECKS PASSED"
  exit 0
fi
echo "==> $FAILED CHECK(S) FAILED"
exit 1
