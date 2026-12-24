<script setup lang="ts">
/**
 * 实时连接监控弹窗（概览 KPI「查看明细」打开）。
 *
 * 两种视图：关系图（左终端 → 右目标，曲线宽度表示实时速率）与连接列表。
 * 所有统计都从概览已经轮询的 `connections` 派生，不额外请求后端。
 */
import { computed, onMounted, ref } from 'vue'
import Icon from '@/components/Icon.vue'
import type { ConnectionRow } from '@/api/runtime'
import { fmtBytes, fmtRate } from '@/api/format'

const props = defineProps<{
  connections: ConnectionRow[]
  paused: boolean
  error?: string
  mock?: boolean
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'refresh'): void
  (e: 'toggle-pause'): void
}>()

type ViewMode = 'graph' | 'list'
type ProtoFilter = 'all' | 'tcp' | 'udp'
type StateFilter = 'all' | 'established' | 'closing'
type GroupBy = 'ip' | 'port' | 'subnet'
type SortBy = 'count' | 'traffic'
type Scope = 'wan' | 'all'

const CONN_POOL = 65_536

const view = ref<ViewMode>('graph')
const proto = ref<ProtoFilter>('all')
const stateFilter = ref<StateFilter>('all')
const scope = ref<Scope>('wan')
const groupBy = ref<GroupBy>('ip')
const sortBy = ref<SortBy>('count')
const deviceFilter = ref('')
const query = ref('')

const PROTO_OPTIONS: { value: ProtoFilter; label: string }[] = [
  { value: 'all', label: '全部' },
  { value: 'tcp', label: 'TCP' },
  { value: 'udp', label: 'UDP' },
]
const STATE_OPTIONS: { value: StateFilter; label: string }[] = [
  { value: 'all', label: '全部状态' },
  { value: 'established', label: '已建立' },
  { value: 'closing', label: '等待关闭' },
]
const GROUP_OPTIONS: { value: GroupBy; label: string }[] = [
  { value: 'ip', label: '目标 IP' },
  { value: 'port', label: '端口' },
  { value: 'subnet', label: '24 网段' },
]
const SORT_OPTIONS: { value: SortBy; label: string }[] = [
  { value: 'count', label: '按连接数' },
  { value: 'traffic', label: '按流量' },
]
const SCOPE_OPTIONS: { value: Scope; label: string }[] = [
  { value: 'wan', label: '仅外网' },
  { value: 'all', label: '含内网' },
]

/* ------------------------------ row helpers ------------------------------- */
function sourceIp(c: ConnectionRow): string {
  return (c.source_ip || '').trim()
}

function isLocalSource(ip: string): boolean {
  return !ip || ip === '127.0.0.1' || ip === '::1' || ip === 'localhost'
}

function deviceKey(c: ConnectionRow): string {
  const ip = sourceIp(c)
  return isLocalSource(ip) ? 'local' : ip
}

const deviceNames = computed(() => {
  const map = new Map<string, string>()
  for (const c of props.connections) {
    const key = deviceKey(c)
    if (!map.has(key) && c.device_name) map.set(key, c.device_name)
  }
  return map
})

function deviceName(key: string): string {
  if (key === 'local') return '路由器自身'
  return deviceNames.value.get(key) || key
}

function isPrivateHost(host: string): boolean {
  const h = host.trim().toLowerCase()
  if (!h || h === 'localhost') return true
  if (/^10\./.test(h) || /^127\./.test(h) || /^192\.168\./.test(h)) return true
  if (/^172\.(1[6-9]|2\d|3[01])\./.test(h)) return true
  if (/^169\.254\./.test(h) || /^fe80:/.test(h) || /^f[cd]/.test(h) || h === '::1') return true
  return false
}

function destIp(c: ConnectionRow): string {
  const d = (c.destination || '').trim()
  if (d.startsWith('[')) {
    const end = d.indexOf(']')
    return end > 0 ? d.slice(1, end) : d
  }
  const idx = d.lastIndexOf(':')
  return idx > 0 ? d.slice(0, idx) : d
}

function destPort(c: ConnectionRow): string {
  const d = (c.destination || '').trim()
  const idx = d.lastIndexOf(':')
  return idx > 0 ? d.slice(idx + 1) : ''
}

function protoOf(c: ConnectionRow): 'tcp' | 'udp' | 'other' {
  const n = (c.network || '').toLowerCase()
  if (n === 'tcp') return 'tcp'
  if (n === 'udp') return 'udp'
  return 'other'
}

function isClosing(c: ConnectionRow): boolean {
  const rule = (c.rule || '').toLowerCase()
  if (rule === 'reject' || rule === 'block' || rule === 'reject-drop') return true
  return (c.chains ?? []).some((x) => ['block', 'reject', 'reject-drop'].includes(x.toLowerCase()))
}

function stateOf(c: ConnectionRow): 'established' | 'closing' {
  return isClosing(c) ? 'closing' : 'established'
}

function downRate(c: ConnectionRow): number {
  return c.download_rate ?? 0
}
function upRate(c: ConnectionRow): number {
  return c.upload_rate ?? 0
}

function targetKey(c: ConnectionRow): string {
  const ip = destIp(c)
  if (groupBy.value === 'port') {
    const port = destPort(c)
    return port ? `${ip}:${port}` : ip
  }
  if (groupBy.value === 'subnet') {
    const parts = ip.split('.')
    if (parts.length === 4 && parts.every((p) => /^\d+$/.test(p))) return `${parts[0]}.${parts[1]}.${parts[2]}.0/24`
    return ip
  }
  return ip || '未知目标'
}

/* ------------------------------ scope + summary --------------------------- */
const scoped = computed(() => {
  const q = query.value.trim().toLowerCase()
  return props.connections.filter((c) => {
    if (scope.value === 'wan' && isPrivateHost(destIp(c))) return false
    if (q) {
      const key = deviceKey(c)
      const hay = [deviceName(key), key, c.host || '', c.destination || '', destPort(c)]
        .join(' ')
        .toLowerCase()
      if (!hay.includes(q)) return false
    }
    return true
  })
})

const summary = computed(() => {
  const rows = scoped.value
  let tcp = 0
  let tcpEst = 0
  let tcpClose = 0
  let udp = 0
  let other = 0
  for (const c of rows) {
    const p = protoOf(c)
    if (p === 'tcp') {
      tcp++
      if (stateOf(c) === 'closing') tcpClose++
      else tcpEst++
    } else if (p === 'udp') {
      udp++
    } else {
      other++
    }
  }
  const total = rows.length
  const poolPct = Math.min(100, (total / CONN_POOL) * 100)
  return {
    total,
    tcp,
    tcpEst,
    tcpClose,
    udp,
    other,
    poolPct: poolPct < 10 ? poolPct.toFixed(1) : poolPct.toFixed(0),
  }
})

/* ------------------------------ filters ----------------------------------- */
const baseFiltered = computed(() =>
  scoped.value.filter((c) => {
    if (proto.value !== 'all' && protoOf(c) !== proto.value) return false
    if (stateFilter.value !== 'all' && stateOf(c) !== stateFilter.value) return false
    return true
  }),
)

interface DeviceAgg {
  key: string
  name: string
  ip: string
  count: number
  down: number
  up: number
  rate: number
}

const devices = computed<DeviceAgg[]>(() => {
  const map = new Map<string, DeviceAgg>()
  for (const c of baseFiltered.value) {
    const key = deviceKey(c)
    let d = map.get(key)
    if (!d) {
      d = {
        key,
        name: deviceName(key),
        ip: key === 'local' ? '本机回环' : key,
        count: 0,
        down: 0,
        up: 0,
        rate: 0,
      }
      map.set(key, d)
    }
    d.count++
    d.down += downRate(c)
    d.up += upRate(c)
    d.rate += downRate(c) + upRate(c)
  }
  return [...map.values()].sort((a, b) => b.rate - a.rate || b.count - a.count)
})

const filtered = computed(() => {
  if (!deviceFilter.value) return baseFiltered.value
  return baseFiltered.value.filter((c) => deviceKey(c) === deviceFilter.value)
})

/* ------------------------------ targets & edges --------------------------- */
interface TargetAgg {
  id: string
  label: string
  protocols: string[]
  count: number
  deviceCount: number
  down: number
  up: number
  rate: number
  closing: boolean
}

const targets = computed<TargetAgg[]>(() => {
  const map = new Map<string, TargetAgg & { devices: Set<string>; protos: Set<string>; closeCount: number }>()
  for (const c of filtered.value) {
    const id = targetKey(c)
    let t = map.get(id)
    if (!t) {
      t = {
        id,
        label: id,
        protocols: [],
        count: 0,
        deviceCount: 0,
        down: 0,
        up: 0,
        rate: 0,
        closing: false,
        devices: new Set(),
        protos: new Set(),
        closeCount: 0,
      }
      map.set(id, t)
    }
    t.count++
    t.devices.add(deviceKey(c))
    t.protos.add(protoOf(c).toUpperCase())
    t.down += downRate(c)
    t.up += upRate(c)
    t.rate += downRate(c) + upRate(c)
    if (stateOf(c) === 'closing') t.closeCount++
  }
  const list = [...map.values()].map((t) => ({
    id: t.id,
    label: t.label,
    protocols: [...t.protos],
    count: t.count,
    deviceCount: t.devices.size,
    down: t.down,
    up: t.up,
    rate: t.rate,
    closing: t.closeCount === t.count,
  }))
  return list.sort((a, b) =>
    sortBy.value === 'traffic' ? b.down + b.up - (a.down + a.up) || b.count - a.count : b.count - a.count || b.rate - a.rate,
  )
})

interface EdgeAgg {
  id: string
  device: string
  target: string
  count: number
  down: number
  up: number
  rate: number
  closing: boolean
}

const edges = computed<EdgeAgg[]>(() => {
  const map = new Map<string, EdgeAgg & { closeCount: number }>()
  for (const c of filtered.value) {
    const d = deviceKey(c)
    const t = targetKey(c)
    const id = `${d}|${t}`
    let e = map.get(id)
    if (!e) {
      e = { id, device: d, target: t, count: 0, down: 0, up: 0, rate: 0, closing: false, closeCount: 0 }
      map.set(id, e)
    }
    e.count++
    e.down += downRate(c)
    e.up += upRate(c)
    e.rate += downRate(c) + upRate(c)
    if (stateOf(c) === 'closing') e.closeCount++
  }
  return [...map.values()]
    .map((e) => ({
      id: e.id,
      device: e.device,
      target: e.target,
      count: e.count,
      down: e.down,
      up: e.up,
      rate: e.rate,
      closing: e.closeCount === e.count,
    }))
    .sort((a, b) => b.rate - a.rate || b.count - a.count)
})

const MAX_GRAPH_NODES = 7
const MAX_GRAPH_EDGES = 13

const graphDevices = computed(() => {
  const list = deviceFilter.value ? devices.value.filter((d) => d.key === deviceFilter.value) : devices.value
  return list.slice(0, MAX_GRAPH_NODES)
})

const graphTargets = computed(() => {
  const allowed = new Set(graphDevices.value.map((d) => d.key))
  const totals = new Map<string, { target: TargetAgg; rate: number; count: number }>()
  const byId = new Map(targets.value.map((t) => [t.id, t]))
  for (const e of edges.value) {
    if (!allowed.has(e.device)) continue
    const t = byId.get(e.target)
    if (!t) continue
    const cur = totals.get(e.target)
    if (cur) {
      cur.rate += e.rate
      cur.count += e.count
    } else {
      totals.set(e.target, { target: t, rate: e.rate, count: e.count })
    }
  }
  return [...totals.values()]
    .sort((a, b) => b.rate - a.rate || b.count - a.count)
    .slice(0, MAX_GRAPH_NODES)
    .map((x) => x.target)
})

const graphTargetIds = computed(() => new Set(graphTargets.value.map((t) => t.id)))
const graphDeviceIds = computed(() => new Set(graphDevices.value.map((d) => d.key)))

const graphEdges = computed(() =>
  edges.value
    .filter((e) => graphDeviceIds.value.has(e.device) && graphTargetIds.value.has(e.target))
    .slice(0, MAX_GRAPH_EDGES),
)

const hiddenTargets = computed(() => Math.max(0, targets.value.length - graphTargets.value.length))

const graphHeight = computed(() => Math.max(graphDevices.value.length, graphTargets.value.length, 1) * 56 + 12)

function nodeTop(index: number, count: number): string {
  const n = Math.max(count, 1)
  return `${((index + 0.5) / n) * 100}%`
}

function deviceIndexOf(key: string): number {
  return graphDevices.value.findIndex((d) => d.key === key)
}
function targetIndexOf(id: string): number {
  return graphTargets.value.findIndex((t) => t.id === id)
}

interface GraphEdge {
  id: string
  deviceKey: string
  targetId: string
  path: string
  y1: number
  y2: number
  color: string
  width: number
  closing: boolean
}

const graphPaths = computed<GraphEdge[]>(() => {
  const dCount = graphDevices.value.length
  const tCount = graphTargets.value.length
  if (!dCount || !tCount) return []
  const maxRate = Math.max(...graphEdges.value.map((e) => e.rate), 1)
  return graphEdges.value
    .map((e) => {
      const di = deviceIndexOf(e.device)
      const ti = targetIndexOf(e.target)
      if (di < 0 || ti < 0) return null
      const y1 = ((di + 0.5) / dCount) * 100
      const y2 = ((ti + 0.5) / tCount) * 100
      const bend = 36 + Math.min(26, Math.abs(y2 - y1) * 0.4)
      const path = `M 0 ${y1.toFixed(2)} C ${bend} ${y1.toFixed(2)}, ${100 - bend} ${y2.toFixed(2)}, 100 ${y2.toFixed(2)}`
      const color = e.closing ? 'var(--warn)' : e.down >= e.up ? 'var(--down)' : 'var(--up)'
      const width = 1.1 + Math.min(3.4, Math.log10(1 + (e.rate / maxRate) * 100) * 1.5)
      return {
        id: e.id,
        deviceKey: e.device,
        targetId: e.target,
        path,
        y1,
        y2,
        color,
        width,
        closing: e.closing,
      }
    })
    .filter((x): x is GraphEdge => x !== null)
})

interface EdgePill {
  id: string
  top: string
  text: string
  tone: 'down' | 'up' | 'closing'
}

const edgePills = computed<EdgePill[]>(() => {
  const pills: EdgePill[] = []
  for (const p of graphPaths.value) {
    if (pills.length >= 4) break
    const e = graphEdges.value.find((x) => x.id === p.id)
    if (!e || e.rate <= 0) continue
    const tone: EdgePill['tone'] = e.closing ? 'closing' : e.down >= e.up ? 'down' : 'up'
    const arrow = tone === 'up' ? '↑' : '↓'
    pills.push({
      id: p.id,
      top: `${((p.y1 + p.y2) / 2).toFixed(2)}%`,
      text: e.closing ? '等待关闭' : `${arrow} ${fmtRate(Math.max(e.down, e.up))}`,
      tone,
    })
  }
  return pills
})

function targetTone(t: TargetAgg): string {
  if (t.closing) return 'closing'
  return t.down >= t.up ? 'down' : 'up'
}

function targetRate(t: TargetAgg): string {
  const v = Math.max(t.down, t.up)
  if (v <= 0) return '—'
  return `${t.down >= t.up ? '↓' : '↑'} ${fmtRate(v)}`
}

function deviceRate(d: DeviceAgg): string {
  return d.rate > 0 ? fmtRate(d.rate) : '—'
}

function nodeShare(d: DeviceAgg): number {
  const max = Math.max(...devices.value.map((x) => x.rate), 1)
  return Math.max(6, Math.round((d.rate / max) * 100))
}

function targetShare(t: TargetAgg): number {
  const max = Math.max(...targets.value.map((x) => x.rate), 1)
  return Math.max(6, Math.round((t.rate / max) * 100))
}

function toggleDevice(key: string): void {
  deviceFilter.value = deviceFilter.value === key ? '' : key
}

function resetOrder(): void {
  deviceFilter.value = ''
  sortBy.value = 'count'
  query.value = ''
}

const listRows = computed(() =>
  [...filtered.value].sort((a, b) => downRate(b) + upRate(b) - (downRate(a) + upRate(a))),
)

function rowDevice(c: ConnectionRow): { name: string; ip: string } {
  const key = deviceKey(c)
  return { name: deviceName(key), ip: key === 'local' ? '本机回环' : key }
}

function rowRule(c: ConnectionRow): string {
  const rule = (c.rule || 'default').trim()
  const payload = (c.rule_payload || '').trim()
  const base = rule === 'default' ? '默认规则' : rule
  return payload ? `${base}(${payload})` : base
}

onMounted(() => {
  document.getElementById('conn-monitor-title')?.focus()
})
</script>

<template>
  <div class="modal-backdrop" @click.self="emit('close')">
    <div
      class="modal conn-monitor"
      role="dialog"
      aria-modal="true"
      aria-labelledby="conn-monitor-title"
      tabindex="-1"
      @keydown.esc.stop="emit('close')"
    >
      <div class="modal-head cm-head">
        <span class="cm-title-ico"><Icon name="connections" :size="16" /></span>
        <div id="conn-monitor-title" class="panel-title" tabindex="-1">实时连接监控</div>
        <span class="cm-total-badge">共 {{ baseFiltered.length }} 条</span>
        <span class="spacer"></span>
        <div class="seg cm-view-seg" role="group" aria-label="视图切换">
          <button
            type="button"
            class="seg-item"
            :class="{ active: view === 'graph' }"
            :aria-pressed="view === 'graph'"
            @click="view = 'graph'"
          >
            关系图
          </button>
          <button
            type="button"
            class="seg-item"
            :class="{ active: view === 'list' }"
            :aria-pressed="view === 'list'"
            @click="view = 'list'"
          >
            连接列表
          </button>
        </div>
        <button type="button" class="cm-tool-btn" :class="{ active: paused }" @click="emit('toggle-pause')">
          {{ paused ? '继续刷新' : '暂停刷新' }}
        </button>
        <button type="button" class="cm-tool-btn" @click="emit('refresh')">
          <Icon name="refresh" :size="13" />
          刷新
        </button>
        <button type="button" class="node-edit-x" aria-label="关闭实时连接监控" @click="emit('close')">
          <Icon name="close" :size="16" />
        </button>
      </div>

      <div class="modal-body cm-body">
        <div v-if="error" class="alert error" role="alert">{{ error }}</div>

        <!-- summary cards -->
        <div class="cm-summary">
          <div class="cm-sum-card">
            <span class="cm-sum-label">TCP 连接</span>
            <strong class="cm-sum-value">{{ summary.tcp }}</strong>
            <span class="cm-sum-sub">已建立 {{ summary.tcpEst }} · 等待关闭 {{ summary.tcpClose }}</span>
          </div>
          <div class="cm-sum-card">
            <span class="cm-sum-label">UDP 连接</span>
            <strong class="cm-sum-value">{{ summary.udp }}</strong>
            <span class="cm-sum-sub">活跃会话 {{ summary.udp }}</span>
          </div>
          <div class="cm-sum-card">
            <span class="cm-sum-label">其他协议</span>
            <strong class="cm-sum-value">{{ summary.other }}</strong>
            <span class="cm-sum-sub">ICMP / 其他</span>
          </div>
          <div class="cm-sum-card">
            <span class="cm-sum-label">连接池占用</span>
            <strong class="cm-sum-value">{{ summary.poolPct }}%</strong>
            <span class="cm-sum-sub">{{ summary.total }} / {{ CONN_POOL.toLocaleString() }}</span>
            <span class="cm-pool-bar"><span class="cm-pool-fill" :style="{ width: `${summary.poolPct}%` }"></span></span>
          </div>
        </div>

        <!-- device chips -->
        <div class="cm-section-label">按终端聚合 · 点击筛选</div>
        <div class="cm-devices" role="group" aria-label="按终端筛选">
          <button
            type="button"
            class="cm-dev-card cm-dev-all"
            :class="{ active: deviceFilter === '' }"
            :aria-pressed="deviceFilter === ''"
            @click="deviceFilter = ''"
          >
            <span class="cm-dev-ico"><Icon name="globe" :size="15" /></span>
            <span class="cm-dev-name">全部设备</span>
            <span class="cm-dev-count">{{ baseFiltered.length }}</span>
            <span class="cm-dev-bar"><span class="cm-dev-fill" style="width: 100%"></span></span>
          </button>
          <button
            v-for="d in devices"
            :key="d.key"
            type="button"
            class="cm-dev-card"
            :class="{ active: deviceFilter === d.key }"
            :aria-pressed="deviceFilter === d.key"
            @click="toggleDevice(d.key)"
          >
            <span class="cm-dev-ico"><Icon name="server" :size="15" /></span>
            <span class="cm-dev-name" :title="`${d.name} · ${d.ip}`">{{ d.name }} {{ d.count }} 条</span>
            <span class="cm-dev-bar"><span class="cm-dev-fill" :style="{ width: `${nodeShare(d)}%` }"></span></span>
          </button>
        </div>

        <!-- filters -->
        <div class="cm-filters">
          <div class="seg cm-filter-seg" role="group" aria-label="协议筛选">
            <button
              v-for="o in PROTO_OPTIONS"
              :key="o.value"
              type="button"
              class="seg-item"
              :class="{ active: proto === o.value }"
              :aria-pressed="proto === o.value"
              @click="proto = o.value"
            >
              {{ o.label }}
            </button>
          </div>
          <div class="seg cm-filter-seg" role="group" aria-label="状态筛选">
            <button
              v-for="o in STATE_OPTIONS"
              :key="o.value"
              type="button"
              class="seg-item"
              :class="{ active: stateFilter === o.value }"
              :aria-pressed="stateFilter === o.value"
              @click="stateFilter = o.value"
            >
              {{ o.label }}
            </button>
          </div>
          <span class="spacer"></span>
          <label class="cm-search">
            <Icon name="search" :size="14" />
            <input id="cm-search" v-model="query" type="search" placeholder="搜索设备名、IP 或端口…" autocomplete="off" spellcheck="false" />
          </label>
        </div>
        <div class="cm-filters cm-filters-2">
          <span class="cm-filter-group">
            <span class="cm-filter-label">聚合</span>
            <div class="seg cm-filter-seg" role="group" aria-label="聚合方式">
              <button
                v-for="o in GROUP_OPTIONS"
                :key="o.value"
                type="button"
                class="seg-item"
                :class="{ active: groupBy === o.value }"
                :aria-pressed="groupBy === o.value"
                @click="groupBy = o.value"
              >
                {{ o.label }}
              </button>
            </div>
          </span>
          <span class="cm-filter-group">
            <span class="cm-filter-label">排序</span>
            <div class="seg cm-filter-seg" role="group" aria-label="排序方式">
              <button
                v-for="o in SORT_OPTIONS"
                :key="o.value"
                type="button"
                class="seg-item"
                :class="{ active: sortBy === o.value }"
                :aria-pressed="sortBy === o.value"
                @click="sortBy = o.value"
              >
                {{ o.label }}
              </button>
            </div>
          </span>
          <span class="cm-filter-group">
            <span class="cm-filter-label">范围</span>
            <div class="seg cm-filter-seg" role="group" aria-label="范围">
              <button
                v-for="o in SCOPE_OPTIONS"
                :key="o.value"
                type="button"
                class="seg-item"
                :class="{ active: scope === o.value }"
                :aria-pressed="scope === o.value"
                @click="scope = o.value"
              >
                {{ o.label }}
              </button>
            </div>
          </span>
          <span class="spacer"></span>
          <button type="button" class="cm-reset" @click="resetOrder">重新排序</button>
        </div>

        <!-- graph view -->
        <div v-if="view === 'graph'" class="cm-graph-wrap" :style="{ minHeight: `${graphHeight}px` }">
          <div v-if="!graphDevices.length || !graphTargets.length" class="cm-empty">
            {{ error || '没有匹配的连接' }}
          </div>
          <template v-else>
            <svg class="cm-edges" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
              <path
                v-for="p in graphPaths"
                :key="p.id"
                :d="p.path"
                fill="none"
                :stroke="p.color"
                :stroke-width="p.width"
                :stroke-dasharray="p.closing ? '5 4' : undefined"
                stroke-linecap="round"
                vector-effect="non-scaling-stroke"
                :opacity="p.closing ? 0.7 : 0.85"
              />
            </svg>

            <div class="cm-graph-col cm-left">
              <button
                v-for="(d, i) in graphDevices"
                :key="d.key"
                type="button"
                class="cm-node cm-node-dev"
                :class="{ active: deviceFilter === d.key }"
                :style="{ top: nodeTop(i, graphDevices.length) }"
                :title="`${d.name} · ${d.ip} · ${d.count} 条连接`"
                @click="toggleDevice(d.key)"
              >
                <span class="cm-node-ico"><Icon name="server" :size="14" /></span>
                <span class="cm-node-main">
                  <span class="cm-node-name">{{ d.name }}</span>
                  <span class="cm-node-sub">{{ d.ip }} · {{ d.count }} 条 · {{ deviceRate(d) }}</span>
                </span>
                <span class="cm-node-bar"><span class="cm-node-fill" :style="{ width: `${nodeShare(d)}%` }"></span></span>
              </button>
            </div>

            <div class="cm-graph-col cm-right">
              <div
                v-for="(t, i) in graphTargets"
                :key="t.id"
                class="cm-node cm-node-target"
                :class="`tone-${targetTone(t)}`"
                :style="{ top: nodeTop(i, graphTargets.length) }"
                :title="`${t.label} · ${t.protocols.join('/')} · ${t.count} 条`"
              >
                <span class="cm-node-ico"><Icon name="globe" :size="14" /></span>
                <span class="cm-node-main">
                  <span class="cm-node-name mono">{{ t.label }}</span>
                  <span class="cm-node-sub">{{ t.protocols.join('/') }} · {{ t.count }} 条 · {{ t.deviceCount }} 台</span>
                </span>
                <span class="cm-node-rate">{{ targetRate(t) }}</span>
                <span class="cm-node-bar"><span class="cm-node-fill" :style="{ width: `${targetShare(t)}%` }"></span></span>
              </div>
            </div>

            <div class="cm-pills" aria-hidden="true">
              <span
                v-for="p in edgePills"
                :key="p.id"
                class="cm-pill"
                :class="`tone-${p.tone}`"
                :style="{ top: p.top }"
              >
                {{ p.text }}
              </span>
            </div>
          </template>
        </div>

        <!-- list view -->
        <div v-else class="cm-list" tabindex="0" aria-label="连接明细列表，可滚动">
          <div class="cm-list-head">
            <span>设备</span>
            <span>目标</span>
            <span>协议</span>
            <span>规则</span>
            <span class="ta-r">下载</span>
            <span class="ta-r">上传</span>
            <span class="ta-r">累计</span>
          </div>
          <div
            v-for="c in listRows"
            :key="c.id"
            class="cm-list-row"
            :class="{ closing: isClosing(c) }"
          >
            <span class="cm-list-dev">
              <span class="cm-list-name">{{ rowDevice(c).name }}</span>
              <span class="cm-list-ip mono">{{ rowDevice(c).ip }}</span>
            </span>
            <span class="cm-list-target">
              <span class="cm-list-host">{{ c.host || destIp(c) }}</span>
              <span class="cm-list-dest mono">{{ c.destination }}</span>
            </span>
            <span class="cm-list-proto">{{ (c.network || 'tcp').toUpperCase() }}</span>
            <span class="cm-list-rule" :title="rowRule(c)">{{ rowRule(c) }}</span>
            <span class="cm-list-num down">↓ {{ fmtRate(downRate(c)) }}</span>
            <span class="cm-list-num up">↑ {{ fmtRate(upRate(c)) }}</span>
            <span class="cm-list-num total">{{ fmtBytes((c.download ?? 0) + (c.upload ?? 0)) }}</span>
          </div>
          <div v-if="!listRows.length" class="cm-empty">{{ error || '没有匹配的连接' }}</div>
        </div>

        <!-- graph legend + footer -->
        <div v-if="view === 'graph'" class="cm-legend">
          <span class="cm-legend-item"><span class="cm-legend-line down"></span>下载</span>
          <span class="cm-legend-item"><span class="cm-legend-line up"></span>上传</span>
          <span class="cm-legend-item"><span class="cm-legend-line closing"></span>等待关闭</span>
          <span class="cm-legend-item"><span class="cm-legend-dot ok"></span>已建立</span>
          <span class="cm-legend-item muted">线宽 = 实时速率</span>
          <span class="spacer"></span>
          <span class="cm-legend-meta">
            展示 {{ graphDevices.length }} 台设备 → {{ graphTargets.length }} 个目标（{{ graphEdges.length }} 条边）
            <template v-if="hiddenTargets > 0"> · 折叠其余 {{ hiddenTargets }} 个目标</template>
            <template v-if="mock"> · 演示数据</template>
          </span>
        </div>
      </div>

      <div class="modal-foot cm-foot">
        <span class="cm-foot-note">
          {{ paused ? '已暂停自动刷新' : '每 3 秒自动刷新' }} · 已匹配 {{ filtered.length }} 条连接
        </span>
        <span class="spacer"></span>
        <button type="button" class="btn btn-sm" @click="emit('close')">关闭</button>
      </div>
    </div>
  </div>
</template>
