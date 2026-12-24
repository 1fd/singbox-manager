/**
 * Simplified (ssr-plus style) control plane.
 *
 * The panel exposes three pages — overview, nodes, rules — while the backend
 * keeps its structured policy model. Everything here translates between the
 * two: it derives the simple profile (routing mode, built-in rule toggles,
 * custom rules) from `policy.rules` / `settings.default_outbound`, and rebuilds
 * a clean policy document from that profile before saving.
 *
 * Whole-document `PUT /api/v1/policy` is used for every mutation so the proxy
 * group, node list and rules can never drift apart (no dangling references,
 * no multi-request ordering bugs).
 */
import { api } from './client'
import { getErrorMessage } from './errors'
import {
  geoApi,
  subscriptionApi,
  type GeoStatus,
  type Subscription,
  type SubscriptionInput,
} from './runtime'
import type {
  DnsRule,
  DnsServer,
  GlobalSettings,
  GroupItem,
  InboundItem,
  NodeItem,
  PolicyConfig,
  RuleItem,
  Task,
} from './types'

export const BUILTIN_NODE_TAGS = ['direct', 'block'] as const
const PROXY_GROUP = 'proxy'
const MAX_TAG_LEN = 63

/** DNS tags shared with the backend (`src/policy.rs`): `local` is the domestic
 *  upstream (direct), `remote` is the foreign upstream (detoured through the
 *  proxy group), and `default` is the plain fallback DNS the guard switches to
 *  when a custom domestic upstream stops answering. */
export const DNS_LOCAL_TAG = 'local'
export const DNS_DEFAULT_TAG = 'default'
export const DNS_REMOTE_TAG = 'remote'
export const DNS_DEFAULT_SERVER = '223.5.5.5'
export const DNS_FOREIGN_DEFAULT = 'https://1.1.1.1'

export type RouteMode = 'bypass-cn' | 'gfw' | 'global' | 'direct'
/** Route-rule condition fields the simple editor can create. Every kind maps
 *  to a real sing-box route rule field (1.10+ / 1.12 compatible); `rule_set`
 *  references a rule-set tag (built-in Geo list or a custom rule-set URL). */
export type CustomRuleKind =
  | 'domain_suffix'
  | 'domain_keyword'
  | 'domain'
  | 'domain_regex'
  | 'ip_cidr'
  | 'source_ip_cidr'
  | 'ip_is_private'
  | 'port_range'
  | 'source_port_range'
  | 'network'
  | 'protocol'
  | 'process_name'
  | 'rule_set'
export type CustomRuleAction = 'proxy' | 'direct' | 'block'

export const CUSTOM_RULE_KINDS: CustomRuleKind[] = [
  'domain_suffix',
  'domain_keyword',
  'domain',
  'domain_regex',
  'ip_cidr',
  'source_ip_cidr',
  'ip_is_private',
  'port_range',
  'source_port_range',
  'network',
  'protocol',
  'process_name',
  'rule_set',
]

export interface CustomRule {
  id: string
  kind: CustomRuleKind
  value: string
  action: CustomRuleAction
}

export interface RuleProfile {
  mode: RouteMode
  adsBlock: boolean
  lanDirect: boolean
  /** DNS prefers IPv6 (`prefer_ipv6`) instead of the default `prefer_ipv4`. */
  ipv6: boolean
  custom: CustomRule[]
  /** Rules the simple editor does not understand (kept untouched on save). */
  others: RuleItem[]
}

export const MODE_META: Record<
  RouteMode,
  { label: string; desc: string; ruleSummary: string }
> = {
  'bypass-cn': {
    label: '绕过大陆',
    desc: '国内域名与国内 IP 直连，其余流量走代理',
    ruleSummary: '大陆域名/IP 直连 · 其余走代理',
  },
  gfw: {
    label: 'GFW 列表',
    desc: '非大陆域名走代理，其余流量直连',
    ruleSummary: '非大陆域名走代理 · 其余直连',
  },
  global: {
    label: '全局代理',
    desc: '所有流量都走当前节点（局域网直连与广告拦截仍可单独控制）',
    ruleSummary: '全部流量走代理',
  },
  direct: {
    label: '仅直连',
    desc: '不走代理，仅保留局域网直连与广告拦截开关',
    ruleSummary: '全部流量直连',
  },
}

export const RULE_KIND_LABEL: Record<CustomRuleKind, string> = {
  domain_suffix: '域名后缀',
  domain_keyword: '域名关键字',
  domain: '完整域名',
  domain_regex: '域名正则',
  ip_cidr: '目标 IP 段',
  source_ip_cidr: '来源 IP 段',
  ip_is_private: '私有 / 局域网地址',
  port_range: '目标端口 / 范围',
  source_port_range: '来源端口 / 范围',
  network: '网络类型',
  protocol: '协议',
  process_name: '进程名',
  rule_set: '规则集标签',
}

export const RULE_ACTION_LABEL: Record<CustomRuleAction, string> = {
  proxy: '走代理',
  direct: '直连',
  block: '拦截',
}

/* ------------------------------ small helpers ----------------------------- */

function rid(prefix: string): string {
  return `${prefix}_${Math.random().toString(36).slice(2, 12)}`
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms))
}

/** Mirror of the backend's `subscription::sanitize_tag`. */
export function sanitizeTag(wanted: string): string {
  let cleaned = ''
  let prevDash = false
  for (const ch of wanted.trim()) {
    if (/[A-Za-z0-9_.]/.test(ch)) {
      cleaned += ch
      prevDash = false
    } else if (!prevDash && cleaned.length > 0) {
      cleaned += '-'
      prevDash = true
    }
  }
  cleaned = cleaned.replace(/-+$/, '')
  const trimmed = cleaned.replace(/^[^A-Za-z0-9]+/, '')
  let base = trimmed || 'node'
  if (base.length > MAX_TAG_LEN) {
    base = base.slice(0, MAX_TAG_LEN).replace(/[-.]+$/, '')
  }
  return base
}

export function uniqueTag(taken: Iterable<string>, wanted: string): string {
  const set = new Set(taken)
  const base = sanitizeTag(wanted)
  if (!set.has(base)) return base
  for (let i = 2; i < 10_000; i++) {
    const suffix = `-${i}`
    const stem = base.slice(0, MAX_TAG_LEN - suffix.length).replace(/[-.]+$/, '')
    const candidate = `${stem}${suffix}`
    if (!set.has(candidate)) return candidate
  }
  return `${base.slice(0, 54)}-${Math.random().toString(36).slice(2, 6)}`
}

export function proxyNodes(policy: PolicyConfig): NodeItem[] {
  return (policy.nodes ?? []).filter(
    (n) => !BUILTIN_NODE_TAGS.includes(n.tag as (typeof BUILTIN_NODE_TAGS)[number]) && n.enabled !== false,
  )
}

/* ----------------------------- policy plumbing ---------------------------- */

export async function fetchPolicy(): Promise<PolicyConfig> {
  return api.get<PolicyConfig>('/api/v1/policy')
}

/** Ensure the invariants the simple UI relies on: built-in `direct` / `block`
 *  nodes, a single `proxy` selector group whose members are exactly the proxy
 *  nodes, at least one local inbound, and a DNS setup that needs no geo data. */
export function normalizePolicy(input: PolicyConfig): PolicyConfig {
  const policy: PolicyConfig = JSON.parse(JSON.stringify(input))

  policy.nodes = policy.nodes ?? []
  policy.rules = policy.rules ?? []
  policy.inbounds = policy.inbounds ?? []

  // `direct` is always emitted by the compiler anyway; `block` must exist as a
  // node tag because the validator checks every rule's outbound reference.
  if (!policy.nodes.some((n) => n.tag === 'direct')) {
    policy.nodes.unshift({
      id: rid('nd'),
      tag: 'direct',
      type: 'direct',
      server: '',
      server_port: 0,
      enabled: true,
      extra: {},
    })
  }
  const direct = policy.nodes.find((n) => n.tag === 'direct')
  if (direct) {
    direct.enabled = true
    direct.type = 'direct'
  }
  if (!policy.nodes.some((n) => n.tag === 'block')) {
    policy.nodes.push({
      id: rid('nd'),
      tag: 'block',
      type: 'block',
      server: '',
      server_port: 0,
      enabled: true,
      extra: {},
    })
  }
  const block = policy.nodes.find((n) => n.tag === 'block')
  if (block) block.enabled = true

  // Single selector group: proxy nodes + direct fallback.
  const existing = (policy.groups ?? []).find((g) => g.tag === PROXY_GROUP)
  const members = [...proxyNodes(policy).map((n) => n.tag), 'direct']
  let def = existing?.default ?? ''
  if (!members.includes(def)) def = members[0]
  const group: GroupItem = {
    id: existing?.id ?? rid('gr'),
    tag: PROXY_GROUP,
    strategy: 'selector',
    members,
    default: def,
    url: '',
    interval: '',
    enabled: true,
  }
  policy.groups = [group]

  // At least one inbound the user can point clients at.
  if (!policy.inbounds.some((i) => ['mixed', 'socks', 'http'].includes(i.type))) {
    const inbound: InboundItem = {
      id: rid('in'),
      tag: 'mixed-in',
      type: 'mixed',
      listen: '127.0.0.1',
      listen_port: 7890,
      enabled: true,
      extra: {},
    }
    policy.inbounds.unshift(inbound)
  }

  // Simple DNS: keep the existing servers (or the three defaults). `local` is
  // the primary domestic upstream (direct), `local-2`… are domestic backups,
  // `remote` the primary foreign upstream (always detoured through the proxy
  // group), `remote-2`… foreign backups, and `default` the plain fallback the
  // DNS guard switches to when every domestic upstream dies. Split rules route
  // `geosite-cn` domains to the domestic group and everything else to the
  // foreign group, which needs exactly one built-in rule-set (`geosite-cn`).
  const servers = (policy.dns?.servers ?? []).filter(
    (s) => s.tag && ['udp', 'tcp', 'tls', 'https', 'quic', 'h3', 'local'].includes(s.type),
  )
  if (!servers.some((s) => s.tag === DNS_LOCAL_TAG)) {
    servers.unshift({ tag: DNS_LOCAL_TAG, type: 'udp', server: DNS_DEFAULT_SERVER, detour: '' })
  }
  if (!servers.some((s) => s.tag === DNS_DEFAULT_TAG)) {
    const at = servers.findIndex((s) => s.tag === DNS_LOCAL_TAG)
    servers.splice(at + 1, 0, {
      tag: DNS_DEFAULT_TAG,
      type: 'udp',
      server: DNS_DEFAULT_SERVER,
      detour: '',
    })
  }
  for (const s of servers) {
    if (s.tag === DNS_REMOTE_TAG || s.tag.startsWith(`${DNS_REMOTE_TAG}-`)) s.detour = PROXY_GROUP
  }
  let remote = servers.find((s) => s.tag === DNS_REMOTE_TAG)
  if (!remote) {
    remote = { tag: DNS_REMOTE_TAG, type: 'https', server: '1.1.1.1', detour: PROXY_GROUP }
    servers.push(remote)
  } else {
    remote.detour = PROXY_GROUP
  }
  const finalDns = servers.some((s) => s.tag === policy.dns?.final_dns)
    ? policy.dns.final_dns
    : DNS_LOCAL_TAG
  const oldDnsRules = policy.dns?.rules ?? []
  const findSplitRule = (invert: boolean): DnsRule | undefined =>
    oldDnsRules.find((r) => {
      const sets = r.conditions?.rule_set
      return (
        Array.isArray(sets) &&
        sets.includes('geosite-cn') &&
        Boolean(r.invert) === invert
      )
    })
  const cnRule = findSplitRule(false)
  const foreignRule = findSplitRule(true)
  const isDomesticTag = (tag: string | undefined): tag is string =>
    !!tag && (tag === DNS_LOCAL_TAG || tag === DNS_DEFAULT_TAG || tag.startsWith(`${DNS_LOCAL_TAG}-`))
  const isForeignTag = (tag: string | undefined): tag is string =>
    !!tag && (tag === DNS_REMOTE_TAG || tag.startsWith(`${DNS_REMOTE_TAG}-`))
  const rules: DnsRule[] = [
    {
      id: cnRule?.id || rid('dr'),
      name: '国内域名走国内 DNS',
      server: isDomesticTag(cnRule?.server) ? cnRule!.server : DNS_LOCAL_TAG,
      conditions: { rule_set: ['geosite-cn'] },
      invert: false,
      enabled: true,
    },
    {
      id: foreignRule?.id || rid('dr'),
      name: '国外域名走国外 DNS',
      server: isForeignTag(foreignRule?.server) ? foreignRule!.server : DNS_REMOTE_TAG,
      conditions: { rule_set: ['geosite-cn'] },
      invert: true,
      enabled: true,
    },
  ]
  policy.dns = {
    strategy: policy.dns?.strategy || 'prefer_ipv4',
    servers,
    final_dns: finalDns,
    rules,
  }

  policy.settings = policy.settings ?? ({} as GlobalSettings)
  if (!policy.settings.log_level) policy.settings.log_level = 'info'
  if (policy.settings.sniff === undefined) policy.settings.sniff = true
  if (policy.settings.auto_detect_interface === undefined) policy.settings.auto_detect_interface = true
  if (policy.settings.cache_file === undefined) policy.settings.cache_file = true
  if (!policy.settings.default_outbound) policy.settings.default_outbound = PROXY_GROUP
  if (!policy.settings.clash_api && 'clash_api' in policy.settings) {
    // keep empty; backend seeds it from SB_CLASH_API on boot
  }
  return policy
}

/* ------------------------------- DNS upstream ----------------------------- */

interface StoredDns {
  kind: string
  host: string
  port: number
  path: string
}

/** Decode a stored DNS server, which may be a 1.12 address (`127.0.0.1` plus
 *  `extra.server_port` / `extra.path`) or the legacy URL form (`udp://…`). */
function parseStoredDns(s: DnsServer): StoredDns {
  const raw = (s.server ?? '').trim()
  let kind = (s.type || 'udp').toLowerCase()
  let host = raw
  let port = Number(s.extra?.server_port) || 0
  let path = typeof s.extra?.path === 'string' ? s.extra.path : ''
  const m = raw.match(/^([A-Za-z0-9]+):\/\/(.*)$/)
  if (m) {
    const scheme = m[1].toLowerCase()
    kind = scheme === 'doq' ? 'quic' : scheme === 'http' ? 'https' : scheme
    let rest = m[2]
    const slash = rest.indexOf('/')
    if (slash >= 0) {
      path = rest.slice(slash)
      rest = rest.slice(0, slash)
    }
    if (rest.startsWith('[')) {
      const end = rest.indexOf(']')
      if (end >= 0) {
        host = rest.slice(1, end)
        const tail = rest.slice(end + 1)
        if (tail.startsWith(':') && /^\d+$/.test(tail.slice(1))) port = Number(tail.slice(1))
      }
    } else {
      const colon = rest.lastIndexOf(':')
      if (colon >= 0 && rest.indexOf(':') === colon) {
        host = rest.slice(0, colon)
        if (/^\d+$/.test(rest.slice(colon + 1))) port = Number(rest.slice(colon + 1))
      } else {
        host = rest
      }
    }
  }
  return { kind, host, port, path }
}

/** Display form of a DNS server: `127.0.0.1:5353` for plain UDP (what the
 *  user types), a full URL for every other protocol. */
export function formatDnsServer(s: DnsServer): string {
  const { kind, host, port, path } = parseStoredDns(s)
  const hostPart = host.includes(':') ? `[${host}]` : host
  const defaultPort =
    kind === 'udp' || kind === 'tcp' ? 53 : kind === 'tls' || kind === 'quic' ? 853 : 443
  const portPart = port && port !== defaultPort ? `:${port}` : ''
  if (kind === 'udp') return `${hostPart}${portPart}`
  return `${kind}://${hostPart}${portPart}${path}`
}

/** True when the server is the built-in plain default (`udp 223.5.5.5`, direct). */
export function isDefaultDnsServer(s: DnsServer): boolean {
  const { kind, host, port, path } = parseStoredDns(s)
  return (
    kind === 'udp' &&
    host === DNS_DEFAULT_SERVER &&
    !port &&
    !path &&
    ['', 'direct'].includes(s.detour ?? '')
  )
}

export interface DnsUpstreamView {
  /** Formatted primary domestic upstream, e.g. `127.0.0.1:5353` or `223.5.5.5`. */
  local: string
  /** True when every domestic upstream is the built-in default. */
  isDefault: boolean
  /** Formatted fallback server, e.g. `223.5.5.5`. */
  fallback: string
  /** Formatted primary foreign upstream, e.g. `https://1.1.1.1`. */
  foreign: string
  /** True when every foreign upstream is the built-in default. */
  foreignIsDefault: boolean
  /** All configured domestic upstreams, primary first. */
  domestic: string[]
  /** All configured foreign upstreams, primary first. */
  foreignList: string[]
}

/** True when the server is the built-in foreign default (`https 1.1.1.1`). */
export function isDefaultForeignDnsServer(s: DnsServer): boolean {
  const { kind, host, port, path } = parseStoredDns(s)
  return kind === 'https' && host === '1.1.1.1' && !port && !path
}

export function isDomesticDnsTag(tag: string): boolean {
  return tag === DNS_LOCAL_TAG || tag.startsWith(`${DNS_LOCAL_TAG}-`)
}

export function isForeignDnsTag(tag: string): boolean {
  return tag === DNS_REMOTE_TAG || tag.startsWith(`${DNS_REMOTE_TAG}-`)
}

function tagOrder(tag: string, primary: string): number {
  if (tag === primary) return 0
  const n = Number(tag.slice(primary.length + 1))
  return Number.isFinite(n) && n > 0 ? n : 999
}

export function domesticDnsServers(policy: PolicyConfig): DnsServer[] {
  return (policy.dns?.servers ?? [])
    .filter((s) => isDomesticDnsTag(s.tag))
    .slice()
    .sort((a, b) => tagOrder(a.tag, DNS_LOCAL_TAG) - tagOrder(b.tag, DNS_LOCAL_TAG))
}

export function foreignDnsServers(policy: PolicyConfig): DnsServer[] {
  return (policy.dns?.servers ?? [])
    .filter((s) => isForeignDnsTag(s.tag))
    .slice()
    .sort((a, b) => tagOrder(a.tag, DNS_REMOTE_TAG) - tagOrder(b.tag, DNS_REMOTE_TAG))
}

export function dnsUpstreamOf(policy: PolicyConfig): DnsUpstreamView {
  const dom = domesticDnsServers(policy)
  const foreign = foreignDnsServers(policy)
  const fallback = (policy.dns?.servers ?? []).find((s) => s.tag === DNS_DEFAULT_TAG)
  const local = dom[0]
  const remote = foreign[0]
  const domestic = dom.map(formatDnsServer)
  const foreignList = foreign.map(formatDnsServer)
  return {
    local: local ? formatDnsServer(local) : DNS_DEFAULT_SERVER,
    isDefault: dom.length === 0 || dom.every(isDefaultDnsServer),
    fallback: fallback ? formatDnsServer(fallback) : DNS_DEFAULT_SERVER,
    foreign: remote ? formatDnsServer(remote) : DNS_FOREIGN_DEFAULT,
    foreignIsDefault: foreign.length === 0 || foreign.every(isDefaultForeignDnsServer),
    domestic: domestic.length ? domestic : [DNS_DEFAULT_SERVER],
    foreignList: foreignList.length ? foreignList : [DNS_FOREIGN_DEFAULT],
  }
}

export type DnsUpstreamParse =
  | { ok: true; kind: string; server: string }
  | { ok: false; error: string }

/** Parse what the user typed in the 「DNS 上游」 field into the canonical
 *  `{ type, server }` pair stored on the `local` server. Blank = default. */
export function parseDnsUpstreamInput(raw: string): DnsUpstreamParse {
  const value = raw.trim()
  if (!value) return { ok: true, kind: 'udp', server: `udp://${DNS_DEFAULT_SERVER}` }
  let scheme = 'udp'
  let rest = value
  const idx = value.indexOf('://')
  if (idx >= 0) {
    scheme = value.slice(0, idx).toLowerCase()
    rest = value.slice(idx + 3)
  }
  if (scheme === 'doq') scheme = 'quic'
  if (scheme === 'http') scheme = 'https'
  if (!['udp', 'tcp', 'tls', 'quic', 'https', 'h3'].includes(scheme)) {
    return { ok: false, error: `不支持的协议 ${scheme}://，可用 udp / tcp / tls / https / quic / h3` }
  }
  rest = rest.trim()
  if (!rest) return { ok: false, error: '请填写 DNS 服务器地址，例如 127.0.0.1:5353' }
  if (/\s/.test(rest)) return { ok: false, error: '地址中不能包含空格' }
  let authority = rest
  let path = ''
  const slash = rest.indexOf('/')
  if (slash >= 0) {
    authority = rest.slice(0, slash)
    path = rest.slice(slash)
    if (!['https', 'h3'].includes(scheme)) {
      return { ok: false, error: `${scheme}:// 上游不能带路径` }
    }
  }
  if (!authority) return { ok: false, error: '请填写 DNS 服务器地址' }
  let host = authority
  let port = 0
  if (authority.startsWith('[')) {
    const end = authority.indexOf(']')
    if (end < 0) return { ok: false, error: 'IPv6 地址缺少右括号 ]' }
    host = authority.slice(1, end)
    const tail = authority.slice(end + 1)
    if (tail) {
      if (!tail.startsWith(':') || !/^\d+$/.test(tail.slice(1))) {
        return { ok: false, error: '端口必须是 1–65535 的数字' }
      }
      port = Number(tail.slice(1))
    }
    if (!/^[0-9a-fA-F:]+$/.test(host)) return { ok: false, error: 'IPv6 地址格式不正确' }
  } else {
    const colon = authority.lastIndexOf(':')
    if (colon >= 0 && authority.indexOf(':') === colon) {
      host = authority.slice(0, colon)
      const portText = authority.slice(colon + 1)
      if (!/^\d+$/.test(portText)) return { ok: false, error: '端口必须是 1–65535 的数字' }
      port = Number(portText)
    } else if (authority.indexOf(':') !== colon) {
      host = authority // bare IPv6 literal
      if (!/^[0-9a-fA-F:]+$/.test(host)) return { ok: false, error: '服务器地址格式不正确' }
    }
  }
  if (!host) return { ok: false, error: '请填写 DNS 服务器地址' }
  const validHost =
    /^[A-Za-z0-9]([A-Za-z0-9._-]*[A-Za-z0-9])?$/.test(host) || /^[0-9a-fA-F:]+$/.test(host)
  if (!validHost) return { ok: false, error: '服务器地址格式不正确' }
  if (port && (port < 1 || port > 65535)) return { ok: false, error: '端口必须在 1–65535 之间' }
  const hostPart = host.includes(':') ? `[${host}]` : host
  return { ok: true, kind: scheme, server: `${scheme}://${hostPart}${port ? ':' + port : ''}${path}` }
}

/** Parse the 「国外 DNS」 field: blank restores the built-in Cloudflare DoH
 *  (`https://1.1.1.1`, reached through the proxy group). */
export function parseDnsForeignInput(raw: string): DnsUpstreamParse {
  if (!raw.trim()) return { ok: true, kind: 'https', server: DNS_FOREIGN_DEFAULT }
  return parseDnsUpstreamInput(raw)
}

export interface DnsUpstreamInput {
  kind: string
  server: string
}

/** Apply a parsed upstream onto the `local` server and reset the active final
 *  back to `local` (a freshly saved upstream deserves a fresh probe). */
export function withDnsUpstream(policy: PolicyConfig, input: DnsUpstreamInput): PolicyConfig {
  const next = normalizePolicy(policy)
  const local = next.dns.servers.find((s) => s.tag === DNS_LOCAL_TAG)
  if (local) {
    const plainDefault = input.kind === 'udp' && input.server === `udp://${DNS_DEFAULT_SERVER}`
    local.type = input.kind
    // Store the built-in default exactly like the seeded policy does.
    local.server = plainDefault ? DNS_DEFAULT_SERVER : input.server
    local.detour = ''
    delete local.extra
    delete local.domain_strategy
    delete local.domain_resolver
  }
  next.dns.final_dns = DNS_LOCAL_TAG
  return next
}

/** Maximum upstreams per group (domestic / foreign). */
export const MAX_DNS_UPSTREAMS = 5

/** Apply both split-DNS upstream lists: domestic servers become `local`,
 *  `local-2`… (direct) and foreign servers become `remote`, `remote-2`…
 *  (always detoured through the proxy group). `final_dns` resets to `local`
 *  and the split rules point at `local` / `remote`; the DNS guard fails over
 *  between the backups automatically. */
export function withDnsServers(
  policy: PolicyConfig,
  input: { domestic: DnsUpstreamInput[]; foreign: DnsUpstreamInput[] },
): PolicyConfig {
  const next = normalizePolicy(policy)
  const domestic = input.domestic.slice(0, MAX_DNS_UPSTREAMS)
  const foreign = input.foreign.slice(0, MAX_DNS_UPSTREAMS)
  const domInputs: DnsUpstreamInput[] = domestic.length
    ? domestic
    : [{ kind: 'udp', server: `udp://${DNS_DEFAULT_SERVER}` }]
  const forInputs: DnsUpstreamInput[] = foreign.length
    ? foreign
    : [{ kind: 'https', server: DNS_FOREIGN_DEFAULT }]
  const domServers: DnsServer[] = domInputs.map((inp, i) => {
    const tag = i === 0 ? DNS_LOCAL_TAG : `${DNS_LOCAL_TAG}-${i + 1}`
    const plainDefault = inp.kind === 'udp' && inp.server === `udp://${DNS_DEFAULT_SERVER}`
    return {
      tag,
      type: inp.kind,
      server: plainDefault ? DNS_DEFAULT_SERVER : inp.server,
      detour: '',
    }
  })
  const forServers: DnsServer[] = forInputs.map((inp, i) => {
    const tag = i === 0 ? DNS_REMOTE_TAG : `${DNS_REMOTE_TAG}-${i + 1}`
    const plainForeignDefault =
      inp.kind === 'https' && inp.server === DNS_FOREIGN_DEFAULT
    return {
      tag,
      type: inp.kind,
      server: plainForeignDefault ? '1.1.1.1' : inp.server,
      detour: PROXY_GROUP,
    }
  })
  const others = next.dns.servers.filter(
    (s) => !isDomesticDnsTag(s.tag) && !isForeignDnsTag(s.tag),
  )
  next.dns.servers = [...domServers, ...others, ...forServers]
  next.dns.final_dns = DNS_LOCAL_TAG
  for (const r of next.dns.rules) {
    const sets = r.conditions?.rule_set
    if (!Array.isArray(sets) || !sets.includes('geosite-cn')) continue
    r.server = r.invert ? DNS_REMOTE_TAG : DNS_LOCAL_TAG
  }
  return next
}

/* ------------------------------- rule profile ----------------------------- */

/** Rules created from the custom-rule form carry this name prefix; they must
 *  never be mistaken for the panel's built-in rules (a custom rule-set rule
 *  referencing geosite-cn is still a custom rule). */
function isCustomNamed(r: RuleItem): boolean {
  return (r.name ?? '').startsWith('自定义·')
}

function isLanRule(r: RuleItem): boolean {
  const c = r.conditions ?? {}
  return (
    c.ip_is_private === true &&
    Object.keys(c).length === 1 &&
    r.outbound === 'direct' &&
    !isCustomNamed(r)
  )
}

function ruleSetsOf(r: RuleItem): string[] {
  const v = (r.conditions ?? {}).rule_set
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []
}

/** Single-condition rule that only references rule-sets, not custom ones. */
function isRuleSetOnly(r: RuleItem, tag: string): boolean {
  const c = r.conditions ?? {}
  const sets = ruleSetsOf(r)
  return (
    !isCustomNamed(r) &&
    Object.keys(c).length === 1 &&
    sets.length === 1 &&
    sets[0] === tag
  )
}

function isAdsRule(r: RuleItem): boolean {
  return (
    isRuleSetOnly(r, 'geosite-category-ads-all') &&
    (r.outbound === 'block' || r.outbound === 'reject') &&
    !r.invert
  )
}

function isCnDirectRule(r: RuleItem): boolean {
  if (r.invert || r.outbound !== 'direct' || isCustomNamed(r)) return false
  const c = r.conditions ?? {}
  const sets = ruleSetsOf(r)
  return (
    Object.keys(c).length === 1 &&
    sets.length >= 1 &&
    sets.every((t) => t === 'geosite-cn' || t === 'geoip-cn')
  )
}

function isGfwRule(r: RuleItem): boolean {
  return r.invert && r.outbound === PROXY_GROUP && isRuleSetOnly(r, 'geosite-cn')
}

function isEmptyConditions(r: RuleItem): boolean {
  const c = r.conditions ?? {}
  return typeof c === 'object' && c !== null && Object.keys(c).length === 0
}

function isBuiltinRule(r: RuleItem): boolean {
  return (
    isLanRule(r) ||
    isAdsRule(r) ||
    isCnDirectRule(r) ||
    isGfwRule(r) ||
    (isEmptyConditions(r) && (r.outbound === PROXY_GROUP || r.outbound === 'direct'))
  )
}

/** Read the simple profile out of a stored policy. */
export function parseRuleProfile(policy: PolicyConfig): RuleProfile {
  const rules = policy.rules ?? []
  const lanRule = rules.find(isLanRule)
  const adsRule = rules.find(isAdsRule)

  let mode: RouteMode
  if (rules.some(isCnDirectRule)) mode = 'bypass-cn'
  else if (rules.some(isGfwRule)) mode = 'gfw'
  else if (rules.some((r) => isEmptyConditions(r) && r.outbound === PROXY_GROUP && r.enabled !== false)) mode = 'global'
  else if (rules.some((r) => isEmptyConditions(r) && r.outbound === 'direct' && r.enabled !== false)) mode = 'direct'
  else if (policy.settings?.default_outbound === PROXY_GROUP) mode = 'global'
  else mode = 'direct'

  const custom: CustomRule[] = []
  const others: RuleItem[] = []
  for (const r of rules) {
    if (isBuiltinRule(r)) continue
    const c = r.conditions ?? {}
    const keys = Object.keys(c)
    const kind = keys[0] as CustomRuleKind
    const list = keys.length === 1 ? c[kind] : undefined
    const okAction = ['proxy', 'direct', 'block'].includes(r.outbound)
    const simple =
      keys.length === 1 && okAction && !r.invert && r.enabled !== false
        ? kind === 'ip_is_private' && c.ip_is_private === true
          ? { id: r.id, kind, value: 'true', action: r.outbound as CustomRuleAction }
          : CUSTOM_RULE_KINDS.includes(kind) &&
              kind !== 'ip_is_private' &&
              Array.isArray(list) &&
              list.length === 1 &&
              typeof list[0] === 'string'
            ? { id: r.id, kind, value: list[0] as string, action: r.outbound as CustomRuleAction }
            : null
        : null
    if (simple) custom.push(simple)
    else others.push(r)
  }

  const strategy = policy.dns?.strategy
  return {
    mode,
    adsBlock: adsRule ? adsRule.enabled !== false : false,
    lanDirect: lanRule ? lanRule.enabled !== false : true,
    ipv6: strategy === 'prefer_ipv6' || strategy === 'ipv6_only',
    custom,
    others,
  }
}

function builtinRule(
  existing: RuleItem[],
  name: string,
  outbound: string,
  conditions: Record<string, unknown>,
  enabled = true,
  invert = false,
): RuleItem {
  const prev = existing.find((r) => r.name === name)
  return { id: prev?.id ?? rid('rl'), name, outbound, conditions, invert, enabled }
}

/** Build the ordered rule list: custom rules first, then built-ins. */
export function buildRules(profile: RuleProfile, existing: RuleItem[] = []): RuleItem[] {
  const rules: RuleItem[] = []

  for (const c of profile.custom) {
    const value = c.value.trim()
    if (c.kind !== 'ip_is_private' && !value) continue
    const isPrivate = c.kind === 'ip_is_private'
    rules.push({
      id: c.id || rid('rl'),
      name: `自定义·${isPrivate ? '私有地址' : value}`,
      outbound: c.action,
      conditions: isPrivate ? { ip_is_private: true } : { [c.kind]: [value] },
      invert: false,
      enabled: true,
    })
  }
  for (const r of profile.others) rules.push(r)

  rules.push(
    builtinRule(existing, '内置·局域网直连', 'direct', { ip_is_private: true }, profile.lanDirect),
    builtinRule(
      existing,
      '内置·广告拦截',
      'block',
      { rule_set: ['geosite-category-ads-all'] },
      profile.adsBlock,
    ),
  )

  switch (profile.mode) {
    case 'bypass-cn':
      rules.push(
        builtinRule(existing, '内置·大陆域名直连', 'direct', { rule_set: ['geosite-cn'] }),
        builtinRule(existing, '内置·大陆IP直连', 'direct', { rule_set: ['geoip-cn'] }),
      )
      break
    case 'gfw':
      rules.push(
        builtinRule(existing, '内置·国外域名代理', PROXY_GROUP, { rule_set: ['geosite-cn'] }, true, true),
      )
      break
    case 'global':
      rules.push(builtinRule(existing, '内置·全局代理', PROXY_GROUP, {}))
      break
    case 'direct':
      rules.push(builtinRule(existing, '内置·直连', 'direct', {}))
      break
  }
  return rules
}

/** The single rule-set a built-in rule needs (for the UI status list). */
export interface RuleSetSpec {
  kind: 'geosite' | 'geoip'
  name: string
  tag: string
  label: string
}

export const RULESET_LABEL: Record<string, string> = {
  'geosite-cn': '大陆域名列表',
  'geoip-cn': '大陆 IP 列表',
  'geosite-category-ads-all': '广告域名列表',
}

function ruleSetSpec(kind: 'geosite' | 'geoip', name: string): RuleSetSpec {
  const tag = `${kind}-${name}`
  return { kind, name, tag, label: RULESET_LABEL[tag] ?? tag }
}

/** Every built-in rule-set the simple panel knows about, in display order. */
export const BUILTIN_RULESETS: RuleSetSpec[] = [
  ruleSetSpec('geosite', 'cn'),
  ruleSetSpec('geoip', 'cn'),
  ruleSetSpec('geosite', 'category-ads-all'),
]

export function requiredRuleSets(profile: Pick<RuleProfile, 'mode' | 'adsBlock'>): RuleSetSpec[] {
  const out: RuleSetSpec[] = []
  const add = (kind: 'geosite' | 'geoip', name: string) => {
    const spec = ruleSetSpec(kind, name)
    if (out.some((x) => x.tag === spec.tag)) return
    out.push(spec)
  }
  // The split-DNS rules always reference `geosite-cn` (domestic vs. foreign
  // domains), so the list is needed regardless of the routing mode.
  add('geosite', 'cn')
  if (profile.mode === 'bypass-cn') {
    add('geoip', 'cn')
  }
  if (profile.adsBlock) add('geosite', 'category-ads-all')
  return out
}

/** Apply the profile onto a policy: rules, default outbound, normalisation. */
export function buildPolicyForProfile(policy: PolicyConfig, profile: RuleProfile): PolicyConfig {
  const next = normalizePolicy(policy)
  next.rules = buildRules(profile, policy.rules ?? [])
  next.settings.default_outbound =
    profile.mode === 'bypass-cn' || profile.mode === 'global' ? PROXY_GROUP : 'direct'
  next.dns.strategy = profile.ipv6 ? 'prefer_ipv6' : 'prefer_ipv4'
  return next
}

/* --------------------------------- geo data ------------------------------- */

export async function geoStatus(): Promise<GeoStatus> {
  return geoApi.status()
}

export function installedRuleSets(status: GeoStatus): Set<string> {
  const set = new Set<string>()
  for (const a of status.assets ?? []) {
    if (a.valid && a.format === 'srs' && a.rule_set_tag) set.add(a.rule_set_tag)
  }
  return set
}

/** Download any built-in rule-set the profile needs but the host lacks. */
export async function ensureRuleSets(
  profile: Pick<RuleProfile, 'mode' | 'adsBlock'>,
  onProgress?: (message: string) => void,
): Promise<string[]> {
  const need = requiredRuleSets(profile)
  if (!need.length) return []
  const have = installedRuleSets(await geoStatus())
  const downloaded: string[] = []
  for (const item of need) {
    if (have.has(item.tag)) continue
    onProgress?.(`正在下载内置规则集：${item.label}（${item.tag}）…`)
    try {
      await geoApi.install(item.kind, item.name)
    } catch (e) {
      throw new Error(`内置规则集 ${item.tag} 下载失败：${getErrorMessage(e)}`)
    }
    downloaded.push(item.tag)
  }
  return downloaded
}

/** Re-download the given rule-sets unconditionally (manual "更新规则集").
 *  Unlike `ensureRuleSets`, already-installed files are replaced. */
export async function refreshRuleSets(
  items: RuleSetSpec[],
  onProgress?: (message: string) => void,
): Promise<string[]> {
  const updated: string[] = []
  for (const item of items) {
    onProgress?.(`正在下载规则集：${item.label}（${item.tag}）…`)
    try {
      await geoApi.install(item.kind, item.name)
    } catch (e) {
      throw new Error(`规则集 ${item.tag} 下载失败：${getErrorMessage(e)}`)
    }
    updated.push(item.tag)
  }
  return updated
}

/* --------------------------------- saving --------------------------------- */

export async function savePolicy(policy: PolicyConfig): Promise<PolicyConfig> {
  return api.put<PolicyConfig>('/api/v1/policy', normalizePolicy(policy))
}

export interface ApplyOutcome {
  ok: boolean
  message: string
}

/** Compile the stored policy, write config.json and restart the kernel; waits
 *  for the apply task so a failing `sing-box check` is reported, not hidden. */
export async function applyAndWait(reason: string): Promise<ApplyOutcome> {
  const res = await api.post<{ task?: { id: string }; restart?: boolean }>('/api/v1/policy/apply', {
    reason,
    restart: true,
    plan_id: '',
  })
  if (!res.task) return { ok: true, message: '' }
  for (let i = 0; i < 60; i++) {
    await sleep(300)
    let task: Task
    try {
      task = await api.get<Task>(`/api/v1/tasks/${encodeURIComponent(res.task.id)}`)
    } catch {
      return { ok: true, message: '' }
    }
    if (task.status === 'succeeded') return { ok: true, message: '' }
    if (task.status === 'failed' || task.status === 'canceled') {
      const lastError = [...(task.logs ?? [])].reverse().find((l) => l.level === 'error')?.message
      return { ok: false, message: task.error || lastError || '应用任务失败' }
    }
  }
  return { ok: true, message: '' }
}

/** Save the document and apply it. Throws if saving fails; an apply failure is
 *  returned as `{ ok: false }` because the document is already persisted. */
export async function saveAndApply(
  policy: PolicyConfig,
  reason: string,
): Promise<{ policy: PolicyConfig; outcome: ApplyOutcome }> {
  const saved = await savePolicy(policy)
  const outcome = await applyAndWait(reason)
  return { policy: saved, outcome }
}

/* ---------------------------------- nodes --------------------------------- */

export interface ManualNodeInput {
  tag: string
  type: string
  server: string
  server_port: number
  extra: Record<string, unknown>
}

export function addNodeToPolicy(policy: PolicyConfig, input: ManualNodeInput): PolicyConfig {
  const next = normalizePolicy(policy)
  const tag = uniqueTag(
    next.nodes.map((n) => n.tag),
    input.tag.trim() || input.type,
  )
  next.nodes.push({
    id: rid('nd'),
    tag,
    type: input.type,
    server: input.server.trim(),
    server_port: Number(input.server_port) || 0,
    enabled: true,
    extra: input.extra,
  })
  return normalizePolicy(next)
}

export function deleteNodeFromPolicy(policy: PolicyConfig, id: string): PolicyConfig {
  const next = normalizePolicy(policy)
  next.nodes = next.nodes.filter((n) => n.id !== id)
  return normalizePolicy(next)
}

/** Replace an existing node in place (same id, same subscription source).
 *  Renaming moves every reference in groups/rules; changing the endpoint
 *  clears cached exit info so it gets re-probed. */
export function updateNodeInPolicy(policy: PolicyConfig, id: string, input: ManualNodeInput): PolicyConfig {
  const next = normalizePolicy(policy)
  const node = next.nodes.find((n) => n.id === id)
  if (!node) return next
  const oldTag = node.tag
  const oldServer = node.server
  const oldPort = node.server_port
  const wanted = input.tag.trim()
  const taken = next.nodes.filter((n) => n.id !== id).map((n) => n.tag)
  const tag = wanted && wanted !== oldTag ? uniqueTag(taken, wanted) : oldTag
  node.tag = tag
  node.type = input.type
  node.server = input.server.trim()
  node.server_port = Number(input.server_port) || 0
  node.extra = input.extra
  if (tag !== oldTag) {
    for (const g of next.groups ?? []) {
      g.members = (g.members ?? []).map((m) => (m === oldTag ? tag : m))
      if (g.default === oldTag) g.default = tag
    }
    for (const r of next.rules ?? []) {
      if (r.outbound === oldTag) r.outbound = tag
    }
  }
  if (node.server !== oldServer || node.server_port !== oldPort) delete node.exit
  return normalizePolicy(next)
}

export function setCurrentNodeInPolicy(policy: PolicyConfig, tag: string): PolicyConfig {
  const next = normalizePolicy(policy)
  const group = next.groups.find((g) => g.tag === PROXY_GROUP)
  if (group && group.members.includes(tag)) group.default = tag
  return next
}

export async function importContent(content: string): Promise<{
  parsed: number
  added: number
  updated: number
  skipped: number
  rejected: string[]
  policy: PolicyConfig
}> {
  const res = await api.post<{
    parsed: number
    added: number
    updated: number
    skipped: number
    rejected: string[]
    rejected_count: number
    policy: PolicyConfig
  }>('/api/v1/policy/nodes/import', {
    content,
    url: '',
    format: 'auto',
    user_agent: '',
    prefix: '',
  })
  const saved = await savePolicy(res.policy)
  return {
    parsed: res.parsed,
    added: res.added,
    updated: res.updated,
    skipped: res.skipped,
    rejected: res.rejected ?? [],
    policy: saved,
  }
}

/* ------------------------------ subscriptions ----------------------------- */

export interface SubscriptionRow extends Subscription {
  /** Kept for the simple list: how many nodes currently carry this source id. */
  owned: number
}

export async function listSubscriptions(policy: PolicyConfig): Promise<SubscriptionRow[]> {
  const res = await subscriptionApi.list()
  return (res.items ?? []).map((s) => ({
    ...s,
    owned: (policy.nodes ?? []).filter((n) => n.source === s.id).length,
  }))
}

function defaultSubName(url: string): string {
  try {
    return new URL(url).hostname || '订阅'
  } catch {
    return '订阅'
  }
}

export async function addSubscription(url: string, name: string): Promise<{
  subscription: Subscription
  nodes: number
  added: number
  updated: number
}> {
  const cleanUrl = url.trim()
  if (!cleanUrl) throw new Error('请填写订阅地址')
  const body: SubscriptionInput = {
    name: name.trim() || defaultSubName(cleanUrl),
    url: cleanUrl,
    enabled: true,
    format: 'auto',
    interval_secs: 0,
    user_agent: '',
    prune: true,
  }
  const sub = await subscriptionApi.create(body)
  try {
    const res = await subscriptionApi.refresh(sub.id)
    const policy = normalizePolicy(await fetchPolicy())
    await savePolicy(policy)
    return {
      subscription: res.subscription,
      nodes: res.nodes,
      added: res.merged.added,
      updated: res.merged.updated,
    }
  } catch (e) {
    throw new Error(`订阅已添加，但拉取失败：${getErrorMessage(e)}`)
  }
}

export async function refreshSubscription(id: string): Promise<{
  nodes: number
  added: number
  updated: number
  removed: number
  policy: PolicyConfig
}> {
  const res = await subscriptionApi.refresh(id)
  const saved = await savePolicy(normalizePolicy(await fetchPolicy()))
  return {
    nodes: res.nodes,
    added: res.merged.added,
    updated: res.merged.updated,
    removed: res.merged.removed,
    policy: saved,
  }
}

export async function removeSubscription(id: string): Promise<PolicyConfig> {
  await subscriptionApi.remove(id)
  const policy = await fetchPolicy()
  // Deleting a source removes the nodes it owned; manual nodes stay.
  policy.nodes = (policy.nodes ?? []).filter((n) => n.source !== id)
  return savePolicy(policy)
}

/* ------------------------------ manual node extra -------------------------- */

export interface ManualForm {
  type: string
  tag: string
  server: string
  port: number
  uuid: string
  password: string
  method: string
  flow: string
  security: 'none' | 'tls' | 'reality'
  sni: string
  pbk: string
  sid: string
  fp: string
  transport: 'tcp' | 'ws' | 'grpc'
  path: string
  host: string
  serviceName: string
  username: string
}

export const MANUAL_TYPES = [
  { label: 'VLESS', value: 'vless' },
  { label: 'VMess', value: 'vmess' },
  { label: 'Trojan', value: 'trojan' },
  { label: 'Shadowsocks', value: 'shadowsocks' },
  { label: 'Hysteria2', value: 'hysteria2' },
  { label: 'TUIC', value: 'tuic' },
  { label: 'SOCKS', value: 'socks' },
  { label: 'HTTP', value: 'http' },
]

export const SS_METHODS = [
  'aes-256-gcm',
  'aes-128-gcm',
  'chacha20-ietf-poly1305',
  '2022-blake3-aes-128-gcm',
  '2022-blake3-aes-256-gcm',
  '2022-blake3-chacha20-poly1305',
].map((m) => ({ label: m, value: m }))

const FINGERPRINTS = ['chrome', 'firefox', 'safari', 'ios', 'android', 'edge', 'random'].map((f) => ({
  label: f,
  value: f,
}))

export const FP_OPTIONS = FINGERPRINTS

function buildTransport(form: ManualForm): Record<string, unknown> | undefined {
  if (form.transport === 'ws') {
    const t: Record<string, unknown> = { type: 'ws' }
    if (form.path.trim()) t.path = form.path.trim()
    if (form.host.trim()) t.headers = { Host: form.host.trim() }
    return t
  }
  if (form.transport === 'grpc') {
    const t: Record<string, unknown> = { type: 'grpc' }
    if (form.serviceName.trim()) t.service_name = form.serviceName.trim()
    return t
  }
  return undefined
}

function buildTls(form: ManualForm, forceEnabled = false): Record<string, unknown> | undefined {
  const enabled = forceEnabled || form.security !== 'none'
  if (!enabled) return undefined
  const tls: Record<string, unknown> = { enabled: true }
  if (form.sni.trim()) tls.server_name = form.sni.trim()
  if (form.security === 'reality') {
    const reality: Record<string, unknown> = { enabled: true }
    if (form.pbk.trim()) reality.public_key = form.pbk.trim()
    if (form.sid.trim()) reality.short_id = form.sid.trim()
    tls.reality = reality
    tls.utls = { enabled: true, fingerprint: form.fp || 'chrome' }
  } else if (form.fp) {
    tls.utls = { enabled: true, fingerprint: form.fp }
  }
  return tls
}

/** Translate the simplified manual form into a sing-box outbound `extra`. */
export function buildManualExtra(form: ManualForm): Record<string, unknown> {
  const extra: Record<string, unknown> = {}
  const transport = buildTransport(form)
  switch (form.type) {
    case 'vless': {
      extra.uuid = form.uuid.trim()
      if (form.flow.trim()) extra.flow = form.flow.trim()
      const tls = buildTls(form)
      if (tls) extra.tls = tls
      break
    }
    case 'vmess': {
      extra.uuid = form.uuid.trim()
      extra.security = 'auto'
      extra.alter_id = 0
      const tls = buildTls(form)
      if (tls) extra.tls = tls
      break
    }
    case 'trojan': {
      extra.password = form.password
      const tls = buildTls(form, true)
      if (tls) extra.tls = tls
      break
    }
    case 'shadowsocks': {
      extra.method = form.method
      extra.password = form.password
      break
    }
    case 'hysteria2': {
      extra.password = form.password
      const tls = buildTls(form, true)
      if (tls) extra.tls = tls
      break
    }
    case 'tuic': {
      extra.uuid = form.uuid.trim()
      extra.password = form.password
      const tls = buildTls(form, true)
      if (tls) extra.tls = tls
      break
    }
    case 'socks':
    case 'http': {
      if (form.username.trim()) {
        extra.username = form.username.trim()
        extra.password = form.password
      }
      break
    }
  }
  if (transport) extra.transport = transport
  return extra
}

function asRecord(v: unknown): Record<string, unknown> {
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {}
}

function asString(v: unknown): string {
  return typeof v === 'string' ? v : ''
}

/** Reverse of `buildManualExtra`: read a stored node back into the simplified
 *  form so the node can be edited in place. Unknown protocol fields are
 *  dropped when the form is saved — the form is the source of truth. */
export function nodeToManualForm(node: NodeItem): ManualForm {
  const extra = asRecord(node.extra)
  const tls = asRecord(extra.tls)
  const reality = asRecord(tls.reality)
  const utls = asRecord(tls.utls)
  const transport = asRecord(extra.transport)
  const headers = asRecord(transport.headers)
  const ttype = asString(transport.type) || 'tcp'
  const security: ManualForm['security'] =
    reality.enabled === true || asString(reality.public_key)
      ? 'reality'
      : tls.enabled === true
        ? 'tls'
        : 'none'
  return {
    type: node.type,
    tag: node.tag,
    server: node.server,
    port: Number(node.server_port) || 0,
    uuid: asString(extra.uuid),
    password: asString(extra.password),
    method: asString(extra.method) || 'aes-256-gcm',
    flow: asString(extra.flow),
    security,
    sni: asString(tls.server_name),
    pbk: asString(reality.public_key),
    sid: asString(reality.short_id),
    fp: asString(utls.fingerprint) || 'chrome',
    transport: ttype === 'ws' ? 'ws' : ttype === 'grpc' ? 'grpc' : 'tcp',
    path: asString(transport.path),
    host: asString(headers.Host) || asString(headers.host),
    serviceName: asString(transport.service_name),
    username: asString(extra.username),
  }
}

export function validateManualForm(form: ManualForm): string {
  if (!form.server.trim()) return '请填写服务器地址'
  if (!Number.isFinite(Number(form.port)) || Number(form.port) <= 0 || Number(form.port) > 65535) {
    return '端口必须是 1–65535'
  }
  switch (form.type) {
    case 'vless':
    case 'vmess':
      if (!form.uuid.trim()) return '请填写 UUID'
      if (form.security === 'reality' && !form.pbk.trim()) return 'REALITY 需要填写 Public Key'
      break
    case 'trojan':
    case 'hysteria2':
      if (!form.password) return '请填写密码'
      break
    case 'shadowsocks':
      if (!form.method) return '请选择加密方式'
      if (!form.password) return '请填写密码'
      break
    case 'tuic':
      if (!form.uuid.trim()) return '请填写 UUID'
      if (!form.password) return '请填写密码'
      break
  }
  return ''
}
