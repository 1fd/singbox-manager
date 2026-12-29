<script setup lang="ts">
/**
 * 节点：三种添加方式（订阅链接 / 粘贴分享链接 / 手动填写）+ 节点列表。
 * 选中某个节点点「使用」即可切换当前出口，改动会自动保存并应用。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref } from 'vue'
import Button from 'primevue/button'
import InputText from 'primevue/inputtext'
import Textarea from 'primevue/textarea'
import Icon from '@/components/Icon.vue'
import NodeFieldsForm from '@/components/NodeFieldsForm.vue'
import { getErrorMessage } from '@/api/errors'
import { runtimeApi } from '@/api/runtime'
import { useToast } from '@/composables/useToast'
import {
  FALLBACK_GROUP,
  FALLBACK_INTERVAL,
  FALLBACK_TEST_URL,
  GROUP_META,
  PROXY_GROUP,
  addNodeToGroupInPolicy,
  addNodeToPolicy,
  addSubscription,
  applyAndWait,
  buildManualExtra,
  deleteNodeFromPolicy,
  fetchPolicy,
  groupLabel,
  importContent,
  listSubscriptions,
  nodeToManualForm,
  refreshSubscription,
  removeNodeFromGroupInPolicy,
  removeSubscription,
  saveAndApply,
  setCurrentNodeInPolicy,
  updateFallbackSettingsInPolicy,
  updateNodeInPolicy,
  validateManualForm,
  type ManualForm,
  type SubscriptionRow,
} from '@/api/simple'
import type { GroupItem, NodeItem, PolicyConfig } from '@/api/types'

const toast = useToast()

const policy = ref<PolicyConfig | null>(null)
const subs = ref<SubscriptionRow[]>([])
const loading = ref(false)
const loaded = ref(false)
const error = ref('')
const acting = ref('')

async function load(): Promise<void> {
  loading.value = true
  try {
    policy.value = await fetchPolicy()
    subs.value = await listSubscriptions(policy.value)
    pruneDelayMaps()
    error.value = ''
  } catch (e) {
    error.value = getErrorMessage(e)
  } finally {
    loading.value = false
    loaded.value = true
    void probeMissingExits()
    if (nodesAlive && policy.value) {
      if (!fallbackBootstrapped) {
        fallbackBootstrapped = true
        if (fallbackIntervalMs.value > 0) void refreshFallbackDelays(false)
      }
      armFallbackTimer()
    }
  }
}

onMounted(() => void load())

const proxyGroup = computed(() => policy.value?.groups.find((g) => g.tag === PROXY_GROUP) ?? null)
const currentTag = computed(() => proxyGroup.value?.default || 'direct')
const currentLabel = computed(() => {
  const tag = currentTag.value
  if (tag === 'direct') return '直连'
  if (GROUP_META[tag]) return `${GROUP_META[tag].label}（${tag}）`
  return tag
})

/** The two built-in node groups shown on the page, in display order. */
const nodeGroups = computed<GroupItem[]>(() => {
  const list = policy.value?.groups ?? []
  return [PROXY_GROUP, FALLBACK_GROUP]
    .map((tag) => list.find((g) => g.tag === tag))
    .filter((g): g is GroupItem => !!g)
})

const nodeByTag = computed(() => new Map((policy.value?.nodes ?? []).map((n) => [n.tag, n])))

/** Tags already probed this session, so a node whose exit probe fails is not
 *  retried on every reload. */
const exitProbeAttempted = new Set<string>()
let exitProbing = false

/** Probe exit geolocation for proxy nodes that have no country yet, so their
 *  flag can be displayed. Runs in the background; failures are ignored. */
async function probeMissingExits(): Promise<void> {
  if (exitProbing || !policy.value) return
  const missing = (policy.value.nodes ?? [])
    .filter(
      (n) =>
        !['direct', 'block'].includes(n.type) &&
        n.enabled !== false &&
        !n.exit?.country_code &&
        !exitProbeAttempted.has(n.tag),
    )
    .map((n) => n.tag)
  if (!missing.length) return
  exitProbing = true
  for (const tag of missing) exitProbeAttempted.add(tag)
  try {
    const res = await runtimeApi.exitProbe(missing)
    const byTag = new Map(res.results.map((r) => [r.tag, r.exit]))
    if (policy.value && byTag.size) {
      for (const n of policy.value.nodes ?? []) {
        const info = byTag.get(n.tag)
        if (info) n.exit = info
      }
    }
  } catch {
    /* flags are cosmetic — ignore probe failures */
  } finally {
    exitProbing = false
  }
}

function memberLabel(tag: string): string {
  if (tag === 'direct') return '直连（DIRECT）'
  if (GROUP_META[tag]) return `${GROUP_META[tag].label}（${tag}）`
  return tag
}

/** Small-card text for a group member: protocol/strategy badge, name, detail. */
function memberBadge(tag: string): string {
  if (tag === 'direct') return 'DIRECT'
  if (GROUP_META[tag]) {
    const g = policy.value?.groups.find((x) => x.tag === tag)
    return (g?.strategy || 'group').toUpperCase()
  }
  return (nodeByTag.value.get(tag)?.type || 'node').toUpperCase()
}

function memberName(tag: string): string {
  if (tag === 'direct') return '直连'
  if (GROUP_META[tag]) return tag.toUpperCase()
  return tag
}

/** Country flag emoji from the node's last probed exit geolocation. */
function memberFlag(tag: string): string {
  const code = nodeByTag.value.get(tag)?.exit?.country_code
  if (!code || !/^[A-Za-z]{2}$/.test(code)) return ''
  return String.fromCodePoint(
    ...[...code.toUpperCase()].map((c) => 0x1f1e6 + c.charCodeAt(0) - 65),
  )
}

function memberCountry(tag: string): string {
  const exit = nodeByTag.value.get(tag)?.exit
  if (!exit) return ''
  return [exit.country, exit.city, exit.isp].filter(Boolean).join(' · ')
}

/** True for real proxy nodes (excludes built-in direct/block and group tags). */
function isProxyNodeTag(tag: string): boolean {
  if (tag === 'direct' || tag === 'block' || GROUP_META[tag]) return false
  return nodeByTag.value.has(tag)
}

/** Whether a group member can carry a latency reading (nodes + auto group). */
function memberHasDelay(tag: string): boolean {
  return isProxyNodeTag(tag) || tag === FALLBACK_GROUP
}

/** Accessible label for a member card: name and latency. */
function memberAria(g: GroupItem, m: string): string {
  const parts = [memberLabel(m)]
  if (memberHasDelay(m)) parts.push(memberDelayLabel(g, m))
  return parts.join(' · ')
}

function groupDesc(g: GroupItem): string {
  if (g.tag === FALLBACK_GROUP) {
    return `按测速地址与间隔自动选择延迟最低（最快）的节点 · 测速地址 ${g.url || FALLBACK_TEST_URL} · 测速间隔 ${durationLabel(g.interval || FALLBACK_INTERVAL)}`
  }
  return `${GROUP_META[g.tag]?.desc ?? ''} · 当前出口：${memberLabel(g.default || 'direct')}`
}

function canRemoveMember(g: GroupItem, member: string): boolean {
  if (g.tag === PROXY_GROUP && (member === FALLBACK_GROUP || member === 'direct')) return false
  return true
}

/* ------------------------- node group drag & drop ------------------------ */
const dragTag = ref('')
const dragOver = ref('')

function onDragStart(n: NodeItem, ev: DragEvent): void {
  dragTag.value = n.tag
  if (ev.dataTransfer) {
    ev.dataTransfer.effectAllowed = 'copy'
    ev.dataTransfer.setData('text/plain', n.tag)
  }
}

function onDragEnd(): void {
  dragTag.value = ''
  dragOver.value = ''
}

function onDragOver(g: GroupItem, ev: DragEvent): void {
  ev.preventDefault()
  if (ev.dataTransfer) ev.dataTransfer.dropEffect = 'copy'
  dragOver.value = g.tag
}

function onDragLeave(g: GroupItem): void {
  if (dragOver.value === g.tag) dragOver.value = ''
}

async function addToGroup(groupTag: string, nodeTag: string): Promise<void> {
  dragOver.value = ''
  dragTag.value = ''
  if (!policy.value || !nodeTag || acting.value) return
  const group = policy.value.groups.find((g) => g.tag === groupTag)
  if (!group) return
  if (group.members.includes(nodeTag)) {
    toast.info(`${nodeTag} 已在节点组 ${groupTag} 中`)
    return
  }
  acting.value = `group-add:${groupTag}:${nodeTag}`
  try {
    const next = addNodeToGroupInPolicy(policy.value, groupTag, nodeTag)
    const { policy: saved, outcome } = await saveAndApply(next, `加入节点组 ${groupTag}`)
    policy.value = saved
    if (outcome.ok) toast.success(`${nodeTag} 已加入节点组 ${groupTag}`)
    else toast.error(`已保存，但应用失败：${outcome.message}`)
    await load()
  } catch (e) {
    toast.error(`加入节点组失败：${getErrorMessage(e)}`)
  } finally {
    acting.value = ''
  }
}

async function onDrop(g: GroupItem, ev: DragEvent): Promise<void> {
  ev.preventDefault()
  const tag = ev.dataTransfer?.getData('text/plain') || dragTag.value
  await addToGroup(g.tag, tag.trim())
}

async function removeFromGroup(groupTag: string, member: string): Promise<void> {
  if (!policy.value || acting.value) return
  acting.value = `group-del:${groupTag}:${member}`
  try {
    const next = removeNodeFromGroupInPolicy(policy.value, groupTag, member)
    const { policy: saved, outcome } = await saveAndApply(next, `移出节点组 ${groupTag}`)
    policy.value = saved
    if (outcome.ok) toast.success(`${member} 已移出节点组 ${groupTag}`)
    else toast.error(`已保存，但应用失败：${outcome.message}`)
    await load()
  } catch (e) {
    toast.error(`移出节点组失败：${getErrorMessage(e)}`)
  } finally {
    acting.value = ''
  }
}

const nodes = computed<NodeItem[]>(() =>
  (policy.value?.nodes ?? []).filter(
    (n) => !['direct', 'block'].includes(n.tag) && !['direct', 'block'].includes(n.type),
  ),
)

const nodeSourceCounts = computed(() => {
  const manual = nodes.value.filter((n) => !n.source).length
  return { manual, sub: nodes.value.length - manual }
})

function sourceLabel(source?: string): string {
  if (!source) return '手动'
  return subs.value.find((s) => s.id === source)?.name ?? '订阅'
}

const addMethod = ref<'paste' | 'sub' | 'manual'>('paste')
const addMethods = ['paste', 'sub', 'manual'] as const

// Arrow keys move between the three add-method tabs, matching the WAI-ARIA
// tabs pattern; Enter/Space activate the focused tab natively.
function onSegKey(event: KeyboardEvent): void {
  const idx = addMethods.indexOf(addMethod.value)
  let next = idx
  if (event.key === 'ArrowRight') next = (idx + 1) % addMethods.length
  else if (event.key === 'ArrowLeft') next = (idx - 1 + addMethods.length) % addMethods.length
  else if (event.key === 'Home') next = 0
  else if (event.key === 'End') next = addMethods.length - 1
  else return
  event.preventDefault()
  addMethod.value = addMethods[next]
  void nextTick(() => document.getElementById(`tab-${addMethods[next]}`)?.focus())
}

/* ------------------------------ subscribe -------------------------------- */
const subForm = reactive({ url: '', name: '' })
const subBusy = ref(false)

function defaultName(url: string): string {
  try {
    return new URL(url).hostname || '订阅'
  } catch {
    return '订阅'
  }
}

async function addSub(): Promise<void> {
  if (!subForm.url.trim()) {
    toast.error('请填写订阅地址')
    return
  }
  subBusy.value = true
  try {
    const res = await addSubscription(subForm.url, subForm.name || defaultName(subForm.url))
    toast.success(`订阅已添加：${res.nodes} 个节点（新增 ${res.added}，更新 ${res.updated}）`)
    subForm.url = ''
    subForm.name = ''
    await load()
    await applyAfterChange('添加订阅')
  } catch (e) {
    toast.error(getErrorMessage(e))
    await load()
  } finally {
    subBusy.value = false
  }
}

async function refreshSub(s: SubscriptionRow): Promise<void> {
  acting.value = `refresh:${s.id}`
  try {
    const res = await refreshSubscription(s.id)
    toast.success(`${s.name}：${res.nodes} 个节点（新增 ${res.added}，更新 ${res.updated}）`)
    await load()
    await applyAfterChange('更新订阅')
  } catch (e) {
    toast.error(`更新失败：${getErrorMessage(e)}`)
    await load()
  } finally {
    acting.value = ''
  }
}

async function deleteSub(s: SubscriptionRow): Promise<void> {
  if (!window.confirm(`删除订阅「${s.name}」及它导入的节点？`)) return
  acting.value = `del:${s.id}`
  try {
    policy.value = await removeSubscription(s.id)
    toast.success(`已删除订阅「${s.name}」`)
    await load()
    await applyAfterChange('删除订阅')
  } catch (e) {
    toast.error(`删除失败：${getErrorMessage(e)}`)
  } finally {
    acting.value = ''
  }
}

/* -------------------------------- paste ---------------------------------- */
const paste = reactive({ text: '', busy: false, result: '' })

async function importPaste(): Promise<void> {
  if (!paste.text.trim()) {
    toast.error('请先粘贴节点链接或订阅内容')
    return
  }
  paste.busy = true
  paste.result = ''
  try {
    const res = await importContent(paste.text)
    paste.result = `解析 ${res.parsed} 条：新增 ${res.added}、更新 ${res.updated}、跳过 ${res.skipped}、拒绝 ${res.rejected.length}`
    toast.success(`已导入 ${res.added} 个节点`)
    paste.text = ''
    await load()
    await applyAfterChange('导入节点')
  } catch (e) {
    toast.error(`导入失败：${getErrorMessage(e)}`)
  } finally {
    paste.busy = false
  }
}

/* -------------------------------- manual --------------------------------- */
function emptyManualForm(): ManualForm {
  return {
    type: 'vless',
    tag: '',
    server: '',
    port: 443,
    uuid: '',
    password: '',
    method: 'aes-256-gcm',
    flow: '',
    security: 'tls',
    sni: '',
    pbk: '',
    sid: '',
    fp: 'chrome',
    transport: 'tcp',
    path: '',
    host: '',
    serviceName: '',
    username: '',
  }
}
const manual = reactive<ManualForm>(emptyManualForm())
const manualError = ref('')
const manualBusy = ref(false)

async function submitManual(): Promise<void> {
  manualError.value = validateManualForm(manual)
  if (manualError.value) return
  if (!policy.value) return
  manualBusy.value = true
  try {
    const extra = buildManualExtra(manual)
    const next = addNodeToPolicy(policy.value, {
      tag: manual.tag,
      type: manual.type,
      server: manual.server,
      server_port: Number(manual.port) || 0,
      extra,
    })
    const added = next.nodes.find(
      (n) => !['direct', 'block'].includes(n.type) && !(policy.value?.nodes ?? []).some((o) => o.id === n.id),
    )
    const { policy: saved, outcome } = await saveAndApply(next, '手动添加节点')
    policy.value = saved
    toast.success(`节点已添加：${added?.tag ?? manual.tag}`)
    if (!outcome.ok) toast.error(`已保存，但应用失败：${outcome.message}`)
    manual.tag = ''
    manual.server = ''
    manual.uuid = ''
    manual.password = ''
    manual.pbk = ''
    manual.sid = ''
    await load()
  } catch (e) {
    toast.error(`添加失败：${getErrorMessage(e)}`)
  } finally {
    manualBusy.value = false
  }
}

/* ------------------------------- edit node ------------------------------- */
/** Protocol types the shared form knows how to rebuild; other outbound types
 *  (wireguard, hysteria v1, …) can only be edited outside the panel. */
const EDITABLE_TYPES = ['vless', 'vmess', 'trojan', 'shadowsocks', 'hysteria2', 'tuic', 'socks', 'http']

const editOpen = ref(false)
const editId = ref<string | null>(null)
const editNode = computed(() => (policy.value?.nodes ?? []).find((n) => n.id === editId.value) ?? null)
const editForm = reactive<ManualForm>(emptyManualForm())
const editError = ref('')
const editBusy = ref(false)

function openEdit(n: NodeItem): void {
  if (!EDITABLE_TYPES.includes(n.type)) {
    toast.info(`暂不支持在面板中修改 ${n.type} 类型节点，可删除后重新添加`)
    return
  }
  editId.value = n.id
  Object.assign(editForm, nodeToManualForm(n))
  editError.value = ''
  editOpen.value = true
  void nextTick(() => document.getElementById('edit-tag')?.focus())
}

function closeEdit(): void {
  if (editBusy.value) return
  editOpen.value = false
  editId.value = null
  editError.value = ''
}

async function submitEdit(): Promise<void> {
  if (!policy.value || !editNode.value) return
  if (!editForm.tag.trim()) {
    editError.value = '请填写节点名称'
    return
  }
  editError.value = validateManualForm(editForm)
  if (editError.value) return
  editBusy.value = true
  const targetId = editNode.value.id
  try {
    const next = updateNodeInPolicy(policy.value, targetId, {
      tag: editForm.tag,
      type: editForm.type,
      server: editForm.server,
      server_port: Number(editForm.port) || 0,
      extra: buildManualExtra(editForm),
    })
    const savedTag = next.nodes.find((n) => n.id === targetId)?.tag ?? editForm.tag
    // A changed endpoint clears the cached exit, so allow a fresh probe.
    exitProbeAttempted.delete(savedTag)
    const { policy: saved, outcome } = await saveAndApply(next, '修改节点')
    policy.value = saved
    editOpen.value = false
    editId.value = null
    editError.value = ''
    toast.success(`节点已更新：${savedTag}`)
    if (!outcome.ok) toast.error(`已保存，但应用失败：${outcome.message}`)
    await load()
  } catch (e) {
    editError.value = getErrorMessage(e)
    toast.error(`保存失败：${editError.value}`)
  } finally {
    editBusy.value = false
  }
}

/* ------------------------------ node actions ----------------------------- */
type DelayMap = Record<string, number | null | 'testing'>

const DELAYS_KEY = 'sb.node.delays'
const FB_DELAYS_KEY = 'sb.node.fbDelays'

/** Restore the last measured readings so a page refresh / navigation keeps
 *  the latency labels instead of showing “未测速” until the next probe. */
function loadDelayMap(key: string): DelayMap {
  try {
    const raw = window.localStorage.getItem(key)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as Record<string, unknown>
    const out: DelayMap = {}
    for (const [tag, v] of Object.entries(parsed)) {
      if (typeof v === 'number' && Number.isFinite(v)) out[tag] = v
      else if (v === null) out[tag] = null
    }
    return out
  } catch {
    return {}
  }
}

function saveDelayMap(key: string, map: DelayMap): void {
  try {
    const clean: Record<string, number | null> = {}
    for (const [tag, v] of Object.entries(map)) {
      if (typeof v === 'number' && Number.isFinite(v)) clean[tag] = v
      else if (v === null) clean[tag] = null
    }
    window.localStorage.setItem(key, JSON.stringify(clean))
  } catch {
    /* storage unavailable — readings stay in memory only */
  }
}

/** Drop persisted readings for nodes/groups that no longer exist. */
function pruneDelayMaps(): void {
  const p = policy.value
  if (!p) return
  const known = new Set<string>([
    ...(p.nodes ?? []).map((n) => n.tag),
    ...(p.groups ?? []).map((g) => g.tag),
  ])
  const prune = (key: string, map: DelayMap): DelayMap => {
    const next: DelayMap = {}
    for (const [tag, v] of Object.entries(map)) if (known.has(tag)) next[tag] = v
    if (Object.keys(next).length !== Object.keys(map).length) saveDelayMap(key, next)
    return next
  }
  delays.value = prune(DELAYS_KEY, delays.value)
  fbDelays.value = prune(FB_DELAYS_KEY, fbDelays.value)
}

/** Per-node latency readings (node list + proxy group cards). */
const delays = ref<DelayMap>(loadDelayMap(DELAYS_KEY))
/** Fallback member readings measured with the Fallback group's own probe URL.
 *  Kept separate so ranking inside `Fallback` never depends on measurements
 *  taken from the `proxy` group or the node list. */
const fbDelays = ref<DelayMap>(loadDelayMap(FB_DELAYS_KEY))

async function testDelay(
  tag: string,
  url = '',
  silent = false,
  map: 'node' | 'fallback' = 'node',
): Promise<void> {
  const target = map === 'fallback' ? fbDelays : delays
  const storageKey = map === 'fallback' ? FB_DELAYS_KEY : DELAYS_KEY
  target.value = { ...target.value, [tag]: 'testing' }
  try {
    const res = await runtimeApi.delay(tag, url || undefined, url ? 8000 : undefined)
    target.value = { ...target.value, [tag]: res.delay }
  } catch (e) {
    target.value = { ...target.value, [tag]: null }
    if (!silent) toast.error(`测速失败：${getErrorMessage(e)}`)
  } finally {
    saveDelayMap(storageKey, target.value)
  }
}

function delayText(v: number | null | 'testing' | undefined): string {
  if (v === 'testing') return '测速中…'
  if (v === undefined) return '未测速'
  if (v === null) return '超时'
  return `${v} ms`
}

function delayTone(v: number | null | 'testing' | undefined): string {
  if (v === 'testing') return 'is-testing'
  if (v === undefined) return 'is-idle'
  if (v === null) return 'is-bad'
  if (v < 150) return 'is-fast'
  if (v < 400) return 'is-ok'
  return 'is-slow'
}

function delayLabel(tag: string): string {
  return delayText(delays.value[tag])
}

/** Fallback members read from their own map; everything else from `delays`. */
function memberDelayValue(g: GroupItem, m: string): number | null | 'testing' | undefined {
  return g.tag === FALLBACK_GROUP && isProxyNodeTag(m) ? fbDelays.value[m] : delays.value[m]
}

function memberDelayLabel(g: GroupItem, m: string): string {
  return delayText(memberDelayValue(g, m))
}

function memberDelayClass(g: GroupItem, m: string): string {
  return delayTone(memberDelayValue(g, m))
}

/** Fastest member of an auto group: lowest measured latency. Empty until a
 *  latency probe has run — never derived from the proxy group's selection, so
 *  the two groups stay independent. */
function fastestMember(g: GroupItem): string {
  let best = ''
  let bestDelay = Infinity
  for (const m of g.members) {
    const v = fbDelays.value[m]
    if (typeof v === 'number' && v < bestDelay) {
      best = m
      bestDelay = v
    }
  }
  return best
}

/** Selection is tracked per group: the selector highlights its configured
 *  default, the urltest group highlights the member with the lowest latency.
 *  Selecting a node in `proxy` must not mark it as selected in `Fallback`. */
function groupSelected(g: GroupItem, m: string): boolean {
  if (g.tag === FALLBACK_GROUP) return m === fastestMember(g)
  return m === currentTag.value
}

const refreshingAll = ref(false)

/** Top-right refresh: re-measure latency for every node in the list plus the
 *  Fallback group and its members (using the Fallback probe URL) in parallel. */
async function refreshAllDelays(): Promise<void> {
  if (refreshingAll.value || !policy.value) return
  const tags = nodes.value.map((n) => n.tag)
  if (!tags.length) {
    toast.info('还没有可测速的节点')
    return
  }
  refreshingAll.value = true
  try {
    const fb = policy.value.groups.find((g) => g.tag === FALLBACK_GROUP)
    const fbUrl = fallbackTestUrl()
    const tasks: Promise<void>[] = tags.map((tag) => testDelay(tag, '', true))
    if (fb) {
      for (const m of fb.members) {
        if (isProxyNodeTag(m)) tasks.push(testDelay(m, fbUrl, true, 'fallback'))
      }
      tasks.push(testDelay(FALLBACK_GROUP, fbUrl, true))
    }
    await Promise.all(tasks)
    const failed = tags.filter((tag) => delays.value[tag] === null).length
    if (failed === tags.length) toast.error('全部节点测速失败')
    else if (failed > 0) toast.warn(`已刷新全部节点延迟，${failed} 个节点超时`)
    else toast.success(`已刷新全部 ${tags.length} 个节点延迟`)
  } finally {
    refreshingAll.value = false
  }
}

function fallbackTestUrl(): string {
  const g = policy.value?.groups.find((x) => x.tag === FALLBACK_GROUP)
  return g?.url?.trim() || FALLBACK_TEST_URL
}

/** Parse a Go duration (3m, 5s, 1m30s, 500ms, 1h) into milliseconds; `0` → 0. */
function parseDurationMs(raw: string): number {
  const s = raw.trim()
  if (!s || /^[0.]+$/.test(s)) return 0
  const re = /(\d+(?:\.\d+)?)(ns|us|µs|ms|s|m|h)/g
  let total = 0
  let matched = ''
  let m: RegExpExecArray | null
  while ((m = re.exec(s)) !== null) {
    matched += m[0]
    const n = Number(m[1])
    const unit = m[2]
    const factor =
      unit === 'h'
        ? 3600000
        : unit === 'm'
          ? 60000
          : unit === 's'
            ? 1000
            : unit === 'ms'
              ? 1
              : unit === 'us' || unit === 'µs'
                ? 0.001
                : 0.000001
    total += n * factor
  }
  return matched === s.replace(/\s+/g, '') ? Math.round(total) : 0
}

function durationLabel(raw: string): string {
  const ms = parseDurationMs(raw)
  if (ms <= 0) return '已关闭'
  if (ms % 3600000 === 0) return `${ms / 3600000} 小时`
  if (ms % 60000 === 0) return `${ms / 60000} 分钟`
  if (ms % 1000 === 0) return `${ms / 1000} 秒`
  return raw.trim()
}

/** Fallback auto latency-test cadence: the group's own 「测速间隔」 setting;
 *  `0` disables the automatic test (manual refresh still works). */
const fallbackIntervalMs = computed(() => {
  const g = policy.value?.groups.find((x) => x.tag === FALLBACK_GROUP)
  return parseDurationMs(g?.interval?.trim() || FALLBACK_INTERVAL)
})
const fallbackIntervalLabel = computed(() => {
  const g = policy.value?.groups.find((x) => x.tag === FALLBACK_GROUP)
  return durationLabel(g?.interval?.trim() || FALLBACK_INTERVAL)
})

const fallbackTesting = ref(false)
let latencyTimer: number | undefined
let nodesAlive = false
let fallbackBootstrapped = false

function clearFallbackTimer(): void {
  if (latencyTimer !== undefined) {
    window.clearTimeout(latencyTimer)
    latencyTimer = undefined
  }
}

function scheduleFallbackTimer(): void {
  clearFallbackTimer()
  if (!nodesAlive || fallbackIntervalMs.value <= 0) return
  latencyTimer = window.setTimeout(() => {
    latencyTimer = undefined
    if (!nodesAlive || fallbackIntervalMs.value <= 0) return
    if (document.visibilityState !== 'visible') {
      scheduleFallbackTimer()
      return
    }
    void refreshFallbackDelays(false)
  }, fallbackIntervalMs.value)
}

function armFallbackTimer(): void {
  clearFallbackTimer()
  if (!nodesAlive || fallbackIntervalMs.value <= 0) return
  scheduleFallbackTimer()
}

/** Measure latency for every member of the current Fallback group (and the
 *  auto group itself) with the group's probe URL — only this node group is
 *  touched. */
async function refreshFallbackDelays(manual = false): Promise<void> {
  if (!policy.value || fallbackTesting.value) return
  const g = policy.value.groups.find((x) => x.tag === FALLBACK_GROUP)
  if (!g) return
  const tags = g.members.filter((m) => isProxyNodeTag(m))
  if (!tags.length) {
    if (nodesAlive && fallbackIntervalMs.value > 0) scheduleFallbackTimer()
    return
  }
  clearFallbackTimer()
  fallbackTesting.value = true
  try {
    const url = g.url?.trim() || FALLBACK_TEST_URL
    await Promise.all([
      ...tags.map((tag) => testDelay(tag, url, true, 'fallback')),
      // Also measure the auto group itself so its card in the proxy group
      // shows the current lowest latency instead of staying "未测速".
      testDelay(FALLBACK_GROUP, url, true),
    ])
  } finally {
    fallbackTesting.value = false
    if (nodesAlive && fallbackIntervalMs.value > 0) scheduleFallbackTimer()
    if (manual) {
      const failed = tags.filter((tag) => fbDelays.value[tag] === null).length
      if (failed === tags.length) toast.error('Fallback 节点测速全部失败')
      else if (failed > 0) toast.warn(`Fallback 延迟已刷新，${failed} 个节点失败`)
      else toast.success('Fallback 节点延迟已刷新')
    }
  }
}

function onVisibilityChange(): void {
  if (document.visibilityState === 'visible' && fallbackIntervalMs.value > 0 && !fallbackTesting.value) {
    armFallbackTimer()
  }
}

onMounted(() => {
  nodesAlive = true
  document.addEventListener('visibilitychange', onVisibilityChange)
})

onBeforeUnmount(() => {
  nodesAlive = false
  clearFallbackTimer()
  document.removeEventListener('visibilitychange', onVisibilityChange)
})

/** Clicking a member card selects it as the current node and refreshes its
 *  latency in the same gesture. */
async function onMemberClick(g: GroupItem, m: string): Promise<void> {
  if (!policy.value || acting.value) return
  const isNode = isProxyNodeTag(m)
  const isAutoGroup = m === FALLBACK_GROUP
  if (g.tag === PROXY_GROUP || g.tag === FALLBACK_GROUP) {
    if (m !== currentTag.value) await setCurrent(m)
  }
  if (g.tag === FALLBACK_GROUP && isNode) void testDelay(m, fallbackTestUrl(), true, 'fallback')
  else if (isNode || isAutoGroup) void testDelay(m, fallbackTestUrl(), true)
}

/* --------------------------- Fallback test settings ---------------------- */
const fbEditOpen = ref(false)
const fbForm = reactive({ url: FALLBACK_TEST_URL, interval: FALLBACK_INTERVAL })
const fbError = ref('')
const fbSaving = ref(false)

function openFallbackSettings(g: GroupItem): void {
  if (fbEditOpen.value) {
    fbEditOpen.value = false
    return
  }
  fbForm.url = g.url || FALLBACK_TEST_URL
  fbForm.interval = g.interval || FALLBACK_INTERVAL
  fbError.value = ''
  fbEditOpen.value = true
}

/** Go duration syntax used by sing-box: 3m, 1m30s, 300s, 1h ...; `0` turns the
 *  automatic speed test off. */
function validDuration(v: string): boolean {
  const t = v.trim()
  return t === '0' || /^(\d+(\.\d+)?(ns|us|µs|ms|s|m|h))+$/.test(t)
}

async function saveFallbackSettings(): Promise<void> {
  if (!policy.value || fbSaving.value) return
  const url = fbForm.url.trim()
  const interval = fbForm.interval.trim()
  if (!/^https?:\/\/\S+$/.test(url)) {
    fbError.value = '测速地址必须以 http:// 或 https:// 开头，且不能包含空格'
    return
  }
  if (!validDuration(interval)) {
    fbError.value = '测速间隔格式应类似 3m、5m、1m30s、300s；填 0 表示关闭自动测速'
    return
  }
  fbSaving.value = true
  fbError.value = ''
  try {
    const next = updateFallbackSettingsInPolicy(policy.value, url, interval)
    const { policy: saved, outcome } = await saveAndApply(next, '修改 Fallback 测速设置')
    policy.value = saved
    fbEditOpen.value = false
    if (outcome.ok) toast.success('Fallback 测速设置已保存并应用')
    else toast.error(`已保存，但应用失败：${outcome.message}`)
    await load()
    if (fallbackIntervalMs.value > 0) void refreshFallbackDelays(true)
    else toast.info('自动测速已关闭，可随时点击刷新按钮手动测速')
  } catch (e) {
    fbError.value = getErrorMessage(e)
    toast.error(`保存失败：${fbError.value}`)
  } finally {
    fbSaving.value = false
  }
}

async function setCurrent(tag: string): Promise<void> {
  if (!policy.value || tag === currentTag.value) return
  acting.value = `use:${tag}`
  try {
    const next = setCurrentNodeInPolicy(policy.value, tag)
    const { policy: saved, outcome } = await saveAndApply(next, '切换当前节点')
    policy.value = saved
    if (outcome.ok) toast.success(`当前节点已切换为 ${tag}`)
    else toast.error(`已保存，但应用失败：${outcome.message}`)
    await load()
  } catch (e) {
    toast.error(`切换失败：${getErrorMessage(e)}`)
  } finally {
    acting.value = ''
  }
}

async function removeNode(n: NodeItem): Promise<void> {
  if (!policy.value) return
  if (!window.confirm(`删除节点「${n.tag}」？`)) return
  acting.value = `del:${n.id}`
  try {
    const next = deleteNodeFromPolicy(policy.value, n.id)
    const { policy: saved, outcome } = await saveAndApply(next, '删除节点')
    policy.value = saved
    if (outcome.ok) toast.success(`已删除节点 ${n.tag}`)
    else toast.error(`已保存，但应用失败：${outcome.message}`)
    await load()
  } catch (e) {
    toast.error(`删除失败：${getErrorMessage(e)}`)
  } finally {
    acting.value = ''
  }
}

/** After a mutation was saved: apply it and surface kernel-side failures. */
async function applyAfterChange(reason: string): Promise<void> {
  try {
    const outcome = await applyAndWait(reason)
    if (!outcome.ok) toast.error(`已保存，但应用失败：${outcome.message}`)
  } catch (e) {
    toast.error(`已保存，但应用失败：${getErrorMessage(e)}`)
  }
}
</script>

<template>
  <div>
    <div class="page-head">
      <div>
        <h1>节点</h1>
        <div class="sub">点击节点组卡片即可设为当前节点并刷新延迟；Fallback 按延迟最低选择最快节点；点击节点列表中的延迟可单独测速；节点可拖进上方节点组</div>
      </div>
      <span class="spacer"></span>
      <div class="page-meta">
        <span class="page-chip"><span class="page-chip-k">当前出口</span><strong>{{ currentLabel }}</strong></span>
      </div>
      <Button
        class="btn btn-sm page-refresh"
        :loading="loading"
        :disabled="loading"
        title="刷新页面数据（节点、节点组与订阅）"
        @click="load"
      >
        <Icon v-if="!loading" name="refresh" :size="14" />
        刷新
      </Button>
    </div>

    <div v-if="error" class="alert error" role="alert" style="margin-bottom: 16px">{{ error }}</div>

    <!-- 节点组：全球加速（selector）+ 自动选择最快节点（urltest），支持把节点拖进来 -->
    <section class="panel node-groups-panel" style="margin-bottom: 16px" :aria-busy="loading && !loaded">
      <div class="panel-head">
        <span class="panel-title">节点组</span>
        <span class="panel-sub">拖动下方节点到节点组即可加入；规则里可直接把某个节点组作为出口</span>
      </div>
      <div v-if="loading && !loaded" class="node-group-grid" aria-hidden="true">
        <div v-for="i in 2" :key="i" class="node-group-card skeleton-card">
          <span class="skeleton skeleton-line" style="width: 46%"></span>
          <span class="skeleton skeleton-line" style="width: 72%; height: 10px"></span>
          <span class="skeleton skeleton-line" style="width: 100%; height: 28px; border-radius: 8px"></span>
        </div>
      </div>
      <div v-else class="node-group-grid">
        <div
          v-for="g in nodeGroups"
          :key="g.tag"
          class="node-group-card"
          :class="{ 'is-over': dragOver === g.tag }"
          :data-group="g.tag"
          @dragover="onDragOver(g, $event)"
          @dragleave="onDragLeave(g)"
          @drop="onDrop(g, $event)"
        >
          <div class="node-group-head">
            <span class="node-group-name mono" :title="groupLabel(g.tag)">{{ g.tag.toUpperCase() }}</span>
            <span class="spacer"></span>
            <template v-if="g.tag === FALLBACK_GROUP">
              <span
                class="group-interval-hint"
                :title="fallbackIntervalMs > 0 ? `按设置的测速间隔自动测速并选择延迟最低的节点` : '自动测速已关闭，可点击刷新按钮手动测速'"
              >
                {{ fallbackIntervalMs > 0 ? `自动测速每 ${fallbackIntervalLabel}` : '自动测速已关闭' }}
              </span>
              <button
                type="button"
                class="group-icon-btn"
                :class="{ 'is-busy': fallbackTesting }"
                :disabled="fallbackTesting"
                title="立即刷新当前节点组（Fallback）的延迟"
                aria-label="刷新 Fallback 节点组延迟"
                @click="refreshFallbackDelays(true)"
              >
                <Icon name="refresh" :size="13" />
              </button>
              <button
                type="button"
                class="group-icon-btn"
                :class="{ 'is-on': fbEditOpen }"
                title="设置测速地址与间隔"
                aria-label="设置 Fallback 测速地址"
                :aria-expanded="fbEditOpen"
                @click="openFallbackSettings(g)"
              >
                <Icon name="settings" :size="13" />
              </button>
            </template>
            <span class="node-group-count">{{ g.members.length }} 个成员</span>
          </div>
          <div class="node-group-desc">{{ groupDesc(g) }}</div>
          <div v-if="g.tag === FALLBACK_GROUP && fbEditOpen" class="fallback-settings" @click.stop>
            <div class="fallback-settings-grid">
              <div class="field">
                <label class="field-label" for="fallback-test-url">测速地址</label>
                <InputText
                  id="fallback-test-url"
                  v-model="fbForm.url"
                  placeholder="http://cp.cloudflare.com/generate_204"
                  spellcheck="false"
                  autocomplete="off"
                />
              </div>
              <div class="field">
                <label class="field-label" for="fallback-interval">测速间隔</label>
                <InputText
                  id="fallback-interval"
                  v-model="fbForm.interval"
                  placeholder="0 表示关闭，如 3m / 5m"
                  spellcheck="false"
                  autocomplete="off"
                />
              </div>
            </div>
            <div class="fallback-settings-foot">
              <span class="field-hint">
                按此测速地址与间隔测速，自动选择延迟最低（最快）的节点；测速间隔填 0 表示关闭自动测速（仅手动刷新）；点刷新按钮只刷新当前节点组
              </span>
              <Button class="btn btn-sm" label="取消" :disabled="fbSaving" @click="fbEditOpen = false" />
              <Button
                class="btn btn-sm btn-primary"
                label="保存并应用"
                :loading="fbSaving"
                :disabled="fbSaving"
                @click="saveFallbackSettings"
              />
            </div>
            <div v-if="fbError" class="field-error" role="alert">{{ fbError }}</div>
          </div>
          <div class="group-member-grid">
            <div
              v-for="m in g.members"
              :key="m"
              class="group-member-card"
              :class="{ 'is-group': !!GROUP_META[m] || m === 'direct', 'is-current': groupSelected(g, m) }"
              role="button"
              tabindex="0"
              :aria-label="memberAria(g, m)"
              :aria-pressed="groupSelected(g, m)"
              :title="memberCountry(m) ? `${memberLabel(m)} · ${memberCountry(m)}` : memberLabel(m)"
              @click="onMemberClick(g, m)"
              @keydown.enter.prevent="onMemberClick(g, m)"
              @keydown.space.prevent="onMemberClick(g, m)"
            >
              <div class="group-member-top">
                <span class="group-member-badge">{{ memberBadge(m) }}</span>
                <span v-if="memberFlag(m)" class="group-member-flag" aria-hidden="true">{{ memberFlag(m) }}</span>
                <span v-if="g.tag === PROXY_GROUP && m === currentTag" class="group-member-cur">当前</span>
                <span
                  v-else-if="g.tag === FALLBACK_GROUP && m === fastestMember(g)"
                  class="group-member-cur is-fastest"
                >最快</span>
                <button
                  v-if="canRemoveMember(g, m)"
                  type="button"
                  class="group-member-x"
                  :aria-label="`从节点组 ${g.tag} 移除 ${m}`"
                  :disabled="!!acting"
                  @click.stop="removeFromGroup(g.tag, m)"
                >
                  ×
                </button>
              </div>
              <div class="group-member-name">{{ memberName(m) }}</div>
              <div
                v-if="memberHasDelay(m)"
                class="group-member-delay"
                :class="memberDelayClass(g, m)"
              >
                {{ memberDelayLabel(g, m) }}
              </div>
            </div>
            <span v-if="!g.members.length" class="group-empty-hint">暂无成员，把节点拖到这里</span>
          </div>
          <div class="group-drop-zone" :class="{ 'is-over': dragOver === g.tag }">
            <Icon name="plus" :size="13" />
            {{ dragOver === g.tag ? `松开即可加入 ${g.tag}` : `拖动节点到此处加入 ${g.tag}` }}
          </div>
        </div>
      </div>
    </section>

    <!-- 节点列表：页面主体，当前节点在最前（保持后端顺序），高亮显示 -->
    <section class="panel" style="margin-bottom: 16px" :aria-busy="loading && !loaded">
      <div class="panel-head">
        <span class="panel-title">节点列表</span>
        <span class="panel-sub">{{ nodes.length }} 个节点<span v-if="nodeSourceCounts.manual"> · 手动 {{ nodeSourceCounts.manual }}</span><span v-if="nodeSourceCounts.sub"> · 订阅 {{ nodeSourceCounts.sub }}</span> · 可拖动到节点组</span>
        <span class="spacer"></span>
        <Button
          class="btn btn-sm"
          :loading="refreshingAll"
          :disabled="refreshingAll || !nodes.length"
          title="刷新全部节点的延迟（不重新加载页面）"
          @click="refreshAllDelays"
        >
          <Icon v-if="!refreshingAll" name="refresh" :size="13" />
          刷新延迟
        </Button>
      </div>
      <div v-if="loading && !loaded" class="node-list" aria-hidden="true">
        <div v-for="i in 3" :key="i" class="node-row skeleton-row">
          <div class="node-main">
            <div class="node-text" style="display: grid; gap: 8px; width: 100%">
              <span class="skeleton skeleton-line" style="width: 42%"></span>
              <span class="skeleton skeleton-line" style="width: 70%; height: 10px"></span>
            </div>
          </div>
          <div class="node-actions">
            <span class="skeleton skeleton-line" style="width: 44px; height: 12px"></span>
            <span class="skeleton skeleton-line" style="width: 120px; height: 28px; border-radius: 8px; margin-left: auto"></span>
          </div>
        </div>
      </div>
      <div v-else-if="!nodes.length" class="empty">
        还没有节点，请在下方「添加节点」粘贴分享链接、填写订阅地址或手动添加一个
      </div>
      <div v-else class="node-list">
        <div
          v-for="n in nodes"
          :key="n.id"
          class="node-row"
          :class="{ current: n.tag === currentTag, dragging: dragTag === n.tag }"
          draggable="true"
          :title="`拖动 ${n.tag} 到上方节点组`"
          @dragstart="onDragStart(n, $event)"
          @dragend="onDragEnd"
        >
          <div class="node-main">
            <div class="node-text">
              <div class="node-title-row">
                <span class="badge" :class="n.tag === currentTag ? 'ok' : 'info'">{{ n.type }}</span>
                <span v-if="memberFlag(n.tag)" class="node-flag" aria-hidden="true">{{ memberFlag(n.tag) }}</span>
                <span class="node-tag">{{ n.tag }}</span>
                <span v-if="n.tag === currentTag" class="node-current-flag">当前</span>
              </div>
              <div class="node-endpoint mono">{{ n.server }}:{{ n.server_port }} · {{ sourceLabel(n.source) }}</div>
            </div>
          </div>
          <div class="node-actions">
            <button
              type="button"
              class="delay-label delay-btn"
              :class="{
                ok: typeof delays[n.tag] === 'number',
                bad: delays[n.tag] === null,
                'is-testing': delays[n.tag] === 'testing',
              }"
              :disabled="delays[n.tag] === 'testing'"
              title="点击刷新该节点延迟"
              :aria-label="`刷新 ${n.tag} 的延迟`"
              @click="testDelay(n.tag)"
            >
              {{ delayLabel(n.tag) }}
            </button>
            <Button
              class="btn btn-sm"
              label="修改"
              :disabled="!!acting"
              @click="openEdit(n)"
            />
            <Button
              class="btn btn-sm btn-primary"
              :label="n.tag === currentTag ? '使用中' : '使用'"
              :disabled="n.tag === currentTag || !!acting"
              :loading="acting === `use:${n.tag}`"
              @click="setCurrent(n.tag)"
            />
            <Button
              class="btn btn-sm btn-danger"
              label="删除"
              :disabled="!!acting"
              :loading="acting === `del:${n.id}`"
              @click="removeNode(n)"
            />
          </div>
        </div>
      </div>
    </section>

    <!-- 添加节点：一次只展示一种方式，减少首屏噪音 -->
    <section class="panel">
      <div class="add-panel-head">
        <span class="panel-title">添加节点</span>
        <div class="seg" role="tablist" aria-label="添加节点方式" @keydown="onSegKey">
          <button
            id="tab-paste"
            type="button"
            role="tab"
            class="seg-item"
            :class="{ active: addMethod === 'paste' }"
            aria-controls="panel-paste"
            :aria-selected="addMethod === 'paste'"
            :tabindex="addMethod === 'paste' ? 0 : -1"
            @click="addMethod = 'paste'"
          >
            粘贴链接
          </button>
          <button
            id="tab-sub"
            type="button"
            role="tab"
            class="seg-item"
            :class="{ active: addMethod === 'sub' }"
            aria-controls="panel-sub"
            :aria-selected="addMethod === 'sub'"
            :tabindex="addMethod === 'sub' ? 0 : -1"
            @click="addMethod = 'sub'"
          >
            订阅链接
          </button>
          <button
            id="tab-manual"
            type="button"
            role="tab"
            class="seg-item"
            :class="{ active: addMethod === 'manual' }"
            aria-controls="panel-manual"
            :aria-selected="addMethod === 'manual'"
            :tabindex="addMethod === 'manual' ? 0 : -1"
            @click="addMethod = 'manual'"
          >
            手动添加
          </button>
        </div>
      </div>

      <div
        v-if="addMethod === 'paste'"
        id="panel-paste"
        class="seg-panel"
        role="tabpanel"
        aria-labelledby="tab-paste"
      >
        <div class="field">
          <label class="field-label" for="paste-links">节点链接 / 订阅内容</label>
          <Textarea
            id="paste-links"
            v-model="paste.text"
            rows="6"
            spellcheck="false"
            placeholder="vless://… / vmess://… / trojan://… / ss://… 以及整段订阅内容，可一次粘贴多条"
          />
          <span class="field-hint">支持 vless / vmess / trojan / shadowsocks / hysteria2 / tuic 及订阅 base64、Clash YAML</span>
        </div>
        <div class="row" style="margin-top: 14px">
          <Button
            class="btn btn-primary"
            label="导入"
            :loading="paste.busy"
            :disabled="paste.busy"
            @click="importPaste"
          />
          <span v-if="paste.result" class="field-hint" role="status">{{ paste.result }}</span>
        </div>
      </div>

      <div
        v-else-if="addMethod === 'sub'"
        id="panel-sub"
        class="seg-panel"
        role="tabpanel"
        aria-labelledby="tab-sub"
      >
        <div class="form-grid">
          <div class="field">
            <label class="field-label" for="sub-url">订阅地址</label>
            <InputText
              id="sub-url"
              v-model="subForm.url"
              placeholder="https://example.com/subscribe?token=..."
              spellcheck="false"
            />
          </div>
          <div class="field">
            <label class="field-label" for="sub-name">名称（可选）</label>
            <InputText id="sub-name" v-model="subForm.name" placeholder="留空则使用域名" />
          </div>
        </div>
        <div class="row" style="margin-top: 14px">
          <Button
            class="btn btn-primary"
            label="添加并拉取"
            :loading="subBusy"
            :disabled="subBusy"
            @click="addSub"
          />
          <span class="field-hint">自动拉取订阅里的全部节点，之后可在这里「更新」</span>
        </div>
        <div v-if="subs.length" class="sub-list">
          <div v-for="s in subs" :key="s.id" class="sub-row">
            <div class="sub-main">
              <div class="sub-name">{{ s.name }}</div>
              <div class="sub-meta mono">{{ s.owned }} 个节点 · {{ s.last_update ? '上次更新 ' + s.last_update : '尚未更新' }}</div>
              <div v-if="s.last_error" class="field-error">{{ s.last_error }}</div>
            </div>
            <div class="row tight">
              <Button
                class="btn btn-sm"
                label="更新"
                :loading="acting === `refresh:${s.id}`"
                :disabled="!!acting"
                @click="refreshSub(s)"
              />
              <Button
                class="btn btn-sm btn-danger"
                label="删除"
                :disabled="!!acting"
                @click="deleteSub(s)"
              />
            </div>
          </div>
        </div>
        <div v-else class="empty" style="padding: 20px 0 4px">还没有订阅</div>
      </div>

      <div v-else id="panel-manual" class="seg-panel" role="tabpanel" aria-labelledby="tab-manual">
        <NodeFieldsForm :form="manual" id-prefix="manual" />
        <div v-if="manualError" id="manual-error" class="field-error manual-note" role="alert">{{ manualError }}</div>
        <div class="row" style="margin-top: 16px">
          <Button
            class="btn btn-primary"
            label="添加节点"
            :loading="manualBusy"
            :disabled="manualBusy"
            @click="submitManual"
          />
          <span class="field-hint">带 <span class="req">*</span> 的为必填；名称中的中文等字符会自动转换</span>
        </div>
      </div>
    </section>

    <!-- 修改节点：弹窗内直接编辑，保存后自动应用并重启内核 -->
    <div v-if="editOpen" class="modal-backdrop" @click.self="closeEdit" @keydown.esc.stop="closeEdit">
      <div
        class="modal node-edit-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="edit-node-title"
        :aria-busy="editBusy"
      >
        <div class="modal-head">
          <div class="node-edit-head">
            <div id="edit-node-title" class="panel-title">修改节点</div>
            <p v-if="editNode">{{ editNode.tag }} · {{ editNode.type }} · {{ editNode.server }}:{{ editNode.server_port }}</p>
          </div>
          <span class="spacer"></span>
          <button type="button" class="node-edit-x" aria-label="关闭修改节点" :disabled="editBusy" @click="closeEdit">×</button>
        </div>
        <div class="modal-body">
          <div v-if="editNode?.source" class="alert node-edit-hint" style="margin-bottom: 14px">
            该节点来自订阅「{{ sourceLabel(editNode.source) }}」，修改会在下次更新订阅时被覆盖。
          </div>
          <NodeFieldsForm :form="editForm" id-prefix="edit" />
          <div v-if="editError" id="edit-node-error" class="field-error manual-note" role="alert">{{ editError }}</div>
        </div>
        <div class="modal-foot">
          <span class="field-hint node-edit-foot-hint">保存后会自动应用并重启内核</span>
          <Button class="btn" label="取消" :disabled="editBusy" @click="closeEdit" />
          <Button class="btn btn-primary" label="保存并应用" :loading="editBusy" :disabled="editBusy" @click="submitEdit" />
        </div>
      </div>
    </div>
  </div>
</template>
