#!/usr/bin/env bash
# 一键发布并部署到 T4：
#   1) 把工作区改动提交并推送到 GitHub（main）
#   2) 等 GitHub Actions 编译 amd64 / arm64 并发布 Release（tag = v<Cargo.toml version>）
#   3) 在 T4 上执行 install.sh upgrade（下载新二进制、校验 SHA256、重启服务）
#   4) 校验 T4 服务状态、版本号与 /health
#
# 用法：
#   GITHUB_TOKEN=ghp_xxx T4_PASS=xxx bash scripts/deploy.sh
#   GITHUB_TOKEN=ghp_xxx T4_PASS=xxx bash scripts/deploy.sh -m "fix: 说明"
#   bash scripts/deploy.sh --no-commit          # 工作区已提交时，只推送并等编译
#   bash scripts/deploy.sh --no-t4              # 只推送并等编译完成，不升级 T4
#   bash scripts/deploy.sh --version v0.2.2     # 跳过编译，直接把 T4 升级到指定 Release
#
# 环境变量：
#   GITHUB_TOKEN  GitHub classic PAT（scope: repo, workflow）；不设则匿名调用 API（公开仓库只读，可能限流）
#   T4_HOST       T4 地址，默认 192.168.101.200
#   T4_USER       SSH 用户，默认 root
#   T4_PASS       SSH 密码；不设则尝试免密 ssh / plink
#   T4_PORT       SSH 端口，默认 22
#   REPO          GitHub 仓库，默认 1fd/singbox-manager
#   REMOTE        git remote，默认 origin
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

REPO="${REPO:-1fd/singbox-manager}"
REMOTE="${REMOTE:-origin}"
T4_HOST="${T4_HOST:-192.168.101.200}"
T4_USER="${T4_USER:-root}"
T4_PORT="${T4_PORT:-22}"
T4_PASS="${T4_PASS:-}"
GITHUB_TOKEN="${GITHUB_TOKEN:-${GH_TOKEN:-}}"

info() { printf '[deploy] %s\n' "$*"; }
die() { printf '[deploy] 错误：%s\n' "$*" >&2; exit 1; }

COMMIT_MSG=""
DO_COMMIT=1
DO_T4=1
TARGET_VERSION=""

while [ $# -gt 0 ]; do
  case "$1" in
    -m|--message) [ $# -ge 2 ] || die "-m 需要提交说明"; COMMIT_MSG="$2"; shift 2 ;;
    --no-commit) DO_COMMIT=0; shift ;;
    --no-t4) DO_T4=0; shift ;;
    --version) [ $# -ge 2 ] || die "--version 需要版本号（如 v0.2.2）"; TARGET_VERSION="$2"; shift 2 ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) die "未知参数：$1（--help 查看用法）" ;;
  esac
done

PY="$(command -v python3 || command -v python || true)"
[ -n "$PY" ] || die "需要 python3 解析 GitHub API 返回"
command -v curl >/dev/null 2>&1 || die "需要 curl"
command -v git >/dev/null 2>&1 || die "需要 git"

# ---------------------------------------------------------------- GitHub API
api() {
  local url="https://api.github.com$1"
  if [ -n "$GITHUB_TOKEN" ]; then
    curl -fsSL --noproxy '*' -H "Authorization: Bearer $GITHUB_TOKEN" \
      -H "Accept: application/vnd.github+json" "$url"
  else
    curl -fsSL --noproxy '*' -H "Accept: application/vnd.github+json" "$url"
  fi
}

# ------------------------------------------------------------------ T4 over SSH
SSH_MODE=""
detect_ssh() {
  if command -v plink >/dev/null 2>&1; then
    SSH_MODE=plink
  elif command -v ssh >/dev/null 2>&1; then
    SSH_MODE=ssh
  else
    die "找不到 plink / ssh"
  fi
}

t4_run() {
  local cmd="$1"
  if [ "$SSH_MODE" = plink ]; then
    if [ -n "$T4_PASS" ]; then
      plink -pw "$T4_PASS" -batch -P "$T4_PORT" "$T4_USER@$T4_HOST" "$cmd"
    else
      plink -batch -P "$T4_PORT" "$T4_USER@$T4_HOST" "$cmd"
    fi
  else
    if [ -n "$T4_PASS" ]; then
      command -v sshpass >/dev/null 2>&1 || die "没有 sshpass：请配置 ssh 免密或安装 plink/sshpass"
      sshpass -p "$T4_PASS" ssh -o StrictHostKeyChecking=accept-new -p "$T4_PORT" "$T4_USER@$T4_HOST" "$cmd"
    else
      ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new -p "$T4_PORT" "$T4_USER@$T4_HOST" "$cmd"
    fi
  fi
}

upgrade_t4() {
  local want="$1"  # v0.2.2 或空（latest）
  local sudo=""
  [ "$T4_USER" = root ] || sudo="sudo "
  detect_ssh

  info "T4（$T4_USER@$T4_HOST）执行 install.sh upgrade${want:+ --version $want} ..."
  local remote_cmd="curl -fsSL https://raw.githubusercontent.com/$REPO/main/install.sh -o /tmp/sb-install.sh && ${sudo}bash /tmp/sb-install.sh upgrade"
  if [ -n "$want" ]; then
    remote_cmd="$remote_cmd --version $want"
  fi

  if ! t4_run "$remote_cmd"; then
    info "T4 直连 GitHub 拉取 install.sh 失败，改用本地上传"
    if [ "$SSH_MODE" = plink ]; then
      if [ -n "$T4_PASS" ]; then
        pscp -pw "$T4_PASS" -batch -P "$T4_PORT" "$ROOT/install.sh" "$T4_USER@$T4_HOST:/tmp/sb-install.sh" >/dev/null
      else
        pscp -batch -P "$T4_PORT" "$ROOT/install.sh" "$T4_USER@$T4_HOST:/tmp/sb-install.sh" >/dev/null
      fi
    elif command -v scp >/dev/null 2>&1; then
      scp -P "$T4_PORT" "$ROOT/install.sh" "$T4_USER@$T4_HOST:/tmp/sb-install.sh" >/dev/null
    else
      die "无法上传 install.sh，请在 T4 上手动执行 upgrade"
    fi
    t4_run "${sudo}bash /tmp/sb-install.sh upgrade${want:+ --version $want}"
  fi

  # 校验：服务 active + /health 200 + 版本号符合预期
  local out
  out="$(t4_run 'echo "version=$(cat /opt/singbox-manager/.version 2>/dev/null)"; echo "service=$(systemctl is-active singbox-manager 2>/dev/null)"; echo "health=$(curl -s --noproxy "*" -o /dev/null -w "%{http_code}" http://127.0.0.1:2333/health)"; echo "kernel=$(systemctl is-active sing-box 2>/dev/null)"')" \
    || die "T4 状态校验命令执行失败"
  printf '%s\n' "$out" | sed 's/^/[T4] /'

  local got svc code
  got="$(printf '%s\n' "$out" | sed -n 's/^version=//p')"
  svc="$(printf '%s\n' "$out" | sed -n 's/^service=//p')"
  code="$(printf '%s\n' "$out" | sed -n 's/^health=//p')"
  [ "$svc" = "active" ] || die "T4 服务未运行（service=$svc）"
  [ "$code" = "200" ] || die "T4 /health 返回 $code"
  local expect="${want:-v$VERSION}"
  [ "$got" = "$expect" ] || die "T4 版本是 $got，期望 $expect"
  info "T4 部署完成：$got 运行中，/health 200"
}

# ------------------------------------------------------------ 仅升级 T4 到指定版本
if [ -n "$TARGET_VERSION" ]; then
  case "$TARGET_VERSION" in v*) ;; *) TARGET_VERSION="v$TARGET_VERSION" ;; esac
  upgrade_t4 "$TARGET_VERSION"
  exit 0
fi

# ------------------------------------------------------------ 版本号同步
VERSION="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
[ -n "$VERSION" ] || die "读不到 Cargo.toml 的 version"
if ! grep -q "\"version\": \"$VERSION\"" client/package.json; then
  info "同步 client/package.json 版本到 $VERSION"
  "$PY" - "$VERSION" <<'PY'
import io, re, sys
p = 'client/package.json'
s = io.open(p, encoding='utf-8').read()
s = re.sub(r'"version"\s*:\s*"[^"]*"', '"version": "%s"' % sys.argv[1], s, count=1)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
PY
fi

# ------------------------------------------------------------ 提交 + 推送
if [ "$DO_COMMIT" = 1 ]; then
  if [ -n "$(git status --porcelain)" ]; then
    git add -A
    MSG="${COMMIT_MSG:-chore: release v$VERSION}"
    git commit -q -m "$MSG"
    info "已提交：$(git log --oneline -1)"
  else
    info "工作区干净，无需提交"
  fi
else
  [ -z "$(git status --porcelain)" ] || die "--no-commit 要求工作区干净（先提交或去掉该参数）"
fi

if [ -n "$GITHUB_TOKEN" ]; then
  AUTH="Authorization: Basic $(printf 'x-access-token:%s' "$GITHUB_TOKEN" | base64 | tr -d '\n')"
  git -c "http.https://github.com/.extraheader=$AUTH" push -q "$REMOTE" "HEAD:main"
else
  git push -q "$REMOTE" "HEAD:main"
fi
SHA="$(git rev-parse HEAD)"
info "已推送 ${SHA:0:7} 到 $REMOTE main（v$VERSION）"

# ------------------------------------------------------------ 等 Actions 编译
wait_actions() {
  local sha="$1" start deadline line run_id status conclusion url body
  start="$(date +%s)"
  deadline=$((start + 1200))
  info "等待 GitHub Actions 编译 $sha ..."
  while :; do
    body="$(api "/repos/$REPO/actions/runs?head_sha=$sha&per_page=10" 2>/dev/null || true)"
    run_id=""; status=""; conclusion=""; url=""
    if [ -n "$body" ]; then
      line="$(printf '%s' "$body" | "$PY" -c '
import sys, json
d = json.load(sys.stdin)
runs = [r for r in d.get("workflow_runs", []) if r.get("name") == "Build and Release"] or d.get("workflow_runs", [])
if runs:
    r = max(runs, key=lambda r: r.get("created_at") or "")
    print(r.get("id"), r.get("status"), r.get("conclusion") or "-", r.get("html_url"))
' 2>/dev/null || true)"
      [ -n "$line" ] && { read -r run_id status conclusion url <<<"$line" || true; }
    fi

    if [ -n "$run_id" ] && [ "$status" = "completed" ]; then
      if [ "$conclusion" = "success" ]; then
        info "Actions 编译成功：$url"
        return 0
      fi
      die "Actions 失败（$conclusion）：$url"
    fi
    if [ -z "$run_id" ] && [ "$(date +%s)" -gt $((start + 120)) ]; then
      # 推送可能没触发编译（例如只改了文档/脚本且被 paths 过滤）：沿用已发布的资产
      if api "/repos/$REPO/releases/tags/v$VERSION" >/dev/null 2>&1; then
        info "未发现新的 Actions 运行，沿用已发布的 v$VERSION"
        return 0
      fi
      die "推送后 2 分钟仍无 Actions 运行，请查看 https://github.com/$REPO/actions"
    fi
    [ "$(date +%s)" -lt "$deadline" ] || die "等待 Actions 超时（20 分钟）：https://github.com/$REPO/actions"
    printf '[deploy] 当前状态：%s\n' "${status:-等待排队}"
    sleep 10
  done
}

wait_release() {
  local tag="v$1" deadline body
  deadline=$(( $(date +%s) + 300 ))
  info "确认 Release $tag 资产 ..."
  while :; do
    body="$(api "/repos/$REPO/releases/tags/$tag" 2>/dev/null || true)"
    if [ -n "$body" ] && printf '%s' "$body" | "$PY" -c '
import sys, json
d = json.load(sys.stdin)
names = {a.get("name") for a in d.get("assets", [])}
need = {"singbox-manager-rs-linux-amd64", "singbox-manager-rs-linux-arm64", "sha256sums.txt"}
sys.exit(0 if need <= names else 1)
'; then
      info "Release $tag 资产齐全：https://github.com/$REPO/releases/tag/$tag"
      return 0
    fi
    [ "$(date +%s)" -lt "$deadline" ] || die "等待 Release $tag 资产超时"
    sleep 10
  done
}

wait_actions "$SHA"
wait_release "$VERSION"

# ------------------------------------------------------------ 升级 T4
if [ "$DO_T4" = 1 ]; then
  upgrade_t4 ""
else
  info "--no-t4：跳过 T4 升级（可稍后执行：bash scripts/deploy.sh --version v$VERSION）"
fi

info "全部完成：v$VERSION 已发布并部署"
