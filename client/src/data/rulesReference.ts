/**
 * sing-box 规则参考数据（离线整理自官方文档）：
 * - https://sing-box.sagernet.org/configuration/route/rule/
 * - https://sing-box.sagernet.org/configuration/route/rule_action/
 * - https://sing-box.sagernet.org/configuration/route/rule_set/
 * - https://sing-box.sagernet.org/configuration/route/rule_set/headless_rule/
 * - https://sing-box.sagernet.org/configuration/dns/rule/
 * - https://sing-box.sagernet.org/configuration/dns/rule_action/
 *
 * 版本以面板编译目标 sing-box 1.12.x 为准，同时标注 1.10–1.15 的字段变更。
 */

export interface RefRow {
  /** 中文名 / 说明标题 */
  name: string
  /** sing-box 字段名或写法 */
  field: string
  /** 取值形式 */
  value: string
  /** 说明 */
  desc: string
  /** 版本 / 平台备注 */
  note?: string
}

export interface RefGroup {
  title: string
  desc?: string
  rows: RefRow[]
}

export interface RefCode {
  title: string
  body: string
}

export interface RefDefaultItem {
  /** 配置项名称 */
  label: string
  /** 默认取值 */
  value: string
  /** 补充说明 */
  hint?: string
  /** 徽标文字，如「默认」「开启」「关闭」「手动」 */
  badge: string
  tone?: 'default' | 'on' | 'off'
}

export interface RefSection {
  key: string
  label: string
  intro?: string
  /** 默认规则 / 默认样式卡片（仅「默认规则」标签使用） */
  defaults?: RefDefaultItem[]
  groups: RefGroup[]
  notes?: string[]
  code?: RefCode[]
}

export const RULE_REFERENCE: RefSection[] = [
  {
    key: 'default',
    label: '默认规则',
    intro:
      '面板首次启动后的默认策略与默认样式。下面每一项都可以在「规则与设置」或「系统设置」中修改，修改后点击「保存并应用」生效。',
    defaults: [
      { label: '分流模式', value: '规则模式', badge: '默认', tone: 'default', hint: '大陆域名 / IP 直连、广告拦截，其余走默认出站（默认直连 DIRECT）；每条规则都可改走指定节点或节点组' },
      { label: '节点组', value: '全球加速（proxy）+ 自动选择（Fallback）', badge: '默认', tone: 'default', hint: 'proxy 为手动选择组；Fallback 用 http://cp.cloudflare.com/generate_204 延迟自动选最快节点；节点可拖入节点组' },
      { label: '局域网 / 私有地址', value: '直连（DIRECT）', badge: '开启', tone: 'on', hint: 'ip_is_private → direct，可在内置规则里改走指定节点或节点组' },
      { label: '广告拦截', value: '拦截（REJECT）', badge: '开启', tone: 'on', hint: 'geosite-category-ads-all → reject（block），可改走指定节点或节点组' },
      { label: 'IPv6 解析', value: '关闭（IPv4 优先）', badge: '关闭', tone: 'off', hint: 'dns.strategy = prefer_ipv4，避免 IPv4-only 主机拨 AAAA 失败' },
      { label: '流量嗅探', value: '开启', badge: '开启', tone: 'on', hint: '自动插入 action: sniff 规则识别域名' },
      { label: '自定义规则', value: '无', badge: '默认', tone: 'default', hint: '自定义规则排在内置规则之前，命中即停' },
      { label: '默认规则集', value: 'Loyalsoldier 4 个（proxy / icloud / gfw / telegramcidr）', badge: '默认', tone: 'default', hint: '默认添加到「规则集与在线更新」的自定义规则集列表并启用；删除后可用表单重新添加，首次使用需在线下载并自动转换为 sing-box 规则集' },
      { label: '自定义规则集', value: '最多 24 个', badge: '默认', tone: 'default', hint: '下载到 Geo 目录后以 local 规则集注入' },
      { label: '在线更新', value: '仅手动', badge: '手动', tone: 'default', hint: '定时更新默认关闭，可设为每 6 / 12 / 24 / 72 / 168 小时' },
      { label: '代理入站', value: 'mixed 127.0.0.1:7890', badge: '默认', tone: 'default', hint: '可在「系统设置 → 基础设置」修改监听地址与端口' },
      { label: '透明代理', value: '关闭', badge: '关闭', tone: 'off', hint: 'TUN / TPROXY / 重定向在「系统设置」按需开启' },
      { label: '国内 DNS', value: '223.5.5.5（UDP 直连）', badge: '默认', tone: 'default', hint: 'local，可改为 127.0.0.1:5353 等本机 DNS' },
      { label: '国外 DNS', value: 'https://1.1.1.1（经代理）', badge: '默认', tone: 'default', hint: 'remote，detour = proxy' },
      { label: '备用 / 兜底 DNS', value: '223.5.5.5', badge: '默认', tone: 'default', hint: '国内 DNS 连续失败时由后台守卫自动切换' },
    ],
    groups: [
      {
        title: '默认规则集（内置，首次使用需在线下载）',
        desc: '内置规则集随分流模式、开关与 DNS 分流按需引用；已安装时以本地 .srs 注入，未安装时编译期回退为远程定义。',
        rows: [
          { name: 'geosite-cn', field: 'geosite-cn.srs', value: '域名列表', desc: '大陆域名列表；DNS 分流始终引用它区分国内 / 国外域名，规则模式下默认直连（DIRECT），可在规则里改走指定节点或节点组。' },
          { name: 'geoip-cn', field: 'geoip-cn.srs', value: 'IP 列表', desc: '大陆 IP 段；规则模式下默认直连（DIRECT），可在规则里改走指定节点或节点组。' },
          { name: 'geosite-category-ads-all', field: 'geosite-category-ads-all.srs', value: '广告域名', desc: '开启「广告拦截」时引用，默认 REJECT（action: reject），也可改走指定节点或节点组。' },
        ],
      },
      {
        title: '默认预设规则集（Loyalsoldier Surge 规则集，下载后自动转换）',
        desc: '首次启动自动添加到自定义规则集列表并启用；在线更新时下载原始 .txt 并转换为 sing-box 源规则集（.json），删除后可在「规则集与在线更新」里用表单重新添加（标签如 loyalsoldier-proxy，格式选 Surge 自动转换）。',
        rows: [
          { name: 'loyalsoldier-proxy', field: 'proxy.txt', value: '代理域名列表', desc: 'Loyalsoldier 代理域名列表（DOMAIN / DOMAIN-SUFFIX 等），可在自定义规则里按「规则集标签」引用并指定出口。' },
          { name: 'loyalsoldier-icloud', field: 'icloud.txt', value: 'iCloud 域名列表', desc: 'iCloud 相关域名列表。' },
          { name: 'loyalsoldier-gfw', field: 'gfw.txt', value: 'GFWList 域名列表', desc: 'GFWList 域名列表。' },
          { name: 'loyalsoldier-telegram', field: 'telegramcidr.txt', value: 'Telegram 列表', desc: 'Telegram IP 段（IP-CIDR），转换为源规则集里的 ip_cidr。' },
        ],
      },
      {
        title: '默认值在哪里修改',
        rows: [
          { name: '分流模式 / 开关 / 自定义规则', field: '规则与设置 → 分流模式、内置规则、自定义规则', value: '保存并应用', desc: '修改后重新编译配置并重启内核；自定义规则与规则集标签引用也在这里维护。' },
          { name: '规则集与在线更新', field: '规则与设置 → 规则集与在线更新', value: '立即在线更新 / 定时更新', desc: '规则集内容变化时自动重新应用；定时更新间隔保存在面板偏好中。' },
          { name: 'DNS 分流', field: '规则与设置 → DNS 分流', value: '保存并应用 / 恢复默认', desc: '「恢复默认」只把 DNS 上游恢复为 223.5.5.5 与 https://1.1.1.1，不影响分流模式与规则集。' },
          { name: '监听端口 / 透明代理 / IPv6 开关', field: '系统设置 → 基础设置、透明代理', value: '保存', desc: '面板监听端口、代理入站监听地址与 IPv6 开关都在系统设置中维护。' },
        ],
      },
    ],
    notes: [
      '默认策略为「规则模式」：局域网直连 → 广告拦截（REJECT）→ 大陆域名直连 → 大陆 IP 直连，其余流量由 route.final 决定（默认直连 DIRECT，可改选节点或节点组）。',
      '其余标签页是 sing-box 官方文档整理出来的字段速查，用于编写自定义规则与自定义规则集时对照。',
    ],
  },
  {
    key: 'builtin',
    label: '内置规则',
    intro:
      '面板不会让你手写整份 sing-box 配置，而是按「分流模式 + 开关 + 自定义规则 + DNS 分流」生成 route.rules / dns.rules。下面是每种选择实际编译出的规则与顺序。',
    groups: [
      {
        title: '三种分流模式',
        desc: '自定义规则永远排在最前；下表的「内置」规则按固定顺序追加在自定义规则之后。每条规则的出口都可以单独指定为 DIRECT / REJECT / 某个节点 / 某个节点组（proxy、Fallback 或自定义节点组）。',
        rows: [
          {
            name: '规则模式',
            field: 'rule',
            value: 'geosite-cn → DIRECT；geoip-cn → DIRECT；final = 默认出站（默认 direct）',
            desc: '按规则分流：大陆域名与大陆 IP 默认直连，广告默认 REJECT，其余流量走默认出站。每条内置规则与自定义规则都能改走指定节点或节点组。',
          },
          {
            name: '全局代理',
            field: 'global',
            value: '无条件规则 → 所选出口（默认 proxy）；final = 同一出口',
            desc: '所有流量走所选节点或节点组（默认「全球加速」proxy）；局域网直连与广告拦截规则仍单独生效，也可指定出口。',
          },
          {
            name: '直连模式',
            field: 'direct',
            value: '无条件规则 → direct；final = direct',
            desc: '不走代理，只保留局域网直连与广告拦截开关。',
          },
        ],
      },
      {
        title: '额外开关',
        rows: [
          {
            name: '局域网 / 私有地址直连',
            field: '{ "ip_is_private": true } → direct',
            value: '布尔条件',
            desc: '匹配私有 IP 与局域网地址（192.168.x.x、10.x.x.x、127.0.0.1、fc00::/7 等），不经过代理。',
            note: 'ip_is_private 自 1.8 起可用',
          },
          {
            name: '广告拦截',
            field: '{ "rule_set": ["geosite-category-ads-all"] } → reject',
            value: '规则集条件',
            desc: '命中广告域名列表的连接直接拒绝（编译为 action: reject），不消耗流量。',
            note: '需要 geosite-category-ads-all 规则集',
          },
        ],
      },
      {
        title: '编译后的规则顺序（从上到下匹配，命中即停）',
        rows: [
          {
            name: '1. 嗅探 + DNS 劫持',
            field: 'action: sniff / action: hijack-dns',
            value: '内核级前置规则',
            desc: '开启「流量嗅探」时自动插入 sniff 规则识别域名；随后劫持发往 53 端口的 DNS 请求交给 dns 模块（local 为 local 类型或私有地址时跳过劫持）。',
          },
          {
            name: '2. 自定义规则',
            field: '按界面列表顺序',
            value: 'conditions → 任意节点 / 节点组 / DIRECT / REJECT',
            desc: '每条自定义规则生成一条独立 route 规则；出口映射为 outbound: <节点或节点组 tag>、direct，或 action: reject（block）。',
          },
          {
            name: '3. 保留的已有规则',
            field: 'others',
            value: '原样保留',
            desc: '简单编辑器不认识的规则（如含逻辑组合、invert 或多条件）保留在原位置，不丢失。',
          },
          {
            name: '4. 内置规则',
            field: '局域网直连 → 广告拦截 → 分流模式规则',
            value: '按开关与模式生成',
            desc: '内置规则统一带「内置·」前缀，便于在策略文档中识别。',
          },
          {
            name: '5. 兜底 final',
            field: 'route.final',
            value: '默认出站 / direct',
            desc: '规则模式与全局代理为所选默认出站（默认 proxy 节点组）；直连模式为 direct。',
          },
        ],
      },
      {
        title: '规则集自动补齐与自定义规则集',
        rows: [
          {
            name: '已安装内置规则集',
            field: 'route.rule_set[] → { type: "local", format: "binary", path: "…/geosite-cn.srs" }',
            value: '本地 .srs 文件',
            desc: '在「规则与设置」或「更新规则集」下载到 Geo 目录后，以本地 binary 规则集注入配置，重启后无需联网。',
          },
          {
            name: '未安装但被引用',
            field: 'route.rule_set[] → { type: "remote", format: "binary", url: "…/rule-set/<tag>.srs" }',
            value: '远程回退定义',
            desc: '规则引用了 geosite-* / geoip-* 但文件不存在时，编译期自动补 remote 定义（SagerNet/sing-geosite、sing-geoip 的 rule-set 分支），避免 sing-box 因 rule-set not found 启动失败。',
          },
          {
            name: '自定义规则集',
            field: 'route.rule_set[] → { type: "local", format: "binary" | "source", path: "…/<tag>.srs | .json" }',
            value: '自定义地址下载',
            desc: '在「规则集与在线更新」添加 URL 并在线更新后，启用的规则集以 local 定义注入；自定义规则里选择「规则集标签」即可引用该 tag。',
          },
        ],
      },
      {
        title: 'DNS 分流（始终生效）',
        rows: [
          {
            name: '国内域名',
            field: '{ "rule_set": ["geosite-cn"] } → server: local',
            value: '直连国内 DNS 组',
            desc: '匹配 geosite-cn 的域名由 local（及 local-2…5 备用）解析；默认 223.5.5.5，可改成 127.0.0.1:5353 等本机 OxiDNS / mosdns。',
          },
          {
            name: '其余域名',
            field: '{ "rule_set": ["geosite-cn"], "invert": true } → server: remote',
            value: '经代理的国外 DNS 组',
            desc: '不匹配 geosite-cn 的域名由 remote（及 remote-2…5 备用）解析，出站经 proxy 代理组，默认 https://1.1.1.1。',
          },
          {
            name: '兜底解析器',
            field: 'dns.final = local；route.default_domain_resolver',
            value: 'local / default',
            desc: '国内 DNS 连续失败时由后台守卫切换到 default 备用 DNS；IPv4 优先模式下解析器强制 ipv4_only，避免 IPv4-only 主机拨 AAAA 报 network is unreachable。',
          },
        ],
      },
    ],
    notes: [
      '规则顺序即匹配优先级：自定义规则命中后不再继续匹配内置规则。',
      '修改分流模式、开关或自定义规则后点击「保存并应用」，会重新编译配置并重启内核。',
    ],
  },
  {
    key: 'conditions',
    label: '路由条件',
    intro:
      'sing-box route rule 的匹配条件字段。同一规则内不同类别字段之间为 AND；同一类别多个值为 OR；多个 rule_set 之间为 OR。',
    groups: [
      {
        title: '域名匹配',
        rows: [
          { name: '完整域名', field: 'domain', value: '字符串数组', desc: '精确匹配域名，如 ["www.example.com"]' },
          { name: '域名后缀', field: 'domain_suffix', value: '字符串数组', desc: '匹配域名及其子域，如 ["example.com"] 命中 example.com 与 a.example.com' },
          { name: '域名关键字', field: 'domain_keyword', value: '字符串数组', desc: '域名中包含该子串即命中，如 ["google"]' },
          { name: '域名正则', field: 'domain_regex', value: 'RE2 正则数组', desc: '用正则匹配域名，如 ["^ads?\\\\."]' },
        ],
      },
      {
        title: 'IP 与端口',
        rows: [
          { name: '目标 IP 段', field: 'ip_cidr', value: 'CIDR 数组', desc: '匹配目标地址，如 ["10.0.0.0/8", "1.2.3.4"]' },
          { name: '目标为私有地址', field: 'ip_is_private', value: '布尔', desc: '匹配私有 / 局域网目标地址（1.8+）' },
          { name: '来源 IP 段', field: 'source_ip_cidr', value: 'CIDR 数组', desc: '匹配发起连接的客户端地址' },
          { name: '来源为私有地址', field: 'source_ip_is_private', value: '布尔', desc: '匹配局域网客户端（1.8+）' },
          { name: 'IP 版本', field: 'ip_version', value: '4 / 6', desc: '匹配目标 IP 版本' },
          { name: '目标端口', field: 'port', value: '数字 / 数组', desc: '匹配单个或若干目标端口，如 443 或 [80, 443]' },
          { name: '目标端口范围', field: 'port_range', value: '字符串数组', desc: '格式 "1000:2000"、":3000"（0–3000）、"4000:"（4000 及以上）' },
          { name: '来源端口', field: 'source_port', value: '数字 / 数组', desc: '匹配客户端源端口' },
          { name: '来源端口范围', field: 'source_port_range', value: '字符串数组', desc: '格式同 port_range' },
        ],
      },
      {
        title: '协议、入站与网络',
        rows: [
          { name: '网络类型', field: 'network', value: 'tcp / udp / icmp 数组', desc: '匹配连接使用的传输层协议；icmp 自 1.13 起支持' },
          { name: '嗅探协议', field: 'protocol', value: '字符串数组', desc: '按嗅探识别出的应用协议匹配，如 http、tls、quic、dns、bittorrent、ssh、stun 等' },
          { name: '入站标签', field: 'inbound', value: '字符串数组', desc: '匹配来源入站 tag，如 ["mixed-in"]' },
          { name: '认证用户', field: 'auth_user', value: '字符串数组', desc: '匹配入站认证用户名' },
          { name: 'Clash 模式', field: 'clash_mode', value: '字符串数组', desc: '匹配 Clash API 的 mode（rule / global / direct）' },
          { name: '客户端', field: 'client', value: '字符串数组', desc: '匹配客户端标识（1.10+）' },
        ],
      },
      {
        title: '进程、用户与平台',
        rows: [
          { name: '进程名', field: 'process_name', value: '字符串数组', desc: '匹配进程名，如 ["curl"]' },
          { name: '进程路径', field: 'process_path', value: '字符串数组', desc: '匹配进程可执行文件完整路径' },
          { name: '进程路径正则', field: 'process_path_regex', value: '正则数组', desc: '正则匹配进程路径（1.10+，仅 Linux / Windows / macOS）' },
          { name: '包名', field: 'package_name', value: '字符串数组', desc: '匹配 Android 应用包名' },
          { name: '包名正则', field: 'package_name_regex', value: '正则数组', desc: 'Android 包名正则（1.14+）' },
          { name: '用户', field: 'user', value: '字符串数组', desc: '匹配进程所属用户（仅 Linux）' },
          { name: '用户 ID', field: 'user_id', value: '数字数组', desc: '匹配进程 UID（仅 Linux）' },
          { name: '网络类型（移动）', field: 'network_type', value: 'wifi / cellular / ethernet 等', desc: '图形客户端按当前网络类型匹配（1.11+）' },
          { name: '计费网络', field: 'network_is_expensive', value: '布尔', desc: '按计费网络状态匹配（1.11+ 图形客户端）' },
          { name: '受限网络', field: 'network_is_constrained', value: '布尔', desc: '按受限网络状态匹配（1.11+ 图形客户端）' },
          { name: 'Wi-Fi SSID', field: 'wifi_ssid', value: '字符串数组', desc: '按当前 Wi-Fi 名称匹配（图形客户端）' },
          { name: 'Wi-Fi BSSID', field: 'wifi_bssid', value: '字符串数组', desc: '按当前 Wi-Fi BSSID 匹配' },
          { name: '接口地址', field: 'interface_address', value: 'CIDR 数组', desc: '按出站接口地址匹配（1.13+）' },
          { name: '网络接口地址', field: 'network_interface_address', value: 'CIDR 数组', desc: '按网络接口地址匹配（1.13+）' },
          { name: '默认接口地址', field: 'default_interface_address', value: 'CIDR 数组', desc: '按默认路由接口地址匹配（1.13+）' },
          { name: '优先匹配来源', field: 'preferred_by', value: '字符串数组', desc: '由图形客户端指定优先级（1.13+）' },
          { name: '来源 MAC 地址', field: 'source_mac_address', value: '字符串数组', desc: '匹配客户端 MAC（1.14+，图形客户端 / 路由器）' },
          { name: '来源主机名', field: 'source_hostname', value: '字符串数组', desc: '匹配客户端主机名（1.14+）' },
          { name: '网关 MAC 地址', field: 'gateway_mac_address', value: '字符串数组', desc: '匹配网关 MAC（1.15+）' },
          { name: 'DNS 服务器地址', field: 'dns_server_address', value: '字符串数组', desc: '匹配 DNS 请求目标服务器地址（1.15+）' },
          { name: 'DNS 搜索域', field: 'dns_search_domain', value: '字符串数组', desc: '匹配 DNS 搜索域（1.15+）' },
        ],
      },
      {
        title: '规则集与逻辑组合',
        rows: [
          { name: '引用规则集', field: 'rule_set', value: '规则集 tag 数组', desc: '引用 route.rule_set 中定义的 tag，如 ["geosite-cn", "geoip-cn"]；多个 tag 之间为 OR（1.8+）' },
          { name: '来源 IP 匹配规则集', field: 'rule_set_ip_cidr_match_source', value: '布尔', desc: '让规则集内的 ip_cidr 匹配客户端来源地址而非目标地址（1.10+；旧拼写 rule_set_ipcidr_match_source 在 1.11 移除）' },
          { name: '反转匹配', field: 'invert', value: '布尔', desc: '把整条规则的匹配结果取反（GFW 模式的「非大陆域名」即依赖它）' },
          { name: '逻辑规则', field: 'type: "logical" / mode: "and" | "or" / rules: [...]', value: '嵌套规则数组', desc: '把多条子规则按 AND 或 OR 组合成一条规则，子规则可继续嵌套' },
        ],
      },
      {
        title: '已移除 / 已废弃字段（面板会自动兼容）',
        rows: [
          { name: 'geosite / geoip / source_geoip', field: 'geosite / geoip / source_geoip', value: '1.8 废弃，1.12 移除', desc: '面板编译时自动把旧字段改写为 rule_set 引用（如 geosite: ["cn"] → rule_set: ["geosite-cn"]），旧策略文件无需手工迁移。' },
          { name: 'outbound（规则内）', field: 'outbound', value: '1.11 起废弃', desc: '1.11 起规则必须写 action；本面板编译为 action: route + outbound，拦截编译为 action: reject。' },
        ],
      },
    ],
    notes: [
      'port_range 示例："1000:2000" 表示 1000–2000，":3000" 表示 0–3000，"4000:" 表示 4000 及以上，单独 "443" 等价于 port 443。',
      'process_* / package_* / user* 仅在对应平台可用（Linux / Windows / macOS / Android），路由器上的透明代理通常匹配不到进程信息。',
    ],
  },
  {
    key: 'actions',
    label: '规则动作',
    intro:
      'sing-box 1.11 起每条规则必须声明 action；final 动作会终止匹配并决定去向，non-final 动作只修改连接参数或触发额外处理，之后继续匹配后续规则。',
    groups: [
      {
        title: 'Final 动作（终止匹配）',
        rows: [
          { name: '路由到出站', field: 'action: "route"', value: 'outbound + route-options', desc: '把连接交给指定 outbound / 代理组。面板中「走代理」「直连」即编译为 route + outbound: proxy / direct。' },
          { name: '拒绝连接', field: 'action: "reject"', value: 'method / no_drop / icmp', desc: '拒绝连接。method 可取 default（有响应拒绝）、drop（直接丢弃）、reply（回复拒绝包）；no_drop 避免丢弃触发重试；1.13+ 支持 ICMP 拒绝方式。面板「拦截」即编译为 reject。' },
          { name: '劫持 DNS', field: 'action: "hijack-dns"', value: '无参数', desc: '把发往 DNS 端口的连接转交给内置 DNS 模块处理；面板在嗅探后自动生成。' },
          { name: '绕过', field: 'action: "bypass"', value: '1.13+', desc: '仅 Linux auto_redirect 场景可用，让流量绕过 TUN 直接放行。' },
        ],
      },
      {
        title: 'Non-final 动作（继续匹配）',
        rows: [
          { name: '路由参数覆盖', field: 'action: "route-options"', value: 'override_address / override_port / network_strategy / fallback_delay / udp_disable_domain_unmapping / udp_connect / udp_timeout / tls_fragment / tls_fragment_fallback_delay / tls_spoof / tls_spoof_method', desc: '只覆盖目标地址、端口、TLS 分片等参数，不决定最终出站；tls_record_fragment 在 1.15 废弃，改用 tls_fragment。' },
          { name: '协议嗅探', field: 'action: "sniff"', value: 'sniffer: [...] / timeout', desc: '对连接做 TLS SNI / HTTP Host 等嗅探，供后续 protocol、domain 条件使用；关闭「流量嗅探」时不生成。' },
          { name: '域名解析', field: 'action: "resolve"', value: 'server / strategy / disable_cache / disable_optimistic_cache / rewrite_ttl / timeout / client_subnet / route_only', desc: '在路由前把域名解析为 IP；route_only 自 1.15 起可用。' },
        ],
      },
    ],
    notes: [
      '1.11 之前用 outbound / block 出站的写法已废弃；本面板统一输出 action 形式，兼容 sing-box 1.11+（T4 为 1.12.4）。',
      'route-options 不终止匹配，后续规则仍会继续判断，可用来先改参数再决定出站。',
    ],
  },
  {
    key: 'ruleset',
    label: '规则集',
    intro:
      '规则集（route.rule_set）把大量域名 / IP 列表拆成独立文件或远程资源，规则里只写 tag 引用，配置更小、更新更方便。',
    groups: [
      {
        title: '规则集类型',
        rows: [
          { name: '本地规则集', field: 'type: "local"', value: 'tag / format / path', desc: '从本地文件加载；文件变更会自动重载。format 取 binary（.srs）或 source（.json），可省略由扩展名判断。本面板的内置与自定义规则集都以此形式注入。' },
          { name: '远程规则集', field: 'type: "remote"', value: 'tag / format / url / update_interval / initial_path / http_client', desc: '由内核自己下载并缓存；update_interval 为空默认 1d；initial_path 可指定初始文件（1.14+）；http_client 取代 1.14 起废弃的 download_detour。' },
          { name: '内联规则集', field: 'type: "inline"', value: 'tag / rules[]', desc: '直接写在配置里的 headless 规则数组（1.10+），适合少量规则复用。' },
        ],
      },
      {
        title: '格式与来源',
        rows: [
          { name: '二进制规则集', field: '.srs', value: 'SRS 魔数开头', desc: 'sing-box 编译后的二进制格式，体积小、加载快；SagerNet/sing-geosite 与 SagerNet/sing-geoip 的 rule-set 分支按 <kind>-<name>.srs 发布（如 geosite-cn.srs、geoip-cn.srs）。' },
          { name: '源文件规则集', field: '.json', value: '{ "version": 3, "rules": [...] }', desc: 'JSON 文本格式，便于自己维护；下载后校验必须包含 rules 数组。' },
          { name: '自定义规则集地址', field: '任意 http(s):// 地址', value: '.srs 或 .json', desc: '在「规则集与在线更新」添加：填写标签（如 my-ads）、地址、格式；在线更新时按配置的下载加速地址下载到 Geo 目录，启用后以 local 规则集注入。' },
        ],
      },
      {
        title: 'Headless Rule（规则集文件内可用的条件）',
        rows: [
          { name: '域名条件', field: 'domain / domain_suffix / domain_keyword / domain_regex', value: '字符串 / 正则数组', desc: '与路由规则的域名条件含义相同' },
          { name: 'IP 条件', field: 'ip_cidr / source_ip_cidr', value: 'CIDR 数组', desc: '匹配目标 / 来源地址' },
          { name: '端口条件', field: 'port / port_range / source_port / source_port_range', value: '数字或范围字符串', desc: '匹配目标 / 来源端口' },
          { name: '协议与网络', field: 'network / query_type / network_type / network_is_expensive / network_is_constrained', value: '见字段说明', desc: 'network 匹配 tcp/udp；query_type 匹配 DNS 查询类型（供 DNS 规则集使用）' },
          { name: '进程与平台', field: 'process_name / process_path / process_path_regex / package_name / package_name_regex', value: '字符串 / 正则数组', desc: 'package_name_regex 自 1.14 起可用' },
          { name: '接口与 Wi-Fi', field: 'network_interface_address / default_interface_address / wifi_ssid / wifi_bssid', value: 'CIDR / 字符串数组', desc: '按网络接口或 Wi-Fi 信息匹配' },
          { name: '逻辑与反转', field: 'invert / type: "logical" / mode / rules', value: '布尔 / and | or', desc: '规则集内同样支持 invert 与逻辑组合' },
        ],
      },
    ],
    notes: [
      'Headless Rule 只描述「匹配什么」，不能包含 inbound / action / outbound 等路由动作字段。',
      '本面板下载规则集时先写入临时文件并校验内容（.srs 检查 SRS 魔数，.json 检查 rules 数组），校验失败会尝试下一个镜像，全部失败不会覆盖旧文件。',
    ],
    code: [
      {
        title: '源文件规则集（.json）示例',
        body: `{
  "version": 3,
  "rules": [
    { "domain_suffix": ["ads.example.com", "tracker.example.net"] },
    { "ip_cidr": ["203.0.113.0/24"], "port": 443 },
    { "type": "logical", "mode": "and", "rules": [
      { "domain_keyword": ["cdn"] },
      { "domain_suffix": ["example.org"] }
    ] }
  ]
}`,
      },
      {
        title: '编译进配置后的规则集定义（route.rule_set）',
        body: `"rule_set": [
  { "type": "local", "tag": "geosite-cn", "format": "binary", "path": "/usr/local/share/sing-box/geosite-cn.srs" },
  { "type": "local", "tag": "my-ads", "format": "source", "path": "/usr/local/share/sing-box/my-ads.json" }
]`,
      },
    ],
  },
  {
    key: 'dns',
    label: 'DNS 规则',
    intro:
      'DNS 规则（dns.rules）决定一次域名查询交给哪个 DNS 服务器。本面板固定生成「geosite-cn → 国内 DNS」「其余 → 国外 DNS（经代理）」两条分流规则，并支持多个上游自动切换。',
    groups: [
      {
        title: '常用条件字段',
        rows: [
          { name: '域名条件', field: 'domain / domain_suffix / domain_keyword / domain_regex', value: '字符串 / 正则数组', desc: '按查询域名匹配' },
          { name: '规则集', field: 'rule_set', value: 'tag 数组', desc: '引用规则集，如 ["geosite-cn"]；面板 DNS 分流的国内 / 国外两条规则即基于它' },
          { name: '来源地址', field: 'source_ip_cidr / source_ip_is_private', value: 'CIDR / 布尔', desc: '按发起查询的客户端地址匹配' },
          { name: '目标地址', field: 'ip_cidr / ip_is_private / ip_accept_any', value: 'CIDR / 布尔', desc: '按解析目标地址过滤（1.14 起 ip_cidr/ip_is_private 标记为旧式地址过滤，ip_accept_any 自 1.12 可用）' },
          { name: '查询类型', field: 'query_type', value: 'A / AAAA / HTTPS / SVCB 等数组', desc: '按 DNS 记录类型匹配，如屏蔽 AAAA 查询' },
          { name: 'DNSSEC / ECS', field: 'query_dnssec / query_client_subnet', value: '布尔 / CIDR 数组', desc: '按 DO 位或 EDNS Client Subnet 匹配（1.14+）' },
          { name: '网络与协议', field: 'network / protocol / port / port_range / source_port / source_port_range', value: '见路由条件', desc: '匹配查询使用的传输协议与端口' },
          { name: '进程与用户', field: 'process_name / process_path / process_path_regex / package_name / package_name_regex / user / user_id', value: '见路由条件', desc: '按发起查询的进程 / 应用匹配' },
          { name: '入站与用户', field: 'inbound / auth_user / clash_mode / outbound', value: '字符串数组', desc: '按来源入站、认证用户、Clash 模式匹配；outbound 字段在 1.14 移除' },
          { name: '平台与接口', field: 'network_type / network_is_expensive / network_is_constrained / wifi_ssid / wifi_bssid / interface_address / network_interface_address / default_interface_address / source_mac_address / source_hostname / gateway_mac_address / preferred_by / dns_server_address / dns_search_domain', value: '见路由条件', desc: '与路由规则同名字段含义一致，版本要求相同（1.13–1.15）' },
          { name: '响应匹配', field: 'match_response / response_rcode / response_answer / response_ns / response_extra', value: '1.14+', desc: '按上游返回的响应内容再次匹配（如对返回 0.0.0.0 的结果再处理）' },
          { name: '逻辑与反转', field: 'invert / type: "logical" / mode / rules', value: '布尔 / and | or', desc: '与路由规则相同' },
        ],
      },
      {
        title: 'DNS 规则动作',
        rows: [
          { name: '交给指定服务器', field: 'action: "route"', value: 'server + disable_cache / rewrite_ttl / client_subnet', desc: '把查询路由到某个 DNS 服务器（1.11 起 action 必填）。面板生成的两条分流规则即 route → local / remote。' },
          { name: '继续评估后续规则', field: 'action: "evaluate"', value: '1.13+', desc: '匹配后继续评估后续 DNS 规则（不直接给出服务器）。' },
          { name: '直接应答', field: 'action: "respond"', value: '1.14+', desc: '不询问上游，直接构造响应（如屏蔽某类查询）。' },
          { name: '旧版策略', field: 'strategy', value: 'prefer_ipv4 / ipv4_only / prefer_ipv6 / ipv6_only', desc: '旧式字段；面板通过 dns.strategy 统一控制，关闭 IPv6 时输出 prefer_ipv4 并对解析器强制 ipv4_only。' },
        ],
      },
      {
        title: '版本移除项（旧配置会被自动迁移或忽略）',
        rows: [
          { name: 'geosite / geoip / source_geoip', field: 'dns.rules[].geosite 等', value: '1.12 移除', desc: '面板的 DNS 分流只使用 rule_set 写法，不生成已移除字段。' },
          { name: 'outbound', field: 'dns.rules[].outbound', value: '1.14 移除', desc: '新配置改用入站 / 规则集条件表达。' },
          { name: 'rule_set_ip_cidr_accept_empty', field: 'dns.rules[].rule_set_ip_cidr_accept_empty', value: '1.14 废弃', desc: '旧式规则集地址匹配选项。' },
        ],
      },
    ],
    notes: [
      'DNS 分流与路由分流相互独立：DNS 只决定域名由哪台服务器解析，最终连接走直连还是代理仍由路由规则决定。',
      '本机 OxiDNS / mosdns 监听 53 时，可把国内 DNS 第一项填为 127.0.0.1:5353；面板后台每 10 秒探测一次，连续失败会自动切到备用或 default。',
    ],
  },
  {
    key: 'versions',
    label: '版本变更',
    intro: 'sing-box 1.10 → 1.15 与规则相关的关键变更速查（面板编译目标 1.12.x，兼容 1.11+ 的 action 写法）。',
    groups: [
      {
        title: '按版本速查',
        rows: [
          { name: '1.8', field: 'rule_set / ip_is_private / source_ip_is_private', value: '新增', desc: '引入规则集引用与私有地址条件；geosite / geoip 字段标记废弃。' },
          { name: '1.10', field: 'inline rule-set / process_path_regex / client / rule_set_ip_cidr_match_source', value: '新增', desc: '内联规则集、进程路径正则、客户端条件与规则集来源地址匹配。' },
          { name: '1.11', field: 'action 必填 / outbound 废弃 / 独立动作', value: '破坏性变更', desc: '规则必须声明 action；sniff、resolve、hijack-dns、route-options 成为独立 non-final 动作；block 出站由 reject 动作取代。' },
          { name: '1.12', field: '移除 geosite / geoip / source_geoip', value: '破坏性变更', desc: '路由与 DNS 规则不再支持旧字段，必须改用 rule_set；面板编译时自动迁移旧条件。' },
          { name: '1.13', field: 'bypass / network(icmp) / evaluate / interface_address', value: '新增', desc: 'Linux auto_redirect 绕过、网络类型含 icmp、DNS evaluate 动作、接口地址条件。' },
          { name: '1.14', field: 'initial_path / http_client / query_dnssec / respond / package_name_regex', value: '新增与废弃', desc: '远程规则集用 http_client 取代 download_detour；DNS 支持 DNSSEC 条件与直接应答；rule_set_ip_cidr_accept_empty 废弃。' },
          { name: '1.15', field: 'tls_fragment / gateway_mac_address / dns_server_address / resolve.route_only', value: '新增与废弃', desc: 'tls_record_fragment 废弃改用 tls_fragment；新增网关 MAC、DNS 服务器地址 / 搜索域条件与 resolve 的 route_only。' },
        ],
      },
    ],
    notes: [
      '在 T4 上内核为 sing-box v1.12.4：上表中 1.13+ 的字段可以保存但不会被旧内核识别，建议只在升级内核后使用。',
      '规则参考内容整理自 sing-box 官方文档（Route Rule / Rule Action / Rule Set / Headless Rule / DNS Rule），仅作为配置参考，具体行为以所装内核版本为准。',
    ],
  },
]
