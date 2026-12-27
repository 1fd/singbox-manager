import { api } from './client'
import type { DelayHistory, MetaInfo, PlanResponse, Task } from './types'

export interface HistoryPoint {
  t: number
  up: number
  down: number
  conns: number
  mem: number
}

export interface DnsStats {
  source: string
  queries: number
  blocked: number
  avg_ms: number | null
  top_blocked: { domain: string; count: number }[]
}

export type LatencyVia = 'direct' | 'proxy'

/** One reading in the overview latency strip. */
export interface LatencyItem {
  key: string
  label: string
  url: string
  via: LatencyVia
  timeout_ms: number
  value: number | null
  /** Kernel error for this probe; null when the probe succeeded. */
  error?: string | null
}

/** Result of one latency probe round (`measured_at` is unix milliseconds). */
export interface LatencyBlock {
  measured_at: number
  items: LatencyItem[]
}

/** Editable probe target as accepted by `PUT /api/v1/runtime/latency`. */
export interface LatencyTarget {
  key?: string
  label: string
  url: string
  via: LatencyVia
  timeout_ms: number
}

export interface RuntimeSnapshot {
  available: boolean
  mock: boolean
  error?: string
  clash_api: string
  connections: number
  memory_bytes: number
  upload_total: number
  download_total: number
  upload_rate: number
  download_rate: number
  history: HistoryPoint[]
  dns: DnsStats
  latency: LatencyBlock | null
}

export interface ConnectionRow {
  id: string
  host: string | null
  /** LAN client address from the Clash API metadata (may be null). */
  source_ip?: string | null
  /** Friendly device label when known (mock data / future DHCP lookup). */
  device_name?: string | null
  destination: string
  network: string | null
  rule: string | null
  rule_payload: string
  chains: string[]
  upload: number
  download: number
  /** Bytes per second since the previous poll; 0 on the first sighting. */
  upload_rate?: number
  download_rate?: number
  start: string | null
}

export interface ConnectionList {
  items: ConnectionRow[]
  total: number
  mock: boolean
}

export interface LogEntry {
  /** Unix seconds when known (mock data); real journal lines carry `time`. */
  ts?: number
  /** Display clock `HH:MM:SS` extracted by the backend. */
  time: string
  level: 'info' | 'warn' | 'error' | 'debug' | string
  /** Message body without sing-box's clock/level/request prefix. */
  message: string
  /** Leading source token, e.g. `dns`, `router`, `outbound/direct[direct]`. */
  component?: string | null
  /** sing-box request id from `[id elapsed]`. */
  req?: string | null
  /** Elapsed time from `[id elapsed]`, e.g. `0ms` / `5.0s`. */
  elapsed?: string | null
  /** Original raw line, used as a tooltip. */
  raw?: string | null
}

export interface LogList {
  items: LogEntry[]
  mock: boolean
  source: string
  error?: string | null
}

export interface ProxyGroup {
  name: string
  type: string
  now: string | null
  all: string[]
  history: { delay?: number }[]
}

export interface ProxyNode {
  name: string
  type: string
  now: string | null
  all: string[]
  history: { delay?: number }[]
}

export interface ProxyList {
  groups: ProxyGroup[]
  nodes: ProxyNode[]
  mock: boolean
}

export interface Traffic {
  upload: number
  download: number
  total: number
  expire: number
}

export interface Subscription {
  id: string
  name: string
  url: string
  enabled: boolean
  format: string
  interval_secs: number
  user_agent: string
  prune: boolean
  last_update: string | null
  last_error: string | null
  node_count: number
  traffic: Traffic | null
}

export interface SubscriptionInput {
  name: string
  url: string
  enabled: boolean
  format: string
  interval_secs: number
  user_agent: string
  prune: boolean
}

export interface GeoAsset {
  kind: string
  name: string
  file: string
  path: string
  size: number
  format: string
  rule_set_tag: string | null
  modified: string | null
  valid: boolean
}

export interface GeoStatus {
  dir: string
  mock: boolean
  assets: GeoAsset[]
  rule_sets: unknown[]
  defaults: { geoip: string; geosite: string }
}

export interface FirewallStatus {
  backend: string
  active: boolean
  policy_route: boolean
  table: string
  ruleset_path: string
  detail: string | null
  mock: boolean
}

export interface FirewallPlan {
  mode: string
  port: number
  table: string
  content: string
  commands: string[]
  warnings: string[]
}

/** The sing-box inbound that backs the transparent-proxy rules. */
export interface FirewallInbound {
  present: boolean
  port: number
  /** Tag of the created/adopted inbound; empty when mode is off. */
  tag?: string
  /** Human-readable result line, empty when nothing was synced. */
  note?: string
}

export interface ExitProbeResult {
  probed: number
  failed: number
  results: { tag: string; exit: import('./types').ExitInfo }[]
  errors: { tag: string; error: string }[]
}

/** One node's download-speed measurement (bytes/s + time to first byte). */
export interface SpeedInfo {
  bytes_per_sec: number
  bytes: number
  latency_ms: number
  total_ms: number
}

export interface SpeedProbeResult {
  probed: number
  failed: number
  results: { tag: string; speed: SpeedInfo }[]
  errors: { tag: string; error: string }[]
}

export interface NatInfo {
  type: string
  label: string
  ok: boolean
  checked_at: number
  error?: string | null
}

export interface NetworkHost {
  cpu_percent: number
  cpu_cores: number
  cpu_model: string
  cpu_freq_mhz: number
  mem_used: number
  mem_total: number
  disk_used: number
  disk_total: number
  disk_free: number
  temp_c: number | null
  tcp_congestion: string
}

export interface NetworkInfo {
  mock: boolean
  hostname: string
  kernel: string
  uptime_secs: number
  wan_ipv4: string
  public_ipv4: string
  gateway: string
  gateway_rtt_ms: number | null
  gateway_rtt_ok: boolean
  ipv6: string
  ipv6_prefix: string
  dns: string[]
  tun_active: boolean
  nat: NatInfo | null
  host: NetworkHost
}

export interface TrafficHistoryPoint {
  t: number
  down: number
  up: number
}

export interface TrafficHistorySeries {
  range: string
  bucket_secs: number
  points: TrafficHistoryPoint[]
  mock: boolean
}

export const runtimeApi = {
  overview: () => api.get<RuntimeSnapshot>('/api/v1/runtime/overview'),
  /** Current latency targets + the last measured block (no probing). */
  latency: () =>
    api.get<{ targets: LatencyTarget[]; latency: LatencyBlock | null }>('/api/v1/runtime/latency'),
  /** Probe every configured target right now and return fresh readings. */
  refreshLatency: (force = false) =>
    api.post<{ targets: LatencyTarget[]; latency: LatencyBlock }>(
      `/api/v1/runtime/latency/refresh${force ? '?force=1' : ''}`,
    ),
  saveLatencyTargets: (targets: LatencyTarget[]) =>
    api.put<{ targets: LatencyTarget[] }>('/api/v1/runtime/latency', { targets }),
  resetLatencyTargets: () =>
    api.post<{ targets: LatencyTarget[] }>('/api/v1/runtime/latency/reset'),
  connections: () => api.get<ConnectionList>('/api/v1/runtime/connections'),
  /** Recent kernel log lines (journalctl in real mode, synthetic in mock). */
  logs: (limit = 120) => api.get<LogList>(`/api/v1/runtime/logs?limit=${limit}`),
  closeOne: (id: string) => api.del<{ message: string }>(`/api/v1/runtime/connections/${encodeURIComponent(id)}`),
  closeAll: () => api.del<{ message: string }>('/api/v1/runtime/connections'),
  proxies: () => api.get<ProxyList>('/api/v1/runtime/proxies'),
  delay: (target: string, url?: string, timeoutMs = 0) =>
    api.post<{ target: string; delay: number }>('/api/v1/runtime/delay', {
      target,
      url: url ?? '',
      timeout_ms: timeoutMs,
    }),
  /** Empty `tags` probes every enabled node with a real outbound. */
  exitProbe: (tags: string[] = []) =>
    api.post<ExitProbeResult>('/api/v1/runtime/exit/probe', { tags }),
  /** Download-speed probe through each node (empty `url` = Fallback default). */
  speed: (tags: string[], url = '', timeoutMs = 0) =>
    api.post<SpeedProbeResult>('/api/v1/runtime/speed', { tags, url, timeout_ms: timeoutMs }),
  /** Host + network telemetry for the overview dashboard. */
  network: () => api.get<NetworkInfo>('/api/v1/network'),
  /** Run a fresh STUN NAT probe. */
  probeNat: () => api.post<{ nat: NatInfo }>('/api/v1/network/nat'),
  /** Persisted traffic samples for the 今日 / 7 天 chart tabs. */
  trafficHistory: (range: 'today' | 'week') =>
    api.get<TrafficHistorySeries>(`/api/v1/runtime/traffic-history?range=${range}`),
  delayHistory: (hours = 24, tags: string[] = []) =>
    api.get<DelayHistory>(
      `/api/v1/runtime/delay/history?hours=${hours}${tags.length ? `&tags=${encodeURIComponent(tags.join(','))}` : ''}`,
    ),
  version: () => api.get<Record<string, unknown>>('/api/v1/runtime/version'),
}

export const subscriptionApi = {
  list: () => api.get<{ items: Subscription[] }>('/api/v1/subscriptions'),
  create: (body: SubscriptionInput) => api.post<Subscription>('/api/v1/subscriptions', body),
  update: (id: string, body: SubscriptionInput) =>
    api.put<Subscription>(`/api/v1/subscriptions/${encodeURIComponent(id)}`, body),
  remove: (id: string) => api.del<void>(`/api/v1/subscriptions/${encodeURIComponent(id)}`),
  test: (url: string, format: string) =>
    api.post<{ count: number; sample: string[]; format: string; traffic: Traffic | null }>(
      '/api/v1/subscriptions/test',
      { url, format, user_agent: '' },
    ),
  refresh: (id: string) =>
    api.post<{ subscription: Subscription; merged: { added: number; updated: number; removed: number }; nodes: number }>(
      `/api/v1/subscriptions/${encodeURIComponent(id)}/refresh`,
    ),
}

export const geoApi = {
  status: () => api.get<GeoStatus>('/api/v1/geo'),
  install: (kind: string, name = '') => api.post<Record<string, unknown>>('/api/v1/geo/install', { kind, name }),
  remove: (kind: string, name = '') => api.post<{ message: string }>('/api/v1/geo/remove', { kind, name }),
}

/** One custom rule-set source (`data/rulesets.json` + downloaded file). */
export interface CustomRuleSet {
  id: string
  tag: string
  name: string
  url: string
  /** `binary` (.srs), `source` (.json) or `surge` (Surge RULE-SET / DOMAIN-SET, converted to source JSON on download). */
  format: string
  enabled: boolean
  file: string
  path: string
  size: number
  modified: string | null
  installed: boolean
  updated_at: string
  checked_at: string
  fetched_via: string
  last_error: string
}

export interface RuleSetInput {
  id: string
  tag: string
  name: string
  url: string
  format: string
  enabled: boolean
}

export interface RuleSetView {
  items: CustomRuleSet[]
  dir: string
  max: number
  last_run: string | null
  builtin: { kind: string; name: string; tag: string; url: string }[]
  /** Set when saving left the applied config out of sync (auto-apply failed). */
  apply_error?: string
}

export interface RuleSetRefreshOutcome {
  updated: string[]
  unchanged: string[]
  failed: { tag: string; error: string }[]
  applied: boolean
  apply_error?: string
}

export const rulesetsApi = {
  list: () => api.get<RuleSetView>('/api/v1/rulesets'),
  save: (items: RuleSetInput[]) => api.put<RuleSetView>('/api/v1/rulesets', { items }),
  /** Re-download managed + custom rule-sets, recompile & apply when changed. */
  refresh: () => api.post<RuleSetRefreshOutcome>('/api/v1/rulesets/refresh'),
}

export interface DownloadPreset {
  key: string
  label: string
  prefix: string
}

export interface DownloadSettings {
  preset: string
  prefix: string
  effective: string
  presets: DownloadPreset[]
  /** Sample URLs with the saved preference applied. */
  sample: { kernel: string; geo: string }
  /** Un-rewritten sample URLs (used to preview an unsaved selection). */
  sample_raw?: { kernel: string; geo: string }
}

/** GitHub download acceleration preference (kernel, Geo assets, rule-sets). */
export const downloadApi = {
  get: () => api.get<DownloadSettings>('/api/v1/settings/download'),
  save: (body: { preset: string; prefix: string }) =>
    api.put<DownloadSettings>('/api/v1/settings/download', body),
}

export const firewallApi = {
  status: () => api.get<FirewallStatus>('/api/v1/firewall'),
  plan: (mode: string, port: number, allow_ports: number[]) =>
    api.post<{ plan: FirewallPlan; inbound: FirewallInbound }>(
      '/api/v1/firewall/plan',
      { mode, port, allow_ports },
    ),
  apply: (mode: string, port: number, allow_ports: number[]) =>
    api.post<{
      plan: FirewallPlan
      log: string[]
      applied: boolean
      inbound: FirewallInbound
      task: { id: string } | null
      apply_error: string | null
    }>('/api/v1/firewall/apply', { mode, port, allow_ports }),
  stop: () => api.post<{
    log: string[]
    applied: boolean
    removed_inbounds: string[]
    task: { id: string } | null
    apply_error: string | null
  }>('/api/v1/firewall/stop'),
}

/** State of the DNS upstream guard: watches a custom `local` upstream and
 *  switches `final_dns` to the `default` fallback when it stops answering. */
export interface DnsGuardStatus {
  active: boolean
  degraded: boolean
  healthy: boolean | null
  upstream: string
  fallback: string
  failures: number
  recover_streak: number
  last_check: string
  last_error: string
  probe_supported: boolean
  foreign: string
  foreign_degraded: boolean
  foreign_healthy: boolean | null
  foreign_probe_supported: boolean
  foreign_failures: number
  foreign_recover_streak: number
}

export const dnsApi = {
  status: () => api.get<DnsGuardStatus>('/api/v1/dns/status'),
  /** Run one probe + transition right now (the 「立即检测」 button). */
  check: () => api.post<DnsGuardStatus>('/api/v1/dns/check'),
}

export const policyApi = {  importNodes: (body: {
    content: string
    url: string
    format: string
    user_agent: string
    prefix: string
  }) => api.post<import('./types').ImportResult>('/api/v1/policy/nodes/import', body),
}

export const authApi = {
  changePassword: (currentPassword: string, newPassword: string) =>
    api.post<{ message: string; user: string }>('/api/v1/auth/change-password', {
      current_password: currentPassword,
      new_password: newPassword,
    }),
}

export const metaApi = {
  get: () => api.get<MetaInfo>('/api/v1/meta'),
}

export interface ReleaseItem {
  version: string
  published_at: string
  prerelease: boolean
  current: boolean
}

/** Kernel releases + online upgrade. `upgrade('')` lets the backend pick the
 *  latest release; the UI always passes an explicit version it has shown. */
export const lifecycleApi = {
  releases: () =>
    api.get<{ items: ReleaseItem[]; total: number; source: string }>('/api/v1/releases'),
  upgrade: (version: string) => api.post<Task>('/api/v1/lifecycle/upgrade', { version }),
  task: (id: string) => api.get<Task>(`/api/v1/tasks/${encodeURIComponent(id)}`),
}

export const planApi = {
  get: () => api.get<PlanResponse>('/api/v1/policy/plan'),
  apply: (restart: boolean, planId: string) =>
    api.post<{ task?: { id: string }; restart: boolean; config: unknown }>('/api/v1/policy/apply', {
      reason: 'apply policy from web console',
      restart,
      plan_id: planId,
    }),
}
