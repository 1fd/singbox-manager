# sing-box manager（Rust + Vue 3）

用于管理 `sing-box` 的单机 Web 控制台。后端 **Rust / Axum**，前端 **Vue 3 / Vite / TypeScript**，前端产物通过 `include_dir!` 嵌入二进制，最终交付一个可执行文件。

> **安装与部署**：见 [INSTALL.md](INSTALL.md)（一键安装脚本、配置文件注释说明、GitHub Actions 自动编译 amd64/arm64、升级卸载与注意事项）。
>
> 一键安装（Debian / Ubuntu / Armbian，x86_64 与 arm64）：
>
> ```bash
> curl -fsSL https://raw.githubusercontent.com/1fd/singbox-manager/main/install.sh | sudo bash -s -- install
> ```
>
> 仓库：<https://github.com/1fd/singbox-manager>

安装后**不需要手写任何配置文件**：订阅、节点、策略组、分流规则、DNS、防火墙与透明代理全部在浏览器里完成，服务端校验后编译成真正的 `config.json` 再一键应用。运行态（连接、流量、内存、延迟、域名统计）通过官方 sing-box 的 **Clash API** 实时读取。

---

## 1. 功能

| 领域 | 能力 |
| --- | --- |
| 生命周期 | 安装（指定版本 / latest）、升级（幂等 + 失败回滚）、重启、启动、停止 |
| 订阅 | 添加订阅 URL（`http(s)` / `file://` / 本地路径）、测试解析预览、刷新并增量合并节点、流量与到期展示；支持 Clash YAML、base64 分享链接、sing-box/v2ray JSON 自动识别 |
| 策略配置 | 节点（14 种协议）、策略组（selector / urltest / fallback）、路由规则（可视化条件编辑 + 常用模板 / Geo 规则集一键添加）、入站、DNS 服务器、全局设置 |
| 分流模式与节点组 | 三种分流模式：**规则模式**（大陆域名 / IP 默认直连、广告默认拦截，其余默认直连 DIRECT，可改选节点或节点组）、**全局代理**、**直连模式**；内置节点组 **「全球加速」`proxy`**（selector，手动选择出口，默认指向自动组）与 **「自动选择最快节点」`Fallback`**（urltest，按设置的测速地址下载测速并选择**下载速度最快**的节点，默认测速地址 `https://speed.cloudflare.com/__down?bytes=262144` / 间隔 `0`（默认关闭自动测速，可改为 `3m`、`5m` 等），测速地址与测速间隔可在节点组卡片里设置并写入内核配置）；节点组标题只显示大写标签 **PROXY** / **FALLBACK**（不再显示 SELECTOR / URLTEST 徽标），组成员为小卡片，只显示协议、名称 / 国家旗帜、延迟（Fallback 成员额外显示下载速度如 `↓ 2.3 MB/s`），**点击卡片即设为当前节点并刷新延迟 / 速度**；`proxy` 高亮当前选择的节点，`Fallback` 单独高亮下载速度最快的节点（标记「最快」），两者互不混淆；Fallback 节点组右上角刷新按钮只刷新该节点组，并按组内「测速间隔」自动测速（`0` 为关闭，仅手动刷新）；节点列表点击延迟文字可单独刷新该节点，右上角「刷新」测全部节点；节点页可把节点**拖动**进节点组、点成员卡片 `×` 移出；规则出口为 Surge 风格：每条内置规则与自定义规则都可单独指定 `DIRECT` / `REJECT` / 节点组 / 任意具体节点 |
| 节点导入 | 粘贴分享链接（vless / vmess / trojan / ss / hysteria2 / tuic）、base64 链接包、Clash YAML、sing-box JSON，或直接填 URL 抓取；支持 Tag 前缀、重复节点按指纹就地更新、逐条列出被拒原因 |
| DNS | 多服务器（udp / tcp / tls / https / h3 / quic / local / hosts / fakeip）+ 每服务器 detour / 地址策略 / 引导解析器；域名分流规则表；预设一键套用；FakeIP 自动补网段；引用完整性校验 |
| 运行态监控 | 概览页：延迟测速（百度 / Google / OpenAI / Github）、连接数 / 内存 / 进出流量与速率、4 条历史曲线、域名过滤统计、流量分桶；连接页可单条或全部断开 |
| 节点与规则（同一页） | 「规则 → 节点」标签从上到下依次是：节点卡片网格（名称 / 协议 / 服务器 / 出口归属 / 来源 / 延迟 / 评分，区分「运行中」与「待应用」并按状态、地区或订阅来源筛选）、可配置测速地址与单节点 / 一键测速、策略组当前选择、订阅面板（状态 / 格式 / 复制地址 / 一键查看该订阅的节点）、协议感知的手动 / 粘贴添加（就地确认并定位到新节点）、策略节点表格。删掉了独立的「代理」导航项 |
| 出口归属探测 | 单节点或一键探测真实出口：从该节点真的发一次 HTTP 请求，取回出口 IP、ISO-2 国家码、城市与运营商（如 `GB · London · British Telecommunications`），落盘到策略文件并显示在节点卡片与策略组成员芯片上。真实模式为每个节点起一个一次性内核（独立 SOCKS 入站、只带该节点的 outbound），**不切换、不打断**正在使用的节点；服务器 / 端口 / 协议 / 传输参数一变，旧归属立即作废（改个名字不会） |
| 下载加速 | 内核与 Geo 资源默认走 GitHub；可选 ghfast.top / gh-proxy.com / ghproxy.net 镜像或自定义前缀，避免国内直连几十 KB/s。只改写 GitHub 下载域名，版本列表仍走 `api.github.com` |
| Geo 数据 | 一键安装完整 `geoip.db` / `geosite.db`，或按分类安装 `*.srs` 规则集；`.srs` 自动注册为 `route.rule_set`，校验 magic 后落盘 |
| 自定义规则集 | 任意 `.srs`（二进制）/ `.json`（源文件）/ **Surge `RULE-SET` 与 `DOMAIN-SET`**（`.conf` / `.list` / `.txt`，下载后自动转换为 sing-box 源规则集；支持 DOMAIN / DOMAIN-SUFFIX / DOMAIN-KEYWORD / DOMAIN-WILDCARD / IP-CIDR / SRC-IP-CIDR / DEST-PORT / SRC-PORT / PROCESS-NAME 与域名列表，GEOIP、RULE-SET、FINAL、逻辑规则等无法转换的行忽略）；定时在线更新、按 tag 注入 `route.rule_set`、删除/停用自动重编译 |
| 防火墙 / 透明代理 | 生成自包含 nftables 表 `sbpanel`，支持 `tproxy` / `redirect` / `tun` / `off`；预览规则正文、应用前备份、应用后校验、失败回滚；**应用时同步创建或接管 sing-box 入站并重启内核**，停止时清理面板托管的入站；探测 `fwmark → table 100` 策略路由是否真正生效 |
| 编译与应用 | 结构化模型 → sing-box `config.json`；可预览、仅写入、或写入 + 重启（单任务原子执行） |
| 原始配置 | 直接编辑 `config.json`，保存前 JSON / outbounds 校验，自动备份与恢复 |
| 任务系统 | JSONL 事件日志、重启对账、单任务互斥（409）、取消、分页历史 |
| 实时日志 | SSE `log / status / done`、`Last-Event-ID` 回放、心跳保活；任务结束自动释放 broker 通道 |
| 备份 | 策略文件与配置文件双备份，列表 / 恢复 |
| 安全 | HS256 JWT（纯 Rust 实现）、HttpOnly Cookie、refresh 轮转与撤销、登录限流、CORS 白名单、安全头、请求体上限、单请求超时、未知字段拒绝 |

---

## 2. 架构决策

| 决策 | 选择 | 理由 |
| --- | --- | --- |
| 项目结构 | feature-first（`handlers/` 按领域拆分 + `policy`/`task`/`platform` 领域模块） | 控制器不含业务逻辑，服务层不依赖 HTTP 类型 |
| 服务类型 | full-stack monolith（API + 内嵌 SPA） | 单机运维工具，一个二进制最易部署 |
| 数据库 | 无 SQL/NoSQL：append-only JSONL 事件日志 + 内存索引；策略用原子写 JSON | 单机状态，避免引入数据库运维成本；重启可回放 |
| 集成 | REST JSON，统一 `application/problem+json` 错误信封 | 前后端语言不同，REST 最直接 |
| 实时 | SSE（任务日志） + 5 秒轮询（Dashboard 状态） | 单向推送足够，EventSource 可自动重连并回放 |
| 鉴权 | HttpOnly Cookie + JWT access(15m)/refresh(7d) | SSE 无法自定义 header，Cookie 是唯一简洁方案 |
| 错误处理 | `ApiError` typed hierarchy + `IntoResponse` 全局渲染 | 所有错误字段一致、可日志、可映射到前端提示 |
| 主机副作用 | `trait Executor` + `MockExecutor` / `RealExecutor` | mock 模式不触碰真实系统；real 模式驱动 Linux systemd |
| 日志 | 结构化 JSON + `request_id`（task-local 传播） | 可检索、可关联一次请求的所有日志 |

三层关系：`handlers/*`（解析/校验） → `services.rs` / `policy.rs`（业务规则） → `task::Repository` / `platform::Executor`（持久化与主机副作用）。所有依赖通过 `AppState` 注入。

### 配置 schema 对齐（sing-box 1.12）

编译产物必须能被 `sing-box check` 接受，而 schema 一直在动。`src/compat.rs` 专门收口这类「模型没变、上游改了」的转换，`policy.rs` 只负责拼装：

| 上游变更 | 旧写法（会导致加载失败或弃用告警） | 现在的产物 |
| --- | --- | --- |
| 1.11 用规则动作取代特殊出站 | `{"outbound": "block"}` + `{"type":"block"}` 出站 | `{"action": "reject"}`，不再输出 `block` 出站（仅当 selector 组仍把它当成员时才保留） |
| 1.11 要求显式 `action` | 只有 `{"outbound": "proxy"}` | `{"action": "route", "outbound": "proxy"}` |
| 1.11 入站 `sniff` 字段弃用 | 每个入站带 `"sniff": true` | 首条规则 `{"action": "sniff"}`（非终结动作，命中后继续匹配） |
| 1.12 移除 `route.geoip` / `route.geosite` | `{"geosite": ["cn"]}` | 编译时改写成 `{"rule_set": ["geosite-cn"]}`；引用了但未安装的规则集自动补一条 remote 定义（SagerNet `sing-geosite` / `sing-geoip`），并开启 `experimental.cache_file` |
| 1.12 重构 DNS 服务器 | `{"type":"https","server":"https://1.1.1.1/dns-query"}` | `{"type":"https","server":"1.1.1.1","path":"/dns-query"}` —— `server` 只放主机名或 IP |
| 1.12 要求域名服务器有解析器 | 缺 `domain_resolver` 时启动即报错 | 域名地址自动挂上兜底解析器（优先 `local`，其次直连的 IP 服务器）；`domain_strategy` 一并挪到 `domain_resolver.strategy` |
| 1.12 新增 `route.default_domain_resolver` | 出站域名靠弃用路径解析 | 显式写入兜底解析器 tag |
| 1.12 FakeIP 范围移到服务器条目 | 根级 `dns.fakeip: {enabled, inet4_range}` | `{"type":"fakeip","inet4_range":"198.18.0.0/15"}` |

存量 `policy.json` 通过 `SCHEMA_VERSION = 2` 的迁移就地升级（`https://host/path` 拆成 `server` + `extra.path`，显式 `path` 不被覆盖），迁移后立即回写，UI 显示与编译产物保持一致。

### 与 Open-Box / honk 的取舍

本轮重构参考了两个同类项目的**公开文档**，只借鉴设计思路，**未复制任何代码**（Open-Box 的自有部分是闭源专有软件，honk 是 GPL-3.0，两者都不适合直接引用）：

| 参考 | 借鉴的 | 本项目落地的 | 没照搬的 |
| --- | --- | --- | --- |
| honk | 内核与 UI 解耦、API 契约先行、诚实披露不可用能力 | `GET /api/v1/meta` 发布 `api_version` / `contract` / 13 项能力（每项带 `available` / `degraded` / `reason`）；前端 `useCapabilities` 按能力渲染；顶栏内核状态由 `installed` + `active` 两态推导，不再出现「面板在跑却显示服务未运行」 | 多构建变体（`full` / `native-api` / `clash-api`）：本项目只有一种内核形态，变体只会增加发布矩阵 |
| Open-Box | 规则路由推算、节点评分、热更新不重启内核、连接与路由合并成工作区 | 测速历史落盘并给出可用率 / p50 / 抖动 / 0-100 评分；应用前 diff + 风险清单 + `plan_id` 乐观并发；节点卡片与策略表格合并为一个工作区 | 热更新需要魔改内核，sing-box 官方不支持，因此明确标注 `policy.hot_reload.available = false` 并写明原因；路由诊断在本地求值容易给出「看起来确定、实际错误」的结论，已从 API 与界面整体移除；双内核切换、流媒体解锁检测、模拟终端均不在本项目范围内 |

一条硬规则：**不给无法判定的规则编造结论**。`geoip` / `geosite` / `rule_set` / 进程名等条件一律标为 `unknown` 并计入覆盖度——宁可在报告里写「3 条规则缺数据」，也不假装算出了答案。

---

## 3. 目录结构

```
singbox-manager-rs/
├── Cargo.toml / Cargo.lock
├── .env.example
├── src/
│   ├── main.rs            # 组装根 + 优雅关闭
│   ├── router.rs          # 路由表 + 中间件顺序
│   ├── state.rs           # AppState 依赖容器
│   ├── config.rs          # 集中配置 / fail-fast 校验
│   ├── error.rs           # 错误层次
│   ├── logging.rs         # 结构化日志 + request_id
│   ├── httputil.rs        # ValidJson / 严格参数解析
│   ├── middleware.rs      # CORS / 安全头 / 请求超时 / auth guard
│   ├── auth.rs            # HS256 JWT / Cookie / 限流
│   ├── ids.rs             # 无依赖 opaque ID（规避 Windows GNU raw-dylib）
│   ├── platform.rs        # Executor trait + mock/real
│   ├── policy.rs          # 策略模型 / validate / compile / Store
│   ├── clash.rs           # Clash API 客户端 + 运行态快照 / 延迟 / 连接 / 代理
│   ├── subscription.rs    # 订阅抓取 / 三种格式解析 / 指纹去重与增量合并
│   ├── geo.rs             # GeoIP / GeoSite 资源安装、校验与 rule_set 注册
│   ├── firewall.rs        # nftables 规则生成 / 应用 / 备份回滚
│   ├── releases.rs        # 版本查询（builtin + GitHub best-effort）
│   ├── services.rs        # 生命周期工作流 / 配置 / 状态读模型
│   ├── task.rs            # 任务引擎 / JSONL / SSE broker
│   ├── staticfiles.rs     # 嵌入 SPA
│   └── handlers/          # auth / status / lifecycle / configfile / tasks / policy
│                          # / releases / runtime / subscriptions / geo / firewall
├── client/                # Vue 3 + Vite + TS
│   └── src/{api,composables,components,views,router}
│       └── views/         # Dashboard / Connections / Logs / Policy / Settings
│   ├── components/        # RuntimeNodes（节点卡片）/ NodeAddPanel（订阅 + 添加）/ SubscriptionPanel …
├── web/dist/              # 前端构建产物（编译期嵌入）
├── scripts/build.sh       # 一键构建（Linux/macOS/Git Bash）
├── scripts/build.ps1      # 一键构建（Windows PowerShell）
├── scripts/smoke.sh       # 端到端冒烟验收（需服务已在 mock 模式运行）
└── scripts/ui-audit.mjs   # 无头 Chrome（CDP）界面巡检：截图 + console 报错
```

---

## 4. 快速开始（mock 模式，默认）

mock 模式**不会修改真实系统**：所有文件写入 `data/mockfs/` 沙箱，systemctl / 下载均为模拟。适合本地开发与验收。

一键构建（推荐，前端必须先于后端）：

```bash
./scripts/build.sh                       # Windows PowerShell: powershell -File scripts/build.ps1
./target/release/singbox-manager-rs      # Windows: .exe
```

等价的手工步骤：

```bash
# 1) 构建前端（产物输出到 web/dist）
cd client && npm install && npm run build && cd ..

# 2) 构建后端（会嵌入 web/dist）
cargo build --release

# 3) 启动
./target/release/singbox-manager-rs        # Windows: .exe
```

打开 <http://127.0.0.1:8080>，登录页只需输入密码，默认 `password`（用户名由服务端 `SB_ADMIN_USER` 决定，默认 `admin`）。导航为顶部横栏，全宽内容区。

开发时前后端分离热更新：

```bash
cargo run                    # 终端 A：API 服务 8080
cd client && npm run dev     # 终端 B：Vite 5173，/api 自动代理到 8080
```

> `cargo build` 必须在 `npm run build` 之后执行：SPA 是编译期嵌入的。`web/dist/index.html` 已提供占位文件，保证未构建前端时 `cargo check` 也能通过。

---

## 5. 生产模式（real，Linux/systemd）

> 推荐直接用一键脚本部署（自动下载对应架构二进制、生成带注释的 `config.env`、注册 systemd 服务并做健康检查）：
>
> ```bash
> sudo bash install.sh install
> ```
>
> 完整的安装步骤、脚本命令、配置文件说明与注意事项见 [INSTALL.md](INSTALL.md)。以下为不依赖脚本的手动启动方式：

```bash
export SB_MODE=real
export SB_ADMIN_USER=admin
export SB_ADMIN_PASSWORD='<强密码>'
export SB_JWT_SECRET='<随机长字符串>'
export SB_CORS_ORIGINS='https://panel.example.com'
export SB_SECURE_COOKIES=true
./target/release/singbox-manager-rs
```

real 模式要求：显式 `SB_JWT_SECRET`、CORS 不允许 `*`，否则启动即失败（fail-fast）。管理员密码默认 `password`（可用 `SB_ADMIN_PASSWORD` 覆盖，登录后也可在面板修改）；对外暴露时请及时改掉，启动日志会给出默认密码警告。发布包从 GitHub Release 下载并用 systemd 管理；升级前会备份旧二进制，失败自动回滚并重启。

首次启动会把 Clash API 地址与密钥补进策略文档（`settings.clash_api` / `settings.clash_secret`），因此面板读到的地址与实际编译进 `config.json` 的 `experimental.clash_api` 始终一致。

Linux 上的额外前置条件：

```bash
# Geo 数据目录（面板安装的 *.db / *.srs 落在这里）
sudo mkdir -p /usr/local/share/sing-box
# 透明代理需要 nftables 与 iproute2
sudo apt install -y nftables iproute2 curl
```

防火墙规则写入独立表 `table inet sbpanel`，可用 `nft list table inet sbpanel` 检查；清理用面板的「清理规则」或 `POST /api/v1/firewall/stop`。

---

## 6. 环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `SB_MODE` | `mock` | `mock` / `real` |
| `SB_ADDR` | `127.0.0.1:8080` | 监听地址 |
| `SB_DATA_DIR` | `./data` | 任务日志、策略、mock 沙箱 |
| `SB_ADMIN_USER` / `SB_ADMIN_PASSWORD` | `admin` / `password` | 单管理员账号 |
| `SB_JWT_SECRET` | 随机（mock） | HMAC 密钥；real 必填 |
| `SB_ACCESS_TTL_SECS` / `SB_REFRESH_TTL_SECS` | 900 / 604800 | 令牌有效期 |
| `SB_SECURE_COOKIES` | `false` | 是否加 `Secure` |
| `SB_CORS_ORIGINS` | 空 | 逗号分隔白名单 |
| `SB_BIN_PATH` / `SB_CONFIG_PATH` / `SB_UNIT_PATH` | `/usr/local/bin/sing-box` 等 | 主机路径 |
| `SB_GEO_DIR` | `/usr/local/share/sing-box` | GeoIP / GeoSite 资源目录 |
| `SB_CLASH_API` | `127.0.0.1:9090` | 内核 Clash API 监听地址（首次启动写入策略并持久化） |
| `SB_CLASH_SECRET` | 空 → 自动生成 | Clash API Bearer 密钥；留空时生成 `sb_<hex>` 并保存到 `policy.json` |
| `SB_LOG_OUTPUT` | 空 | sing-box 日志文件路径；留空则不落盘，域名统计退化为连接观测 |
| `SB_RELEASE_API` / `SB_RELEASE_BASE` | GitHub Releases | 版本查询与下载地址 |
| `SB_MOCK_INSTALLED` / `SB_MOCK_VERSION` | `false` / `v1.11.15` | mock 启动基线 |
| `SB_MOCK_STEP_DELAY_MS` | 90 | 模拟每步耗时 |
| `SB_TASK_RETENTION` / `SB_TASK_LOG_LIMIT` | 200 / 2000 | 任务与日志保留量 |
| `SB_REQUEST_TIMEOUT_SECS` | 60 | 单请求超时（504）；SSE 长连接豁免，设为 0 可关闭 |
| `SB_MAX_BODY_BYTES` | 1048576 | 请求体上限，超限 413 |
| `SB_LOGIN_RATE_LIMIT` / `SB_LOGIN_RATE_WINDOW_SECS` | 10 / 60 | 登录限流 |
| `SB_SHUTDOWN_TIMEOUT_SECS` | 15 | 优雅关闭等待 |

`.env` 会被自动读取（进程环境变量优先）。

---

## 7. API

公开：`GET /health`、`GET /ready`、`POST /api/v1/auth/{login,refresh,logout}`，其余均需登录 Cookie。

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/v1/auth/me` | 当前用户 |
| GET | `/api/v1/meta` | 能力契约：API 版本、契约标识、内核快照、13 项能力（可用 / 降级 / 原因）、端点与上限 |
| GET | `/api/v1/status` | Dashboard 聚合状态 |
| GET / PUT | `/api/v1/settings/download` | 下载加速：`{preset, prefix}`；返回预设列表、生效前缀与内核 / Geo 的改写示例 |
| GET | `/api/v1/releases` | 版本列表（只列 1.12+，已装的旧版本仍可见） |
| POST | `/api/v1/lifecycle/{install,upgrade,restart,start,stop}` | 生命周期任务 |
| GET / PUT | `/api/v1/config` | 原始配置读取 / 保存 |
| GET | `/api/v1/config/backups` | 配置备份列表 |
| POST | `/api/v1/config/restore` | 恢复配置备份 |
| GET | `/api/v1/tasks` | 任务历史（`limit` / `offset`） |
| GET / POST | `/api/v1/tasks/:id` / `:id/cancel` | 详情 / 取消 |
| GET | `/api/v1/tasks/:id/stream` | SSE 日志流 |
| GET / PUT | `/api/v1/policy` | 完整策略文档 |
| GET | `/api/v1/policy/catalog` | 前端表单元数据 |
| GET | `/api/v1/policy/compiled` | 编译后 config + 校验错误 + 编译告警 + 文档版本号 |
| GET | `/api/v1/policy/plan` | 应用计划：与当前 `config.json` 的差异、风险清单、`plan_id`（内容哈希） |
| POST | `/api/v1/policy/nodes/import` | 导入节点（`content` / `url`、`format`、`prefix`），返回 `parsed/added/updated/skipped/rejected` |
| POST | `/api/v1/policy/dns/rules` | 新建 DNS 分流规则（返回 `rule` + `policy`） |
| PUT | `/api/v1/policy/dns/rules/:id` | 修改 DNS 分流规则 |
| DELETE | `/api/v1/policy/dns/rules/:id` | 删除 DNS 分流规则 |
| POST | `/api/v1/policy/apply` | 编译 + 保存 + 重启（`restart:false` 只写入）；带 `plan_id` 时做乐观并发校验，不一致返回 409 |
| POST | `/api/v1/policy/reset` | 恢复默认策略 |
| GET / POST | `/api/v1/policy/backups` / `backups/restore` | 策略备份 |
| POST / PUT / DELETE | `/api/v1/policy/{nodes,groups,rules,inbounds}[/:id]` | 单项 CRUD |
| PUT | `/api/v1/policy/dns` | DNS 配置 |
| PUT | `/api/v1/policy/settings` | 全局设置 |
| GET | `/api/v1/runtime/overview` | 运行态快照（连接数 / 内存 / 流量 / 速率 / 历史 / DNS 统计 / 延迟） |
| GET | `/api/v1/runtime/delay/history` | 测速历史（`hours`、`tags`）：时间序列 + 可用率 / p50 / p90 / 抖动 / 评分 |
| GET / DELETE | `/api/v1/runtime/connections` | 连接列表 / 断开全部 |
| DELETE | `/api/v1/runtime/connections/:id` | 断开单条连接 |
| GET | `/api/v1/runtime/proxies` | 策略组与节点（含当前选择） |
| POST | `/api/v1/runtime/delay` | 单节点测速（`target` / `url` / `timeout_ms`） |
| POST | `/api/v1/runtime/exit/probe` | 出口归属探测（`tags`，空数组 = 全部启用节点），返回 `{probed, failed, results[{tag, exit}], errors[]}` 并写入策略 |
| GET | `/api/v1/runtime/version` | 内核版本 |
| GET / POST | `/api/v1/subscriptions` | 订阅列表 / 新建 |
| PUT / DELETE | `/api/v1/subscriptions/:id` | 修改 / 删除 |
| POST | `/api/v1/subscriptions/test` | 拉取并解析预览，不写策略 |
| POST | `/api/v1/subscriptions/:id/refresh` | 刷新并增量合并节点，返回 `merged{added,updated,removed}` |
| GET | `/api/v1/geo` | Geo 资源状态（已装文件、大小、校验、rule_set） |
| POST | `/api/v1/geo/{install,remove}` | 安装 / 删除 Geo 资源 |
| GET | `/api/v1/firewall` | 防火墙后端与当前状态 |
| POST | `/api/v1/firewall/plan` | 只生成规则预览（dry-run） |
| POST | `/api/v1/firewall/apply` | 写入并应用规则（唯一触碰内核的入口） |
| POST | `/api/v1/firewall/stop` | 清理 `sbpanel` 表与策略路由 |

错误响应统一为：

```json
{ "error": { "code": "VALIDATION", "message": "...", "request_id": "r-...", "details": [{ "field": "...", "message": "..." }] } }
```

| code | HTTP | 典型场景 |
| --- | --- | --- |
| `BAD_REQUEST` | 400 | 请求体为空、JSON 无法解析、含尾随数据 |
| `VALIDATION` | 422 | 字段不合法、策略引用断裂、非法查询参数 |
| `UNAUTHORIZED` | 401 | 未登录 / access token 过期 |
| `FORBIDDEN` | 403 | 令牌有效但账号已变更或停用 |
| `NOT_FOUND` | 404 | 任务、备份不存在；`/api/*` 未知路径 |
| `CONFLICT` | 409 | 已有任务在跑、取消已结束任务 |
| `PAYLOAD_TOO_LARGE` | 413 | 请求体超过 `SB_MAX_BODY_BYTES` |
| `TOO_MANY_REQUESTS` | 429 | 登录限流 |
| `GATEWAY_TIMEOUT` | 504 | 请求超过 `SB_REQUEST_TIMEOUT_SECS` |
| `SERVICE_UNAVAILABLE` | 503 | 无可用版本、依赖不可用 |
| `INTERNAL` | 500 | 持久化 / 写入失败 |

> 传输层错误（400）与业务校验错误（422）分开，前端可据此决定是提示"请求格式错误"还是定位到具体字段。

---

## 8. 持久化与状态语义

- `data/tasks.jsonl`：append-only 事件日志，启动时回放并 compaction；中断的 `pending/running` 任务被标记为 `failed / interrupted by service restart`。
- `data/policy.json` + `data/policy-backups/`：策略文档，每次写入原子替换并留备份（最多 20 份）。
- `data/subscriptions.json`：订阅列表与最近一次拉取结果（节点数、流量、错误），与策略文档分离，删除订阅不会连带删除已导入节点。
- `data/firewall.nft`：最近一次生成的 nftables 规则正文；`data/firewall.prev.nft` 仅在实际应用失败时写入，用于回滚。
- `data/mockfs/`：mock 模式下的 `config.json`、systemd unit、二进制、配置备份与 Geo 目录。
- **mock 模式的安装 / 运行 / 版本是内存模拟态**，进程重启后回到 `SB_MOCK_INSTALLED` / `SB_MOCK_VERSION` 基线；持久化的只有上述文件。
- SSE 通道按任务生命周期管理：任务结束时发布 `done` 并释放广播缓冲；历史任务只看仓库回放，不再分配通道。

---

## 9. 已知限制

- **只支持 sing-box 1.12 及以上**：编译产物使用 1.12 的 schema（DNS 服务器 `type` + `server`、规则集取代 geoip/geosite、规则动作取代特殊出站）。`POST /lifecycle/install` 会拒绝低于 1.12 的版本（422），`GET /releases` 也只列出 1.12+；已装 1.11 的主机需先升级内核。
- 单机单进程：任务状态、refresh 撤销集、限流都在内存；多实例需替换为共享存储。
- `real` 仅支持 Linux + systemd，且依赖主机上可用的 `curl` / `tar` / `systemctl` / `nft`。
- 单管理员账号，未做 RBAC 与多租户。
- 策略编译器覆盖常见 sing-box 字段；特殊协议参数通过 `extra` JSON 原样合入。
- 未内置 HTTPS，生产请放在反向代理之后并设置 `SB_SECURE_COOKIES=true`。
- **DNS 统计为降级实现**：官方 Clash API 不提供域名查询 / 拦截计数，面板从 `/connections` 的 `metadata.host` 与 `chains`（含 `block` / `reject`）聚合，响应中 `dns.source = "connections"`；mock 模式为 `mock`，带演示数据标记。
- **透明代理需要内核侧配合**：`tproxy` / `redirect` 除了写 nftables 与策略路由，还需要 sing-box 侧有对应入站。面板在 `POST /firewall/apply` 时会自动创建或接管入站（并重启内核），`POST /firewall/stop` 时移除**面板托管**的入站；手工创建的同名类型入站会被接管但不会在停止时被删除（`Inbound.managed` 标记控制）。`tproxy` 还依赖主机加载 `nf_tproxy_ipv4` 模块。
- 订阅自动更新未内置定时器：`interval_secs` 仅记录意图，刷新由用户点击或外部 cron 调用 `POST /subscriptions/:id/refresh` 触发。
- **出口归属在 mock 模式是推导值**：没有内核就没有真实出口，`SB_MODE=mock` 下按 tag 做 FNV 哈希映射到 6 个固定地区（IP 落在 `203.0.113.0/24` 文档网段），同一 tag 永远同一个答案，方便测界面与后续锁区逻辑，但它不是测量结果。meta 的 `runtime.exit_probe` 在 mock 下标 `degraded: true`。真实模式依赖节点本身能连通 `ipwho.is`（明文 HTTP，无需 TLS 客户端），出不去就会在 `errors[]` 里给出原因而不是编一个地区。
- 防火墙规则写入独立的 `table inet sbpanel`，不会修改已有表；与主机既有防火墙共存时需自行确认 hook 优先级。

---

## 10. Windows GNU 工具链说明

本机没有 `gcc` / `clang` / MSVC `cl`，WSL 被策略禁用，构建使用 rustup 自带的 `x86_64-pc-windows-gnu` + `rust-mingw` linker。

该工具链**不含 GNU binutils 的 `as.exe`**。一旦依赖图里出现 `#[link(kind = "raw-dylib")]`，rustc 会调用 `dlltool.exe` 生成导入库，而 `dlltool.exe` 又需要 `as.exe`，构建即失败（`CreateProcess` 找不到程序）。三个来源已排查并根除：

| 来源 | 处理 |
| --- | --- |
| `tokio` 的 `full` → `parking_lot` → `parking_lot_core` → `windows-link` | `tokio` 固定 `=1.45.1`，改用显式 feature 列表，不含 `parking_lot` |
| `chrono` 的 `clock` → `winapi` → `windows-link` | 固定 `=0.4.45`，`default-features = false`，只用 `std` / `serde` / `now` |
| `uuid::v4` / `rand` → `getrandom 0.4` → `bcryptprimitives.dll` raw-dylib | 移除，改用无依赖的 `src/ids.rs`（时间 + 原子计数 + pid + 栈地址经 splitmix64 混合） |

`ids.rs` 生成的只是 opaque handle（任务 ID、`jti`、临时文件名），**不是加密密钥**；JWT 真实性由 HMAC 签名保证，不依赖 `jti` 的不可预测性。

升级依赖后请复查：

```bash
cargo tree --target x86_64-pc-windows-gnu | grep -E 'windows-link|getrandom|parking_lot'
```

若命中，需重新选择 feature 或替换依赖，否则在本环境会退回到 `dlltool` 失败。

---

## 11. 验证记录

环境：Windows / `rustc 1.99.1` / `cargo 1.99.1` / `x86_64-pc-windows-gnu` / Vite 5.4.21。

| 检查 | 结果 |
| --- | --- |
| `cargo check` | 通过，**0 warning / 0 error** |
| `CARGO_INCREMENTAL=0 cargo check --target x86_64-pc-windows-gnu` | 通过，**0 warning / 0 error** |
| `cargo test` | **87 passed / 0 failed**（策略模型 21、订阅解析 9、防火墙 4、Geo 2、Clash 编码 3、应用计划 6、延迟历史 6、能力契约 2、下载加速 7、出口归属 5、配置兼容 13、版本门槛 2、schema 迁移 2） |
| `cargo build --release` | 通过，产物 `target/release/singbox-manager-rs.exe` |
| `npx vue-tsc --noEmit` | 通过，0 错误 |
| `npm run build` | 通过，输出到 `web/dist` |
| `bash scripts/smoke.sh` | **17 组全部 PASS**（见下） |
| `node scripts/ui-audit.mjs` | 14 个路由（含策略页 6 个标签）全部无 console 报错 / 无横向溢出（见下） |
| `node scripts/ui-audit-new-features.mjs` | DNS 页 / 导入弹窗 / 透明代理页专项巡检，无报错、无溢出（见下） |
| `node scripts/ui-audit-responsive.mjs` | 375 / 768 / 1024 / 1440 四档 × 4 个页面，**0 横向溢出、0 报错**（见下） |
| `node scripts/ui-audit-controls.mjs` | 17 个视图 + 编辑弹窗 + 条件渲染字段，**67 个表单控件全部合规、0 问题**（见下） |
| `node scripts/ui-flow-test.mjs` | 真实点击流程 **48 项断言全 PASS**，0 console 报错、0 失败请求（见下） |
| `node scripts/ui-form-save.mjs` | 五类实体「新增 + 编辑」全部点真实「保存」按钮并回读服务端，**69 项断言全 PASS**：策略组成员芯片→保存、默认成员联动、策略切换后隐藏字段不落盘、编辑回填、移除默认成员自动清空、路由规则 conditions、入站 number/json、节点嵌套 TLS、DNS 规则（含 `{rule, policy}` 解包）、全局设置与 DNS 服务器表格保存、空成员被拦截、**出口归属单点与批量探测→卡片显示→落盘→改服务器后失效**（见下） |
| `node scripts/ui-audit-node-flow.mjs` | 节点 / 订阅新增流程 **11 项断言全 PASS**：待应用卡片、来源名称、状态筛选、按来源跳转、表单添加订阅后自动拉取、手动添加就地确认（见下） |
| `python scripts/verify-add-all.py` | 节点 / 策略组 / 路由规则 / 入站 / DNS 规则各新增一条，**39 项断言全 PASS**：不仅看接口 200，还逐字段核对它们出现在编译后的 `config.json` 里（协议参数展开、selector 不输出 url/interval、urltest 输出、规则条件、入站监听、DNS 目标），并验证默认成员非成员时被拒 |
| `node scripts/simulate-run.mjs` | 完整用户旅程模拟 **30 项断言全 PASS、0 运行时问题**：登录 → 概览 → 空表单/重复 Tag 边界 → 加订阅自动拉取 → 测速 → 手动节点 → 7 规则标签 → 编译应用 → 运行态 → 4 设置标签 → 防火墙预览 → 退出 → 未登录拦截（见下） |
| `node scripts/ui-audit-rule-quick.mjs` | 规则一键添加 **12 项断言全 PASS**：预设卡片 / 条件片段 / 目标下拉 / 点击即写入 / 条件与目标正确 / 同名不重复 / 编译无错误（见下） |
| `bash scripts/smoke-redesign.sh` | 新增接口 **21 项断言全 PASS**（登录 1、能力契约 7、下载加速 5、应用计划 4、延迟历史 4） |

CDP 巡检脚本分别占用 9333 / 9335 / 9337 / 9339 / 9391 / 9401 端口，交互流程测试占 9354，完整模拟占 9399；若被本机其它进程占用，用 `CDP_PORT=9349 node scripts/ui-audit.mjs` 覆盖。浏览器若启动失败，脚本会明确报出端口而非抛出 `fetch failed`。

### 完整用户旅程模拟（`scripts/simulate-run.mjs`）

前面的脚本各自盯着一段；这个脚本把面板当成真人第一次配置那样从头走到尾，并主动戳边界找 bug：

- 登录 → 概览指标 → 规则页空表单提交（应给字段级校验）→ 填订阅地址、测试解析、添加订阅（应自动拉取）
- 卡片状态筛选、单节点测速、一键测速、手动添加节点、**重复 Tag 提交**（应被服务端 409 拒绝并提示）
- 规则页 7 个标签逐个切换 → 编译预览 → 应用策略 → 连接 / 日志 → 设置页 4 个标签 → 防火墙生成预览 → 退出 → 未登录访问 API 应 401

全程收集 `Runtime.exceptionThrown`、`console.error/warning`、≥400 响应、`Network.loadingFailed`。**重复 Tag 的 409 与退出后的 401 是脚本故意触发的预期拒绝**，按阶段 + URL 精确加入白名单，其余任何 ≥400 都算问题。脚本自带两个本地订阅夹具，跑完用 Node 侧登录取 cookie 清理自己创建的订阅与节点，可重复运行。实测 **30 项断言全 PASS、运行时问题 none**，其中一次报出的两条「问题」经核对正是上述预期拒绝，修正白名单后归零。

### 表单控件巡检（`scripts/ui-audit-controls.mjs`）

截图只能看「这一屏对不对」，看不住「这一屏里每个控件都对」。这个脚本遍历 17 个视图（含规则页 7 个标签、设置页 4 个标签）、规则编辑弹窗、以及需要点开才出现的「自定义镜像前缀」字段，逐个量可见的 `input / select / textarea` 计算样式：

- `border-top-left-radius` 必须是 8px —— 为 0 说明它退回了浏览器原生方角盒子；
- 单行控件高度必须是 36px（`.node-search` 与 `.port-editor` 内部输入除外，它们由外层容器自绘）；
- `select` 必须有 SVG caret 且 `appearance: none`。

退出码非 0 即失败，输出会带上路由、`id`、`placeholder` 和具体问题，例如：

```
✗ [设置 · 内核与 Geo] <input type=(none)> ph="127.0.0.1:9090" → radius=0 (native box), height=25px (expected 36)
```

这个脚本的由来：基础规则原本写成 `input[type="text"], input[type="password"] …`，而 `<input>` 不写字面 `type` 属性时，DOM 里就**没有** `type` 属性（`"text"` 只存在于 IDL 侧），于是 `input[type="text"]` 一条都不命中，12 个字段（测速地址、订阅名称 / 地址 / UA、节点 Tag / 服务器、Clash API、默认出站、日志路径、Geo 分类、自定义前缀、端口 chip）长期是原生方角盒子。改成 `input:where(:not([type="checkbox"]):not([type="radio"])…)` 后，无论写不写 `type` 都被覆盖；` :where()` 让选择器保持 (0,0,1) 特异性，`.node-search input` / `.port-editor input.port-input` 这类类选择器仍然直接生效，不需要 `!important`。同轮顺手隐藏了 `input[type=number]` 的平台步进器。

### 交互流程测试（`scripts/ui-flow-test.mjs`）

截图巡检只能证明页面「看起来对」，证明不了「点下去还对」。这个脚本用真实点击走一遍主流程：

- 在登录页输入密码提交（验证密码单字段登录），等跳转到 `/`
- 概览：6 个 KPI 渲染、自动刷新开关切换并写入 `sb.autoRefresh`、点刷新后更新时间变化
- 六个导航项逐个点击并校验 `location.pathname`
- 节点标签「一键测速」、连接页数据行、日志页面板
- 规则页 7 个标签逐个切换、节点「编辑」开弹窗、Esc 关闭、导入弹窗 Esc 关闭
- 设置页 5 个标签逐个切换、防火墙「生成预览」产出规则文本
- 原始配置页加载、任务页分页文案
- **真实增删**：UI 新增节点 → 列表出现 → 删除（自动接受 `window.confirm`）→ 列表移除
- 退出后回到登录页

全程收集 `Runtime.exceptionThrown`、`console.error/warning`、`Network.responseReceived` 中 ≥400 的响应、`Network.loadingFailed`；任一项非空即以非 0 退出。本轮据此发现并修复：**两个弹窗都不响应 Esc**（`EditorModal` 与节点导入弹窗），同时补了 `role="dialog"` / `aria-modal` / `aria-labelledby` 与打开时聚焦对话框。

### 节点 / 订阅新增巡检（`scripts/ui-audit-node-flow.mjs`）

通用流程测试验证「已有数据能操作」，这个脚本验证「刚加的数据看得见」。它自己用两个本地 base64 订阅文件做夹具，跑完通过 API 删除自己创建的订阅和节点，可重复运行：

- 通过 API 建订阅并拉取一次，断言卡片网格立刻出现「待应用」节点、来源显示订阅名称而不是 `sub_xxxx`
- 订阅表格显示启用状态、格式、复制按钮与节点数跳转；点「N 个」后卡片按来源筛选，来源条件可清除
- **通过表单**新建订阅：断言自动拉取、显示新增数量、节点立刻进卡片网格（这是「添加后显示」的关键路径）
- 手动填写协议参数后添加：断言表单内就地确认、新节点作为「待应用」卡片出现并标记「手动添加」

11 项断言全 PASS；夹具清理失败会在结尾明确报出，避免重复运行因 Tag 冲突导致下一次拉取被拒。

> 在 Windows 上直接跑 `cargo check --target x86_64-pc-windows-gnu` 可能附带一条 `error deleting lock file for incremental compilation session directory`（拒绝访问）。这是增量缓存的陈旧锁文件，与代码无关；用 `CARGO_INCREMENTAL=0` 或默认目标即不再出现。同理，服务运行期间执行 `cargo build` 会因 `.exe` 被占用报 `拒绝访问 (os error 5)`，先停服务再构建。

冒烟覆盖：`health/ready/SPA`、登录 + `me`、匿名访问 401、策略文档 / catalog、节点与规则 CRUD、服务端校验、编译产物含目标 outbound、**DNS 规则 CRUD（未知服务器被拒 + 编译进 `dns.rules`）**、**节点导入（粘贴 / 前缀生效 / 指纹去重幂等 / 垃圾内容被拒）**、`restart:false` 应用写入 `config.json`、单任务互斥 409、安装任务成功、SSE 日志回放、**运行中订阅实时 SSE 并以 `done` 结束**、**运行态 overview / connections / proxies / delay**、**Geo 状态**、**防火墙 plan（tproxy + redirect）→ apply（同步入站 + 重启任务）→ stop（清理托管入站）→ 策略路由状态翻转**、**订阅 test → create → refresh → 幂等二次合并**、清理节点 / 规则 / DNS 规则 / 订阅、登出后会话撤销。

`/runtime/delay` 在 mock 模式曾直接走 Clash API 客户端，导致必然 503；已改为 `Runtime::probe()`，mock 下返回确定性延迟值，真实模式才发 HTTP 探测。

### 规则一键添加巡检（`scripts/ui-audit-rule-quick.mjs`）

验证「点一下真的写入一条正确规则」：登录 → 规则页 → 断言四个预设卡片 / 条件片段 / 目标下拉齐全 → 点「本地回环直连」的添加 → 读回策略确认 `conditions.ip_cidr` 与目标 outbound 正确 → 重进页面确认该卡变「已添加」且重复点不会新增 → 切换目标下拉确认写入的是所选值 → 编译产物含新条件且无错误。12 项断言全 PASS。

脚本清理自己创建的规则，并**按基线 id 集合**区分：默认就存在的「私有网络直连」不会被误删（早期版本按名字清理，曾把这条默认规则删掉，已修正）。Geo 规则集一键引用另用临时 `.srs`（`SRS` magic + 补齐 64 字节）放到 mockfs 验证过：卡片出现、点击写入 `rule_set: ["geosite-cn"]`、编译无告警，验证后已移除。

### 界面巡检（`scripts/ui-audit.mjs`）

不引入 Playwright / agent-browser，直接用本机 Chrome 的 CDP 做无头巡检：登录 → 逐路由整页截图 → 收集 `Runtime.exceptionThrown` / `console.error` / `Log.entryAdded` → 检查文档是否横向溢出。

```bash
SB_MODE=mock SB_DATA_DIR=./data-smoke ./target/release/singbox-manager-rs &
node scripts/ui-audit.mjs          # 截图输出到 .ui-audit/
```

本轮据此修掉的界面问题：

| 问题 | 修复 |
| --- | --- |
| 概览页顶栏标题显示成 `概览 //`（路径 `/` 与分隔符重复） | `pathMeta` 在 `/` 时为空 |
| `?tab=firewall` 等深链接无效（三个 tab 截图字节完全相同） | 读取 `route.query.tab`，并在切换 tab 时 `router.replace` 同步 URL |
| 日志页任务 ID 溢出列宽，压在「状态」标签上 | 表格改 `table.fixed` + `<colgroup>`，ID 加 `.ellipsis` 与 `title` |
| 任务页时间显示 `2026-11-18T14:53:35.976003+00:00`（UTC + 纳秒） | 统一走 `fmtDateTime` / `fmtShortDateTime`，本地时间且单行 |
| 侧边栏硬编码 `v0.3.0`，与 `package.json` / `Cargo.toml` 的 0.2.0 不一致 | Vite `define` 注入 `__APP_VERSION__` |
| 侧边栏在未安装内核时显示 `sing-box —` | 显示「未安装」/「未知」 |
| 原始配置页提示「策略配置」页，但导航已改名「规则」 | 文案同步 |
| 日志控制台 `.terminal` 仍是深底，文字被改成深色后不可读 | 改为浅色控制台（此前的 `.log-console` 覆盖层是死类名） |
| 无任务时任务控制台显示琥珀色「连接中」 | 无 `taskId` 时显示中性「空闲」 |
| 连接页表格列宽悬殊（目标/网络/链路留大片空白） | `table.fixed` + 百分比 `<colgroup>`，长文本省略号 |
| 代理页两张表列宽不一致，`成员` 数字悬在空白列左侧 | 同上，`成员` 右对齐 |
| 流量柱状图 12 个 `HH:MM` 标签互相重叠 | 标签改 `HH:MM:SS`，每 4 根标一次，首尾对齐到边缘 |
| 柱状图宽度不一致（带标签的柱子被 `<em>` 撑宽） | `.bars > div { min-width: 0 }` |
| 延迟卡的迷你柱状条是同一浅色随机图案，像占位符 | 改成延迟分级指示：按 ms 分档着色（绿/蓝/琥珀/红）并给出 `title` 提示 |
| 概览卡片数值与图表末端不一致（114 vs 118） | mock 快照改为从最新历史点取值，与真实链路一致 |

> mock 模式下 `MockExecutor` 的运行态（是否已安装、是否运行）只存在内存，重启进程后会回到「未安装」，但 `data/tasks.jsonl` 的任务记录仍然保留。

日志抽查：访问日志 `request_id` 与响应头 `x-request-id` 一致（如 `r-1794056412906-19`），不再出现 `-`。

本轮收尾修复：

- SSE broker 在任务结束时释放广播通道；历史任务只做仓库回放、不再分配通道，消除每个任务常驻一个 512 槽环形缓冲的内存增长。
- `SB_REQUEST_TIMEOUT_SECS` 从"只读取不生效"改为真正生效的单请求超时（504），并豁免 SSE 长连接。
- `request_id` 的 task-local 作用域覆盖整个请求，访问日志与超时告警可关联。
- 传输层错误（400 `BAD_REQUEST`）与业务校验（422 `VALIDATION`）分离，附带 `details[].field`；令牌有效但账号变更返回 403。
- 清理全部 dead-code 警告（无用访问器、未接线的错误码与 trait 方法）。

补充边界验证：

| 请求 | 结果 |
| --- | --- |
| 畸形 JSON `{bad` | `400 BAD_REQUEST` + `details[0].field=body` |
| 空请求体 | `400 BAD_REQUEST` |
| `?limit=12abc` | `422 VALIDATION`（严格整数解析） |
| 1.2 MiB 请求体 | `413 PAYLOAD_TOO_LARGE` |

复现方式：

```bash
./scripts/build.sh
SB_MODE=mock ./target/release/singbox-manager-rs &
bash scripts/smoke.sh
```

### 新增功能巡检（`scripts/ui-audit-new-features.mjs`）

针对本轮新增的三个界面做定点巡检：策略页 DNS 标签（服务器表 + 域名分流规则表）、节点导入弹窗（粘贴 / URL / 格式 / Tag 前缀）、设置页透明代理标签（应用规则后的策略路由徽章）。

```bash
SB_MODE=mock SB_DATA_DIR=./data-smoke ./target/release/singbox-manager-rs &
node scripts/ui-audit-new-features.mjs   # 截图输出到 .ui-audit/
```

巡检项：DNS 两张表的表头与行数、导入弹窗的输入项清单、策略路由徽章是否出现、页面是否横向溢出、以及 `Runtime.exceptionThrown` / `console.error` 收集。

本轮据此修掉的界面与接口问题：

| 问题 | 修复 |
| --- | --- |
| `ConfigView` 自行拼时间字符串（残留纳秒与 UTC 偏移），与其它页面不一致 | 统一走 `@/api/format` 的 `fmtDateTime`；删掉 `PolicyView` / `TasksView` 里只做转发的包装函数 |
| `POST /policy/dns/rules` 返回整份策略文档，调用方拿不到新建规则的 id | 改为 `{ rule, policy }`，`PUT` 同步；前端类型 `DnsRule` 一致 |
| `POST /firewall/apply` 的 `inbound` 是字符串，`/firewall/plan` 的 `inbound` 是对象，同名字段两种形状 | 统一为 `{ present, port, tag, note }`，前端用 `note` 写日志 |
| mock 模式下 `status.active` 恒为 false：mock 执行器把规则写进 `data/mockfs/<path>` 沙箱，而状态检查的是真实路径 | 状态与 `stop` 都走沙箱路径映射，apply → 生效 → stop → 失效 的状态翻转正确 |
| 关闭透明代理时，面板会把自己「接管」的用户入站一并删掉 | 入站增加 `managed` 标记：`ensure_transparent_inbound` 接管时打标，`remove_managed_inbound` 只删带标记的 |
| `managed` 标记可能泄漏进 `config.json` | 该字段 `skip_serializing_if = "is_false"`，且不进 `extra`，编译产物不含它（有单测守卫） |

### 界面设计规范（本轮 UI 优化）

界面按「设计令牌 → 组件 → 页面」三层收敛，改动集中在 `client/src/styles.css`、`client/src/components/icons.ts`、`Icon.vue`。

**图标**：导航与操作按钮原先用文本字符（`◉ ⇄ ⤳ ☰ ⌘ ⚙`），在不同平台字形不一致、语义像装饰。现改为内联 SVG（Lucide 几何，`components/icons.ts` + `Icon.vue`），`stroke="currentColor"` 随字号与颜色，装饰性图标 `aria-hidden`，图标按钮必须自带 `aria-label`。

**对比度**（全部按 WCAG AA 4.5:1 实测，而非估计）：

| 令牌 | 旧值 | 白底对比度 | 新值 | 新对比度 |
| --- | --- | --- | --- | --- |
| `--faint` | `#9aa4b2` | 2.5:1 ✗ | `#6b7487` | 4.7:1 ✓ |
| `--accent`（文字） | `#22a06b` | 3.3:1 ✗ | `#0f7a52` | 5.4:1 ✓ |
| `--warn` | `#d98a1c` | 2.8:1 ✗ | `#8a5a0a` | 5.9:1 ✓ |
| `--danger` | `#dc5b5b` | 3.7:1 ✗ | `#b3271e` | 6.5:1 ✓ |
| `.mock-badge` | `#b97a12` | 3.4:1 ✗ | `#8a5a0a` / `#eceff4` 底 | 5.1:1 ✓ |

`--accent` 同时用于主按钮填充（白字 5.4:1 通过）；`--accent-line`（`#2f9e6b`，3.4:1）专用于输入框聚焦边框——直接用 `--accent` 会让聚焦态看起来像一圈黑框。

**交互与动效**：新增全局 `:focus-visible` 描边（原先 2px/13% 透明度的环在白底几乎不可见）、`prefers-reduced-motion` 降级、图标按钮统一 30×30 命中区。

**布局**：

- **顶部导航**：原先 226px 左侧栏改为单条顶部横栏（品牌 + 六个导航项 + 状态/用户），内容区获得全宽；窄屏时导航条自身横向滚动，不挤压页面。登录页去掉账号输入框，只留密码（服务端把 `SB_ADMIN_USER` 作为默认用户名）。
- **品牌标识**：`components/BrandMark.vue` 是单色 `currentColor` 线框立方体，三个面用 24/10/16% 透明度区分，1.6px 描边；没有渐变底板、没有发光。旁边字标 `SING-BOX`（CSS `text-transform: uppercase`，字距 .1em）；≤700px 隐藏文字只留图形。同一图形导出为 `client/public/favicon.svg` 作标签页图标。
- **自动刷新开关**：原生 `checkbox` 换成 `components/ToggleSwitch.vue`（32×18 胶囊，品牌绿），真实 input 仍保留但视觉隐藏，键盘 Space 与 `:focus-visible` 焦点环可用；与「刷新」按钮同组（`.page-actions`），实测两者中心线一致（124.8px）。
- **代理页节点卡片**：表格改成卡片网格，每张显示 Tag、协议、延迟数值与四档延迟条（很快 / 良好 / 一般 / 较慢），卡片自带「测速」。网格用 flex 换行（`flex: 1 1 200px`，`max-width: 400px`）而不是 `auto-fit`：`auto-fit` 的重复次数按轨道的 **max** 算，给了上限后 1100px 窗口会掉到 2 列；不给上限则单个节点被拉成 1350px 宽、四段条每段 328px，信号格语义全失。测速地址单独一条 `testbar`，改动写入 `localStorage.sb.delayUrl`，一键测速串行执行（并行探测会污染延迟读数）。
- **信息架构（最新）**：「代理」导航项已删除，原代理页并入「规则 → 节点」：上方是内核运行态（节点卡片、测速、策略组当前选择），下方是策略文件（订阅、添加表单、节点表格）。这样「为什么我加的节点没出现在运行列表」这个问题，答案就在同一屏的下面几段。`/proxies` 保留 301 到 `/policy?tab=nodes`，旧链接不会 404。概览页的安装 / 启停 / 重启按钮迁到「设置 → 内核与 Geo」，概览页只留一个「服务操作」入口。
- **节点添加后的可见性**：卡片网格现在同时渲染内核运行节点与「已写入策略但还没应用」的节点，后者用虚线框 + `待应用` 标记，且不显示测速按钮（内核还没有这个节点）。原来加入节点只能去页面底部的表格找，常被认为「没加上」。工具栏新增「全部 / 运行中 / 待应用」三档筛选与来源筛选；策略里的 `node.source` 是订阅 id，UI 用订阅列表映射成名称（如 `演示机场`），不再把 `sub_xxxx` 直接显示给用户。添加成功后表单内保留一个可关闭的就地确认，点「查看节点」会滚动并高亮到对应卡片。
- **订阅添加后的可见性**：订阅表格增加启用状态、格式标记、地址复制和「N 个」节点跳转（跳到卡片网格并按该订阅筛选）。表单增加启用开关与字段级校验；通过表单新建订阅后会立即拉取一次，把解析出的节点变成「待应用」卡片，并在表单下方显示新增 / 更新数量；拉取失败时订阅仍保留并显示原因，而不是静默留下一个空订阅。原表格上的「导入节点 / 新增节点」改名为「高级：批量导入 / 高级：JSON 新增」，与上面的日常表单区分开。
- **规则一键添加**（`components/RuleQuickAdd.vue`）：路由规则页顶部放「快速添加」面板，两类卡片点一下即写入一条规则——① 四个常用模板（私有网络直连、国内域名直连、国内 IP 直连、本地回环直连）；② 已安装的分类 `.srs` 规则集（从 `/api/v1/geo` 的 `rule_sets` 读取，生成 `rule_set: [tag]`）。每张卡直接显示将要写入的条件片段与目标下拉，点之前就知道结果。三个关键约束：目标只列节点 / 策略组 + `direct`（规则目标会做引用完整性校验，指向不存在的 outbound 会被服务端拒绝）；同名规则按钮变「已添加」并禁用，重复点击不产生重复项；select 用 `:value` + `@change` 而非 `v-model`，否则初始值 `undefined` 会让下拉框显示空白。
- **下载加速**：`src/download.rs` 只改写 GitHub 下载域名（release / raw / objects），`api.github.com` 保持直连；配置落盘 `data/download.json`，进程级生效，内核升级与 Geo 安装共用。预设三个公共镜像，自定义前缀必须是 http(s)；非法值返回 422。
- 概览页 6 张指标卡合并为一条 `kpi-strip`（分隔线代替 6 个阴影盒子），4 个 sparkline 高度 72→52。
- 延迟卡改为中性字母块 + 数值按档位着色（颜色表达「快慢」而不是品牌），并加 `aria-label` 播报档位。
- 拦截域名排行加行内数据条（背景填充），量级无需逐行读数字。
- 日志页与防火墙页的 `split` / `grid` 加 `.top` 修饰，短面板不再被拉伸成大片空白；空状态改为图标 + 说明。
- 柱状图时间标签只保留首尾：12 个桶在 ~330px 面板里每列仅 27px，而时间戳需 ~45px。
- **响应式**：≤900px 精简顶栏次要元素、导航条自身横向滚动；≤700px 表单单列、隐藏次要标签。历史 bug：`.shell` 的 `min-height: 100vh` 配合单列网格默认 `align-content: stretch` 会把导航行撑到 330px 并垂直居中，页面顶部出现大片空白（现为 flex 布局，已消除）。
- **密集表格**：手机宽度下 7% 的列宽只有 24px，比表头文字还窄，8 列表格会把 `tcp` 截成 `t`、`reject` 截成 `rej`。按列数给表格设最小宽度（5/7/8 列分别 560/660/740px），让 `.table-wrap` 横向滚动，并在 ≤700px 显示滑动提示；1024px 及以上仍完整显示，不触发滚动。

**端口放行改为标签编辑器**：`额外放行端口` 原先是逗号分隔的文本框，`Number()` 失败的值被 `filter` 静默丢弃（输入 `7890;8080` 会得到空列表且无任何提示）。现改为 chip 编辑器：回车/逗号/分号确认、支持整段粘贴拆分、重复端口去重、非法值就地报错（`已忽略无效端口：99999`）、空输入时退格删除视觉上最后一个 chip、点击空白处聚焦输入框。

**表单控件统一**：全部 `<select>` 与文本框共用一条规则——单行控件一律 `height: 36px; line-height: 20px`，原生下拉箭头换成 12px 描边 chevron（`appearance: none`，`padding-right: 34px`，距右 12px），并补上 hover 边框、disabled 底色与 `option` / `option:checked` 配色（默认打开列表会闪系统蓝）。四个具体坑：

- **基础选择器不能依赖 `type` 属性**。`<input v-model="x">` 不写 `type` 时 DOM 里没有 `type` 属性，`input[type="text"]` 匹配不到，字段退回原生方角盒子（12 个字段中招）。改为 `input:where(:not([type="checkbox"]):not([type="radio"])…)` 后无差别覆盖，`:where()` 保持低特异性以便类选择器覆盖。`scripts/ui-audit-controls.mjs` 专门守这条。
- 原生 `select` 自带行盒，只给 `padding: 8px 12px` 会比同排输入框矮 2px，标签行看起来参差；现在两者同高，实测 `getBoundingClientRect().height` 全部 36。
- `.node-sort` 曾用 `background` 简写，把 `select` 的 `background-image` 整条抹掉，下拉框**没有箭头**；改为 `background-color`。
- 全局 `select { width: 100% }` 会让 `.node-sort` 占满整条 flex 行，排序框被挤到搜索框下一行并拉成整宽；`.node-sort` 补 `flex: none; width: auto`。
- 反过来，把 36px 加进全局规则后，`.node-search input`（外层 36px 盒子自己画边框）和 `.port-editor input.port-input`（chip 编辑器，`min-height: 40px`）会被撑出容器；两者显式压回 20px 行高。

**登录页提示不再硬编码密码**：原先固定写「默认密码 password，可通过 SB_ADMIN_PASSWORD 修改」。一旦用环境变量改过密码，这行提示就是错的，而且没有任何代码能发现——UI 在向用户承诺一个它无法验证的值。现在 `DEFAULT_ADMIN_PASSWORD` 收敛到 `config.rs` 一处，`Config::uses_default_password()` 同时供 real 模式启动守卫、启动警告和登录失败提示使用：只有仍在使用默认密码时，401 才附带「当前仍在使用开发默认密码 password」；改过密码后只返回「密码错误」。登录页静态文案改为中性的两行（`密码由 SB_ADMIN_PASSWORD 决定` / `未设置时使用开发默认密码`），具体值只在真的输错时才出现。`smoke.sh` 增加反向断言：`PASSWORD` 不是默认值时，错误响应里不允许出现 `password`。

**编辑弹窗的三处功能性缺陷**（都是「点了保存没反应」级别，此前两套测试各漏一半：`ui-flow-test` 只验证芯片高亮，`verify-add-all.py` 只打 API，中间那一层没人测）：

1. **必填 `tags` 字段永远判空**。`submit()` 先校验 `draft`、后把 `texts` 缓冲写回 `out`，而 `members` 的值只存在于 `texts`，`draft.members` 还是弹窗打开时的 `[]`——`String([]) === ''` 于是直接报「请填写「成员 Outbound」」并 return，用户点多少个芯片都没用，**新增策略组根本存不进去**。改为先归一化（tags / json / conditions 先写进 `out`）再统一校验；空值判断区分数组（`length === 0`）与标量（`trim() === ''`）。数字转换挪到校验之后，否则 `Number('') === 0` 会让必填数字项蒙混过关。
2. **DNS 规则保存打到不存在的路由**。`submitEditor` 用 `modal.kind` 拼路径，`dnsrules` 拼出 `/api/v1/policy/dnsrules`，而实际是 `/api/v1/policy/dns/rules`，每次保存都 404。改为 `EDITOR_ENDPOINTS` 映射表，未知 kind 直接报错而不是发出一个必然失败的请求。
3. **DNS 规则保存后整页崩**。创建/更新 DNS 规则返回 `{ rule, policy }`（要回传生成的 id），其他实体返回裸 `PolicyConfig`；`policy.value = res` 把包装体当成策略对象，`policy.nodes` 全是 `undefined`，下一次渲染读 `.length` 抛 `TypeError`。改为解包 `'policy' in body ? body.policy : body`。

顺带两处体验修正：编辑弹窗的每个字段补上 `id` 与 `label[for]`（原先屏幕阅读器念不出字段名，自动化测试只能按位置猜）；移除某个成员时，若「默认成员」正指向它则自动清空，否则用户会收到「默认成员必须是成员里的成员」却找不到可操作的地方。

`scripts/ui-form-save.mjs` 专门补上这一层：打开每个「新增」弹窗，按标签/芯片填值，点真实「保存」按钮，再回读 `/api/v1/policy` 断言字段落盘；同时覆盖「编辑 → 回填 → 改动 → 再保存」和「必填为空必须被拦住」。

**策略组与路由规则的表达修正**：截图里「反转条件」下面也写着「启用」，因为 `checkbox` 的说明文字硬编码成了「启用」。`FormField` 新增 `checkboxLabel`，反转条件现在写「条件不满足时才命中」，并附一句「把整条规则的匹配结果取反。只有想写『除了这些之外都走 X』时才需要」。同时 `FormField` 新增 `showWhen`，让字段跟随另一个字段的值显隐——selector 不再显示「测速 URL / 测速间隔」，urltest 不再显示「默认成员」；被隐藏的字段会从 payload 里删除，所以「先按 urltest 填了 URL 再切回 selector」不会把 `url` 偷偷带进去（`ui-form-save.mjs` 专门断言这条）。条件编辑区补了空状态提示，说明改为「同时满足全部条件才命中（AND）；同一个条件里多个值用逗号分隔（OR）」；列表里「默认」列对未显式指定的组显示 `↳ 首个成员`，「反转」列从「是/—」改为带颜色的 `反转` 徽标（DNS 规则表没有独立列，徽标放在条件摘要前）。

**出口归属：为什么单独起内核，而不是借当前内核**：Clash API 的 `/delay` 只回答毫秒，拿不到出口 IP——要知道「这个节点实际从哪个国家出去」，必须让请求真的从它发出去。三种做法里，改运行中内核的 selector 再探测最快，但探测期间会把用户正在用的节点切走，一次误操作就是断流；只做模拟数据则永远验不了真实性。所以选第三条：为每个待探测节点起一个一次性内核（临时配置里只有一个 outbound、一个本地 SOCKS 入站，`route.final` 指向该节点），请求 `ipwho.is` 拿归属，然后杀掉进程、删掉临时目录。代价是每个节点多几百毫秒，真实模式下探测请求之间还留了 1.2s 间隔（免费归属服务有频率限制），换来的是探测完全不碰正在使用的连接。`node_outbound()` 因此从编译流程里抽了出来，探测和正式配置共用同一段代码——否则探测可能按不同的参数拨号，量到的是另一个服务器。

**归属缓存什么时候作废**：`node.exit` 描述的是「上一次拨的那个地址从哪出去」。改名字不该让归属消失（还是同一台机器），但换服务器、换端口、换协议、换传输参数都必须清掉——`exit_still_valid()` 逐个比对 `server` / `server_port` / `kind` / `extra`，只有四者全等才保留缓存。这条不只是省一次探测：后续的地区锁要靠 `exit.country_code` 挑节点，一个过期的国家码会让「只在 US 里切」的组选到 SG 的机器。订阅刷新走的是指纹匹配（`kind|server|port|凭证`），匹配上说明拨号目标没变，缓存自然保留；地址变了则旧节点被 prune、新节点以 `exit: None` 入库，同样不会留下过期答案。`ui-form-save.mjs` 直接断言了「改服务器 → 缓存清空 → 界面不再显示旧地区码」这条链路。

**重命名不再被引用完整性挡住**：改节点名原本会 422——`group "proxy" references unknown outbound "node-a"`。校验本身是对的（组里确实还指着旧名字），但用户没有合理的绕法：必须先把节点从每个组里删掉、改名、再加回去，还得记得原来的位置。现在 `rename_references()` 在改名时把 `groups.members`、`groups.default`、`rules.outbound`、`dns.servers.detour`、`settings.default_outbound` 里的旧 tag 一并改写，策略组改名同理。单测 `rename_carries_every_reference_to_the_new_tag` 逐字段断言这五处都跟上了。

**测试脚本自己会把磁盘写满**：`ui-audit*` / `ui-flow-test` / `ui-form-save` / `simulate-run` / `measure-table` 每个都起一个独立 Chrome profile（约 57 MB），但只有 `ui-audit.mjs` 收尾时删了。累计 171 个目录、4.6 GB 之后系统盘被占满，`cargo build` 报 `os error 112`（磁盘空间不足），连 `Remove-Item` 都因无法移入回收站而失败——清理本身需要空间。

修的时候踩了两个坑。一是**删的顺序错了**：`chrome.kill()` 只终止 launcher，真正的浏览器进程还活着，先 kill 再删等于删了它立刻重建；必须先用 CDP 的 `Browser.close` 让它自己退出，再等调试端口不再响应，最后才删。二是**进程退出后仍会短暂重建目录**，所以单靠收尾删除必然漏一两个。最终每个脚本两段式：开头扫掉上一轮遗留的 `.*-profile-*`（脚本是串行跑的，非本轮的一律视为陈旧），结尾按「CDP 关闭 → 等端口静默 → 重试删除」收尾。现在连跑全套后目录数为 0。

**探测不能占用备份窗口**：`persist()` 每次写盘都复制一份 `policy-*.json` 到 `data/policy-backups/`，只保留最新 20 份。探测结果也走 `mutate()` 写盘，于是每探测一轮就挤掉一条历史——一天之后，备份窗口里全是「某次探测把 exit 写进去了」，用户真改坏配置时反而无点可回。所以拆出 `mutate_unbacked()`（`persist_inner(cfg, backup=false)`）：校验与原子写入照旧，只是不拍快照。归属是派生数据，重新探测一次就能重建，没有回滚价值。验证方式是比对探测前后 `policy-backups/` 的文件名集合是否完全一致。
