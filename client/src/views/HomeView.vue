<script setup lang="ts">
/**
 * 概览：一屏看清 sing-box 是否在跑、当前用哪个节点、走什么分流规则。
 * 只保留最常用的动作：启动 / 停止 / 重启、切换当前节点。
 */
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import { RouterLink } from 'vue-router'
import Button from 'primevue/button'
import InputText from 'primevue/inputtext'
import Select from 'primevue/select'
import Icon from '@/components/Icon.vue'
import ConnMonitor from '@/components/ConnMonitor.vue'
import { api } from '@/api/client'
import { getErrorMessage } from '@/api/errors'
import {
  runtimeApi,
  type ConnectionRow,
  type LatencyBlock,
  type LatencyItem,
  type LatencyTarget,
  type LatencyVia,
  type LogEntry,
  type NetworkInfo,
  type RuntimeSnapshot,
} from '@/api/runtime'
import { clockLabelSecs, fmtBytes, fmtNumber, fmtRate } from '@/api/format'
import {
  GROUP_META,
  MODE_META,
  PROXY_GROUP,
  fetchPolicy,
  groupLabel,
  parseRuleProfile,
  saveAndApply,
  setCurrentNodeInPolicy,
  type RuleProfile,
} from '@/api/simple'
import type { PolicyConfig, StatusInfo } from '@/api/types'
import { useToast } from '@/composables/useToast'
import { usePanelSettings } from '@/composables/usePanelSettings'

const toast = useToast()
const { settings: panelSettings } = usePanelSettings()

const status = ref<StatusInfo | null>(null)
const snap = ref<RuntimeSnapshot | null>(null)
const connections = ref<ConnectionRow[]>([])
const connsError = ref('')
const policy = ref<PolicyConfig | null>(null)
const loading = ref(false)
const switching = ref(false)
const error = ref('')
let timer: number | undefined
/** In-flight guards so a slow response never stacks overlapping polls. */
const pollBusy = { status: false, runtime: false, conns: false, network: false, logs: false }

async function loadStatus(): Promise<void> {
  if (pollBusy.status) return
  pollBusy.status = true
  try {
    status.value = await api.get<StatusInfo>('/api/v1/status')
  } catch {
    /* keep the last known state */
  } finally {
    pollBusy.status = false
  }
}

let runtimeFails = 0
async function loadRuntime(): Promise<void> {
  if (pollBusy.runtime) return
  pollBusy.runtime = true
  try {
    const res = await runtimeApi.overview()
    snap.value = res
    runtimeFails = 0
    // Pick up a newer cached round (e.g. refreshed from another tab) without
    // discarding values that are still waiting for their first refresh.
    if (res.latency && (!latencyBlock.value || res.latency.measured_at > latencyBlock.value.measured_at)) {
      latencyBlock.value = res.latency
    }
  } catch {
    // Two missed polls in a row: drop the snapshot instead of showing the last
    // rates as if they were still live.
    runtimeFails += 1
    if (runtimeFails >= 2) snap.value = null
  } finally {
    pollBusy.runtime = false
  }
}

const network = ref<NetworkInfo | null>(null)
const netError = ref('')
const natBusy = ref(false)
let netTimer: number | undefined

async function loadNetwork(): Promise<void> {
  if (pollBusy.network) return
  pollBusy.network = true
  try {
    network.value = await runtimeApi.network()
    netError.value = ''
  } catch (e) {
    netError.value = getErrorMessage(e)
  } finally {
    pollBusy.network = false
  }
}

async function probeNat(): Promise<void> {
  if (natBusy.value) return
  natBusy.value = true
  try {
    const res = await runtimeApi.probeNat()
    if (network.value) network.value = { ...network.value, nat: res.nat }
    if (res.nat.ok) toast.success(`NAT 类型：${res.nat.type} · ${res.nat.label}`)
    else toast.error(`NAT 检测失败：${res.nat.error || res.nat.label}`)
  } catch (e) {
    toast.error(`NAT 检测失败：${getErrorMessage(e)}`)
  } finally {
    natBusy.value = false
  }
}

async function loadConnections(): Promise<void> {
  if (pollBusy.conns) return
  pollBusy.conns = true
  try {
    const res = await runtimeApi.connections()
    const rows = res.items ?? []
    connections.value = rows
    // Sample per-client rates for the tiny inline sparklines.
    const hist: Record<string, { down: number[]; up: number[] }> = {}
    for (const g of groupClients(rows)) {
      const prev = clientHistory.value[g.ip]
      hist[g.ip] = {
        down: [...(prev?.down ?? []), g.down_rate].slice(-MAX_CLIENT_HISTORY),
        up: [...(prev?.up ?? []), g.up_rate].slice(-MAX_CLIENT_HISTORY),
      }
    }
    clientHistory.value = hist
    connsError.value = ''
  } catch (e) {
    connections.value = []
    connsError.value = getErrorMessage(e)
  } finally {
    pollBusy.conns = false
  }
}

async function loadPolicy(): Promise<void> {
  try {
    policy.value = await fetchPolicy()
  } catch (e) {
    error.value = getErrorMessage(e)
  }
}

async function reload(): Promise<void> {
  loading.value = true
  error.value = ''
  try {
    await Promise.all([loadStatus(), loadRuntime(), loadConnections(), loadPolicy(), loadNetwork()])
  } finally {
    loading.value = false
  }
}

/** Page load / refresh only restores the last cached latency readings; it
 *  never starts a probe round. Latency probing stays on the strip's own timer
 *  and refresh button so the page refresh and latency refresh are separate. */
async function initLatency(): Promise<void> {
  try {
    const res = await runtimeApi.latency()
    if (!latencyAlive) return
    if (res.targets?.length) latencyTargets.value = res.targets
    if (res.latency) latencyBlock.value = res.latency
  } catch {
    /* keep whatever the overview snapshot carried */
  }
  if (!latencyAlive) return
  if (!latencyBlock.value && latencyInterval.value > 0) void refreshLatency(false)
  else armLatencyTimer()
}

onMounted(() => {
  latencyAlive = true
  void reload()
  void loadLogs()
  timer = window.setInterval(() => {
    if (document.visibilityState !== 'visible') return
    void loadStatus()
    void loadRuntime()
    if (!connPaused.value) void loadConnections()
  }, 3000)
  netTimer = window.setInterval(() => {
    if (document.visibilityState === 'visible') void loadNetwork()
  }, 6000)
  logTimer = window.setInterval(() => {
    if (!logPaused.value && document.visibilityState === 'visible') void loadLogs()
  }, 3000)
  latencyInterval.value = readLatencyInterval()
  void initLatency()
})
onUnmounted(() => {
  // Stop the latency poller for good: an in-flight refresh must not re-arm the
  // timer from its `finally` block after the overview page has been left or
  // the user has signed out.
  latencyAlive = false
  clearLatencyTimer()
  if (timer !== undefined) window.clearInterval(timer)
  if (netTimer !== undefined) window.clearInterval(netTimer)
  if (logTimer !== undefined) window.clearInterval(logTimer)
  if (latencyClickTimer !== undefined) window.clearTimeout(latencyClickTimer)
})

const active = computed(() => status.value?.active ?? false)

/** Host memory usage from /api/v1/network (0 when the host stats are absent). */
const memPercent = computed(() => {
  const h = network.value?.host
  if (!h || !h.mem_total) return 0
  return Math.min(100, Math.round((h.mem_used / h.mem_total) * 100))
})
const kernelMemLabel = computed(() => {
  const bytes = snap.value?.memory_bytes ?? 0
  return bytes > 0 ? fmtBytes(bytes) : '—'
})

const profile = computed<RuleProfile | null>(() => (policy.value ? parseRuleProfile(policy.value) : null))
const modeInfo = computed(() => (profile.value ? MODE_META[profile.value.mode] : null))

const proxyGroup = computed(() => policy.value?.groups.find((g) => g.tag === PROXY_GROUP) ?? null)
const currentTag = computed(() => proxyGroup.value?.default || 'direct')
const currentGroup = computed(() => policy.value?.groups.find((g) => g.tag === currentTag.value) ?? null)

const nodeOptions = computed(() => {
  const members = proxyGroup.value?.members ?? ['direct']
  return members.map((tag) => ({
    label:
      tag === 'direct'
        ? '直连（不使用代理）'
        : GROUP_META[tag]
          ? `${groupLabel(tag)}（${tag}）`
          : tag,
    value: tag,
  }))
})

const currentNode = computed(() => policy.value?.nodes.find((n) => n.tag === currentTag.value) ?? null)
const currentNodeLabel = computed(() => {
  if (currentTag.value === 'direct') return '直连'
  const g = currentGroup.value
  if (g) return `${groupLabel(g.tag)}（${g.tag}）· ${g.strategy === 'selector' ? '当前选择 ' + (g.default || '—') : g.url || '自动选择'}`
  const n = currentNode.value
  return n ? `${n.tag} · ${n.type} ${n.server}:${n.server_port}` : currentTag.value
})

const proxyType = computed(() => {
  if (currentTag.value === 'direct') return 'direct'
  const g = currentGroup.value
  if (g) return g.strategy
  return currentNode.value?.type || '—'
})
const proxyAddress = computed(() => {
  if (currentTag.value === 'direct') return '本机直连'
  const g = currentGroup.value
  if (g) return g.strategy === 'urltest' || g.strategy === 'fallback' ? '自动选择最快节点' : '节点组'
  const n = currentNode.value
  return n ? `${n.server}:${n.server_port}` : '—'
})

async function changeCurrent(tag: string | undefined): Promise<void> {
  if (!policy.value || !tag || tag === currentTag.value || switching.value) return
  switching.value = true
  try {
    const next = setCurrentNodeInPolicy(policy.value, tag)
    const { policy: saved, outcome } = await saveAndApply(next, '切换当前节点')
    policy.value = saved
    if (outcome.ok) toast.success(`当前节点已切换为 ${tag === 'direct' ? '直连' : GROUP_META[tag] ? groupLabel(tag) : tag}`)
    else toast.error(`已保存，但应用失败：${outcome.message}`)
    window.setTimeout(() => void loadStatus(), 800)
  } catch (e) {
    toast.error(`切换失败：${getErrorMessage(e)}`)
  } finally {
    switching.value = false
  }
}

/* ------------------------------ MaoFan KPI cards --------------------------- */
const CONN_REF = 4096

function mbps(bytesPerSec: number): number {
  return (bytesPerSec * 8) / 1_000_000
}

function fmtMbps(bytesPerSec: number): string {
  const v = mbps(bytesPerSec)
  if (!Number.isFinite(v) || v <= 0) return '0.0'
  if (v >= 100) return v.toFixed(0)
  if (v >= 1) return v.toFixed(1)
  // Below 0.01 Mbps "0.00" would read as idle while the sub line shows real
  // traffic (e.g. 4 KB/s); make the tiny value explicit instead.
  if (v < 0.01) return '<0.01'
  return v.toFixed(2)
}

const downMbps = computed(() => (snap.value?.available ? fmtMbps(snap.value.download_rate) : '—'))
const upMbps = computed(() => (snap.value?.available ? fmtMbps(snap.value.upload_rate) : '—'))
function approxRate(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B/s'
  return `≈ ${fmtRate(bytes)}`
}
const downRateLabel = computed(() => (snap.value?.available ? approxRate(snap.value.download_rate) : '—'))
const upRateLabel = computed(() => (snap.value?.available ? approxRate(snap.value.upload_rate) : '—'))
const downTotalLabel = computed(() => (snap.value?.available ? `累计 ${fmtBytes(snap.value.download_total)}` : '—'))
const upTotalLabel = computed(() => (snap.value?.available ? `累计 ${fmtBytes(snap.value.upload_total)}` : '—'))

/** Last ~48 s of the Clash-style history series as a compact trend line for
 *  the rate cards. Returns SVG points + a closed area polygon in a 100×30 box. */
const RATE_SPARK_POINTS = 24
function rateSpark(dir: 'down' | 'up'): { line: string; area: string } {
  const hist = snap.value?.history ?? []
  const vals = hist
    .slice(-RATE_SPARK_POINTS)
    .map((p) => Math.max(0, Number(dir === 'down' ? p.down : p.up) || 0))
  if (!vals.length) return { line: '', area: '' }
  const vs = vals.length === 1 ? [vals[0], vals[0]] : vals
  const max = Math.max(...vs, 1)
  const H = 30
  const PAD = 4
  const pts = vs.map((v, i) => [
    (i / (vs.length - 1)) * 100,
    H - PAD - (v / max) * (H - PAD * 2),
  ] as const)
  const line = pts.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(' ')
  return { line, area: `0,${H} ${line} 100,${H}` }
}
const downSpark = computed(() => rateSpark('down'))
const upSpark = computed(() => rateSpark('up'))
/** Tooltip for the rate cards: what is measured, how often, and the running total. */
function rateTitle(dir: 'down' | 'up'): string {
  const s = snap.value
  if (!s?.available) return ''
  const name = dir === 'down' ? '下载' : '上传'
  const total = dir === 'down' ? s.download_total : s.upload_total
  return `经 sing-box 处理的实时${name}速率（约每 3 秒采样）\n累计${name} ${fmtBytes(total)}（自内核启动）`
}
const connCount = computed(() => snap.value?.connections ?? 0)
const connPct = computed(() => Math.min(100, (connCount.value / CONN_REF) * 100))
const connPctLabel = computed(() => `${connPct.value.toFixed(1)}%`)

const connMonitorOpen = ref(false)
const connPaused = ref(false)

function openConnMonitor(): void {
  connMonitorOpen.value = true
}

function toggleConnPause(): void {
  connPaused.value = !connPaused.value
  if (!connPaused.value) void loadConnections()
}

const nat = computed(() => network.value?.nat ?? null)
const natBadge = computed(() => {
  const n = nat.value
  if (!n) return { tone: 'info', label: '检测中…' }
  if (!n.ok) return { tone: 'warn', label: n.label || '检测失败' }
  return { tone: 'ok', label: `${n.type} · ${n.label}` }
})
const natAgo = computed(() => {
  const at = nat.value?.checked_at ?? 0
  if (!at) return '尚未检测'
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - at)
  if (diff < 60) return '刚刚'
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`
  return `${Math.floor(diff / 86400)} 天前`
})

/* ------------------------------ host status ------------------------------- */
/* ------------------------------ live kernel log --------------------------- */
const logs = ref<LogEntry[]>([])
const logError = ref('')
const logSource = ref('')
const logPaused = ref(false)
const logListEl = ref<HTMLElement | null>(null)
let logTimer: number | undefined

async function loadLogs(): Promise<void> {
  if (pollBusy.logs) return
  pollBusy.logs = true
  const el = logListEl.value
  const stick = !el || el.scrollHeight - el.scrollTop - el.clientHeight < 48
  try {
    const res = await runtimeApi.logs(120)
    logs.value = res.items ?? []
    logSource.value = res.source || ''
    logError.value = res.error || ''
  } catch (e) {
    logError.value = getErrorMessage(e)
  } finally {
    pollBusy.logs = false
  }
  await nextTick()
  if (stick && logListEl.value) logListEl.value.scrollTop = logListEl.value.scrollHeight
}

function toggleLogPause(): void {
  logPaused.value = !logPaused.value
  if (!logPaused.value) void loadLogs()
}

function logLevelLabel(level: string): string {
  const l = (level || 'info').toLowerCase()
  return l === 'warn' ? 'WARN' : l === 'error' ? 'ERROR' : l === 'debug' ? 'DEBUG' : 'INFO'
}

type LogFilter = 'all' | 'error' | 'warn' | 'info'
const LOG_FILTERS: { value: LogFilter; label: string }[] = [
  { value: 'all', label: '全部' },
  { value: 'error', label: '错误' },
  { value: 'warn', label: '警告' },
  { value: 'info', label: '信息' },
]
const logFilter = ref<LogFilter>('all')

const logCounts = computed(() => {
  const counts = { error: 0, warn: 0, info: 0, debug: 0 }
  for (const l of logs.value) {
    const lv = (l.level || 'info').toLowerCase()
    if (lv === 'error') counts.error++
    else if (lv === 'warn') counts.warn++
    else if (lv === 'debug') counts.debug++
    else counts.info++
  }
  return counts
})

const filteredLogs = computed(() => {
  if (logFilter.value === 'all') return logs.value
  if (logFilter.value === 'error') return logs.value.filter((l) => (l.level || '').toLowerCase() === 'error')
  if (logFilter.value === 'warn') return logs.value.filter((l) => (l.level || '').toLowerCase() === 'warn')
  return logs.value.filter((l) => !['error', 'warn'].includes((l.level || '').toLowerCase()))
})

function logFilterCount(f: LogFilter): number {
  if (f === 'all') return logs.value.length
  if (f === 'error') return logCounts.value.error
  if (f === 'warn') return logCounts.value.warn
  return logCounts.value.info + logCounts.value.debug
}

/** Older payloads / mock rows may still carry sing-box's own prefix. */
const LOG_PREFIX_RE =
  /^(?:[+-]\d{4}\s+)?(?:\d{4}-\d{2}-\d{2}\s+)?\d{2}:\d{2}:\d{2}\s+(?:TRACE|DEBUG|INFO|WARN|ERROR|FATAL|PANIC)\s+(?:\[[^\]]*\]\s*)?/

function logBody(l: LogEntry): string {
  const raw = (l.message || '').replace(LOG_PREFIX_RE, '').trim()
  const msg = raw || l.message || ''
  if (l.component && msg.startsWith(`${l.component}: `)) return msg.slice(l.component.length + 2)
  return msg
}

function logTime(l: LogEntry): string {
  // Touch the timezone setting so the log clock re-renders when it changes.
  void panelSettings.value.timezone
  if (l.ts) return clockLabelSecs(l.ts)
  if (l.time) return l.time
  return '--:--:--'
}

/* ------------------------------ clients table ------------------------------ */
interface ClientAgg {
  ip: string
  name: string
  count: number
  down_rate: number
  up_rate: number
  total: number
  networks: string[]
}
const MAX_CLIENT_HISTORY = 16
const clientHistory = ref<Record<string, { down: number[]; up: number[] }>>({})

function groupClients(rows: ConnectionRow[]): ClientAgg[] {
  const map = new Map<string, ClientAgg & { nets: Set<string> }>()
  for (const c of rows) {
    const ip = (c.source_ip || '').trim() || '未知来源'
    let g = map.get(ip)
    if (!g) {
      g = { ip, name: (c.device_name || '').trim(), count: 0, down_rate: 0, up_rate: 0, total: 0, networks: [], nets: new Set() }
      map.set(ip, g)
    } else if (!g.name) {
      g.name = (c.device_name || '').trim()
    }
    g.count += 1
    g.down_rate += c.download_rate ?? 0
    g.up_rate += c.upload_rate ?? 0
    g.total += (c.download ?? 0) + (c.upload ?? 0)
    if (c.network) g.nets.add(c.network.toLowerCase())
  }
  return [...map.values()]
    .map((g) => ({ ...g, networks: [...g.nets].sort() }))
    .sort((a, b) => b.down_rate + b.up_rate - (a.down_rate + a.up_rate) || b.total - a.total)
}

function sparkPoints(values: number[]): string {
  if (!values.length) return ''
  const vs = values.length === 1 ? [values[0], values[0]] : values
  const max = Math.max(...vs, 1)
  return vs
    .map((v, i) => `${((i / (vs.length - 1)) * 100).toFixed(1)},${(22 - (v / max) * 20).toFixed(1)}`)
    .join(' ')
}

const clients = computed(() =>
  groupClients(connections.value)
    .slice(0, 8)
    .map((g) => ({
      ...g,
      access: g.networks.length ? g.networks.map((n) => n.toUpperCase()).join(' / ') : '—',
      sparkDown: sparkPoints(clientHistory.value[g.ip]?.down ?? []),
      sparkUp: sparkPoints(clientHistory.value[g.ip]?.up ?? []),
    })),
)

/* --------------------------- live connection list ------------------------ */
const MAX_CONN_ROWS = 30
const visibleConnections = computed(() => connections.value.slice(0, MAX_CONN_ROWS))
const connCountLabel = computed(
  () => `共 ${connections.value.length} 个 · 显示前 ${visibleConnections.value.length} 个`,
)

function connRule(c: ConnectionRow): string {
  const rule = (c.rule || 'default').trim()
  const payload = (c.rule_payload || '').trim()
  const base = rule === 'default' ? '默认规则' : rule
  return payload ? `${base} · ${payload}` : base
}
function connBlocked(c: ConnectionRow): boolean {
  const rule = (c.rule || '').toLowerCase()
  if (rule === 'reject' || rule === 'block' || rule === 'reject-drop') return true
  return (c.chains ?? []).some((x) => ['block', 'reject', 'reject-drop'].includes(x.toLowerCase()))
}
/** Host part of a connection: the sniffed domain, or the destination IP. */
function connHost(c: ConnectionRow): string {
  if (c.host) return c.host
  const dest = (c.destination || '').trim()
  if (dest.startsWith('[')) {
    const end = dest.indexOf(']')
    return end > 0 ? dest.slice(1, end) : dest
  }
  const i = dest.lastIndexOf(':')
  return i > 0 ? dest.slice(0, i) : dest
}
/** Destination port (`:443`, `8.1.2.3:443` or `[v6]:443`). */
function connPort(c: ConnectionRow): string {
  const m = (c.destination || '').match(/:(\d+)$/)
  return m ? m[1] : ''
}
/** Short rule name: strips sing-box's `rule_set=x => route(y)` debug suffix. */
function connRuleLabel(c: ConnectionRow): string {
  const rule = (c.rule || '').trim()
  const m = rule.match(/^rule_set=(.+?)\s*=>/i)
  if (m) return m[1].trim()
  if (!rule || rule === 'default') return '默认规则'
  if (rule === 'final') return '默认 final'
  return rule.split(/\s*=>\s*/)[0]
}
/** Short outbound label: 直连 / 代理 / 拦截 / node tag. */
function connOutboundLabel(c: ConnectionRow): string {
  const chains = (c.chains ?? []).filter(Boolean)
  const last = (chains[chains.length - 1] || '').toLowerCase()
  if (['block', 'reject', 'reject-drop'].includes(last)) return '拦截'
  if (last === 'direct') return '直连'
  if (last === 'proxy') return '代理'
  if (chains.length) return chains[chains.length - 1]
  const m = (c.rule || '').match(/=>\s*route\(([^)]+)\)/i)
  return m ? m[1] : '—'
}
/** Full rule + chain for the tooltip. */
function connDetail(c: ConnectionRow): string {
  const parts = [connRule(c)]
  if (c.chains?.length) parts.push(c.chains.join(' → '))
  return parts.join(' · ')
}

/* ------------------------------ network latency --------------------------- */
const LATENCY_INTERVAL_KEY = 'sb.latency.interval'
const LATENCY_INTERVALS = [
  { label: '5 秒', value: 5 },
  { label: '10 秒', value: 10 },
  { label: '30 秒', value: 30 },
  { label: '关闭', value: 0 },
]
/** Delay before a single click refreshes, so a double click can cancel it. */
const LATENCY_CLICK_DELAY = 220
const MAX_LATENCY_TARGETS = 8
const DEFAULT_LATENCY_TIMEOUT = 5000
/** Default auto-refresh interval (seconds): 5 s keeps probe load low. */
const LATENCY_DEFAULT_INTERVAL = 5
/**
 * Abort a stuck probe round on the client so auto refresh can recover.
 * Must exceed the server's worst case: 5 s probe timeout + one 3 s retry,
 * times two waves because proxied targets share two concurrency slots.
 */
const LATENCY_REQUEST_TIMEOUT = 20000

const latencyBlock = ref<LatencyBlock | null>(null)
const latencyTargets = ref<LatencyTarget[]>([])
const latencyRefreshing = ref(false)
const latencyError = ref('')
const latencyInterval = ref(LATENCY_DEFAULT_INTERVAL)
/** Consecutive failed / all-null rounds; doubles the auto-refresh delay. */
const latencyFailStreak = ref(0)
let latencyTimer: number | undefined
let latencyClickTimer: number | undefined
/** True only while the overview page is mounted; guards all auto-refresh arming. */
let latencyAlive = false

function readLatencyInterval(): number {
  try {
    const raw = window.localStorage.getItem(LATENCY_INTERVAL_KEY)
    // `Number(null)` is 0, which would silently mean "off" on a first visit.
    if (raw !== null && raw !== '') {
      const value = Number(raw)
      if (LATENCY_INTERVALS.some((o) => o.value === value)) return value
    }
  } catch {
    /* storage unavailable */
  }
  return LATENCY_DEFAULT_INTERVAL
}

const latency = computed<LatencyItem[]>(
  () => latencyBlock.value?.items ?? snap.value?.latency?.items ?? [],
)

function latencyTone(v: number | null): string {
  if (v === null) return 'unknown'
  if (v < 150) return 'fast'
  if (v < 400) return 'good'
  return 'slow'
}

/**
 * sing-box answers 504 when its own probe deadline expires; 503 means the
 * dial/HTTP attempt failed outright. Only the former is "slow", so the strip
 * labels it 超时 instead of lumping both under 失败.
 */
function latencyIsTimeout(item: LatencyItem): boolean {
  // Careful: a 503 body echoes the probe URL (`...&timeout=3000`), so a bare
  // /timeout/ match would label every dial failure as a timeout too.
  return !!item.error && /504|gateway timeout|timed out|clash api \w+ timeout/i.test(item.error)
}

function latencyTitle(item: LatencyItem): string {
  const via = item.via === 'direct' ? '直连' : '经代理'
  const head = `${item.label} · ${via} · ${item.url}`
  if (item.value === null) {
    if (!item.error) return `${head}\n尚未测速`
    if (latencyIsTimeout(item)) {
      const secs = Math.round((item.timeout_ms || DEFAULT_LATENCY_TIMEOUT) / 100) / 10
      return `${head}\n测速超时：${secs} 秒内未完成（节点慢或抖动）\n${item.error}`
    }
    return `${head}\n测速失败：${item.error}`
  }
  if (item.value < 150) return `${head}\n延迟 ${item.value} ms · 快`
  if (item.value < 400) return `${head}\n延迟 ${item.value} ms · 正常`
  return `${head}\n延迟 ${item.value} ms · 偏慢`
}

function latencyWord(item: LatencyItem): string {
  if (item.value === null) {
    if (!item.error) return '未测'
    return latencyIsTimeout(item) ? '超时' : '失败'
  }
  const tone = latencyTone(item.value)
  if (tone === 'fast') return '快'
  if (tone === 'good') return '正常'
  return '偏慢'
}

/** Headline summary beside the title: average of the measured readings. */
const latencyOverall = computed(() => {
  const vals = latency.value.map((x) => x.value).filter((v): v is number => v !== null)
  if (!vals.length) {
    const allTimeout =
      latency.value.length > 0 && latency.value.every((x) => latencyIsTimeout(x))
    return {
      tone: 'unknown',
      label: latency.value.length ? (allTimeout ? '测速超时' : '测速失败') : '尚未测速',
    }
  }
  const avg = Math.round(vals.reduce((a, b) => a + b, 0) / vals.length)
  const tone = latencyTone(avg)
  const word = tone === 'fast' ? '整体流畅' : tone === 'good' ? '整体正常' : '整体偏慢'
  return { tone, label: `${word} · 平均 ${avg} ms` }
})

const latencySub = computed(() => {
  if (latencyRefreshing.value) return '正在测速…'
  const at = latencyBlock.value?.measured_at
  const updated = at ? `更新于 ${clockLabelSecs(Math.floor(at / 1000))}` : ''
  const slow = latencyFailStreak.value > 0 && latencyInterval.value > 0 ? '已自动降频' : ''
  return [updated, slow, '单击刷新 · 双击自定义'].filter(Boolean).join(' · ')
})

const latencyCols = computed(() => Math.min(Math.max(latency.value.length, 1), 4))
const latencyGridStyle = computed<Record<string, string>>(() => ({
  '--latency-cols': String(latencyCols.value),
}))

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const id = window.setTimeout(() => reject(new Error('测速超时，请稍后重试')), ms)
    promise.then(
      (value) => {
        window.clearTimeout(id)
        resolve(value)
      },
      (err) => {
        window.clearTimeout(id)
        reject(err)
      },
    )
  })
}

function clearLatencyTimer(): void {
  if (latencyTimer !== undefined) {
    window.clearTimeout(latencyTimer)
    latencyTimer = undefined
  }
}

/** Auto-refresh delay with exponential backoff after failures (max 60 s). */
function latencyDelayMs(): number {
  const base = latencyInterval.value * 1000
  const factor = 1 << Math.min(latencyFailStreak.value, 3)
  return Math.min(base * factor, 60000)
}

function scheduleLatencyNext(): void {
  clearLatencyTimer()
  if (!latencyAlive || latencyInterval.value <= 0) return
  latencyTimer = window.setTimeout(() => {
    latencyTimer = undefined
    if (!latencyAlive || latencyInterval.value <= 0) return
    if (document.visibilityState !== 'visible') {
      scheduleLatencyNext()
      return
    }
    void refreshLatency(false)
  }, latencyDelayMs())
}

function armLatencyTimer(): void {
  clearLatencyTimer()
  if (!latencyAlive || latencyInterval.value <= 0) return
  scheduleLatencyNext()
}

async function refreshLatency(manual = false): Promise<void> {
  if (!latencyAlive || latencyRefreshing.value) return
  latencyRefreshing.value = true
  try {
    const res = await withTimeout(runtimeApi.refreshLatency(manual), LATENCY_REQUEST_TIMEOUT)
    if (!latencyAlive) return
    latencyBlock.value = res.latency
    if (res.targets?.length) latencyTargets.value = res.targets
    latencyError.value = ''
    const items = res.latency?.items ?? []
    // All targets failing usually means the network/proxy is down: back off
    // instead of hammering the kernel every few seconds.
    const allFailed = items.length > 0 && items.every((it) => it.value === null)
    latencyFailStreak.value = allFailed ? Math.min(latencyFailStreak.value + 1, 4) : 0
  } catch (e) {
    if (!latencyAlive) return
    latencyError.value = getErrorMessage(e)
    latencyFailStreak.value = Math.min(latencyFailStreak.value + 1, 4)
    if (manual) toast.error(`测速失败：${latencyError.value}`)
  } finally {
    latencyRefreshing.value = false
    if (latencyAlive && latencyInterval.value > 0) scheduleLatencyNext()
  }
}

function setLatencyInterval(value: number): void {
  latencyInterval.value = value
  try {
    window.localStorage.setItem(LATENCY_INTERVAL_KEY, String(value))
  } catch {
    /* storage unavailable */
  }
  // Same-tab listeners (nodes page Fallback group) do not receive `storage`.
  window.dispatchEvent(new CustomEvent('sb:latency-interval', { detail: value }))
  if (value <= 0) {
    clearLatencyTimer()
    return
  }
  latencyFailStreak.value = 0
  armLatencyTimer()
  if (!latencyRefreshing.value) void refreshLatency(false)
}

/** Single click refreshes; the short wait lets a double click cancel it. */
function onLatencyClick(): void {
  if (latencyClickTimer !== undefined) window.clearTimeout(latencyClickTimer)
  latencyClickTimer = window.setTimeout(() => {
    latencyClickTimer = undefined
    void refreshLatency(true)
  }, LATENCY_CLICK_DELAY)
}

function onLatencyDblClick(): void {
  if (latencyClickTimer !== undefined) {
    window.clearTimeout(latencyClickTimer)
    latencyClickTimer = undefined
  }
  openLatencyEditor()
}

/* --------------------------- latency customize --------------------------- */
interface LatencyDraftRow {
  uid: number
  key: string
  label: string
  url: string
  via: LatencyVia
  timeout: string
}

const VIA_OPTIONS: { label: string; value: LatencyVia }[] = [
  { label: '经代理', value: 'proxy' },
  { label: '直连', value: 'direct' },
]

const latencyEditorOpen = ref(false)
const latencySaving = ref(false)
const latencyEditError = ref('')
const latencyDraft = ref<LatencyDraftRow[]>([])
let draftSeq = 0

function toLatencyDraft(t: LatencyTarget): LatencyDraftRow {
  return {
    uid: ++draftSeq,
    key: t.key ?? '',
    label: t.label,
    url: t.url,
    via: t.via === 'direct' ? 'direct' : 'proxy',
    timeout: String(t.timeout_ms || DEFAULT_LATENCY_TIMEOUT),
  }
}

function openLatencyEditor(): void {
  latencyEditError.value = ''
  const source: LatencyTarget[] = latencyTargets.value.length
    ? latencyTargets.value
    : latency.value.map((i) => ({
        key: i.key,
        label: i.label,
        url: i.url,
        via: i.via,
        timeout_ms: i.timeout_ms,
      }))
  latencyDraft.value = source.map(toLatencyDraft)
  latencyEditorOpen.value = true
  void nextTick(() => document.getElementById('latency-edit-title')?.focus())
}

function closeLatencyEditor(): void {
  if (latencySaving.value) return
  latencyEditorOpen.value = false
}

function addLatencyRow(): void {
  if (latencyDraft.value.length >= MAX_LATENCY_TARGETS) return
  latencyDraft.value.push({
    uid: ++draftSeq,
    key: '',
    label: '',
    url: 'https://',
    via: 'proxy',
    timeout: String(DEFAULT_LATENCY_TIMEOUT),
  })
}

function removeLatencyRow(uid: number): void {
  if (latencyDraft.value.length <= 1) return
  latencyDraft.value = latencyDraft.value.filter((r) => r.uid !== uid)
}

async function resetLatencyEditor(): Promise<void> {
  if (latencySaving.value) return
  latencySaving.value = true
  latencyEditError.value = ''
  try {
    const res = await runtimeApi.resetLatencyTargets()
    latencyTargets.value = res.targets
    latencyDraft.value = res.targets.map(toLatencyDraft)
    latencyEditorOpen.value = false
    await refreshLatency(true)
    toast.success('已恢复默认测速项')
  } catch (e) {
    latencyEditError.value = getErrorMessage(e)
  } finally {
    latencySaving.value = false
  }
}

async function saveLatencyEditor(): Promise<void> {
  if (latencySaving.value) return
  const rows = latencyDraft.value
  if (!rows.length) {
    latencyEditError.value = '至少保留一个测速项'
    return
  }
  if (rows.length > MAX_LATENCY_TARGETS) {
    latencyEditError.value = `最多 ${MAX_LATENCY_TARGETS} 个测速项`
    return
  }
  const payload: LatencyTarget[] = []
  for (let i = 0; i < rows.length; i++) {
    const r = rows[i]
    const label = r.label.trim()
    const url = r.url.trim()
    const timeout = Number(r.timeout)
    if (!label) {
      latencyEditError.value = `第 ${i + 1} 项缺少名称`
      return
    }
    if (!/^https:\/\/\S+$/i.test(url)) {
      latencyEditError.value = `「${label}」的测速地址必须以 https:// 开头`
      return
    }
    if (!Number.isFinite(timeout) || timeout < 500 || timeout > 10000) {
      latencyEditError.value = `「${label}」的超时需在 500–10000 毫秒之间`
      return
    }
    payload.push({
      key: r.key || undefined,
      label,
      url,
      via: r.via,
      timeout_ms: Math.round(timeout),
    })
  }
  latencySaving.value = true
  latencyEditError.value = ''
  try {
    const saved = await runtimeApi.saveLatencyTargets(payload)
    latencyTargets.value = saved.targets
    latencyEditorOpen.value = false
    await refreshLatency(true)
    toast.success('测速项已保存并刷新')
  } catch (e) {
    latencyEditError.value = getErrorMessage(e)
  } finally {
    latencySaving.value = false
  }
}
</script>

<template>
  <div>
    <div class="page-head">
      <div>
        <h1>概览</h1>
        <div class="sub">sing-box 运行状态与当前代理</div>
      </div>
      <span class="spacer"></span>
      <div class="page-meta">
        <span class="page-chip"><span class="page-chip-k">分流模式</span><strong>{{ modeInfo?.label ?? '—' }}</strong></span>
        <span class="page-chip"><span class="page-chip-k">当前节点</span><strong>{{ currentTag === 'direct' ? '直连' : currentTag }}</strong></span>
      </div>
      <Button class="btn btn-sm page-refresh" :loading="loading" :disabled="loading" @click="reload">
        <Icon v-if="!loading" name="refresh" :size="14" />
        刷新
      </Button>
    </div>

    <div v-if="error" class="alert error" role="alert" style="margin-bottom: 16px">{{ error }}</div>

    <section
      class="panel latency-panel latency-hero"
      :class="{ 'is-refreshing': latencyRefreshing }"
      aria-labelledby="latency-title"
      @click="onLatencyClick"
      @dblclick="onLatencyDblClick"
    >
      <div class="panel-head latency-hero-head">
        <span id="latency-title" class="panel-title">网络延迟</span>
        <span class="panel-sub" role="status" aria-live="polite">{{ latencySub }}</span>
        <span class="spacer"></span>
        <div class="latency-controls" @click.stop @dblclick.stop>
          <div class="latency-interval seg" role="group" aria-label="延迟自动刷新间隔">
            <button
              v-for="opt in LATENCY_INTERVALS"
              :key="opt.value"
              type="button"
              class="seg-item"
              :class="{ active: latencyInterval === opt.value }"
              :aria-pressed="latencyInterval === opt.value"
              @click="setLatencyInterval(opt.value)"
            >
              {{ opt.label }}
            </button>
          </div>
          <button
            type="button"
            class="latency-icon-btn"
            :class="{ spinning: latencyRefreshing }"
            aria-label="立即刷新延迟"
            title="立即刷新"
            :disabled="latencyRefreshing"
            @click="refreshLatency(true)"
          >
            <Icon name="refresh" :size="15" />
          </button>
          <button
            type="button"
            class="latency-icon-btn"
            aria-label="自定义测速项"
            title="自定义测速项（也可双击面板）"
            @click="openLatencyEditor"
          >
            <Icon name="settings" :size="15" />
          </button>
        </div>
        <span class="latency-overall" :class="latencyOverall.tone">{{ latencyOverall.label }}</span>
      </div>
      <div v-if="latencyError" class="field-error latency-error" role="alert">{{ latencyError }}</div>
      <div v-if="latency.length" class="latency-grid" :style="latencyGridStyle">
        <div
          v-for="item in latency"
          :key="item.key"
          class="latency-card"
          :class="`tone-${latencyTone(item.value)}`"
          :title="latencyTitle(item)"
        >
          <div class="latency-name">
            <span class="latency-name-text">{{ item.label }}</span>
            <span class="latency-tag" :class="latencyTone(item.value)">{{ latencyWord(item) }}</span>
          </div>
          <div class="latency-ms" :class="latencyTone(item.value)">
            {{ item.value === null ? '—' : item.value }}
            <span v-if="item.value !== null" class="metric-unit">ms</span>
            <span class="latency-via">{{ item.via === 'direct' ? '直连' : '代理' }}</span>
          </div>
          <span class="sr-only">{{ latencyTitle(item) }}</span>
        </div>
      </div>
      <div v-else class="latency-empty">暂无测速数据，点击刷新或开启自动测速</div>
    </section>

    <!-- MaoFan 风格总览：KPI 四卡（图标 + 标签 + 大数值，尽量少字） -->
    <div class="kpi-strip kpi-4 dash-kpi">
      <div class="kpi kpi-card kpi-rate down" :title="rateTitle('down')">
        <div class="kpi-head">
          <span class="kpi-ico down"><Icon name="arrow-down" :size="15" /></span>
          <span class="kpi-label">下载速率</span>
          <span class="kpi-rate-total">{{ downTotalLabel }}</span>
        </div>
        <div class="kpi-rate-main">
          <div class="kpi-value">{{ downMbps }}<span class="kpi-unit">Mbps</span></div>
          <svg
            v-if="downSpark.line"
            class="kpi-spark down"
            viewBox="0 0 100 30"
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            <polygon class="kpi-spark-area" :points="downSpark.area" />
            <polyline class="kpi-spark-line" :points="downSpark.line" />
          </svg>
        </div>
        <div class="kpi-sub">{{ downRateLabel }}</div>
      </div>
      <div class="kpi kpi-card kpi-rate up" :title="rateTitle('up')">
        <div class="kpi-head">
          <span class="kpi-ico up"><Icon name="arrow-up" :size="15" /></span>
          <span class="kpi-label">上传速率</span>
          <span class="kpi-rate-total">{{ upTotalLabel }}</span>
        </div>
        <div class="kpi-rate-main">
          <div class="kpi-value">{{ upMbps }}<span class="kpi-unit">Mbps</span></div>
          <svg
            v-if="upSpark.line"
            class="kpi-spark up"
            viewBox="0 0 100 30"
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            <polygon class="kpi-spark-area" :points="upSpark.area" />
            <polyline class="kpi-spark-line" :points="upSpark.line" />
          </svg>
        </div>
        <div class="kpi-sub">{{ upRateLabel }}</div>
      </div>
      <div class="kpi kpi-card">
        <div class="kpi-head">
          <span class="kpi-ico conn"><Icon name="connections" :size="15" /></span>
          <span class="kpi-label">连接数</span>
          <span class="spacer"></span>
          <button type="button" class="kpi-link" @click="openConnMonitor">查看明细 ›</button>
        </div>
        <div class="kpi-value">{{ fmtNumber(connCount) }}<span class="kpi-unit">/ {{ fmtNumber(CONN_REF) }}</span></div>
        <div class="kpi-bar-row">
          <span class="kpi-bar"><span class="kpi-bar-fill" :style="{ width: `${connPct}%` }"></span></span>
          <span class="kpi-bar-pct">{{ connPctLabel }}</span>
        </div>
      </div>
      <div class="kpi kpi-card kpi-nat">
        <div class="kpi-head">
          <span class="kpi-ico nat"><Icon name="globe" :size="15" /></span>
          <span class="kpi-label">NAT 类型</span>
          <span class="spacer"></span>
          <button type="button" class="kpi-link btn-nat" :disabled="natBusy" @click="probeNat">
            {{ natBusy ? '检测中…' : '测 NAT' }}
          </button>
        </div>
        <span class="kpi-nat-badge" :class="natBadge.tone">
          <span v-if="natBadge.tone === 'ok'" class="dot ok"></span>{{ natBadge.label }}
        </span>
        <div class="kpi-sub">WAN 口 · {{ natAgo }}</div>
      </div>
    </div>
    <div v-if="netError" class="field-error dash-net-error" role="alert">{{ netError }}</div>

    <!-- 上网信息（左）+ 当前代理（右） -->
    <div class="dash-grid dash-row-2">
      <section class="panel net-panel">
        <div class="panel-head">
          <span class="panel-title">上网信息</span>
          <span class="spacer"></span>
          <span class="badge" :class="active ? 'ok' : 'info'">
            <span class="dot" :class="active ? 'ok' : ''"></span>
            {{ active ? '网络在线' : '内核未运行' }}
          </span>
        </div>
        <div class="net-list">
          <div class="net-row">
            <span class="net-label">WAN IPv4</span>
            <span class="net-val mono">{{ network?.wan_ipv4 || '—' }}</span>
          </div>
          <div class="net-row">
            <span class="net-label">公网 IPv4</span>
            <span class="net-val mono">{{ network?.public_ipv4 || '获取中…' }}</span>
          </div>
          <div class="net-row">
            <span class="net-label">默认网关</span>
            <span class="net-val mono">{{ network?.gateway || '—' }}</span>
          </div>
          <div class="net-row">
            <span class="net-label">网关延迟</span>
            <span v-if="network?.gateway_rtt_ok && network.gateway_rtt_ms != null" class="net-badge">
              {{ network.gateway_rtt_ms }} ms
            </span>
            <span v-else class="net-val muted">—</span>
          </div>
          <div class="net-row">
            <span class="net-label">DNS 服务器</span>
            <span class="dns-chips">
              <span v-for="d in network?.dns ?? []" :key="d" class="dns-chip mono">{{ d }}</span>
              <span v-if="!(network?.dns ?? []).length" class="net-val muted">—</span>
            </span>
          </div>
          <div class="net-row">
            <span class="net-label">IPv6</span>
            <span
              v-if="network?.ipv6"
              class="net-val mono net-ipv6-val"
              :title="network.ipv6_prefix ? `IPv6 前缀长度 /${network.ipv6_prefix}` : undefined"
            >{{ network.ipv6 }}<span v-if="network.ipv6_prefix" class="net-prefix">/{{ network.ipv6_prefix }}</span></span>
            <span v-else class="net-val muted">未启用</span>
          </div>
        </div>
        <div class="net-mem-strip" :title="`主机内存占用 ${memPercent}% · 内核进程 ${kernelMemLabel}`">
          <span class="net-mem-label">内存占用</span>
          <span v-if="network?.host?.mem_total" class="net-mem-main">
            <span class="net-mem-text mono">{{ fmtBytes(network.host.mem_used) }} / {{ fmtBytes(network.host.mem_total) }}</span>
            <span class="net-mem-bar" role="img" :aria-label="`内存占用 ${memPercent}%`">
              <span class="net-mem-fill" :class="{ warn: memPercent >= 80, bad: memPercent >= 92 }" :style="{ width: memPercent + '%' }"></span>
            </span>
            <strong class="net-mem-pct">{{ memPercent }}%</strong>
            <span class="net-mem-kernel">内核 {{ kernelMemLabel }}</span>
          </span>
          <span v-else class="net-val muted">—</span>
        </div>
      </section>

      <section class="panel col-fill current-proxy-panel">
        <div class="panel-head">
          <span class="panel-title">当前代理</span>
          <span class="spacer"></span>
          <RouterLink class="btn btn-sm" to="/rules">分流规则</RouterLink>
          <RouterLink class="btn btn-sm" to="/nodes">管理节点</RouterLink>
        </div>
        <div class="field">
          <label class="field-label" for="current-node">当前节点</label>
          <Select
            input-id="current-node"
            :model-value="currentTag"
            :options="nodeOptions"
            option-label="label"
            option-value="value"
            :disabled="switching"
            @update:model-value="changeCurrent"
          />
        </div>
        <div class="net-list proxy-list">
          <div class="net-row">
            <span class="net-label">节点类型</span>
            <span class="proxy-type mono">{{ proxyType }}</span>
          </div>
          <div class="net-row">
            <span class="net-label">节点地址</span>
            <span class="net-val mono" :title="currentNodeLabel">{{ proxyAddress }}</span>
          </div>
          <div class="net-row">
            <span class="net-label">分流模式</span>
            <span class="net-val">{{ modeInfo?.label || '—' }}</span>
          </div>
        </div>
        <div v-if="modeInfo" class="proxy-note">
          <Icon name="shield" :size="14" />
          <span>{{ modeInfo.desc }}</span>
        </div>
      </section>
    </div>

    <!-- 客户端 + 实时连接（合并为左右两栏） -->
    <div class="dash-grid dash-row-3">
      <section class="panel clients-panel cc-panel">
        <div class="panel-head">
          <span class="panel-title">客户端</span>
          <span class="badge ok"><span class="dot ok"></span>在线 {{ clients.length }}</span>
          <span class="spacer"></span>
          <button type="button" class="link-btn client-detail-btn" @click="openConnMonitor">查看明细 ›</button>
        </div>
        <div class="cc-split">
          <div class="cc-col cc-clients">
            <div class="cc-sub">
              <span class="cc-sub-title">按设备聚合</span>
              <span class="cc-sub-meta">{{ connections.length }} 条活动连接</span>
            </div>
            <div class="client-table">
              <div class="client-head">
                <span>设备</span>
                <span>接入方式</span>
                <span>下载</span>
                <span>上传</span>
                <span class="ta-r">今日流量</span>
              </div>
              <div v-for="c in clients" :key="c.ip" class="client-row">
                <div class="client-dev">
                  <span class="client-ico"><Icon name="server" :size="15" /></span>
                  <div class="client-dev-text">
                    <div class="client-ip" :class="{ mono: !c.name }" :title="c.name ? `${c.name} · ${c.ip}` : c.ip">{{ c.name || c.ip }}</div>
                    <div class="client-sub">{{ c.name ? `${c.ip} · ` : '' }}{{ c.count }} 条连接</div>
                  </div>
                </div>
                <span class="client-access">{{ c.access }}</span>
                <div class="client-metric">
                  <span class="client-rate down">{{ fmtMbps(c.down_rate) }} Mbps</span>
                  <svg class="mini-spark" viewBox="0 0 100 24" preserveAspectRatio="none" aria-hidden="true">
                    <polyline
                      :points="c.sparkDown"
                      fill="none"
                      stroke="var(--down)"
                      stroke-width="1.4"
                      vector-effect="non-scaling-stroke"
                      stroke-linejoin="round"
                      stroke-linecap="round"
                    />
                  </svg>
                </div>
                <div class="client-metric">
                  <span class="client-rate up">{{ fmtMbps(c.up_rate) }} Mbps</span>
                  <svg class="mini-spark" viewBox="0 0 100 24" preserveAspectRatio="none" aria-hidden="true">
                    <polyline
                      :points="c.sparkUp"
                      fill="none"
                      stroke="var(--up)"
                      stroke-width="1.4"
                      vector-effect="non-scaling-stroke"
                      stroke-linejoin="round"
                      stroke-linecap="round"
                    />
                  </svg>
                </div>
                <span class="client-total">{{ fmtBytes(c.total) }}</span>
              </div>
              <div v-if="!clients.length" class="empty client-empty">暂无活动客户端</div>
            </div>
          </div>
          <div class="cc-col cc-conns">
            <div class="cc-sub">
              <span class="cc-sub-title">实时连接</span>
              <span class="cc-sub-meta">{{ connCountLabel }}</span>
            </div>
            <div
              id="live-connections"
              class="conn-list"
              tabindex="0"
              role="region"
              aria-label="实时连接列表，可滚动"
            >
              <div v-for="c in visibleConnections" :key="c.id" class="conn-row" :class="{ blocked: connBlocked(c) }">
                <div class="conn-line conn-line-1">
                  <span class="conn-host" :title="c.host || c.destination">{{ connHost(c) }}</span>
                  <span v-if="connPort(c)" class="conn-port mono">:{{ connPort(c) }}</span>
                  <span class="spacer"></span>
                  <span class="conn-net">{{ (c.network || 'tcp').toUpperCase() }}</span>
                  <span class="conn-rate down" :class="{ zero: !(c.download_rate ?? 0) }">↓ {{ fmtRate(c.download_rate ?? 0) }}</span>
                  <span class="conn-rate up" :class="{ zero: !(c.upload_rate ?? 0) }">↑ {{ fmtRate(c.upload_rate ?? 0) }}</span>
                </div>
                <div class="conn-line conn-line-2">
                  <span class="conn-route" :title="connDetail(c)">
                    <span class="conn-chip conn-chip-rule">{{ connRuleLabel(c) }}</span>
                    <span class="conn-arrow" aria-hidden="true">→</span>
                    <span class="conn-chip conn-chip-out">{{ connOutboundLabel(c) }}</span>
                  </span>
                  <span class="spacer"></span>
                  <span class="conn-total" :title="`累计 ↓ ${fmtBytes(c.download)} · ↑ ${fmtBytes(c.upload)}`">↓ {{ fmtBytes(c.download) }} · ↑ {{ fmtBytes(c.upload) }}</span>
                </div>
              </div>
              <div v-if="!visibleConnections.length" class="conn-empty">{{ connsError || '暂无活动连接' }}</div>
            </div>
          </div>
        </div>
      </section>
    </div>

    <!-- 实时日志 -->
    <section class="panel log-panel home-log-panel" aria-labelledby="live-logs-title">
      <div class="panel-head log-head">
        <span id="live-logs-title" class="panel-title">实时日志</span>
        <span class="panel-sub">sing-box 内核日志 · 每 3 秒自动刷新</span>
        <span class="spacer"></span>
        <span class="badge" :class="logPaused ? 'info' : 'ok'">
          <span class="dot" :class="logPaused ? '' : 'ok'"></span>
          {{ logPaused ? '已暂停' : '实时' }}
        </span>
        <Button class="btn btn-sm" @click="toggleLogPause">{{ logPaused ? '继续' : '暂停' }}</Button>
        <Button class="btn btn-sm" title="立即刷新日志" @click="loadLogs">
          <Icon name="refresh" :size="13" />
          刷新
        </Button>
      </div>
      <div class="log-toolbar">
        <div class="log-filter seg" role="group" aria-label="日志级别筛选">
          <button
            v-for="f in LOG_FILTERS"
            :key="f.value"
            type="button"
            class="seg-item"
            :class="{ active: logFilter === f.value }"
            :aria-pressed="logFilter === f.value"
            @click="logFilter = f.value"
          >
            {{ f.label }}
            <span
              v-if="logFilterCount(f.value) > 0"
              class="log-count"
              :class="{ bad: f.value === 'error', warn: f.value === 'warn' }"
            >{{ logFilterCount(f.value) }}</span>
          </button>
        </div>
        <span class="spacer"></span>
        <span class="log-summary">
          <span v-if="logCounts.error" class="log-sum-error">错误 {{ logCounts.error }}</span>
          <span v-if="logCounts.warn" class="log-sum-warn">警告 {{ logCounts.warn }}</span>
          <span v-if="!logCounts.error && !logCounts.warn" class="log-sum-ok">无错误与警告</span>
        </span>
      </div>
      <div
        id="live-logs"
        ref="logListEl"
        class="log-list"
        tabindex="0"
        role="log"
        aria-live="off"
        aria-label="sing-box 实时日志"
      >
        <div
          v-for="(l, i) in filteredLogs"
          :key="`${i}-${l.ts ?? l.time}-${l.message.slice(0, 16)}`"
          class="log-row"
          :class="`level-${l.level}`"
          :title="l.raw || l.message"
        >
          <span class="log-time mono">{{ logTime(l) }}</span>
          <span class="log-level">{{ logLevelLabel(l.level) }}</span>
          <span class="log-body">
            <span v-if="l.component" class="log-comp mono">{{ l.component }}</span>
            <span class="log-msg mono">{{ logBody(l) }}</span>
            <span v-if="l.elapsed" class="log-elapsed mono">{{ l.elapsed }}</span>
          </span>
        </div>
        <div v-if="!filteredLogs.length" class="log-empty">
          {{ logError || (logFilter === 'all' ? '暂无日志' : '当前筛选下暂无日志') }}
        </div>
      </div>
      <div class="log-foot">
        <span>{{ logSource === 'journalctl' ? '来源 journalctl -u sing-box' : logSource === 'mock' ? '演示日志数据' : '日志来源 —' }}</span>
        <span class="spacer"></span>
        <span>{{ logFilter === 'all' ? `显示最近 ${logs.length} 条` : `筛选显示 ${filteredLogs.length} / ${logs.length} 条` }}</span>
      </div>
    </section>

    <!-- 实时连接监控：KPI「查看明细」打开 -->
    <ConnMonitor
      v-if="connMonitorOpen"
      :connections="connections"
      :paused="connPaused"
      :error="connsError"
      :mock="snap?.mock"
      @close="connMonitorOpen = false"
      @refresh="loadConnections"
      @toggle-pause="toggleConnPause"
    />

    <!-- 自定义测速项：双击延迟面板或点齿轮打开 -->
    <div
      v-if="latencyEditorOpen"
      class="modal-backdrop"
      @click.self="closeLatencyEditor"
      @keydown.esc.stop="closeLatencyEditor"
    >
      <div
        class="modal latency-edit-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="latency-edit-title"
        :aria-busy="latencySaving"
      >
        <div class="modal-head">
          <div class="latency-edit-head">
            <div id="latency-edit-title" class="panel-title" tabindex="-1">自定义测速项</div>
            <p>「直连」直接测本机到目标，「经代理」走当前代理节点；国内站点建议直连</p>
          </div>
          <span class="spacer"></span>
          <button
            type="button"
            class="node-edit-x"
            aria-label="关闭自定义测速项"
            :disabled="latencySaving"
            @click="closeLatencyEditor"
          >
            ×
          </button>
        </div>
        <div class="modal-body">
          <div class="latency-edit-cols" aria-hidden="true">
            <span>名称</span>
            <span>测速地址（https://）</span>
            <span>线路</span>
            <span>超时 (ms)</span>
            <span></span>
          </div>
          <div v-for="(row, i) in latencyDraft" :key="row.uid" class="latency-edit-row">
            <InputText
              v-model="row.label"
              :id="`latency-label-${i}`"
              :aria-label="`第 ${i + 1} 项名称`"
              placeholder="如 百度"
              maxlength="24"
            />
            <InputText
              v-model="row.url"
              :id="`latency-url-${i}`"
              :aria-label="`第 ${i + 1} 项测速地址`"
              placeholder="https://www.baidu.com"
              spellcheck="false"
              autocomplete="off"
            />
            <Select
              v-model="row.via"
              :input-id="`latency-via-${i}`"
              :options="VIA_OPTIONS"
              option-label="label"
              option-value="value"
              :aria-label="`第 ${i + 1} 项线路`"
            />
            <InputText
              v-model="row.timeout"
              :id="`latency-timeout-${i}`"
              :aria-label="`第 ${i + 1} 项超时`"
              inputmode="numeric"
              placeholder="5000"
            />
            <button
              type="button"
              class="latency-row-del"
              :aria-label="`删除第 ${i + 1} 项`"
              :disabled="latencyDraft.length <= 1"
              @click="removeLatencyRow(row.uid)"
            >
              <Icon name="close" :size="14" />
            </button>
          </div>
          <div class="latency-edit-add">
            <Button
              class="btn btn-sm"
              :disabled="latencyDraft.length >= MAX_LATENCY_TARGETS || latencySaving"
              @click="addLatencyRow"
            >
              <Icon name="plus" :size="14" />
              添加测速项
            </Button>
            <span class="field-hint">最多 {{ MAX_LATENCY_TARGETS }} 项 · 测速由内核执行，仅支持 https:// 地址</span>
          </div>
          <div v-if="latencyEditError" class="field-error latency-edit-error" role="alert">
            {{ latencyEditError }}
          </div>
        </div>
        <div class="modal-foot">
          <Button class="btn" label="恢复默认" :disabled="latencySaving" @click="resetLatencyEditor" />
          <span class="spacer"></span>
          <Button class="btn" label="取消" :disabled="latencySaving" @click="closeLatencyEditor" />
          <Button
            class="btn btn-primary"
            label="保存并测速"
            :loading="latencySaving"
            :disabled="latencySaving"
            @click="saveLatencyEditor"
          />
        </div>
      </div>
    </div>
  </div>
</template>
