# sing-box manager 安装与使用指南

sing-box manager 是一个用于管理 [sing-box](https://sing-box.sagernet.org/) 的单机 Web 控制台：后端 Rust / Axum，前端 Vue 3 构建后通过 `include_dir!` 内嵌进同一个二进制，最终交付一个静态可执行文件（无需 Node、无需数据库）。

本文档包含：一键安装脚本、手动安装、配置文件说明、GitHub Actions 自动编译发布、升级卸载与注意事项。

> 开发、架构与 API 说明见 [README.md](README.md)。

---

## 1. 系统要求

| 项目 | 要求 |
| --- | --- |
| 系统 | Debian 11/12/13、Ubuntu 20.04+、Armbian 等使用 systemd 的 Linux 发行版 |
| 架构 | `x86_64`（amd64）与 `aarch64`（arm64） |
| 权限 | 安装与管理面板需要 root（`sudo`） |
| 依赖 | `curl` 或 `wget`、`systemd`、`sha256sum`（coreutils，通常自带）；透明代理需要 `nftables` 与 `iproute2` |
| 内核 | sing-box v1.12.x（可在面板「系统设置」中一键安装，也可手动安装） |
| 端口 | 面板默认 `2333/tcp`；sing-box 混合入站默认 `7890`；Clash API 默认仅监听 `127.0.0.1:9090` |

发布包为 **musl 静态链接**二进制，不依赖 glibc 版本，可直接在 Debian / Ubuntu / Armbian 上运行。

---

## 2. 一键安装（推荐）

### 2.1 在线一键安装

```bash
curl -fsSL https://raw.githubusercontent.com/1fd/singbox-manager/main/install.sh | sudo bash -s -- install
```

国内网络下载 GitHub Release 较慢时，可以指定加速镜像：

```bash
curl -fsSL https://raw.githubusercontent.com/1fd/singbox-manager/main/install.sh | sudo bash -s -- install --mirror https://ghfast.top/
```

也可以先下载脚本再执行（便于检查脚本内容）：

```bash
curl -fsSL -o install.sh https://raw.githubusercontent.com/1fd/singbox-manager/main/install.sh
sudo bash install.sh install
```

脚本会自动完成：

1. 识别 CPU 架构（`amd64` / `arm64`），从 GitHub Release 下载对应的 `singbox-manager-rs-linux-<arch>` 并用 `sha256sums.txt` 校验；
2. 安装到 `/opt/singbox-manager/singbox-manager-rs`（旧版本自动备份为 `singbox-manager-rs.bak-<时间>`，保留最近 3 份）；
3. 首次安装生成 `/opt/singbox-manager/config.env`（权限 600，带完整中文注释），自动设置 `SB_MODE=real`、`SB_ADDR=0.0.0.0:2333`、随机生成 `SB_JWT_SECRET`；
4. 写入 `/etc/systemd/system/singbox-manager.service`，设置开机自启并启动；
5. 等待 `/health` 健康检查通过；若新版本启动失败且存在旧版本备份，自动回滚；
6. 输出访问地址、账号与后续提示。

安装完成后打开 `http://<服务器IP>:2333`，默认账号 `admin`，默认密码 `password`。

> **安全提醒**：首次登录后请立即在「系统设置 → 修改密码」中修改默认密码，并确认防火墙只对可信网络放行 2333 端口。

### 2.2 脚本命令

```bash
sudo bash install.sh                 # 安装或升级到最新版（默认命令）
sudo bash install.sh upgrade         # 升级到最新版，保留配置与数据
sudo bash install.sh restart         # 重启面板服务
sudo bash install.sh start           # 启动面板服务
sudo bash install.sh stop            # 停止面板服务
sudo bash install.sh status          # 查看服务状态、版本与健康检查
sudo bash install.sh logs            # 查看并跟踪面板日志（Ctrl+C 退出）
sudo bash install.sh version         # 显示当前已安装版本
sudo bash install.sh uninstall       # 卸载面板（保留 config.env 与 data/）
sudo bash install.sh uninstall --purge   # 卸载并删除配置与数据（危险）
```

### 2.3 脚本选项

| 选项 | 说明 |
| --- | --- |
| `--version <tag>` | 指定要安装的版本（如 `v0.2.0`），默认 `latest` |
| `--prefix <dir>` | 安装目录，默认 `/opt/singbox-manager` |
| `--port <port>` | 面板监听端口，默认 `2333`（**仅首次安装生成配置时生效**） |
| `--addr <addr>` | 面板监听地址，默认 `0.0.0.0`（**仅首次安装生成配置时生效**） |
| `--password <pwd>` | 首次安装的管理员密码，默认 `password`（**仅首次安装生成配置时生效**） |
| `--mirror <url>` | GitHub 下载加速前缀，例如 `https://ghfast.top/`；也可用环境变量 `SB_INSTALL_MIRROR` |
| `--no-start` | 安装完成后不启动服务 |
| `--no-systemd` | 仅安装二进制与配置，不写入 systemd 服务、不启停服务（容器/测试用） |
| `--purge` | 与 `uninstall` 一起使用：同时删除配置与数据目录 |

示例：

```bash
# 指定端口与加速镜像
sudo bash install.sh install --port 2333 --mirror https://ghfast.top/

# 升级/回退到指定版本
sudo bash install.sh upgrade --version v0.2.0

# 卸载并彻底清理
sudo bash install.sh uninstall --purge
```

> 已安装过的机器再次执行 `install` / `upgrade` 不会覆盖已有的 `config.env`（或旧版 `.env`）与 `data/` 目录；端口、密码等修改请直接编辑配置文件后执行 `sudo bash install.sh restart`。

### 2.4 安装目录结构

```
/opt/singbox-manager/
├── singbox-manager-rs            # 面板二进制（静态 musl）
├── singbox-manager-rs.bak-*      # 升级时自动保留的旧版本备份（最近 3 份）
├── config.env                    # 面板配置（权限 600，带完整注释；旧部署可能是 .env）
├── .version                      # 当前安装的版本号
└── data/                         # 运行数据：策略、任务、壁纸、延迟配置、规则集元数据等
```

systemd 服务文件：`/etc/systemd/system/singbox-manager.service`，`WorkingDirectory=/opt/singbox-manager`，`EnvironmentFile=-/opt/singbox-manager/config.env`（已有 `.env` 时指向 `.env`）。

---

## 3. 首次使用步骤

1. **登录面板**：浏览器访问 `http://<服务器IP>:2333`，用户名 `admin`，密码 `password`（若安装时用 `--password` 指定了其他密码则用新密码）。
2. **修改密码**：进入「系统设置 → 修改密码」。修改后的密码保存在 `data/auth.json`，优先于 `config.env` 中的 `SB_ADMIN_PASSWORD`。
3. **安装 sing-box 内核**（若尚未安装）：
   - 在「系统设置 → 服务状态」中点击安装内核（默认安装最新版或指定版本），面板会下载到 `/usr/local/bin/sing-box`、写入 `/etc/sing-box/config.json` 与 `/etc/systemd/system/sing-box.service` 并启动；
   - 国内下载慢可在「系统设置 → 下载加速」中切换 GitHub 镜像（如 `ghfast.top` / `gh-proxy.com` / `ghproxy.net` 或自定义前缀）；
   - 也可按第 5 节手动安装。
4. **导入节点/订阅**：在「节点」页粘贴分享链接（vless / vmess / trojan / ss / hysteria2 / tuic）、订阅 URL 或手动添加节点。
5. **配置规则与 DNS**：在「规则与设置」页选择分流模式（**规则模式**：大陆域名 / IP 默认直连、广告默认 REJECT、其余默认直连（DIRECT，可在规则里改选节点或节点组）；**全局代理**：全部走所选出口；**直连模式**：全部直连），并可逐条修改内置规则（局域网直连、广告拦截、大陆域名、大陆 IP、默认出站）与自定义规则的出口——可选 `DIRECT`、`REJECT`、节点组（「全球加速」`proxy` / 「自动选择最快节点」`Fallback`）或任意具体节点。节点页上方有两个节点组卡片（标题只显示大写标签 `PROXY` / `FALLBACK`），把节点拖进去即可加入，点成员芯片的 `×` 可移出；`Fallback` 默认使用 `https://speed.cloudflare.com/__down?bytes=262144`、测速间隔 `0`（默认关闭自动测速，仅手动刷新；可改为 `3m`、`5m` 等；旧版本默认的 `3m` 启动时会自动迁移为 `0`），测速地址与测速间隔可在节点组卡片右上角设置，保存后会写入内核 `urltest` 配置；面板按此地址对 Fallback 成员做下载测速并选择**下载速度最快**的节点；节点组标题只显示大写标签 `PROXY` / `FALLBACK`，组成员小卡片只显示协议、名称 / 国家旗帜与延迟（Fallback 成员额外显示下载速度如 `↓ 2.3 MB/s`），点击卡片会设为当前节点并刷新延迟 / 速度；`proxy` 高亮当前选择的节点，`Fallback` 单独高亮下载速度最快的节点（「最快」），不会因为 proxy 的选择而跟着高亮；Fallback 节点组右上角刷新按钮只刷新该节点组；节点列表点击延迟文字可单独测速（已移除独立「测速」按钮），右上角「刷新」可刷新全部节点延迟。DNS 上游国内/国外各最多 5 个，国内默认 `223.5.5.5`，国外默认 `https://1.1.1.1`（经代理）。
6. **安装 Geo 数据与规则集**：在「规则与设置」中安装内置规则集（`geosite-cn`、`geoip-cn`、`geosite-category-ads-all`）或按分类安装 `.srs`，可设置定时在线更新间隔（默认关闭，仅手动）。自定义规则集支持 `.srs`、`.json` 以及 Surge `RULE-SET` / `DOMAIN-SET` 文本（`.conf` / `.list` / `.txt`，格式选「Surge 规则集（自动转换）」或自动识别），面板下载后会自动转换为 sing-box 源规则集再注入配置；默认还预置了 Loyalsoldier 的 4 个 Surge 规则集（`loyalsoldier-proxy` 代理域名、`loyalsoldier-icloud` iCloud 域名、`loyalsoldier-gfw` GFWList 域名、`loyalsoldier-telegram` Telegram IP 段），首次启动自动添加并显示在自定义规则集列表中（不再单独显示默认规则集卡片），删除后可在「规则集与在线更新」里用表单重新添加（标签如 `loyalsoldier-proxy`，格式选 Surge 自动转换）；其中 `GEOIP`、`RULE-SET`、`FINAL`、`AND/OR/NOT`、`USER-AGENT` 等无法在源规则集内表达的行会被忽略（需要 GeoIP 请直接引用内置 `geoip-cn`）。
7. **应用配置**：保存策略后点击「应用」，面板编译 `config.json`、校验并重启 sing-box；在「概览」页可查看实时连接、流量、内存与延迟。
8. **透明代理（可选）**：在「系统设置 → 透明代理」选择 TUN / TPROXY / Redirect 模式并应用。透明代理依赖 `nftables` 与 `iproute2`：

   ```bash
   sudo apt-get update && sudo apt-get install -y nftables iproute2 curl
   ```

   面板使用独立 nftables 表 `inet sbpanel`，可用 `nft list table inet sbpanel` 检查；清理用面板的「清理规则」或 `POST /api/v1/firewall/stop`。

---

## 4. 配置文件说明（config.env）

- 默认位置：`/opt/singbox-manager/config.env`（旧部署可能是 `/opt/singbox-manager/.env`，脚本会自动沿用）。
- 加载顺序：**进程环境变量 > `config.env` > `.env` > `server/.env`**；systemd 通过 `EnvironmentFile` 注入的变量优先于文件内的同名项。
- 格式：`KEY=VALUE`，一行一项；`#` 开头为注释；值两端的引号会被自动去掉。
- 修改后执行 `sudo bash install.sh restart`（或 `systemctl restart singbox-manager`）生效。
- 首次安装由脚本生成，权限 `600`；后续升级不会覆盖。
- 仓库根目录的 [`config.env`](config.env) 是带完整注释的默认模板，内容与脚本生成的配置一致（`SB_ADDR`、`SB_DATA_DIR`、`SB_JWT_SECRET`、`SB_ADMIN_PASSWORD` 除外）。

### 4.1 关键变量速查

| 分组 | 变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| 基础 | `SB_ADDR` | `0.0.0.0:2333` | 面板监听地址（脚本生成）；本地调试可改 `127.0.0.1:8080` |
| 基础 | `SB_MODE` | `real`（脚本生成）/ `mock`（模板） | `real` 管理真实 sing-box；`mock` 为演示模式，不操作真实系统 |
| 基础 | `SB_DATA_DIR` | `/opt/singbox-manager/data` | 数据目录：策略、任务、壁纸、延迟配置等 |
| 安全 | `SB_ADMIN_USER` | `admin` | 登录用户名 |
| 安全 | `SB_ADMIN_PASSWORD` | `password` | 初始密码；面板改密后 `data/auth.json` 优先 |
| 安全 | `SB_JWT_SECRET` | 脚本随机生成 | JWT 签名密钥；`real` 模式必填，否则启动失败 |
| 安全 | `SB_ACCESS_TTL_SECS` / `SB_REFRESH_TTL_SECS` | `900` / `604800` | 访问令牌 15 分钟 / 刷新令牌 7 天；Cookie 为浏览器会话 Cookie，关闭浏览器即退出登录 |
| 安全 | `SB_SECURE_COOKIES` | `false` | 仅 HTTPS 访问时设为 `true`（Cookie 加 `Secure`） |
| 安全 | `SB_CORS_ORIGINS` | 空 | 允许跨域的来源，逗号分隔；`real` 模式不允许 `*` |
| 安全 | `SB_LOGIN_RATE_LIMIT` / `SB_LOGIN_RATE_WINDOW_SECS` | `10` / `60` | 登录限流：每 60 秒最多 10 次 |
| 内核 | `SB_BIN_PATH` | `/usr/local/bin/sing-box` | sing-box 可执行文件路径 |
| 内核 | `SB_CONFIG_PATH` | `/etc/sing-box/config.json` | sing-box 配置文件路径（面板写入并应用） |
| 内核 | `SB_UNIT_PATH` | `/etc/systemd/system/sing-box.service` | sing-box systemd 单元路径 |
| 内核 | `SB_GEO_DIR` | `/usr/local/share/sing-box` | GeoIP / GeoSite / `.srs` 规则集目录 |
| 内核 | `SB_CLASH_API` | `127.0.0.1:9090` | Clash API 监听地址（实时流量、连接、延迟） |
| 内核 | `SB_CLASH_SECRET` | 空 → 自动生成 | Clash API 密钥；留空时首次启动生成 `sb_<hex>` 并持久化到策略 |
| 内核 | `SB_LOG_OUTPUT` | 空 | sing-box 日志文件路径；留空仅使用 journald |
| 下载 | `SB_RELEASE_API` / `SB_RELEASE_BASE` | GitHub Releases | 内核版本查询与下载地址（面板「下载加速」会改写下载地址） |
| 偏好 | `SB_TIMEZONE` | `Asia/Shanghai` | 面板显示时区（可在「系统设置」修改，保存到 `data/panel.json`） |
| 偏好 | `SB_LOG_RETENTION_DAYS` | `7` | 日志保留天数，`0` 为永久保留 |
| 偏好 | `SB_LOG_CLEAN_INTERVAL_HOURS` | `6` | 自动清理日志间隔（小时），`0` 仅手动清理 |
| 偏好 | `SB_RULE_UPDATE_INTERVAL_HOURS` | `0` | 规则集自动更新间隔（小时），`0` 关闭；可选 6 / 12 / 24 / 72 / 168 |
| 限制 | `SB_TASK_RETENTION` / `SB_TASK_LOG_LIMIT` | `200` / `2000` | 任务记录与任务日志保留条数 |
| 限制 | `SB_REQUEST_TIMEOUT_SECS` / `SB_SHUTDOWN_TIMEOUT_SECS` | `60` / `15` | 单请求超时 / 优雅关闭等待 |
| 限制 | `SB_MAX_BODY_BYTES` | `1048576` | 请求体最大字节数（1MB） |
| 演示 | `SB_MOCK_INSTALLED` / `SB_MOCK_VERSION` / `SB_MOCK_STEP_DELAY_MS` | `false` / `v1.12.4` / `90` | 仅 `mock` 模式使用 |

> 完整注释以仓库 [`config.env`](config.env) 与安装后生成的 `/opt/singbox-manager/config.env` 为准。

---

## 5. 手动安装（不使用脚本）

```bash
# 1) 依赖
sudo apt-get update && sudo apt-get install -y curl ca-certificates

# 2) 识别架构并下载二进制（或从 Release 下载 tar.gz 包）
case "$(uname -m)" in
  x86_64|amd64) ARCH=amd64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *) echo "unsupported arch"; exit 1 ;;
esac
sudo mkdir -p /opt/singbox-manager/data
sudo curl -fL -o /opt/singbox-manager/singbox-manager-rs \
  "https://github.com/1fd/singbox-manager/releases/latest/download/singbox-manager-rs-linux-${ARCH}"
sudo chmod 755 /opt/singbox-manager/singbox-manager-rs

# 3) 配置（从仓库获取带注释模板后修改）
sudo curl -fL -o /opt/singbox-manager/config.env \
  https://raw.githubusercontent.com/1fd/singbox-manager/main/config.env
sudo chmod 600 /opt/singbox-manager/config.env
sudo sed -i \
  -e 's/^SB_MODE=.*/SB_MODE=real/' \
  -e 's/^SB_ADDR=.*/SB_ADDR=0.0.0.0:2333/' \
  -e 's/^SB_DATA_DIR=.*/SB_DATA_DIR=\/opt\/singbox-manager\/data/' \
  -e "s/^SB_JWT_SECRET=.*/SB_JWT_SECRET=$(openssl rand -hex 32)/" \
  /opt/singbox-manager/config.env

# 4) systemd 服务
sudo tee /etc/systemd/system/singbox-manager.service >/dev/null <<'EOF'
[Unit]
Description=sing-box manager panel
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=/opt/singbox-manager
EnvironmentFile=-/opt/singbox-manager/config.env
ExecStart=/opt/singbox-manager/singbox-manager-rs
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF

# 5) 启动
sudo systemctl daemon-reload
sudo systemctl enable --now singbox-manager
curl -fsS http://127.0.0.1:2333/health
```

手动安装 sing-box 内核（面板也可一键安装）：

1. 从 [SagerNet/sing-box Releases](https://github.com/SagerNet/sing-box/releases) 下载对应架构的 `sing-box-<version>-linux-<arch>.tar.gz`；
2. 解压后把 `sing-box` 放到 `/usr/local/bin/sing-box` 并 `chmod 755`；
3. 创建 `/etc/sing-box/config.json`（面板首次「应用」会生成）与 `/etc/systemd/system/sing-box.service`（面板安装内核时会写入）；
4. `systemctl daemon-reload && systemctl enable --now sing-box`。

---

## 6. GitHub Actions 自动编译与发布

工作流文件：[`.github/workflows/release.yml`](.github/workflows/release.yml)。

### 6.1 触发方式

- **push 到 `main`**：自动编译 `amd64` 与 `arm64` 两个架构，并发布到 `Cargo.toml` 中 `version` 对应的 Release（例如 `version = "0.2.0"` → tag `v0.2.0`）；若该 Release 已存在则更新其资产。
- **push 形如 `v0.2.0` 的 tag**：编译并发布到该 tag 的 Release。
- **手动运行**：在仓库 Actions 页面选择 `Build and Release` → `Run workflow`。

### 6.2 构建流程

1. `ubuntu-latest` 上使用 Node 22 执行 `npm ci && npm run build`，前端产物输出到 `web/dist`（后端编译时通过 `include_dir!` 嵌入）；
2. 使用 Rust stable 交叉编译 `x86_64-unknown-linux-musl`（链接器 `musl-gcc`）与 `aarch64-unknown-linux-musl`（链接器 `rust-lld`），得到两个静态可执行文件；
3. 打包并计算 SHA256；
4. `release` job 汇总资产并发布 Release（`make_latest: true`）。

### 6.3 Release 资产

| 资产 | 说明 |
| --- | --- |
| `singbox-manager-rs-linux-amd64` | Debian/Ubuntu x86_64 静态二进制（安装脚本直接下载此文件） |
| `singbox-manager-rs-linux-arm64` | Debian/Ubuntu / Armbian aarch64 静态二进制（安装脚本直接下载此文件） |
| `singbox-manager-rs-linux-amd64.tar.gz` | 手动安装包：二进制 + `install.sh` + `config.env` + `INSTALL.md` + `README.md` |
| `singbox-manager-rs-linux-arm64.tar.gz` | 同上（arm64） |
| `sha256sums.txt` | 上述文件的 SHA256 校验值（安装脚本用于校验） |

### 6.4 发布新版本

1. 修改 `Cargo.toml` 的 `version`（如 `0.2.1`），必要时同步 `client/package.json`；
2. 提交并 push 到 `main`（或打 tag `v0.2.1` 并 push）；
3. 等待 Actions 完成，Release 自动发布；
4. 已安装的机器执行 `sudo bash install.sh upgrade` 即可升级。

### 6.5 一键发布并部署到 T4（脚本）

仓库自带 `scripts/deploy.sh`，把「提交 → 推送 → 等 Actions 编译 → 升级 T4 → 校验」合成一条命令：

```bash
GITHUB_TOKEN=ghp_xxx T4_PASS=你的T4密码 bash scripts/deploy.sh -m "fix: 说明"
```

- 不设 `GITHUB_TOKEN` 时匿名调用 API（公开仓库只读，可能被限流）；不设 `T4_PASS` 时尝试 ssh / plink 免密。
- `--no-commit`：工作区已提交，只推送并等编译；`--no-t4`：只编译不升级 T4；`--version v0.2.2`：跳过编译，直接把 T4 升级到指定 Release。
- 脚本会把 `client/package.json` 的版本号同步为 `Cargo.toml` 的版本；`T4_HOST` / `T4_USER` / `T4_PORT` 可覆盖默认的 `192.168.101.200` / `root` / `22`。
- T4 上通过 `curl raw.githubusercontent.com/.../install.sh | bash -s -- upgrade` 升级，拉不到时自动改用 `pscp` 上传本地 `install.sh`；结束会校验服务 `active`、`/health` 200 与 `.version`。

---

## 7. 从源码构建

前置：Node.js 20+、npm、Rust stable（Linux 还需要 `musl-tools` 或对应链接器）。

```bash
# 前端必须先于后端构建（后端编译期嵌入 web/dist）
./scripts/build.sh
# 产物：target/release/singbox-manager-rs（Windows 为 .exe）

# 本地演示模式（不操作真实系统）
SB_MODE=mock SB_MOCK_INSTALLED=true ./target/release/singbox-manager-rs
# 打开 http://127.0.0.1:8080 ，admin / password
```

交叉编译 Linux 静态二进制（与 Actions 一致）：

```bash
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
  cargo build --release --locked --target x86_64-unknown-linux-musl
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo build --release --locked --target aarch64-unknown-linux-musl
```

---

## 8. 升级、卸载与备份

- **升级**：`sudo bash install.sh upgrade`（或 `--version vX.Y.Z` 指定版本）。脚本会备份旧二进制，新版本健康检查失败时自动回滚；配置与数据目录保持不变。
- **回滚**：把 `/opt/singbox-manager/singbox-manager-rs.bak-*` 中需要的备份覆盖回 `singbox-manager-rs` 后执行 `sudo bash install.sh restart`。
- **卸载**：`sudo bash install.sh uninstall` 停止并删除 systemd 服务与程序文件，保留 `config.env` 与 `data/`；`uninstall --purge` 会连同整个安装目录一起删除。
- **卸载不会** 删除 sing-box 内核、`/etc/sing-box/config.json`、Geo 数据与 nftables 规则；如需清理请手动处理（`nft delete table inet sbpanel` 等）。
- **备份**：建议定期备份 `/opt/singbox-manager/data/`（包含 `policy.json`、`panel.json`、`auth.json`、`rulesets.json`、`latency.json`、`wallpaper.json` 等）与 `/etc/sing-box/config.json`。面板内也提供配置/策略备份列表与恢复。

---

## 9. 注意事项

1. **默认密码**：默认 `admin / password`，首次登录后必须修改；安装脚本检测到仍为默认密码时会给出警告。
2. **`SB_JWT_SECRET`**：`real` 模式必须显式设置且不能为空，否则面板启动即失败。安装脚本会自动生成随机密钥；手动部署请自行执行 `openssl rand -hex 32`。
3. **会话 Cookie**：登录 Cookie 为浏览器会话 Cookie（不设 `Max-Age`），关闭浏览器即退出账号，下次打开需重新登录；JWT 自身有效期仍作为服务端兜底（访问令牌 15 分钟、刷新令牌 7 天）。
4. **延迟测速**：后端没有后台测速任务，只有打开「概览」页时前端才会按设置间隔（默认 5 秒，可选 5/10/30 秒或关闭）请求测速；切换到其他页面、标签页隐藏或退出登录后停止。全部目标失败时会自动指数退避（最长 60 秒）。默认超时为 5000 ms（0.2.1 起，旧配置里的 3000 会自动迁移）；代理目标偶发 `504` 表示节点在该超时内没完成握手，后端会自动重试一次（重试上限 3 秒），仍失败才标记为「超时」（与 `503` 这类毫秒级拨号失败的「失败」区分显示）。可在延迟编辑弹窗中调大超时（500–10000 ms）或更换测速地址/节点。
5. **IPv4 优先与 DNS 缓存**：IPv4 优先策略下，编译出的 `route.default_domain_resolver` 固定为 `{"server": "...", "strategy": "ipv4_only"}`。这是为了规避 sing-box 1.12 共享 DNS 缓存中「A 记录先于 AAAA 过期、只剩 AAAA 且本机无 IPv6 路由」导致的直连探测毫秒级失败（表现为百度延迟 `503`）。请勿手动移除；需要 IPv6 时在面板中切换 IPv6 策略（此时解析器策略保持默认）。
6. **端口冲突**：面板默认 `2333`；如机器上已有 1Panel（如 `10277`）、OxiDNS（`53` / WebUI `9199`）、其他服务占用端口，请先确认再修改 `SB_ADDR`。`8080` 也常被其他面板占用。
7. **透明代理共存**：面板只管理自己的 nftables 表 `inet sbpanel` 与 sing-box 托管入站；与 1Panel 等工具的防火墙规则共存时，注意默认策略与转发链，必要时在应用前先查看预览规则。TUN 模式会创建 `tun0` 并接管默认路由，远程 SSH 场景请先确认不会断开管理连接。
8. **下载加速**：内核、Geo 与规则集下载默认走 GitHub；国内网络建议在「系统设置 → 下载加速」选择镜像或自定义前缀（只改写 GitHub 下载域名，不影响版本查询接口）。安装脚本同样支持 `--mirror`。
9. **规则集变更**：删除、停用规则集或修改其 tag 时，面板会自动重新编译并应用已保存的配置，避免 sing-box 因引用缺失的 `.srs` 文件而启动失败；修改 tag 时，自定义规则里引用旧 tag 的 `rule_set` 会自动改写为新 tag，删除规则集时相应引用会被移除（仅引用该规则集的规则会一并停用），因此「自定义规则」与「自定义规则集」两处的标签始终对应；若同步应用失败会在页面提示，请按提示处理后重试。
10. **修改配置的优先级**：面板内「系统设置」保存的偏好（时区、日志保留天数、规则更新间隔、下载加速等）写入 `data/panel.json` / `data/download.json`，优先于 `config.env` 中的默认值；修改 `config.env` 后需重启面板服务。
11. **时区与日志**：面板时区默认 `Asia/Shanghai`；日志保留默认 7 天、每 6 小时自动清理一次；日志来源为 `journalctl -u sing-box`，清理由面板任务执行。
12. **旧部署兼容**：如果目标机器已有旧版部署（例如 `/opt/singbox-manager/.env` 与现有 `singbox-manager.service`），脚本会识别并沿用 `.env`，保留现有配置与数据，只替换二进制并按需更新 systemd 单元。
13. **公网暴露**：面板直接监听 `0.0.0.0:2333` 时请用防火墙限制来源；通过 Nginx/Caddy 反代并启用 HTTPS 时，设置 `SB_SECURE_COOKIES=true`，并配置 `SB_CORS_ORIGINS` 为实际访问来源。
14. **卸载保留数据**：`uninstall` 默认保留 `config.env` 与 `data/`，避免误删节点与策略；只有显式加 `--purge` 才会删除整个安装目录。
15. **本机无全局 IPv6**：若设备只有 IPv6 链路本地地址（如 T4），请保持 IPv4 优先策略，不要开启 IPv6 出站策略。

---

## 10. 常见问题

**Q：下载脚本或 Release 很慢 / 超时？**
使用 `--mirror https://ghfast.top/`（或其他 GitHub 加速前缀），或手动下载 `.tar.gz` 上传到服务器后解压，把二进制放到 `/opt/singbox-manager/singbox-manager-rs` 再执行 `sudo bash install.sh restart`。

**Q：安装后浏览器打不开面板？**
依次检查：`sudo bash install.sh status`（服务是否 active、健康检查是否通过）；`journalctl -u singbox-manager -n 100 --no-pager`；防火墙/安全组是否放行 2333/tcp；云服务器是否需要在控制台放行端口。

**Q：服务启动失败？**
常见原因：`SB_MODE=real` 但 `SB_JWT_SECRET` 为空；端口被占用；`config.env` 格式错误（值不要带未闭合引号）。修正后执行 `sudo bash install.sh restart`；如果升级后失败，脚本会自动回滚旧版本。

**Q：面板提示「内核未安装」？**
面板只负责管理，不会随安装脚本自动装 sing-box 内核。登录后在「系统设置」中一键安装内核，或按第 5 节手动安装。透明代理还需 `nftables` 与 `iproute2`。

**Q：关闭浏览器后要重新登录？**
这是设计行为：登录 Cookie 为会话 Cookie，关闭浏览器即失效。面板服务端令牌仍有有效期，重启服务或过期后需重新登录。

**Q：升级会丢节点和规则吗？**
不会。升级只替换二进制并重启服务，`config.env`、`data/` 与 `/etc/sing-box/config.json` 都会保留；仍建议升级前备份 `data/`。

**Q：如何查看当前版本与 Release 资产？**
`sudo bash install.sh version`；或访问 <https://github.com/1fd/singbox-manager/releases>。
