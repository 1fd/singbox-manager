#!/usr/bin/env bash
# ============================================================================
# sing-box manager 一键安装 / 升级 / 卸载脚本
# ----------------------------------------------------------------------------
# 用法：
#   sudo bash install.sh                # 安装或升级到最新版
#   sudo bash install.sh upgrade        # 升级到最新版（保留配置与数据）
#   sudo bash install.sh uninstall      # 卸载面板（保留 config.env 与 data/）
#   sudo bash install.sh restart        # 重启面板服务
#   sudo bash install.sh status         # 查看服务状态与健康检查
#   sudo bash install.sh logs           # 跟踪面板日志
#   bash install.sh help                # 查看全部命令与参数
#
# 远程一键安装：
#   curl -fsSL https://raw.githubusercontent.com/1fd/singbox-manager/main/install.sh | sudo bash -s -- install
#   （国内网络可加 --mirror https://ghfast.top/ 加速下载）
# ============================================================================
set -euo pipefail

REPO="1fd/singbox-manager"
SERVICE="singbox-manager"
SYSTEMD_DIR="${SB_SYSTEMD_DIR:-/etc/systemd/system}"
SERVICE_FILE="${SYSTEMD_DIR}/${SERVICE}.service"
RELEASE_BASE="${SB_INSTALL_RELEASE_BASE:-https://github.com/${REPO}/releases}"
DEFAULT_PREFIX="/opt/singbox-manager"
DEFAULT_PORT="2333"
DEFAULT_ADDR="0.0.0.0"
DEFAULT_GEO_DIR="/usr/local/share/sing-box"

ACTION="install"
PREFIX="$DEFAULT_PREFIX"
PORT="$DEFAULT_PORT"
ADDR="$DEFAULT_ADDR"
VERSION="latest"
MIRROR="${SB_INSTALL_MIRROR:-}"
PURGE=0
NO_START=0
NO_SYSTEMD=0
ADMIN_PASSWORD=""

# ---------------------------------------------------------------------------
# 输出辅助
# ---------------------------------------------------------------------------
if [ -t 1 ]; then
  C_RESET=$'\033[0m'; C_BOLD=$'\033[1m'; C_DIM=$'\033[2m'
  C_GREEN=$'\033[32m'; C_YELLOW=$'\033[33m'; C_RED=$'\033[31m'; C_CYAN=$'\033[36m'
else
  C_RESET=''; C_BOLD=''; C_DIM=''; C_GREEN=''; C_YELLOW=''; C_RED=''; C_CYAN=''
fi

info() { printf '%s==>%s %s\n' "$C_BOLD" "$C_RESET" "$*"; }
ok()   { printf '%s[OK]%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%s[!]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
die()  { printf '%s[ERROR]%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
sing-box manager 一键安装脚本

用法:
  install.sh [命令] [选项]

命令:
  install       安装或升级面板（默认命令）：下载对应架构二进制、生成配置、注册并启动 systemd 服务
  upgrade       升级面板到最新版（或 --version 指定版本），保留配置与数据，失败自动回滚
  uninstall     卸载面板服务和程序（默认保留 config.env 与 data/；加 --purge 一并删除）
  restart       重启面板服务
  start         启动面板服务
  stop          停止面板服务
  status        查看服务状态、版本与健康检查
  logs          查看并跟踪面板日志（Ctrl+C 退出）
  version       显示当前已安装的面板版本
  help          显示本帮助

选项:
  --version <tag>     指定要安装的版本（例如 v0.2.0），默认 latest
  --prefix <dir>      安装目录，默认 /opt/singbox-manager
  --port <port>       面板监听端口，默认 2333（仅首次安装生成配置时生效）
  --addr <addr>       面板监听地址，默认 0.0.0.0（仅首次安装生成配置时生效）
  --password <pwd>    首次安装时的管理员密码，默认 password（建议安装后尽快修改）
  --mirror <url>      GitHub 下载加速前缀，例如 https://ghfast.top/
                      也可用环境变量 SB_INSTALL_MIRROR 指定
  --no-start          安装完成后不启动服务
  --no-systemd        仅安装二进制与配置，不写入 systemd 服务、不启停服务（容器/测试用）
  --purge             与 uninstall 一起使用：同时删除配置与数据目录（危险）
  -h, --help          显示本帮助

示例:
  sudo bash install.sh
  sudo bash install.sh install --port 2333 --mirror https://ghfast.top/
  sudo bash install.sh upgrade --version v0.2.0
  sudo bash install.sh uninstall
  sudo bash install.sh uninstall --purge
EOF
}

# ---------------------------------------------------------------------------
# 参数解析
# ---------------------------------------------------------------------------
while [ $# -gt 0 ]; do
  case "$1" in
    install|upgrade|uninstall|restart|start|stop|status|logs|version|help)
      ACTION="$1"; shift ;;
    --version|-v)
      [ $# -ge 2 ] || die "--version 需要一个版本号参数（例如 v0.2.0）"
      VERSION="$2"; shift 2 ;;
    --prefix)
      [ $# -ge 2 ] || die "--prefix 需要一个目录参数"
      PREFIX="$2"; shift 2 ;;
    --port)
      [ $# -ge 2 ] || die "--port 需要一个端口参数"
      PORT="$2"; shift 2 ;;
    --addr)
      [ $# -ge 2 ] || die "--addr 需要一个地址参数"
      ADDR="$2"; shift 2 ;;
    --password)
      [ $# -ge 2 ] || die "--password 需要一个密码参数"
      ADMIN_PASSWORD="$2"; shift 2 ;;
    --mirror)
      [ $# -ge 2 ] || die "--mirror 需要一个 URL 前缀"
      MIRROR="$2"; shift 2 ;;
    --no-start)
      NO_START=1; shift ;;
    --no-systemd)
      NO_SYSTEMD=1; shift ;;
    --purge)
      PURGE=1; shift ;;
    -h|--help)
      ACTION="help"; shift ;;
    *)
      die "未知参数：$1（使用 --help 查看用法）" ;;
  esac
done

case "$PORT" in
  ''|*[!0-9]*) die "--port 必须是数字：$PORT" ;;
esac
[ "$PORT" -ge 1 ] && [ "$PORT" -le 65535 ] || die "--port 超出范围：$PORT"

case "$PREFIX" in
  /*) ;;
  *) die "--prefix 必须是绝对路径：$PREFIX" ;;
esac
PREFIX="${PREFIX%/}"
[ -n "$PREFIX" ] || die "非法的 --prefix"

# ---------------------------------------------------------------------------
# 基础工具
# ---------------------------------------------------------------------------
require_root() {
  [ "$(id -u)" -eq 0 ] || die "需要 root 权限，请使用：sudo bash $0 $ACTION"
}

require_systemd() {
  command -v systemctl >/dev/null 2>&1 || die "未找到 systemctl，本脚本仅支持使用 systemd 的 Linux 系统（Debian / Ubuntu / Armbian 等）"
}

require_downloader() {
  command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1 || die "缺少 curl 或 wget，请先安装：apt-get update && apt-get install -y curl"
}

detect_arch() {
  case "$(uname -m)" in
    x86_64|amd64)  ARCH="amd64" ;;
    aarch64|arm64) ARCH="arm64" ;;
    *) die "不支持的 CPU 架构：$(uname -m)（仅提供 amd64 / arm64 构建）" ;;
  esac
}

find_config() {
  if [ -f "$PREFIX/config.env" ]; then
    printf '%s' "$PREFIX/config.env"
  elif [ -f "$PREFIX/.env" ]; then
    printf '%s' "$PREFIX/.env"
  fi
}

# 从 KEY=VALUE 配置文件读取一项（去掉首尾空白与引号）
env_get() {
  local file="$1" key="$2" def="${3:-}" val
  val="$(grep -E "^[[:space:]]*${key}=" "$file" 2>/dev/null | tail -n 1 | cut -d= -f2- || true)"
  val="$(printf '%s' "$val" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' -e 's/^"//' -e 's/"$//' -e "s/^'//" -e "s/'$//")"
  if [ -n "$val" ]; then printf '%s' "$val"; else printf '%s' "$def"; fi
}

gen_secret() {
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -hex 32
  else
    head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'
  fi
}

http_get() {
  local url="$1" out="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --retry-delay 2 --connect-timeout 15 -o "$out" "$url"
  else
    wget -q --tries=3 --timeout=30 -O "$out" "$url"
  fi
}

http_get_quiet() {
  http_get "$1" "$2" >/dev/null 2>&1
}

release_url() {
  local asset="$1" base
  if [ "$VERSION" = "latest" ]; then
    base="${RELEASE_BASE%/}/latest/download"
  else
    base="${RELEASE_BASE%/}/download/${VERSION}"
  fi
  if [ -n "$MIRROR" ]; then
    printf '%s%s/%s' "${MIRROR%/}/" "$base" "$asset"
  else
    printf '%s/%s' "$base" "$asset"
  fi
}

resolve_latest_tag() {
  if [ "$VERSION" != "latest" ]; then
    printf '%s\n' "$VERSION"
    return 0
  fi
  local api="https://api.github.com/repos/${REPO}/releases/latest" tag=""
  if command -v curl >/dev/null 2>&1; then
    tag="$(curl -fsSL --connect-timeout 10 --max-time 20 "$api" 2>/dev/null | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
  elif command -v wget >/dev/null 2>&1; then
    tag="$(wget -qO- --timeout=20 "$api" 2>/dev/null | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
  fi
  if [ -n "$tag" ]; then printf '%s\n' "$tag"; else printf 'latest\n'; fi
}

# 解析监听地址：0.0.0.0 / [::] 用 127.0.0.1 做本机健康检查
listen_host() {
  local listen="$1" host
  host="${listen%:*}"
  case "$host" in
    ""|"0.0.0.0"|"[::]"|"::") printf '127.0.0.1' ;;
    *) printf '%s' "$host" ;;
  esac
}

wait_health() {
  local host="$1" port="$2" tries="${3:-30}" i
  i=0
  while [ "$i" -lt "$tries" ]; do
    if command -v curl >/dev/null 2>&1; then
      if curl -fsS --noproxy '*' --max-time 2 "http://${host}:${port}/health" >/dev/null 2>&1; then
        return 0
      fi
    elif command -v wget >/dev/null 2>&1; then
      if wget -q -T 2 -O /dev/null "http://${host}:${port}/health" 2>/dev/null; then
        return 0
      fi
    fi
    i=$((i + 1))
    sleep 0.5
  done
  return 1
}

# ---------------------------------------------------------------------------
# 生成带完整注释的默认配置（首次安装时写入 $PREFIX/config.env）
# ---------------------------------------------------------------------------
write_default_config() {
  local file="$1" jwt="$2" password="$3"
  cat > "$file" <<EOF
# ============================================================================
# sing-box-manager-rs 配置文件（config.env）
# ----------------------------------------------------------------------------
# 项目地址：https://github.com/1fd/singbox-manager
# 本文件由 install.sh 首次安装时生成（生产配置：real 模式 + 随机 JWT 密钥），
# 权限 600；升级 / 重启不会覆盖已有配置。修改后重启面板服务生效。
# 加载顺序：进程环境变量 > 本文件（config.env）> 旧版 .env / server/.env
# 修改后重启面板服务生效（systemctl restart ${SERVICE}）。
# 格式：KEY=VALUE，一行一项；# 开头为注释；值不要加引号（加了也会自动去掉）。
# ============================================================================

# ---------------------------------------------------------------------------
# 一、基础运行
# ---------------------------------------------------------------------------
# 面板监听地址。0.0.0.0:${PORT} 表示允许局域网访问；仅本机访问可改为 127.0.0.1:${PORT}
SB_ADDR=${ADDR}:${PORT}
# 运行模式：mock = 演示模式（不操作真实系统，适合本地预览）；real = 真实模式（管理本机 sing-box）
SB_MODE=real
# 面板数据目录（策略、任务、壁纸、缓存、日志保留设置等）
SB_DATA_DIR=${PREFIX}/data

# ---------------------------------------------------------------------------
# 二、登录与安全
# ---------------------------------------------------------------------------
# 面板登录用户名
SB_ADMIN_USER=admin
# 面板登录密码（默认 password；首次登录后建议在「系统设置 → 修改密码」中修改，修改后存 data/auth.json 优先于此处）
SB_ADMIN_PASSWORD=${password}
# JWT 签名密钥。real 模式必须设置为一串随机长字符串（如 openssl rand -hex 32）；mock 模式留空会用临时随机密钥
SB_JWT_SECRET=${jwt}
# 登录令牌有效期（秒）：访问令牌 15 分钟，刷新令牌 7 天
# 登录 Cookie 为浏览器会话 Cookie（不设 Max-Age），关闭浏览器即自动退出账号，下次打开需重新登录
SB_ACCESS_TTL_SECS=900
SB_REFRESH_TTL_SECS=604800
# 仅通过 HTTPS 访问面板时设为 true（Cookie 加 Secure 标记）
SB_SECURE_COOKIES=false
# 允许跨域访问面板的来源，逗号分隔；real 模式不允许 *
SB_CORS_ORIGINS=
# 登录限流：窗口期内最多尝试次数 / 窗口秒数
SB_LOGIN_RATE_LIMIT=10
SB_LOGIN_RATE_WINDOW_SECS=60

# ---------------------------------------------------------------------------
# 三、sing-box 内核与系统路径（real 模式使用）
# ---------------------------------------------------------------------------
# sing-box 可执行文件路径
SB_BIN_PATH=/usr/local/bin/sing-box
# sing-box 配置文件路径（面板保存并应用时写入此文件）
SB_CONFIG_PATH=/etc/sing-box/config.json
# systemd 服务单元路径（面板用于启动 / 停止 / 重启内核）
SB_UNIT_PATH=/etc/systemd/system/sing-box.service
# GeoIP / GeoSite 数据库与规则集（.srs）存放目录
SB_GEO_DIR=${DEFAULT_GEO_DIR}
# sing-box Clash API 监听地址（实时流量、连接、延迟统计）
SB_CLASH_API=127.0.0.1:9090
# Clash API 密钥；留空则首次启动自动生成并写入策略
SB_CLASH_SECRET=
# sing-box 日志文件路径（用于日志统计）；留空则仅使用 journald 日志
SB_LOG_OUTPUT=

# ---------------------------------------------------------------------------
# 四、内核下载与在线升级
# ---------------------------------------------------------------------------
# GitHub Releases 查询接口（检查更新用）
SB_RELEASE_API=https://api.github.com/repos/SagerNet/sing-box/releases
# GitHub Releases 下载基础地址（面板会按「下载镜像」设置改写）
SB_RELEASE_BASE=https://github.com/SagerNet/sing-box/releases/download

# ---------------------------------------------------------------------------
# 五、面板偏好默认值（可在「系统设置」界面中修改，保存后存 data/panel.json）
# ---------------------------------------------------------------------------
# 时区（面板时间显示）：默认 Asia/Shanghai（UTC+8 中国上海）
# 可选值：Asia/Shanghai / Asia/Hong_Kong / Asia/Singapore / Asia/Tokyo / Asia/Seoul /
#         Asia/Kolkata / Europe/Moscow / Europe/Berlin / Europe/London / UTC /
#         America/New_York / America/Chicago / America/Los_Angeles / Australia/Sydney
SB_TIMEZONE=Asia/Shanghai
# 日志保存天数（0 表示永久保留）；超过天数的 journald 日志会被自动清理
SB_LOG_RETENTION_DAYS=7
# 后台自动清理日志的间隔（小时）；0 表示只手动清理
SB_LOG_CLEAN_INTERVAL_HOURS=6

# 规则集自动更新间隔（小时）：0 关闭，仅手动更新；可选 6 / 12 / 24 / 72 / 168
# 自动更新会重新下载内置与自定义规则集，并在内容变化时重启 sing-box 使其生效
SB_RULE_UPDATE_INTERVAL_HOURS=0

# ---------------------------------------------------------------------------
# 六、任务与请求限制
# ---------------------------------------------------------------------------
# 保留的任务记录数量 / 每个任务保留的日志条数
SB_TASK_RETENTION=200
SB_TASK_LOG_LIMIT=2000
# 单个请求超时时间（秒）与优雅关闭等待时间（秒）
SB_REQUEST_TIMEOUT_SECS=60
SB_SHUTDOWN_TIMEOUT_SECS=15
# 请求体最大字节数（默认 1MB）
SB_MAX_BODY_BYTES=1048576

# ---------------------------------------------------------------------------
# 七、演示模式（mock）专用
# ---------------------------------------------------------------------------
# 演示模式是否假装内核已安装
SB_MOCK_INSTALLED=false
# 演示模式显示的内核版本号
SB_MOCK_VERSION=v1.12.4
# 演示模式模拟任务步骤延迟（毫秒）
SB_MOCK_STEP_DELAY_MS=90
EOF
  chmod 600 "$file"
}

# ---------------------------------------------------------------------------
# 子命令实现
# ---------------------------------------------------------------------------
do_install() {
  require_root
  [ "$NO_SYSTEMD" = "1" ] || require_systemd
  require_downloader
  detect_arch

  info "开始安装 sing-box manager（版本：${VERSION}，架构：linux-${ARCH}，目录：${PREFIX}）"

  mkdir -p "$PREFIX" "$PREFIX/data"

  local cfg jwt admin_pass mode
  cfg="$(find_config)"
  if [ -n "$cfg" ]; then
    info "检测到已有配置：${cfg}（保留现有配置与数据）"
  else
    cfg="$PREFIX/config.env"
    jwt="$(gen_secret)"
    admin_pass="${ADMIN_PASSWORD:-password}"
    write_default_config "$cfg" "$jwt" "$admin_pass"
    ok "已生成配置文件：${cfg}（已随机生成 SB_JWT_SECRET）"
  fi

  # 从配置解析运行参数（已有配置以文件为准）
  mode="$(env_get "$cfg" SB_MODE real)"
  local listen check_host check_port admin_user admin_pass geo_dir
  listen="$(env_get "$cfg" SB_ADDR "${ADDR}:${PORT}")"
  check_host="$(listen_host "$listen")"
  check_port="${listen##*:}"
  case "$check_port" in ''|*[!0-9]*) check_port="$PORT" ;; esac
  admin_user="$(env_get "$cfg" SB_ADMIN_USER admin)"
  admin_pass="$(env_get "$cfg" SB_ADMIN_PASSWORD password)"
  geo_dir="$(env_get "$cfg" SB_GEO_DIR "$DEFAULT_GEO_DIR")"
  [ "$mode" = "real" ] || warn "当前配置 SB_MODE=${mode}（非 real 模式，不会管理真实 sing-box）"

  mkdir -p "$geo_dir" 2>/dev/null || warn "无法创建 Geo 目录：${geo_dir}"

  # 下载二进制到临时目录
  local tmp asset url bin
  tmp="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf '$tmp'" EXIT
  asset="singbox-manager-rs-linux-${ARCH}"
  url="$(release_url "$asset")"
  info "下载 ${asset} ..."
  if ! http_get "$url" "$tmp/bin"; then
    die "下载失败：${url}
请检查网络连接，或使用 --mirror 指定加速地址，例如：--mirror https://ghfast.top/"
  fi
  [ -s "$tmp/bin" ] || die "下载的文件为空：${url}"

  # SHA256 校验（可选）
  if http_get_quiet "$(release_url "sha256sums.txt")" "$tmp/sha256sums.txt" && [ -s "$tmp/sha256sums.txt" ]; then
    local expected actual
    expected="$(awk -v f="$asset" '$2==f {print $1}' "$tmp/sha256sums.txt" | head -n 1)"
    if [ -n "$expected" ] && command -v sha256sum >/dev/null 2>&1; then
      actual="$(sha256sum "$tmp/bin" | awk '{print $1}')"
      if [ "$actual" != "$expected" ]; then
        die "SHA256 校验失败：期望 ${expected}，实际 ${actual}（下载文件可能损坏，请重试）"
      fi
      ok "SHA256 校验通过"
    fi
  else
    warn "未获取到 sha256sums.txt，跳过校验"
  fi
  chmod 755 "$tmp/bin"

  # 备份旧二进制（保留最近 3 个）
  local bak=""
  if [ -f "$PREFIX/singbox-manager-rs" ]; then
    bak="${PREFIX}/singbox-manager-rs.bak-$(date +%Y%m%d-%H%M%S)"
    cp -f "$PREFIX/singbox-manager-rs" "$bak"
    ls -1t "${PREFIX}"/singbox-manager-rs.bak-* 2>/dev/null | tail -n +4 | xargs -r rm -f || true
  fi

  # 原子替换
  cp -f "$tmp/bin" "${PREFIX}/singbox-manager-rs.new"
  chmod 755 "${PREFIX}/singbox-manager-rs.new"
  mv -f "${PREFIX}/singbox-manager-rs.new" "${PREFIX}/singbox-manager-rs"
  resolve_latest_tag > "${PREFIX}/.version" 2>/dev/null || printf '%s\n' "$VERSION" > "${PREFIX}/.version"
  [ -s "${PREFIX}/.version" ] || printf '%s\n' "$VERSION" > "${PREFIX}/.version"
  ok "二进制已安装：${PREFIX}/singbox-manager-rs（$(cat "${PREFIX}/.version" 2>/dev/null || echo "$VERSION")）"

  if [ "$NO_SYSTEMD" = "1" ]; then
    info "已跳过 systemd 服务注册（--no-systemd）"
    if [ "$NO_START" = "1" ]; then
      ok "安装完成（未启动服务）"
    else
      info "可手动启动：cd ${PREFIX} && ./singbox-manager-rs"
    fi
    return 0
  fi

  # 写入 systemd unit
  cat > "$SERVICE_FILE" <<EOF
[Unit]
Description=sing-box manager panel
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=${PREFIX}
EnvironmentFile=-${cfg}
ExecStart=${PREFIX}/singbox-manager-rs
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable "$SERVICE" >/dev/null 2>&1 || warn "设置开机自启失败（可稍后执行：systemctl enable ${SERVICE}）"
  ok "systemd 服务已写入：${SERVICE_FILE}"

  if [ "$NO_START" = "1" ]; then
    info "已跳过启动（--no-start）；稍后可执行：systemctl start ${SERVICE}"
  else
    info "启动服务 ${SERVICE} ..."
    systemctl restart "$SERVICE" || true
    if wait_health "$check_host" "$check_port"; then
      ok "服务已启动，健康检查通过（http://${check_host}:${check_port}/health）"
    else
      if [ -n "$bak" ] && [ -f "$bak" ]; then
        warn "新版本启动失败，正在回滚到旧版本 ..."
        cp -f "$bak" "${PREFIX}/singbox-manager-rs"
        chmod 755 "${PREFIX}/singbox-manager-rs"
        systemctl restart "$SERVICE" || true
        if wait_health "$check_host" "$check_port"; then
          die "新版本启动失败，已回滚到旧版本。请查看日志：journalctl -u ${SERVICE} -n 100 --no-pager"
        fi
      fi
      die "服务启动失败或健康检查超时。请查看日志：journalctl -u ${SERVICE} -n 100 --no-pager"
    fi
  fi

  # 安装完成提示
  local ip
  ip="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
  [ -n "$ip" ] || ip="<服务器IP>"
  echo
  ok "sing-box manager 安装完成"
  echo "  访问地址 : http://${ip}:${check_port}"
  echo "  管理账号 : ${admin_user}"
  echo "  配置文件 : ${cfg}"
  echo "  数据目录 : $(env_get "$cfg" SB_DATA_DIR "${PREFIX}/data")"
  echo "  服务管理 : systemctl status ${SERVICE} / systemctl restart ${SERVICE}"
  echo "  查看日志 : journalctl -u ${SERVICE} -f"
  if [ "$admin_pass" = "password" ]; then
    warn "当前仍为默认密码 password，请登录后立即在「系统设置 → 修改密码」中修改"
  fi
  if systemctl is-active --quiet sing-box 2>/dev/null; then
    ok "sing-box 内核运行中"
  else
    warn "未检测到运行中的 sing-box 内核：可登录面板后在「系统设置」中一键安装内核，或参考 INSTALL.md 手动安装"
  fi
  if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "Status: active"; then
    echo "  防火墙提示 : ufw 已启用，请确认已放行 ${check_port}/tcp（如：ufw allow ${check_port}/tcp）"
  fi
}

do_uninstall() {
  require_root
  [ "$NO_SYSTEMD" = "1" ] || require_systemd

  info "卸载 sing-box manager ..."
  if [ "$NO_SYSTEMD" != "1" ] && command -v systemctl >/dev/null 2>&1; then
    systemctl stop "$SERVICE" 2>/dev/null || true
    systemctl disable "$SERVICE" 2>/dev/null || true
    rm -f "$SERVICE_FILE"
    systemctl daemon-reload || true
    ok "已停止并移除 systemd 服务"
  fi

  rm -f "${PREFIX}/singbox-manager-rs" "${PREFIX}"/singbox-manager-rs.bak-* "${PREFIX}/.version"
  ok "已删除程序文件：${PREFIX}/singbox-manager-rs"

  if [ "$PURGE" = "1" ]; then
    case "$PREFIX" in
      ""|"/"|"/usr"|"/usr/local"|"/etc"|"/opt"|"/var"|"/home"|"/root"|"/bin"|"/sbin"|"/lib"|"/boot")
        die "拒绝删除目录：${PREFIX}" ;;
    esac
    [ "${#PREFIX}" -ge 4 ] || die "拒绝删除目录：${PREFIX}"
    rm -rf -- "$PREFIX"
    ok "已删除配置与数据目录：${PREFIX}"
  else
    info "已保留配置与数据：${PREFIX}（彻底删除请使用：bash install.sh uninstall --purge）"
  fi
  info "sing-box 内核、/etc/sing-box 配置、Geo 数据与防火墙规则未做改动，如需清理请手动处理"
}

do_simple() {
  require_root
  require_systemd
  case "$1" in
    restart) info "重启 ${SERVICE} ..."; systemctl restart "$SERVICE" ;;
    start)   info "启动 ${SERVICE} ..."; systemctl start "$SERVICE" ;;
    stop)    info "停止 ${SERVICE} ..."; systemctl stop "$SERVICE" ;;
  esac
  systemctl is-active --quiet "$SERVICE" && ok "${SERVICE} 当前状态：active（运行中）" || warn "${SERVICE} 当前状态：$(systemctl is-active "$SERVICE" 2>/dev/null || true)"
}

do_status() {
  require_systemd
  local cfg listen check_host check_port
  info "sing-box manager 服务状态"
  systemctl status "$SERVICE" --no-pager -l 2>&1 | sed -n '1,12p' || true
  echo
  if [ -f "${PREFIX}/.version" ]; then
    echo "  已安装版本 : $(cat "${PREFIX}/.version")"
  else
    echo "  已安装版本 : 未记录（未通过本脚本安装？）"
  fi
  echo "  程序路径   : ${PREFIX}/singbox-manager-rs"
  cfg="$(find_config)"
  if [ -z "$cfg" ]; then
    warn "未找到配置文件：${PREFIX}/config.env 或 ${PREFIX}/.env"
    return 0
  fi
  echo "  配置文件   : ${cfg}"
  listen="$(env_get "$cfg" SB_ADDR "0.0.0.0:${PORT}")"
  check_host="$(listen_host "$listen")"
  check_port="${listen##*:}"
  case "$check_port" in ''|*[!0-9]*) check_port="$PORT" ;; esac
  echo "  监听地址   : ${listen}"
  if command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1; then
    if wait_health "$check_host" "$check_port" 3; then
      ok "健康检查通过：http://${check_host}:${check_port}/health"
    else
      warn "健康检查失败：http://${check_host}:${check_port}/health（服务可能未启动，查看日志：journalctl -u ${SERVICE} -n 100 --no-pager）"
    fi
  fi
}

do_logs() {
  require_systemd
  journalctl -u "$SERVICE" -n 100 --no-pager -f
}

do_version() {
  if [ -f "${PREFIX}/.version" ]; then
    printf '%s\n' "$(cat "${PREFIX}/.version")"
  else
    printf 'unknown\n'
  fi
}

# ---------------------------------------------------------------------------
# 入口
# ---------------------------------------------------------------------------
case "$ACTION" in
  help)      usage ;;
  install)   do_install ;;
  upgrade)
    VERSION="${VERSION:-latest}"
    do_install ;;
  uninstall) do_uninstall ;;
  restart|start|stop) do_simple "$ACTION" ;;
  status)    do_status ;;
  logs)      do_logs ;;
  version)   do_version ;;
  *)         usage; exit 1 ;;
esac
