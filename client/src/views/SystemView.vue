<script setup lang="ts">
/**
 * 系统设置：内核服务状态（启动 / 停止 / 重启）、内核在线升级、透明代理、
 * 基础设置（代理端口 / 局域网访问 / IPv6）、修改密码以及登录页背景。
 */
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import Button from 'primevue/button'
import InputText from 'primevue/inputtext'
import Password from 'primevue/password'
import Select from 'primevue/select'
import Icon from '@/components/Icon.vue'
import ToggleSwitch from '@/components/ToggleSwitch.vue'
import { api } from '@/api/client'
import { getErrorMessage } from '@/api/errors'
import {
  authApi,
  downloadApi,
  firewallApi,
  lifecycleApi,
  runtimeApi,
  type DownloadSettings,
  type FirewallPlan,
  type FirewallStatus,
  type NetworkInfo,
  type ReleaseItem,
  type RuntimeSnapshot,
} from '@/api/runtime'
import {
  buildPolicyForProfile,
  fetchPolicy,
  parseRuleProfile,
  saveAndApply,
  type RuleProfile,
} from '@/api/simple'
import type { PolicyConfig, StatusInfo, Task } from '@/api/types'
import { wallpaperApi, type WallpaperConfig, type WallpaperMode } from '@/api/wallpaper'
import { useToast } from '@/composables/useToast'
import {
  LOG_RETENTION_OPTIONS,
  TIMEZONE_OPTIONS,
  usePanelSettings,
} from '@/composables/usePanelSettings'
import { fmtBytes } from '@/api/format'

const toast = useToast()

/* ------------------------------ service status ---------------------------- */
const network = ref<NetworkInfo | null>(null)
const snap = ref<RuntimeSnapshot | null>(null)
const panel = usePanelSettings()
const tzValue = ref('Asia/Shanghai')
const retentionValue = ref(7)
const panelBusy = ref(false)
const panelError = ref('')
const panelNote = ref('')
const cleanBusy = ref(false)
const cleanError = ref('')
const cleanNote = ref('')
const status = ref<StatusInfo | null>(null)
const statusError = ref('')
const acting = ref('')
const policy = ref<PolicyConfig | null>(null)
const portLabel = ref('—')
const refreshing = ref(false)
let timer: number | undefined
let runtimeTimer: number | undefined

/* ------------------------------ basic settings ---------------------------- */
const profile = ref<RuleProfile | null>(null)
const port = ref(7890)
const lanAccess = ref(false)
const portError = ref('')
const basicBusy = ref(false)
const basicError = ref('')
const basicNote = ref('')

const LOCAL_ONLY_HOSTS = ['127.0.0.1', 'localhost', '::1', '']

async function loadStatus(): Promise<void> {
  try {
    status.value = await api.get<StatusInfo>('/api/v1/status')
    statusError.value = ''
  } catch (e) {
    statusError.value = getErrorMessage(e)
  }
}

async function loadNetwork(): Promise<void> {
  try {
    network.value = await runtimeApi.network()
  } catch {
    /* keep the previous host stats */
  }
}

async function loadRuntime(): Promise<void> {
  try {
    snap.value = await runtimeApi.overview()
  } catch {
    /* runtime memory is optional */
  }
}

async function loadPanelSettings(): Promise<void> {
  await panel.load(true)
  tzValue.value = panel.settings.value.timezone
  retentionValue.value = panel.settings.value.log_retention_days
}

const runState = computed(() => {
  const s = status.value
  if (!s) return { tone: 'info', label: '读取中…', title: '正在读取内核状态' }
  if (!s.installed) return { tone: 'idle', label: '未安装', title: '尚未安装 sing-box 内核' }
  if (!s.active) return { tone: 'stop', label: '已停止', title: 'sing-box 内核已停止' }
  return { tone: 'run', label: '运行中', title: 'sing-box 内核运行中' }
})
const memPercent = computed(() => {
  const h = network.value?.host
  if (!h || !h.mem_total) return 0
  return Math.min(100, Math.round((h.mem_used / h.mem_total) * 100))
})
const memDetail = computed(() => {
  const h = network.value?.host
  if (!h || !h.mem_total) return '读取中…'
  return `${fmtBytes(h.mem_used)} / ${fmtBytes(h.mem_total)}`
})
const kernelMemLabel = computed(() => {
  const bytes = snap.value?.memory_bytes ?? 0
  return bytes > 0 ? fmtBytes(bytes) : '—'
})

async function savePanelSettings(): Promise<void> {
  if (panelBusy.value) return
  panelBusy.value = true
  panelError.value = ''
  panelNote.value = ''
  try {
    const saved = await panel.save({
      timezone: tzValue.value,
      log_retention_days: Number(retentionValue.value),
      rule_update_interval_hours: Number(panel.settings.value.rule_update_interval_hours) || 0,
    })
    tzValue.value = saved.timezone
    retentionValue.value = saved.log_retention_days
    panelNote.value = '已保存，时间显示与日志保留策略已生效'
    toast.success('面板偏好已保存')
  } catch (e) {
    panelError.value = getErrorMessage(e)
    toast.error(panelError.value)
  } finally {
    panelBusy.value = false
  }
}

async function cleanLogs(): Promise<void> {
  if (cleanBusy.value) return
  cleanBusy.value = true
  cleanError.value = ''
  cleanNote.value = ''
  try {
    const res = await api.post<{ ok: boolean; mock: boolean; message: string; days: number }>(
      '/api/v1/runtime/logs/clean',
      { days: Number(panel.settings.value.log_retention_days) },
    )
    cleanNote.value = res.message || '日志清理完成'
    toast.success(res.mock ? '演示模式：已模拟清理日志' : '日志清理完成')
  } catch (e) {
    cleanError.value = getErrorMessage(e)
    toast.error(cleanError.value)
  } finally {
    cleanBusy.value = false
  }
}

async function loadPolicy(): Promise<void> {
  try {
    const p = await fetchPolicy()
    policy.value = p
    profile.value = parseRuleProfile(p)
    const list = p.inbounds ?? []
    const inbound =
      list.find((i) => i.type === 'mixed') ?? list.find((i) => ['socks', 'http'].includes(i.type)) ?? null
    portLabel.value = inbound ? `${inbound.listen || '127.0.0.1'}:${inbound.listen_port}` : '—'
    port.value = inbound?.listen_port || 7890
    lanAccess.value = !LOCAL_ONLY_HOSTS.includes(inbound?.listen ?? '127.0.0.1')
    perfLogLevel.value = p.settings?.log_level || 'info'
    perfSniff.value = p.settings?.sniff !== false
    perfAutoDetect.value = p.settings?.auto_detect_interface !== false
    perfCacheFile.value = p.settings?.cache_file !== false
    syncFwFromPolicy(p)
  } catch {
    /* keep the previous value */
  }
}

function setIpv6(v: boolean): void {
  if (!profile.value) return
  profile.value = { ...profile.value, ipv6: v }
}

watch([port, lanAccess, () => profile.value?.ipv6], () => {
  if (portError.value) portError.value = ''
  if (basicError.value) basicError.value = ''
  if (basicNote.value) basicNote.value = ''
})

async function saveBasic(): Promise<void> {
  if (!policy.value || !profile.value || basicBusy.value) return
  const p = Number(port.value)
  if (!Number.isFinite(p) || p < 1 || p > 65535) {
    portError.value = '代理端口必须在 1–65535 之间'
    document.getElementById('listen-port')?.focus()
    return
  }
  portError.value = ''
  basicError.value = ''
  basicNote.value = ''
  basicBusy.value = true
  const profileAtSave = profile.value
  const lanAtSave = lanAccess.value
  try {
    const next = buildPolicyForProfile(policy.value, profileAtSave)
    const inbound =
      next.inbounds.find((i) => i.type === 'mixed') ??
      next.inbounds.find((i) => ['socks', 'http'].includes(i.type))
    if (inbound) {
      inbound.listen_port = p
      inbound.listen = lanAtSave ? '0.0.0.0' : '127.0.0.1'
      inbound.enabled = true
    }
    const { policy: saved, outcome } = await saveAndApply(next, '保存基础设置')
    policy.value = saved
    if (profile.value === profileAtSave) profile.value = parseRuleProfile(saved)
    const list = saved.inbounds ?? []
    const si =
      list.find((i) => i.type === 'mixed') ?? list.find((i) => ['socks', 'http'].includes(i.type)) ?? null
    if (si) {
      port.value = si.listen_port || 7890
      lanAccess.value = !LOCAL_ONLY_HOSTS.includes(si.listen ?? '127.0.0.1')
      portLabel.value = `${si.listen || '127.0.0.1'}:${si.listen_port}`
    }
    syncFwFromPolicy(saved)
    if (outcome.ok) {
      basicNote.value = '已保存并应用，内核配置已更新'
      toast.success('基础设置已保存并应用')
    } else {
      basicError.value = `配置已保存，但应用失败：${outcome.message}`
      toast.error(basicError.value)
    }
  } catch (e) {
    basicError.value = getErrorMessage(e)
    toast.error(basicError.value)
  } finally {
    basicBusy.value = false
  }
}

/* ------------------------------ performance ------------------------------- */
const LOG_LEVEL_OPTIONS = [
  { label: '错误（error）· 最省资源', value: 'error' },
  { label: '警告（warn）', value: 'warn' },
  { label: '信息（info）· 默认', value: 'info' },
  { label: '调试（debug）· 排查用', value: 'debug' },
]
const perfLogLevel = ref('info')
const perfSniff = ref(true)
const perfAutoDetect = ref(true)
const perfCacheFile = ref(true)
const perfBusy = ref(false)
const perfError = ref('')
const perfNote = ref('')

watch([perfLogLevel, perfSniff, perfAutoDetect, perfCacheFile], () => {
  if (perfError.value) perfError.value = ''
  if (perfNote.value) perfNote.value = ''
})

async function savePerf(): Promise<void> {
  if (!policy.value || perfBusy.value) return
  perfBusy.value = true
  perfError.value = ''
  perfNote.value = ''
  try {
    const next = JSON.parse(JSON.stringify(policy.value)) as PolicyConfig
    next.settings.log_level = perfLogLevel.value
    next.settings.sniff = perfSniff.value
    next.settings.auto_detect_interface = perfAutoDetect.value
    next.settings.cache_file = perfCacheFile.value
    const { policy: saved, outcome } = await saveAndApply(next, '保存性能设置')
    policy.value = saved
    perfLogLevel.value = saved.settings?.log_level || perfLogLevel.value
    perfSniff.value = saved.settings?.sniff !== false
    perfAutoDetect.value = saved.settings?.auto_detect_interface !== false
    perfCacheFile.value = saved.settings?.cache_file !== false
    if (outcome.ok) {
      perfNote.value = '已保存并应用，内核配置已更新'
      toast.success('性能设置已保存并应用')
    } else {
      perfError.value = `配置已保存，但应用失败：${outcome.message}`
      toast.error(perfError.value)
    }
  } catch (e) {
    perfError.value = getErrorMessage(e)
    toast.error(perfError.value)
  } finally {
    perfBusy.value = false
  }
}

const installed = computed(() => status.value?.installed ?? false)
const active = computed(() => status.value?.active ?? false)
/** Kernel version with the noisy `sing-box version ` prefix stripped. */
const versionLabel = computed(() => {
  const v = (status.value?.version ?? '').replace(/^sing-box\s+version\s+/i, '').trim()
  return v || (installed.value ? '未知' : '未安装')
})

const badge = computed(() => {
  const s = status.value
  if (!s) return { tone: 'info', label: '读取中…' }
  if (!s.installed) return { tone: 'info', label: '内核未安装' }
  if (!s.active) return { tone: 'bad', label: '已停止' }
  return { tone: 'ok', label: '运行中' }
})

const uptimeLabel = computed(() => {
  const s = status.value?.uptime_secs
  if (!s || s <= 0) return '—'
  const d = Math.floor(s / 86400)
  const h = Math.floor((s % 86400) / 3600)
  const m = Math.floor((s % 3600) / 60)
  if (d > 0) return `${d} 天 ${h} 小时`
  if (h > 0) return `${h} 小时 ${m} 分钟`
  if (m > 0) return `${m} 分钟`
  return `${Math.floor(s)} 秒`
})

async function serviceAct(kind: 'start' | 'stop' | 'restart'): Promise<void> {
  const labels: Record<string, string> = { start: '启动', stop: '停止', restart: '重启' }
  acting.value = kind
  try {
    await api.post(`/api/v1/lifecycle/${kind}`, {})
    toast.success(`已提交${labels[kind]}任务`)
    window.setTimeout(() => void loadStatus(), 1200)
  } catch (e) {
    toast.error(`${labels[kind]}失败：${getErrorMessage(e)}`)
  } finally {
    acting.value = ''
  }
}

async function reloadAll(): Promise<void> {
  if (refreshing.value) return
  refreshing.value = true
  try {
    await Promise.all([
      loadStatus(),
      loadPolicy(),
      loadFwStatus(),
      loadWallpaper(),
      loadNetwork(),
      loadRuntime(),
      loadPanelSettings(),
      loadDownload(),
    ])
  } finally {
    refreshing.value = false
  }
}

/* ------------------------------ download mirror --------------------------- */
const dl = ref<DownloadSettings | null>(null)
const dlPreset = ref('direct')
const dlPrefix = ref('')
const dlBusy = ref(false)
const dlError = ref('')
const dlNote = ref('')

const dlPresetOptions = computed(() =>
  (dl.value?.presets ?? []).map((p) => ({
    label: p.key === 'custom' ? `${p.label}（填写自己的前缀）` : p.label,
    value: p.key,
  })),
)
const dlEffectiveLabel = computed(() => {
  if (!dl.value) return '读取中…'
  if (dl.value.preset === 'direct' || !dl.value.effective) return '直连 GitHub'
  return `经 ${dl.value.effective} 加速`
})
/** Mirrors the backend rewrite rule so sample URLs preview the current
 *  (possibly unsaved) selection instead of only the saved one. */
const GITHUB_DOWNLOAD_PREFIXES = [
  'https://github.com/',
  'https://raw.githubusercontent.com/',
  'https://objects.githubusercontent.com/',
]
function proxiedWith(url: string, prefix: string): string {
  const p = prefix.trim().replace(/\/+$/, '')
  if (!p || !url.startsWith('https://')) return url
  if (!GITHUB_DOWNLOAD_PREFIXES.some((g) => url.startsWith(g))) return url
  if (!/^https?:\/\/\S+$/.test(p)) return url
  return `${p}/${url}`
}
const dlPreviewPrefix = computed(() => {
  if (dlPreset.value === 'custom') return dlPrefix.value
  return (dl.value?.presets ?? []).find((x) => x.key === dlPreset.value)?.prefix ?? ''
})
const dlPreview = computed(() => {
  if (!dl.value) return null
  const raw = dl.value.sample_raw
  if (!raw) return dl.value.sample
  const p = dlPreviewPrefix.value
  return { kernel: proxiedWith(raw.kernel, p), geo: proxiedWith(raw.geo, p) }
})

watch([dlPreset, dlPrefix], () => {
  if (dlError.value) dlError.value = ''
  if (dlNote.value) dlNote.value = ''
})

async function loadDownload(): Promise<void> {
  try {
    const res = await downloadApi.get()
    dl.value = res
    dlPreset.value = res.preset
    dlPrefix.value = res.prefix
  } catch {
    /* keep previous mirror settings */
  }
}

async function saveDownload(): Promise<void> {
  if (dlBusy.value) return
  const preset = dlPreset.value
  const prefix = dlPrefix.value.trim()
  if (preset === 'custom') {
    if (!prefix) {
      dlError.value = '请填写自定义加速前缀，如 https://ghfast.top/'
      document.getElementById('download-prefix')?.focus()
      return
    }
    if (!/^https?:\/\/\S+$/.test(prefix)) {
      dlError.value = '自定义前缀必须以 http:// 或 https:// 开头，且不能包含空格'
      document.getElementById('download-prefix')?.focus()
      return
    }
  }
  dlBusy.value = true
  dlError.value = ''
  dlNote.value = ''
  try {
    const res = await downloadApi.save({ preset, prefix })
    dl.value = res
    dlPreset.value = res.preset
    dlPrefix.value = res.prefix
    dlNote.value = '已保存，后续规则集、Geo 数据与 sing-box 内核下载将使用新的加速地址'
    toast.success('下载加速设置已保存')
  } catch (e) {
    dlError.value = getErrorMessage(e)
    toast.error(dlError.value)
  } finally {
    dlBusy.value = false
  }
}

/* ------------------------------ transparent proxy ------------------------- */
type FwMode = 'off' | 'tun' | 'tproxy' | 'redirect'

const fwModes: { value: FwMode; label: string; desc: string }[] = [
  { value: 'off', label: '关闭', desc: '不使用透明代理，设备需要手动设置代理地址' },
  { value: 'tun', label: 'TUN', desc: '由 sing-box 接管路由，推荐；不需要 nftables 规则' },
  { value: 'tproxy', label: 'TPROXY', desc: 'nftables 透明代理，TCP 与 UDP 都走代理' },
  { value: 'redirect', label: '重定向', desc: 'nftables 端口重定向，仅 TCP，适合旧内核' },
]

const fwStatus = ref<FirewallStatus | null>(null)
const fwMode = ref<FwMode>('off')
const fwPort = ref(7895)
const fwAllow = ref('')
const fwBusy = ref(false)
const fwPlanBusy = ref(false)
const fwError = ref('')
const fwNote = ref('')
const fwPlan = ref<FirewallPlan | null>(null)

const fwInbound = computed(() => {
  const list = policy.value?.inbounds ?? []
  return list.find((i) => i.enabled && ['tun', 'tproxy', 'redirect'].includes(i.type)) ?? null
})
const fwActive = computed(() => {
  const i = fwInbound.value
  if (!i) return false
  return i.type === 'tun' ? true : !!fwStatus.value?.active
})
const fwActiveLabel = computed(() => {
  const i = fwInbound.value
  if (!i) return ''
  return fwModes.find((m) => m.value === i.type)?.label ?? i.type
})
const fwModeDesc = computed(() => fwModes.find((m) => m.value === fwMode.value)?.desc ?? '')

function syncFwFromPolicy(p: PolicyConfig): void {
  const inbound = p.inbounds.find((i) => i.enabled && ['tun', 'tproxy', 'redirect'].includes(i.type))
  if (!inbound) return
  fwMode.value = inbound.type as FwMode
  if (inbound.type !== 'tun' && inbound.listen_port > 0) fwPort.value = inbound.listen_port
}

async function loadFwStatus(): Promise<void> {
  try {
    fwStatus.value = await firewallApi.status()
  } catch {
    fwStatus.value = null
  }
}

function selectFwMode(mode: FwMode): void {
  fwMode.value = mode
  fwError.value = ''
  fwNote.value = ''
  fwPlan.value = null
}

function parseAllowPorts(raw: string): number[] | null {
  const parts = raw.split(/[,，\s]+/).map((s) => s.trim()).filter(Boolean)
  const out: number[] = []
  for (const part of parts) {
    if (!/^\d+$/.test(part)) return null
    const n = Number(part)
    if (n < 1 || n > 65535) return null
    if (!out.includes(n)) out.push(n)
  }
  return out
}

async function waitFwTask(id: string): Promise<void> {
  for (let i = 0; i < 60; i++) {
    await new Promise((r) => window.setTimeout(r, 300))
    let task: Task
    try {
      task = await api.get<Task>(`/api/v1/tasks/${encodeURIComponent(id)}`)
    } catch {
      return
    }
    if (task.status === 'succeeded') return
    if (task.status === 'failed' || task.status === 'canceled') {
      const last = [...(task.logs ?? [])].reverse().find((l) => l.level === 'error')?.message
      throw new Error(task.error || last || '应用任务失败')
    }
  }
}

async function refreshAfterFw(): Promise<void> {
  try {
    policy.value = await fetchPolicy()
  } catch {
    /* keep the old policy; the next load refreshes it */
  }
  await loadFwStatus()
}

async function applyTransparent(): Promise<void> {
  if (fwBusy.value) return
  if (fwMode.value === 'off') {
    await stopTransparent()
    return
  }
  fwError.value = ''
  fwNote.value = ''
  const allow = parseAllowPorts(fwAllow.value)
  if (allow === null) {
    fwError.value = '放行端口格式不正确，请填写 1–65535 的数字并用逗号分隔'
    return
  }
  const port = fwMode.value === 'tun' ? 0 : Number(fwPort.value)
  if (fwMode.value !== 'tun' && (!Number.isFinite(port) || port < 1 || port > 65535)) {
    fwError.value = '透明代理端口必须在 1–65535 之间'
    return
  }
  fwBusy.value = true
  try {
    const res = await firewallApi.apply(fwMode.value, port, allow)
    if (res.task?.id) await waitFwTask(res.task.id)
    if (res.apply_error) throw new Error(res.apply_error)
    fwPlan.value = res.plan
    fwNote.value = res.inbound.note || '透明代理规则已应用'
    toast.success('透明代理已应用')
    await refreshAfterFw()
  } catch (e) {
    fwError.value = getErrorMessage(e)
    toast.error(`透明代理设置失败：${fwError.value}`)
    await refreshAfterFw()
  } finally {
    fwBusy.value = false
  }
}

async function stopTransparent(): Promise<void> {
  if (fwBusy.value) return
  fwError.value = ''
  fwNote.value = ''
  fwBusy.value = true
  try {
    const res = await firewallApi.stop()
    if (res.task?.id) await waitFwTask(res.task.id)
    if (res.apply_error) throw new Error(res.apply_error)
    fwPlan.value = null
    fwMode.value = 'off'
    fwNote.value = '透明代理已关闭，相关防火墙规则与入站已清理'
    toast.success('透明代理已关闭')
    await refreshAfterFw()
  } catch (e) {
    fwError.value = getErrorMessage(e)
    toast.error(`关闭透明代理失败：${fwError.value}`)
  } finally {
    fwBusy.value = false
  }
}

async function previewFwPlan(): Promise<void> {
  if (fwPlanBusy.value || fwMode.value === 'off') return
  fwError.value = ''
  const allow = parseAllowPorts(fwAllow.value)
  if (allow === null) {
    fwError.value = '放行端口格式不正确，请填写 1–65535 的数字并用逗号分隔'
    return
  }
  fwPlanBusy.value = true
  try {
    const res = await firewallApi.plan(
      fwMode.value,
      fwMode.value === 'tun' ? 0 : Number(fwPort.value),
      allow,
    )
    fwPlan.value = res.plan
  } catch (e) {
    fwError.value = getErrorMessage(e)
  } finally {
    fwPlanBusy.value = false
  }
}

/* ------------------------------ kernel upgrade ---------------------------- */
const releases = ref<ReleaseItem[]>([])
const releaseSource = ref('')
const releaseChecked = ref(false)
const checkingReleases = ref(false)
const releaseError = ref('')
const upgradeTarget = ref('')
const upgrading = ref(false)
const upgradeNote = ref('')
const upgradeError = ref('')

function parseVersion(v: string): [number, number, number] | null {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/.exec(v.trim())
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null
}

/** Semantic comparison so v1.14.10 > v1.14.9; the API list is not semver-sorted. */
function compareVersions(a: string, b: string): number {
  const pa = parseVersion(a)
  const pb = parseVersion(b)
  if (!pa || !pb) return a.localeCompare(b)
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i]
  }
  return 0
}

const currentVersion = computed(() => status.value?.version || '')
/** Stable releases only, newest first. */
const stableReleases = computed(() =>
  releases.value
    .filter((r) => !r.prerelease && parseVersion(r.version))
    .slice()
    .sort((a, b) => compareVersions(b.version, a.version)),
)
const latestStable = computed(() => stableReleases.value[0] ?? null)
const upgradeAvailable = computed(() => {
  if (!installed.value || !currentVersion.value || !latestStable.value) return false
  return compareVersions(latestStable.value.version, currentVersion.value) > 0
})
const versionOptions = computed(() =>
  stableReleases.value.map((r) => ({
    label: r.version === currentVersion.value ? `${r.version}（当前版本）` : r.version,
    value: r.version,
  })),
)
const upgradeIsCurrent = computed(
  () =>
    !!upgradeTarget.value &&
    !!currentVersion.value &&
    compareVersions(upgradeTarget.value, currentVersion.value) === 0,
)
const upgradeLabel = computed(() => {
  if (!upgradeTarget.value) return '升级'
  if (upgradeIsCurrent.value) return `当前已是 ${upgradeTarget.value}`
  return compareVersions(upgradeTarget.value, currentVersion.value) > 0
    ? `升级到 ${upgradeTarget.value}`
    : `降级到 ${upgradeTarget.value}`
})

async function checkReleases(silent = false): Promise<void> {
  if (checkingReleases.value) return
  checkingReleases.value = true
  releaseError.value = ''
  try {
    const res = await lifecycleApi.releases()
    releases.value = res.items ?? []
    releaseSource.value = res.source || ''
    releaseChecked.value = true
    const stable = stableReleases.value
    if (!upgradeTarget.value || !stable.some((r) => r.version === upgradeTarget.value)) {
      upgradeTarget.value = stable[0]?.version ?? ''
    }
    if (!silent) {
      if (upgradeAvailable.value) toast.info(`发现新版本 ${latestStable.value?.version}`)
      else toast.success('当前已是最新稳定版')
    }
  } catch (e) {
    releaseError.value = getErrorMessage(e)
    if (!silent) toast.error(`检查更新失败：${releaseError.value}`)
  } finally {
    checkingReleases.value = false
  }
}

async function startUpgrade(): Promise<void> {
  if (upgrading.value || !upgradeTarget.value || upgradeIsCurrent.value) return
  const target = upgradeTarget.value
  upgrading.value = true
  upgradeError.value = ''
  upgradeNote.value = `正在提交升级任务（目标 ${target}）…`
  try {
    let task = await lifecycleApi.upgrade(target)
    for (let i = 0; i < 500; i++) {
      if (task.status === 'succeeded' || task.status === 'failed' || task.status === 'canceled') break
      await new Promise((r) => window.setTimeout(r, 1000))
      task = await lifecycleApi.task(task.id)
      const last = task.logs?.[task.logs.length - 1]
      if (last?.message) upgradeNote.value = last.message
    }
    if (task.status === 'succeeded') {
      upgradeNote.value = `内核已升级到 ${target}`
      toast.success(`内核已升级到 ${target}`)
      await Promise.all([loadStatus(), loadPolicy()])
    } else if (task.status === 'failed' || task.status === 'canceled') {
      const lastErr = [...(task.logs ?? [])].reverse().find((l) => l.level === 'error')?.message
      throw new Error(task.error || lastErr || '升级任务失败')
    } else {
      upgradeNote.value = '升级任务仍在后台执行，请稍后点击「刷新」查看内核版本'
      toast.info('升级任务仍在执行')
    }
  } catch (e) {
    upgradeNote.value = ''
    upgradeError.value = `升级失败：${getErrorMessage(e)}`
    toast.error(upgradeError.value)
    await loadStatus()
  } finally {
    upgrading.value = false
  }
}

/* ------------------------------ change password --------------------------- */
const pwd = ref({ current: '', next: '', confirm: '' })
const pwdError = ref('')
const pwdBusy = ref(false)

watch(
  () => [pwd.value.current, pwd.value.next, pwd.value.confirm],
  () => {
    if (pwdError.value) pwdError.value = ''
  },
)

async function submitPassword(): Promise<void> {
  pwdError.value = ''
  const { current, next, confirm } = pwd.value
  if (!current || !next || !confirm) {
    pwdError.value = '请填写当前密码、新密码与确认密码'
    return
  }
  if (next.length < 8) {
    pwdError.value = '新密码至少需要 8 个字符'
    return
  }
  if (next.length > 128) {
    pwdError.value = '新密码过长（最多 128 个字符）'
    return
  }
  if (next === current) {
    pwdError.value = '新密码不能与当前密码相同'
    return
  }
  if (next !== confirm) {
    pwdError.value = '两次输入的新密码不一致'
    return
  }
  pwdBusy.value = true
  try {
    const res = await authApi.changePassword(current, next)
    pwd.value = { current: '', next: '', confirm: '' }
    toast.success(res.message || '密码已修改')
  } catch (e) {
    pwdError.value = getErrorMessage(e)
    toast.error(pwdError.value)
  } finally {
    pwdBusy.value = false
  }
}

/* ------------------------------ login wallpaper --------------------------- */
const wp = ref<WallpaperConfig | null>(null)
const wpBusy = ref(false)
const wpError = ref('')
const wpNote = ref('')
const wpBingBusy = ref(false)
const wpBingNote = ref('')

const wpModes: { value: WallpaperMode; label: string; desc: string }[] = [
  { value: 'random', label: '本地随机', desc: '每次打开登录页随机显示一张本地背景（内置壁纸 + data/backgrounds/ 里的图片）' },
  { value: 'fixed', label: '固定背景', desc: '固定显示下面选中的本地背景' },
  { value: 'bing', label: 'Bing 壁纸', desc: '打开登录页时自动获取 Bing 每日壁纸，点「换一张」切换下一张' },
  { value: 'gradient', label: '纯色渐变', desc: '不加载图片，仅使用内置渐变背景' },
]

const wpModeDesc = computed(() => wpModes.find((m) => m.value === wp.value?.mode)?.desc ?? '')

async function loadWallpaper(): Promise<void> {
  try {
    wp.value = await wallpaperApi.get()
  } catch {
    /* keep the previous state; the login page falls back to gradients */
  }
}

async function saveWallpaper(mode: WallpaperMode, fixed: string): Promise<void> {
  if (!wp.value || wpBusy.value) return
  wpBusy.value = true
  wpError.value = ''
  wpNote.value = ''
  try {
    wp.value = await wallpaperApi.save({ mode, fixed })
    wpNote.value = '已保存，重新打开登录页即可看到新背景'
    toast.success('登录页背景已保存')
  } catch (e) {
    wpError.value = getErrorMessage(e)
    toast.error(wpError.value)
  } finally {
    wpBusy.value = false
  }
}

function selectWpMode(mode: WallpaperMode): void {
  if (!wp.value) return
  const fixed = mode === 'fixed' ? wp.value.fixed || wp.value.local[0]?.id || '' : wp.value.fixed
  void saveWallpaper(mode, fixed)
}

function selectWpFixed(id: string): void {
  void saveWallpaper('fixed', id)
}

async function refreshBingWallpapers(): Promise<void> {
  if (wpBingBusy.value) return
  wpBingBusy.value = true
  wpBingNote.value = ''
  wpError.value = ''
  try {
    const res = await wallpaperApi.bing(true)
    if (!res.items.length) {
      wpBingNote.value = res.error || '未获取到 Bing 壁纸'
    } else {
      wpBingNote.value = `已获取 ${res.items.length} 张 Bing 壁纸${res.error ? `（${res.error}）` : ''}`
    }
  } catch (e) {
    wpError.value = getErrorMessage(e)
  } finally {
    wpBingBusy.value = false
  }
}

onMounted(() => {
  void reloadAll()
  timer = window.setInterval(() => {
    if (document.visibilityState !== 'visible') return
    void loadStatus()
    // 主机内存随服务状态一起刷新，避免显示停留在进入页面时的旧值。
    void loadNetwork()
  }, 5000)
  runtimeTimer = window.setInterval(() => {
    if (document.visibilityState === 'visible') void loadRuntime()
  }, 15000)
})

onUnmounted(() => {
  if (timer !== undefined) window.clearInterval(timer)
  if (runtimeTimer !== undefined) window.clearInterval(runtimeTimer)
})
</script>

<template>
  <div class="sys-page">
    <div class="page-head">
      <div>
        <h1>系统设置</h1>
        <div class="sub">内核服务与升级、基础与性能、透明代理、下载加速、时区与日志、账号安全与登录页背景</div>
      </div>
      <span class="spacer"></span>
      <div class="page-meta">
        <span class="page-chip"><span class="page-chip-k">内核版本</span><strong class="mono">{{ versionLabel }}</strong></span>
      </div>
      <Button class="btn btn-sm page-refresh" :loading="refreshing" :disabled="refreshing" @click="reloadAll">
        <Icon v-if="!refreshing" name="refresh" :size="14" />
        刷新
      </Button>
    </div>

    <div v-if="statusError" class="alert error" role="alert" style="margin-bottom: 16px">{{ statusError }}</div>

    <section class="panel sys-service-panel">
      <div class="panel-head">
        <span class="panel-title">服务状态</span>
        <span class="panel-sub">sing-box 内核运行情况与启停控制</span>
        <span class="spacer"></span>
        <span class="badge" :class="badge.tone">
          <span class="dot" :class="badge.tone === 'ok' ? 'ok' : badge.tone === 'bad' ? 'bad' : ''"></span>
          {{ badge.label }}
        </span>
      </div>

      <div class="sys-svc-hero" :class="`is-${runState.tone}`">
        <span class="sys-svc-orb"><Icon :name="active ? 'play' : 'stop'" :size="18" /></span>
        <div class="sys-svc-hero-body">
          <div class="sys-svc-state">
            <strong class="sys-run-val" :class="`is-${runState.tone}`" :title="runState.title">
              <span class="sys-run-dot"></span>{{ runState.label }}
            </strong>
            <span v-if="status?.pid" class="sys-svc-pid mono">PID {{ status.pid }}</span>
          </div>
          <div class="sys-svc-hero-sub">
            <template v-if="installed">
              sing-box <span class="mono">{{ versionLabel }}</span>
              <span class="sys-svc-sep">·</span>
              {{ active ? `已运行 ${uptimeLabel}` : '内核已停止，点击「启动」恢复代理服务' }}
            </template>
            <template v-else>尚未安装 sing-box 内核，请先完成后端安装</template>
          </div>
        </div>
        <div class="row sys-service-actions">
          <Button
            class="btn btn-primary"
            :loading="acting === 'start'"
            :disabled="!!acting || upgrading || !installed || active"
            @click="serviceAct('start')"
          >
            <Icon v-if="acting !== 'start'" name="play" :size="13" />
            启动
          </Button>
          <Button
            class="btn"
            :loading="acting === 'stop'"
            :disabled="!!acting || upgrading || !installed || !active"
            @click="serviceAct('stop')"
          >
            <Icon v-if="acting !== 'stop'" name="stop" :size="13" />
            停止
          </Button>
          <Button
            class="btn"
            :loading="acting === 'restart'"
            :disabled="!!acting || upgrading || !installed"
            @click="serviceAct('restart')"
          >
            <Icon v-if="acting !== 'restart'" name="refresh" :size="13" />
            重启
          </Button>
        </div>
      </div>

      <div class="sys-svc-grid">
        <div class="sys-svc-tile">
          <span class="sys-svc-tile-ico"><Icon name="server" :size="15" /></span>
          <span class="sys-svc-tile-label">内核版本</span>
          <strong class="sys-svc-tile-val">{{ versionLabel }}</strong>
        </div>
        <div class="sys-svc-tile">
          <span class="sys-svc-tile-ico"><Icon name="clock" :size="15" /></span>
          <span class="sys-svc-tile-label">运行时长</span>
          <strong class="sys-svc-tile-val">{{ active ? uptimeLabel : '—' }}</strong>
        </div>
        <div class="sys-svc-tile">
          <span class="sys-svc-tile-ico"><Icon name="proxy" :size="15" /></span>
          <span class="sys-svc-tile-label">代理端口</span>
          <strong class="sys-svc-tile-val mono">{{ portLabel }}</strong>
        </div>
        <div class="sys-svc-tile">
          <span class="sys-svc-tile-ico"><Icon name="memory" :size="15" /></span>
          <span class="sys-svc-tile-label">内核内存</span>
          <strong class="sys-svc-tile-val">{{ kernelMemLabel }}</strong>
        </div>
      </div>

      <div class="sys-mem-strip">
        <span class="sys-mem-label"><Icon name="memory" :size="13" /> 主机内存</span>
        <div
          class="sys-mem-bar"
          role="progressbar"
          aria-label="主机内存占用"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="network?.host?.mem_total ? memPercent : 0"
        >
          <span
            class="sys-mem-fill"
            :class="{ warn: memPercent >= 75 && memPercent < 90, bad: memPercent >= 90 }"
            :style="{ width: `${network?.host?.mem_total ? memPercent : 0}%` }"
          ></span>
        </div>
        <span class="sys-mem-pct">{{ network?.host?.mem_total ? `${memPercent}%` : '—' }}</span>
        <span class="sys-mem-detail">{{ memDetail }}</span>
      </div>

      <div v-if="!installed" class="alert warn" style="margin-top: 12px">
        尚未安装 sing-box 内核，请先在后端完成安装。
      </div>

      <div class="kernel-update">
        <div class="kernel-update-head">
          <div>
            <div class="field-label">内核在线升级</div>
            <div class="field-hint">
              <template v-if="!releaseChecked && !releaseError">从 GitHub Releases 检查可用版本，下载走配置的镜像</template>
              <template v-else-if="releaseError">检查失败：{{ releaseError }}</template>
              <template v-else>
                当前 {{ currentVersion || '未知' }} ·
                <template v-if="upgradeAvailable">发现新版本 <strong>{{ latestStable?.version }}</strong></template>
                <template v-else>已是最新稳定版</template>
                <span class="muted">（{{ releaseSource === 'github' ? 'GitHub 在线列表' : '内置版本列表' }}）</span>
              </template>
            </div>
          </div>
          <Button
            class="btn btn-sm"
            :loading="checkingReleases"
            :disabled="checkingReleases || upgrading"
            @click="checkReleases()"
          >
            <Icon v-if="!checkingReleases" name="refresh" :size="14" />
            检查更新
          </Button>
        </div>
        <div v-if="releaseChecked && versionOptions.length" class="kernel-upgrade-row">
          <Select
            input-id="kernel-version"
            v-model="upgradeTarget"
            :options="versionOptions"
            option-label="label"
            option-value="value"
            :disabled="upgrading"
            aria-label="目标内核版本"
          />
          <Button
            class="btn btn-primary"
            :label="upgradeLabel"
            :loading="upgrading"
            :disabled="upgrading || !installed || upgradeIsCurrent"
            @click="startUpgrade"
          />
        </div>
        <div v-if="upgradeNote" class="field-hint" role="status" aria-live="polite">{{ upgradeNote }}</div>
        <div v-if="upgradeError" class="field-error" role="alert">{{ upgradeError }}</div>
        <div v-if="upgrading" class="field-hint">升级会先备份旧内核，失败时自动回滚；完成后服务会自动重启。</div>
      </div>
    </section>

    <div class="sys-duo">
    <section class="panel sys-basic-panel" :aria-busy="basicBusy">
      <div class="panel-head">
        <span class="panel-title">基础设置</span>
        <span class="panel-sub">代理端口、局域网访问与 IPv6 解析</span>
      </div>
      <div v-if="profile" class="form-grid sys-basic-grid">
        <div class="field">
          <label class="field-label" for="listen-port">混合代理端口（HTTP / SOCKS）</label>
          <InputText
            id="listen-port"
            :model-value="String(port)"
            placeholder="7890"
            inputmode="numeric"
            :aria-invalid="portError ? 'true' : undefined"
            :aria-describedby="portError ? 'port-error' : undefined"
            @update:model-value="(v: string | undefined) => (port = Number(v) || 0)"
          />
          <div v-if="portError" id="port-error" class="field-error" role="alert">{{ portError }}</div>
          <span v-else class="field-hint">HTTP 与 SOCKS5 共用该端口，修改后需保存并应用</span>
        </div>
        <div class="field">
          <span class="field-label">允许局域网设备连接</span>
          <ToggleSwitch
            :model-value="lanAccess"
            label="监听 0.0.0.0"
            title="关闭时只监听 127.0.0.1，仅本机可用"
            @update:model-value="(v: boolean) => (lanAccess = v)"
          />
          <span class="field-hint">关闭时只监听 127.0.0.1，仅本机可用</span>
        </div>
        <div class="field">
          <span class="field-label">IPv6 解析</span>
          <ToggleSwitch
            :model-value="profile.ipv6"
            label="启用 IPv6"
            title="开启后 DNS 优先解析 IPv6（prefer_ipv6）；关闭时优先解析 IPv4（prefer_ipv4）"
            @update:model-value="setIpv6"
          />
          <span class="field-hint">
            关闭时 DNS 优先返回 IPv4 地址（prefer_ipv4）；开启后优先返回 IPv6 地址（prefer_ipv6），需要本机网络与节点支持 IPv6，保存并应用后生效
          </span>
        </div>
      </div>
      <div v-else class="field-hint">正在读取基础设置…</div>
      <div v-if="basicError" class="field-error" role="alert" style="margin-top: 10px">{{ basicError }}</div>
      <div v-if="basicNote" class="field-hint" role="status" aria-live="polite" style="margin-top: 10px">{{ basicNote }}</div>
      <div class="sys-basic-foot">
        <div class="sys-basic-addr">
          <span class="muted">客户端代理地址</span>
          <span class="mono">{{ lanAccess ? '本机 IP' : '127.0.0.1' }}:{{ port || 7890 }}</span>
          <span class="field-hint">HTTP / SOCKS5 共用</span>
        </div>
        <span class="spacer"></span>
        <Button class="btn btn-primary" :loading="basicBusy" :disabled="basicBusy || !profile" @click="saveBasic">
          <Icon v-if="!basicBusy" name="check" :size="13" />
          保存并应用
        </Button>
      </div>
    </section>

    <section class="panel sys-perf-panel" :aria-busy="perfBusy">
      <div class="panel-head">
        <span class="panel-title">性能设置</span>
        <span class="panel-sub">日志级别、流量嗅探、出口网卡检测与规则集缓存</span>
      </div>
      <div class="form-grid sys-perf-grid">
        <div class="field">
          <label class="field-label" for="perf-log-level">内核日志级别</label>
          <Select
            input-id="perf-log-level"
            :model-value="perfLogLevel"
            :options="LOG_LEVEL_OPTIONS"
            option-label="label"
            option-value="value"
            @update:model-value="(v: string) => (perfLogLevel = v)"
          />
          <span class="field-hint">级别越低写入越少、性能越好；排查问题时可切回「信息」或「调试」</span>
        </div>
        <div class="field">
          <span class="field-label">流量嗅探</span>
          <ToggleSwitch
            :model-value="perfSniff"
            label="识别连接域名"
            title="通过 TLS SNI / HTTP Host 识别域名，用于域名规则分流与 DNS 统计"
            @update:model-value="(v: boolean) => (perfSniff = v)"
          />
          <span class="field-hint">用于基于域名的规则分流；关闭可略降 CPU 占用，但域名规则会失效</span>
        </div>
        <div class="field">
          <span class="field-label">自动检测出口网卡</span>
          <ToggleSwitch
            :model-value="perfAutoDetect"
            label="自动绑定出口"
            title="自动绑定默认出口网卡，避免回环与多网卡路由问题"
            @update:model-value="(v: boolean) => (perfAutoDetect = v)"
          />
          <span class="field-hint">保持开启可避免流量回环与多网卡路由异常</span>
        </div>
        <div class="field">
          <span class="field-label">规则集缓存</span>
          <ToggleSwitch
            :model-value="perfCacheFile"
            label="启用 cache_file"
            title="将远程规则集缓存到磁盘，重启时无需重新下载"
            @update:model-value="(v: boolean) => (perfCacheFile = v)"
          />
          <span class="field-hint">缓存远程规则集到磁盘，加快启动并减少重复下载</span>
        </div>
      </div>
      <div v-if="perfError" class="field-error" role="alert" style="margin-top: 10px">{{ perfError }}</div>
      <div v-if="perfNote" class="field-hint" role="status" aria-live="polite" style="margin-top: 10px">{{ perfNote }}</div>
      <div class="sys-basic-foot">
        <div class="sys-basic-addr">
          <span class="muted">当前日志级别</span>
          <span class="mono">{{ perfLogLevel }}</span>
          <span class="field-hint">保存并应用后短暂重启内核</span>
        </div>
        <span class="spacer"></span>
        <Button class="btn btn-primary sys-perf-save" :loading="perfBusy" :disabled="perfBusy || !policy" @click="savePerf">
          <Icon v-if="!perfBusy" name="check" :size="13" />
          保存并应用
        </Button>
      </div>
    </section>
    </div>

    <section class="panel fw-panel" :aria-busy="fwBusy">
      <div class="panel-head">
        <span class="panel-title">透明代理</span>
        <span class="panel-sub">让局域网设备无需手动设置代理即可通过本机上网（需要 root 与 nftables）</span>
        <span class="spacer"></span>
        <span class="badge" :class="fwActive ? 'ok' : 'info'">
          <span class="dot" :class="fwActive ? 'ok' : ''"></span>
          {{ fwActive ? `已开启 · ${fwActiveLabel}` : '未开启' }}
        </span>
      </div>

      <div class="fw-body">
        <div class="field">
          <span class="field-label">代理方式</span>
          <div class="seg fw-seg" role="group" aria-label="透明代理方式">
            <button
              v-for="m in fwModes"
              :key="m.value"
              type="button"
              class="seg-item"
              :class="{ active: fwMode === m.value }"
              :aria-pressed="fwMode === m.value"
              @click="selectFwMode(m.value)"
            >
              {{ m.label }}
            </button>
          </div>
          <span class="field-hint">{{ fwModeDesc }}</span>
        </div>

        <div v-if="fwMode !== 'off'" class="fw-fields">
          <div v-if="fwMode !== 'tun'" class="field">
            <label class="field-label" for="fw-port">透明代理端口</label>
            <InputText
              id="fw-port"
              :model-value="String(fwPort)"
              inputmode="numeric"
              placeholder="7895"
              @update:model-value="(v: string | undefined) => (fwPort = Number(v) || 0)"
            />
            <span class="field-hint">nftables 把流量转发到该端口的 sing-box 入站</span>
          </div>
          <div class="field">
            <label class="field-label" for="fw-allow">额外放行端口（可选）</label>
            <InputText id="fw-allow" v-model="fwAllow" placeholder="如 7890, 8443" spellcheck="false" />
            <span class="field-hint">SSH（22）与代理端口始终放行，避免把自己锁在外面</span>
          </div>
        </div>
      </div>

      <div class="fw-actions">
        <Button
          class="btn btn-primary"
          :label="fwMode === 'off' ? '关闭透明代理' : '应用透明代理'"
          :loading="fwBusy"
          :disabled="fwBusy || (fwMode === 'off' && !fwActive)"
          @click="applyTransparent"
        />
        <Button
          v-if="fwMode !== 'off'"
          class="btn"
          label="预览规则"
          :loading="fwPlanBusy"
          :disabled="fwBusy || fwPlanBusy"
          @click="previewFwPlan"
        />
        <span v-if="fwNote" class="field-hint" role="status">{{ fwNote }}</span>
      </div>
      <div v-if="fwError" class="field-error" role="alert" style="margin-top: 10px">{{ fwError }}</div>

      <div v-if="fwPlan && (fwPlan.warnings.length || fwPlan.content)" class="fw-plan">
        <div v-if="fwPlan.warnings.length" class="alert warn">
          <div v-for="(w, i) in fwPlan.warnings" :key="i">{{ w }}</div>
        </div>
        <details v-if="fwPlan.content" class="fw-details">
          <summary>查看生成的 nftables 规则（表 inet {{ fwPlan.table }}）</summary>
          <pre class="fw-code mono">{{ fwPlan.content }}</pre>
        </details>
      </div>

      <div class="fw-meta">
        规则表 <span class="mono">inet {{ fwStatus?.table || 'sbpanel' }}</span>
        · 后端 {{ fwStatus?.backend || '—' }}
        <template v-if="fwStatus?.mock"> · 演示模式：规则写入本地沙箱，不修改系统防火墙</template>
      </div>
    </section>

    <section class="panel dl-panel" :aria-busy="dlBusy">
      <div class="panel-head">
        <span class="panel-title">下载加速</span>
        <span class="panel-sub">规则集、Geo 数据与 sing-box 内核从 GitHub 下载时使用的加速前缀，国内网络失败或过慢时可切换</span>
        <span class="spacer"></span>
        <span class="badge" :class="dl && dl.effective ? 'ok' : 'info'">
          <span class="dot" :class="dl && dl.effective ? 'ok' : ''"></span>
          {{ dlEffectiveLabel }}
        </span>
      </div>
      <div class="form-grid sys-dl-grid">
        <div class="field">
          <label class="field-label" for="download-preset">加速方式</label>
          <Select
            input-id="download-preset"
            :model-value="dlPreset"
            :options="dlPresetOptions"
            option-label="label"
            option-value="value"
            :disabled="dlBusy || !dl"
            @update:model-value="(v: string) => (dlPreset = v)"
          />
          <span class="field-hint">
            仅改写 github.com / raw.githubusercontent.com / objects.githubusercontent.com 的下载地址；版本列表 API 仍直连。
            预设镜像失败时会自动按顺序尝试其他内置镜像，最后回退直连
          </span>
        </div>
        <div v-if="dlPreset === 'custom'" class="field">
          <label class="field-label" for="download-prefix">自定义加速前缀</label>
          <InputText
            id="download-prefix"
            v-model="dlPrefix"
            placeholder="https://ghfast.top/"
            spellcheck="false"
            autocomplete="off"
            @keydown.enter="saveDownload"
          />
          <span class="field-hint">以 http:// 或 https:// 开头，下载时拼成「前缀/原始 GitHub 地址」，可填自建反代或内网镜像</span>
        </div>
        <div v-else class="field dl-current-field">
          <span class="field-label">当前生效前缀</span>
          <div class="dl-current">
            <span class="mono">{{ dl?.effective || '直连（不改写）' }}</span>
            <span class="field-hint">用于内核安装 / 在线升级、Geo 数据库与规则集下载</span>
          </div>
        </div>
      </div>
      <div v-if="dlPreview" class="dl-samples">
        <div class="dl-sample-row">
          <span class="field-label">内核示例</span>
          <span class="mono dl-sample-url" :title="dlPreview.kernel">{{ dlPreview.kernel }}</span>
        </div>
        <div class="dl-sample-row">
          <span class="field-label">Geo 示例</span>
          <span class="mono dl-sample-url" :title="dlPreview.geo">{{ dlPreview.geo }}</span>
        </div>
      </div>
      <div v-if="dlError" class="field-error" role="alert" style="margin-top: 10px">{{ dlError }}</div>
      <div v-if="dlNote" class="field-hint" role="status" aria-live="polite" style="margin-top: 10px">{{ dlNote }}</div>
      <div class="sys-basic-foot">
        <div class="sys-basic-addr">
          <span class="muted">当前加速方式</span>
          <span class="mono">{{ dl?.preset || 'direct' }}</span>
          <span class="field-hint">保存后立即生效，无需重启内核</span>
        </div>
        <span class="spacer"></span>
        <Button class="btn btn-primary dl-save" :loading="dlBusy" :disabled="dlBusy || !dl" @click="saveDownload">
          <Icon v-if="!dlBusy" name="check" :size="13" />
          保存加速设置
        </Button>
      </div>
    </section>

    <section class="panel sys-prefs-panel" :aria-busy="panelBusy">
      <div class="panel-head">
        <span class="panel-title">面板偏好</span>
        <span class="panel-sub">时间显示时区与内核日志保留策略</span>
        <span class="spacer"></span>
        <span class="badge info"><span class="dot"></span>仅影响面板与日志清理</span>
      </div>
      <div class="form-grid sys-prefs-grid">
        <div class="field">
          <label class="field-label" for="panel-timezone">时区</label>
          <Select
            input-id="panel-timezone"
            :model-value="tzValue"
            :options="TIMEZONE_OPTIONS"
            option-label="label"
            option-value="value"
            @update:model-value="(v: string) => (tzValue = v)"
          />
          <span class="field-hint">默认 UTC+8 中国上海；影响日志时间、延迟更新时间等所有面板时间的显示</span>
        </div>
        <div class="field">
          <label class="field-label" for="log-retention">日志保存天数</label>
          <Select
            input-id="log-retention"
            :model-value="retentionValue"
            :options="LOG_RETENTION_OPTIONS"
            option-label="label"
            option-value="value"
            @update:model-value="(v: number) => (retentionValue = v)"
          />
          <span class="field-hint">超期日志由后台自动清理（真实模式执行 journalctl --vacuum-time，作用于 systemd 归档日志）</span>
        </div>
        <div class="field">
          <span class="field-label">立即清理日志</span>
          <div class="sys-prefs-clean">
            <Button class="btn" :loading="cleanBusy" :disabled="cleanBusy" @click="cleanLogs">
              <Icon v-if="!cleanBusy" name="trash" :size="13" />
              清理日志
            </Button>
            <span class="field-hint">按当前保存的保留天数清理（修改后请先点「保存偏好」）；「永久保留」会清空全部归档日志</span>
          </div>
        </div>
      </div>
      <div v-if="panelError" class="field-error" role="alert" style="margin-top: 10px">{{ panelError }}</div>
      <div v-if="panelNote" class="field-hint" role="status" aria-live="polite" style="margin-top: 10px">{{ panelNote }}</div>
      <div v-if="cleanError" class="field-error" role="alert" style="margin-top: 10px">{{ cleanError }}</div>
      <div v-if="cleanNote" class="field-hint" role="status" aria-live="polite" style="margin-top: 10px">{{ cleanNote }}</div>
      <div class="sys-basic-foot">
        <div class="sys-basic-addr">
          <span class="muted">当前时区</span>
          <span class="mono">{{ tzValue }}</span>
          <span class="field-hint">保存后立即生效，无需重启内核</span>
        </div>
        <span class="spacer"></span>
        <Button class="btn btn-primary sys-prefs-save" :loading="panelBusy" :disabled="panelBusy" @click="savePanelSettings">
          <Icon v-if="!panelBusy" name="check" :size="13" />
          保存偏好
        </Button>
      </div>
    </section>

    <section class="panel sys-pwd-panel">
      <div class="panel-head">
        <span class="panel-title">修改密码</span>
        <span class="panel-sub">至少 8 个字符；修改后其他设备上的登录会失效</span>
      </div>
      <div class="form-grid one sys-pwd-grid">
        <div class="field">
          <label class="field-label" for="pwd-current">当前密码</label>
          <Password
            input-id="pwd-current"
            v-model="pwd.current"
            :feedback="false"
            toggle-mask
            :input-props="{
              autocomplete: 'current-password',
              'aria-invalid': pwdError ? 'true' : undefined,
              'aria-describedby': pwdError ? 'pwd-error' : undefined,
            }"
            placeholder="当前密码"
          />
        </div>
        <div class="field">
          <label class="field-label" for="pwd-new">新密码</label>
          <Password
            input-id="pwd-new"
            v-model="pwd.next"
            :feedback="false"
            toggle-mask
            :input-props="{
              autocomplete: 'new-password',
              'aria-invalid': pwdError ? 'true' : undefined,
              'aria-describedby': pwdError ? 'pwd-error' : undefined,
            }"
            placeholder="至少 8 个字符"
          />
        </div>
        <div class="field">
          <label class="field-label" for="pwd-confirm">确认新密码</label>
          <Password
            input-id="pwd-confirm"
            v-model="pwd.confirm"
            :feedback="false"
            toggle-mask
            :input-props="{
              autocomplete: 'new-password',
              'aria-invalid': pwdError ? 'true' : undefined,
              'aria-describedby': pwdError ? 'pwd-error' : undefined,
            }"
            placeholder="再次输入新密码"
          />
        </div>
      </div>
      <div v-if="pwdError" id="pwd-error" class="field-error" role="alert" style="margin-top: 8px">{{ pwdError }}</div>
      <div class="row sys-pwd-actions">
        <Button
          class="btn"
          :loading="pwdBusy"
          :disabled="pwdBusy"
          @click="submitPassword"
        >
          <Icon v-if="!pwdBusy" name="lock" :size="13" />
          修改密码
        </Button>
      </div>
    </section>

    <section class="panel wp-panel" :aria-busy="wpBusy">
      <div class="panel-head">
        <span class="panel-title">登录页背景</span>
        <span class="panel-sub">设置登录页显示本地随机背景、固定背景、Bing 每日壁纸或纯色渐变</span>
        <span class="spacer"></span>
        <span v-if="wpNote" class="field-hint" role="status" aria-live="polite">{{ wpNote }}</span>
      </div>

      <div v-if="wp" class="wp-body">
        <div class="field">
          <span class="field-label">背景模式</span>
          <div class="seg wp-seg" role="group" aria-label="登录页背景模式">
            <button
              v-for="m in wpModes"
              :key="m.value"
              type="button"
              class="seg-item"
              :class="{ active: wp.mode === m.value }"
              :aria-pressed="wp.mode === m.value"
              :disabled="wpBusy"
              @click="selectWpMode(m.value)"
            >
              {{ m.label }}
            </button>
          </div>
          <span class="field-hint">{{ wpModeDesc }}</span>
        </div>

        <div class="field">
          <div class="sys-field-head">
            <span class="field-label">本地背景</span>
            <span class="field-hint wp-count">{{ wp.local.length }} 张 · 点击设为固定背景 · 把图片放进 data/backgrounds/ 可扩充</span>
          </div>
          <div class="wp-grid" role="group" aria-label="本地背景">
            <button
              v-for="item in wp.local"
              :key="item.id"
              type="button"
              class="wp-thumb"
              :class="{ active: wp.mode === 'fixed' && wp.fixed === item.id }"
              :style="{ backgroundImage: `url(${item.url})` }"
              :title="item.title"
              :aria-label="`设为固定背景：${item.title}`"
              :aria-pressed="wp.mode === 'fixed' && wp.fixed === item.id"
              :disabled="wpBusy"
              @click="selectWpFixed(item.id)"
            >
              <span class="wp-thumb-name">{{ item.title }}</span>
            </button>
          </div>
        </div>

        <div class="row wp-actions">
          <Button
            class="btn btn-sm"
            :loading="wpBingBusy"
            :disabled="wpBingBusy"
            title="立即从 cn.bing.com 获取最新 Bing 每日壁纸列表"
            @click="refreshBingWallpapers"
          >
            <Icon v-if="!wpBingBusy" name="image" :size="13" />
            刷新 Bing 壁纸
          </Button>
          <span v-if="wpBingNote" class="field-hint" role="status">{{ wpBingNote }}</span>
          <span class="field-hint">登录页「换一张」会优先获取 Bing 壁纸，网络不可用时自动回退本地背景 / 渐变</span>
        </div>
        <div v-if="wpError" class="field-error" role="alert">{{ wpError }}</div>
      </div>
      <div v-else class="field-hint">正在读取背景设置…</div>
    </section>
  </div>
</template>
