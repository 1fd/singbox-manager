<script setup lang="ts">
/**
 * 规则与设置：选择分流模式、开关内置规则、维护自定义规则与 DNS 分流。
 * 代理端口 / 局域网访问 / IPv6 等基础设置已移到「系统设置」页。点「保存并应用」后写入配置并重启内核。
 */
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import Button from 'primevue/button'
import InputText from 'primevue/inputtext'
import Select from 'primevue/select'
import Icon from '@/components/Icon.vue'
import type { IconName } from '@/components/icons'
import ToggleSwitch from '@/components/ToggleSwitch.vue'
import { getErrorMessage } from '@/api/errors'
import {
  dnsApi,
  rulesetsApi,
  type CustomRuleSet,
  type DnsGuardStatus,
  type GeoStatus,
  type RuleSetInput,
  type RuleSetView,
} from '@/api/runtime'
import { fmtBytes, fmtShortDateTime } from '@/api/format'
import { useToast } from '@/composables/useToast'
import { RULE_UPDATE_OPTIONS, usePanelSettings } from '@/composables/usePanelSettings'
import { RULE_REFERENCE, type RefSection } from '@/data/rulesReference'
import {
  BUILTIN_RULESETS,
  CUSTOM_RULE_KINDS,
  DNS_DEFAULT_SERVER,
  DNS_FOREIGN_DEFAULT,
  GROUP_META,
  MAX_DNS_UPSTREAMS,
  MODE_META,
  PROXY_GROUP,
  RULE_KIND_LABEL,
  buildPolicyForProfile,
  dnsUpstreamOf,
  ensureRuleSets,
  fetchPolicy,
  geoStatus,
  installedRuleSets,
  parseDnsFallbackInput,
  parseDnsForeignInput,
  parseDnsUpstreamInput,
  parseRuleProfile,
  proxyNodes,
  requiredRuleSets,
  ruleTargetLabel,
  saveAndApply,
  withDnsServers,
  type CustomRule,
  type CustomRuleKind,
  type RouteMode,
  type RuleProfile,
} from '@/api/simple'
import type { PolicyConfig } from '@/api/types'

const toast = useToast()
const {
  settings: panelSettings,
  load: loadPanel,
  save: savePanel,
} = usePanelSettings()

const policy = ref<PolicyConfig | null>(null)
const profile = ref<RuleProfile | null>(null)
const installed = ref<Set<string>>(new Set())
const geo = ref<GeoStatus | null>(null)
const loading = ref(false)
const loaded = ref(false)
const saving = ref(false)
const progress = ref('')
const error = ref('')

const modeOptions: { value: RouteMode; label: string; desc: string; icon: IconName }[] = (
  ['rule', 'global', 'direct'] as RouteMode[]
).map((m) => ({
  value: m,
  label: MODE_META[m].label,
  desc: MODE_META[m].desc,
  icon: ({ rule: 'shield', global: 'proxy', direct: 'arrow-right' } as Record<RouteMode, IconName>)[m],
}))

const kindOptions: { label: string; value: CustomRuleKind }[] = CUSTOM_RULE_KINDS.map((k) => ({
  label: RULE_KIND_LABEL[k],
  value: k,
}))
const networkOptions = [
  { label: 'TCP', value: 'tcp' },
  { label: 'UDP', value: 'udp' },
  { label: 'ICMP（仅 TUN / 1.13+）', value: 'icmp' },
]

/** Rule targets, Surge-style: DIRECT / REJECT, the node groups, then every
 *  individual node. Rules can route straight to any of them. */
const targetOptions = computed<{ label: string; value: string }[]>(() => {
  const opts: { label: string; value: string }[] = [
    { label: '直连（DIRECT）', value: 'direct' },
    { label: '拦截（REJECT）', value: 'block' },
  ]
  const p = policy.value
  if (p) {
    for (const g of p.groups ?? []) {
      const meta = GROUP_META[g.tag]
      opts.push({
        label: meta ? `${meta.label}（${g.tag}）` : `节点组 · ${g.tag}`,
        value: g.tag,
      })
    }
    for (const n of proxyNodes(p)) {
      opts.push({ label: `节点 · ${n.tag}`, value: n.tag })
    }
  }
  return opts
})

/** Input placeholder per custom rule kind. */
const RULE_PLACEHOLDER: Record<CustomRuleKind, string> = {
  domain_suffix: 'example.com',
  domain_keyword: 'google',
  domain: 'www.example.com',
  domain_regex: '^ads?\\.example\\.com$',
  ip_cidr: '10.0.0.0/8',
  source_ip_cidr: '192.168.1.0/24',
  ip_is_private: '',
  port_range: '如 853 或 853:853、1000:2000、:3000、4000:',
  source_port_range: '如 50000:60000',
  network: '',
  protocol: 'tls、quic、http、dns 等',
  process_name: '如 curl、chrome',
  rule_set: '',
}

/** One-line explanation under the value input. */
const RULE_HINT: Record<CustomRuleKind, string> = {
  domain_suffix: '匹配该域名及其所有子域（如 example.com 命中 a.example.com）',
  domain_keyword: '域名中包含该关键字即命中',
  domain: '只匹配完整域名本身，不匹配子域',
  domain_regex: '用正则（RE2）匹配域名，需填写合法正则',
  ip_cidr: '目标地址属于该 IP 段时命中，如 10.0.0.0/8 或 1.2.3.4',
  source_ip_cidr: '发起连接的客户端属于该 IP 段时命中',
  ip_is_private: '无需填写内容：匹配私有 / 局域网地址（192.168.x.x、10.x.x.x、127.0.0.1 等）',
  port_range: '目标端口或范围：853（单端口）、1000:2000、:3000（0–3000）、4000:（4000 及以上）',
  source_port_range: '来源端口或范围：如 50000:60000、:1024',
  network: '按传输层协议匹配：tcp / udp / icmp（icmp 需 sing-box 1.13+）',
  protocol: '按嗅探识别出的应用协议匹配，需开启「流量嗅探」',
  process_name: '按进程名匹配（仅 Linux / Windows / macOS 内核可见）',
  rule_set: '引用已下载并启用的规则集标签（内置已安装规则集或自定义规则集）',
}

async function refreshGeo(): Promise<void> {
  try {
    geo.value = await geoStatus()
    installed.value = installedRuleSets(geo.value)
  } catch {
    /* keep the previous status */
  }
}

async function load(): Promise<void> {
  loading.value = true
  error.value = ''
  rulesetError.value = ''
  rulesetNote.value = ''
  updateError.value = ''
  updateNote.value = ''
  rsFormError.value = ''
  rsNote.value = ''
  try {
    const p = await fetchPolicy()
    policy.value = p
    profile.value = parseRuleProfile(p)
    applyDnsState(p)
    await Promise.all([refreshGeo(), loadRuleSets(), loadPanel(true)])
    updateHours.value = panelSettings.value.rule_update_interval_hours
    // Drop an edit session whose rule-set was removed elsewhere.
    if (editingId.value && !(ruleSets.value?.items ?? []).some((i) => i.id === editingId.value)) {
      resetRuleSetForm()
    }
    await loadDnsGuard()
  } catch (e) {
    error.value = getErrorMessage(e)
  } finally {
    loading.value = false
    loaded.value = true
  }
}

onMounted(() => void load())

const needed = computed(() => (profile.value ? requiredRuleSets(profile.value) : []))
const neededTags = computed(() => new Set(needed.value.map((r) => r.tag)))

/* ------------------------------ rule-set refresh -------------------------- */
const rulesetBusy = ref(false)
const rulesetNote = ref('')
const rulesetError = ref('')

const ruleSets = ref<RuleSetView | null>(null)
const updateHours = ref(0)
const updateBusy = ref(false)
const updateNote = ref('')
const updateError = ref('')

/** Installed built-in rule-set file info (size / mtime), or null when missing. */
function assetOf(tag: string) {
  return (geo.value?.assets ?? []).find((x) => x.rule_set_tag === tag && x.valid) ?? null
}

/** Built-in rule-sets rendered with the same row layout as custom rule-sets. */
const builtinRuleSets = computed(() =>
  BUILTIN_RULESETS.map((r) => {
    const a = assetOf(r.tag)
    return {
      ...r,
      url: `https://github.com/SagerNet/sing-${r.kind}/raw/rule-set/${r.tag}.srs`,
      formatLabel: 'SRS 二进制',
      installed: installed.value.has(r.tag),
      needed: neededTags.value.has(r.tag),
      sizeLabel: a ? fmtBytes(a.size) : '',
      modifiedLabel: a ? fmtShortDateTime(a.modified) : '',
    }
  }),
)

async function loadRuleSets(): Promise<void> {
  try {
    ruleSets.value = await rulesetsApi.list()
  } catch {
    /* keep the previous list */
  }
}

/** Re-download every managed + enabled custom rule-set through the backend
 *  (mirror-aware), then let it recompile/restart the kernel when files changed. */
async function updateAllRuleSets(): Promise<void> {
  if (rulesetBusy.value) return
  rulesetBusy.value = true
  rulesetError.value = ''
  rulesetNote.value = ''
  updateError.value = ''
  updateNote.value = ''
  try {
    rulesetNote.value = '正在在线下载规则集（内置 + 自定义）…'
    const outcome = await rulesetsApi.refresh()
    const updated = outcome.updated ?? []
    const unchanged = outcome.unchanged ?? []
    const failed = outcome.failed ?? []
    await Promise.all([refreshGeo(), loadRuleSets()])
    if (outcome.apply_error) {
      rulesetNote.value = `已下载 ${updated.length} 个规则集，但应用到内核失败`
      rulesetError.value = `规则集已更新，但应用到内核失败：${outcome.apply_error}`
      toast.error(rulesetError.value)
    } else if (failed.length && !updated.length && !unchanged.length) {
      rulesetNote.value = ''
      rulesetError.value = `规则集更新失败：${failed.map((f) => `${f.tag}（${f.error}）`).join('；')}`
      toast.error('规则集更新失败')
    } else {
      const failPart = failed.length ? `，失败 ${failed.length} 个（${failed.map((f) => f.tag).join('、')}）` : ''
      rulesetNote.value = `规则集已更新并应用（更新 ${updated.length} 个，未变化 ${unchanged.length} 个${failPart}）`
      if (failed.length) toast.warn(`部分规则集更新失败：${failed.map((f) => f.tag).join('、')}`)
      else toast.success('规则集已更新并应用')
    }
  } catch (e) {
    rulesetError.value = getErrorMessage(e)
    toast.error(rulesetError.value)
    await Promise.all([refreshGeo(), loadRuleSets()])
  } finally {
    rulesetBusy.value = false
  }
}

async function saveUpdateInterval(hours: number): Promise<void> {
  if (updateBusy.value) return
  updateHours.value = Number(hours) || 0
  updateBusy.value = true
  updateError.value = ''
  updateNote.value = ''
  try {
    const saved = await savePanel({
      ...panelSettings.value,
      rule_update_interval_hours: Number(hours) || 0,
    })
    updateHours.value = saved.rule_update_interval_hours
    updateNote.value =
      saved.rule_update_interval_hours > 0
        ? `已保存：后台每 ${saved.rule_update_interval_hours} 小时自动检查并更新一次规则集（内容变化时自动重启内核）`
        : '已保存：关闭定时更新，仅手动更新'
    toast.success('自动更新设置已保存')
  } catch (e) {
    updateError.value = getErrorMessage(e)
    // Revert the optimistic select value to what is actually saved.
    updateHours.value = panelSettings.value.rule_update_interval_hours
    toast.error(updateError.value)
  } finally {
    updateBusy.value = false
  }
}

/* --------------------------- custom rule-set sources ---------------------- */
const editingId = ref('')
const rsForm = ref({ tag: '', name: '', url: '', format: 'auto', enabled: true })
const rsFormError = ref('')
const rsSaving = ref(false)
const rsNote = ref('')
const formatOptions = [
  { label: '自动识别（按扩展名）', value: 'auto' },
  { label: '二进制 .srs', value: 'binary' },
  { label: '源文件 .json', value: 'source' },
  { label: 'Surge 规则集（自动转换）', value: 'surge' },
]

const ruleSetTagOptions = computed(() => {
  const tags = new Set<string>()
  for (const t of installed.value) tags.add(t)
  for (const item of ruleSets.value?.items ?? []) {
    if (item.enabled && item.installed) tags.add(item.tag)
  }
  return [...tags].sort().map((t) => ({ label: t, value: t }))
})

/** Every tag a custom rule may legitimately reference (installed built-ins +
 *  enabled custom rule-sets, downloaded or not). */
const knownRuleSetTags = computed(() => {
  const tags = new Set<string>()
  for (const t of installed.value) tags.add(t)
  for (const item of ruleSets.value?.items ?? []) {
    if (item.enabled) tags.add(item.tag)
  }
  return tags
})

function ruleSetMissing(value: string): boolean {
  return !knownRuleSetTags.value.has(value)
}

function toRuleSetInput(i: CustomRuleSet): RuleSetInput {
  return { id: i.id, tag: i.tag, name: i.name, url: i.url, format: i.format, enabled: i.enabled }
}

function resetRuleSetForm(): void {
  editingId.value = ''
  rsForm.value = { tag: '', name: '', url: '', format: 'auto', enabled: true }
  rsFormError.value = ''
}

function validateRuleSetForm(): string {
  const tag = rsForm.value.tag.trim()
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$/.test(tag)) {
    return '标签只能包含字母、数字、-、_、.，长度 1–48，且以字母或数字开头'
  }
  const lower = tag.toLowerCase()
  if (lower === 'geosite' || lower === 'geoip' || lower.startsWith('geosite-') || lower.startsWith('geoip-')) {
    return '标签不能以 geosite- / geoip- 开头（保留给内置规则集）'
  }
  if (!/^https?:\/\/\S+$/.test(rsForm.value.url.trim())) {
    return '规则集地址必须以 http:// 或 https:// 开头，且不能包含空格'
  }
  return ''
}

async function persistRuleSets(items: RuleSetInput[]): Promise<boolean> {
  rsSaving.value = true
  rsFormError.value = ''
  try {
    const saved = await rulesetsApi.save(items)
    ruleSets.value = saved
    if (saved.apply_error) {
      rsFormError.value = `规则集已保存，但同步应用配置失败：${saved.apply_error}`
      toast.error(rsFormError.value)
    }
    return true
  } catch (e) {
    rsFormError.value = getErrorMessage(e)
    toast.error(rsFormError.value)
    return false
  } finally {
    rsSaving.value = false
  }
}

async function submitRuleSet(): Promise<void> {
  if (rsSaving.value) return
  rsNote.value = ''
  const err = validateRuleSetForm()
  if (err) {
    rsFormError.value = err
    return
  }
  const current = (ruleSets.value?.items ?? []).map(toRuleSetInput)
  const tag = rsForm.value.tag.trim()
  const max = ruleSets.value?.max ?? 24
  if (!editingId.value && current.length >= max) {
    rsFormError.value = `最多只能添加 ${max} 个自定义规则集`
    return
  }
  if (current.some((x) => x.tag.toLowerCase() === tag.toLowerCase() && x.id !== editingId.value)) {
    rsFormError.value = `标签 ${tag} 已存在`
    return
  }
  const entry: RuleSetInput = {
    id: editingId.value,
    tag,
    name: rsForm.value.name.trim(),
    url: rsForm.value.url.trim(),
    format: rsForm.value.format === 'auto' ? '' : rsForm.value.format,
    enabled: rsForm.value.enabled,
  }
  const next = editingId.value
    ? current.map((x) => (x.id === editingId.value ? entry : x))
    : [...current, entry]
  const wasEditing = !!editingId.value
  const prevTag = current.find((x) => x.id === editingId.value)?.tag ?? ''
  if (await persistRuleSets(next)) {
    const applyError = rsFormError.value
    resetRuleSetForm()
    // Renaming a tag rewrites the rule_set references on the backend; reload
    // so the custom rules list shows the new tag immediately.
    if (wasEditing) await load()
    rsFormError.value = applyError
    if (!applyError) {
      if (wasEditing) {
        rsNote.value =
          prevTag && prevTag !== tag
            ? `已保存规则集 ${tag}；引用 ${prevTag} 的自定义规则已同步改为 ${tag}，如地址或内容有变化请点击「立即在线更新」`
            : `已保存规则集 ${tag}；如地址或内容有变化，请点击「立即在线更新」`
      } else {
        rsNote.value = `已添加规则集 ${tag}；点击「立即在线更新」下载内容，在自定义规则中选择匹配方式「规则集标签」即可引用`
      }
    }
  }
}

async function toggleRuleSet(item: CustomRuleSet, enabled: boolean): Promise<void> {
  if (rsSaving.value) return
  rsNote.value = ''
  const current = (ruleSets.value?.items ?? []).map(toRuleSetInput)
  const next = current.map((x) => (x.id === item.id ? { ...x, enabled } : x))
  if (await persistRuleSets(next)) {
    if (!rsFormError.value) {
      rsNote.value = `${item.tag} 已${enabled ? '启用，点击「立即在线更新」下载并应用' : '停用，已从应用配置中移除'}`
    }
  }
}

function editRuleSet(item: CustomRuleSet): void {
  editingId.value = item.id
  rsForm.value = {
    tag: item.tag,
    name: item.name,
    url: item.url,
    format:
      item.format === 'source'
        ? 'source'
        : item.format === 'binary'
          ? 'binary'
          : item.format === 'surge'
            ? 'surge'
            : 'auto',
    enabled: item.enabled,
  }
  rsFormError.value = ''
  rsNote.value = ''
  document.getElementById('ruleset-tag')?.focus()
}

async function removeRuleSet(item: CustomRuleSet): Promise<void> {
  if (rsSaving.value) return
  rsNote.value = ''
  const current = (ruleSets.value?.items ?? []).map(toRuleSetInput).filter((x) => x.id !== item.id)
  if (await persistRuleSets(current)) {
    const applyError = rsFormError.value
    if (editingId.value === item.id) resetRuleSetForm()
    // Removing a rule-set drops its references from custom rules on the backend.
    await load()
    rsFormError.value = applyError
    if (!applyError) {
      rsNote.value = `已删除规则集 ${item.tag} 及其下载文件；引用它的自定义规则已同步移除`
    }
  }
}

/* --------------------------- rule-set display helpers --------------------- */
function formatLabel(format: string): string {
  if (format === 'surge') return 'Surge 自动转换'
  if (format === 'source') return '源文件 .json'
  if (format === 'binary') return '二进制 .srs'
  return '自动识别'
}

function viaHost(raw: string): string {
  try {
    return new URL(raw).hostname
  } catch {
    return raw
  }
}

/* ------------------------------ rule reference ---------------------------- */
const refOpen = ref(false)
const refTab = ref(RULE_REFERENCE[0].key)
const refModal = ref<HTMLElement | null>(null)
const refSection = computed<RefSection>(
  () => RULE_REFERENCE.find((s) => s.key === refTab.value) ?? RULE_REFERENCE[0],
)
function openRef(): void {
  refOpen.value = true
  // Move focus into the dialog so Esc works and screen readers announce it.
  void nextTick(() => refModal.value?.focus())
}
function closeRef(): void {
  refOpen.value = false
  void nextTick(() => {
    ;(document.querySelector('.rules-ref-open') as HTMLElement | null)?.focus()
  })
}

function setMode(mode: RouteMode): void {
  if (!profile.value) return
  const prev = profile.value.mode
  let finalOutbound = profile.value.finalOutbound
  // Rule mode defaults to direct (DIRECT) for unmatched traffic; switching to
  // global proxy starts from the proxy group instead of a direct fallback.
  if (mode === 'rule' && prev !== 'rule') finalOutbound = 'direct'
  else if (mode === 'global' && prev !== 'global' && finalOutbound === 'direct') finalOutbound = PROXY_GROUP
  profile.value = { ...profile.value, mode, finalOutbound }
}

function setAds(v: boolean): void {
  if (!profile.value) return
  profile.value = { ...profile.value, adsBlock: v }
}

function setLan(v: boolean): void {
  if (!profile.value) return
  profile.value = { ...profile.value, lanDirect: v }
}

function setDot(v: boolean): void {
  if (!profile.value) return
  profile.value = { ...profile.value, dotProxy: v }
}

type BuiltinTargetKey =
  | 'lanOutbound'
  | 'adsOutbound'
  | 'dotOutbound'
  | 'cnDomainOutbound'
  | 'cnIpOutbound'
  | 'finalOutbound'

function setBuiltinTarget(key: BuiltinTargetKey, value: string): void {
  if (!profile.value) return
  profile.value = { ...profile.value, [key]: value }
}

/* ------------------------------ custom rules ----------------------------- */
const newRule = ref<{ kind: CustomRuleKind; value: string; action: string }>({
  kind: 'domain_suffix',
  value: '',
  action: PROXY_GROUP,
})
const ruleError = ref('')
watch(
  () => newRule.value.value,
  () => {
    if (ruleError.value) ruleError.value = ''
  },
)
watch(
  () => newRule.value.kind,
  (kind, prev) => {
    if (ruleError.value) ruleError.value = ''
    if (kind === 'network') {
      if (!['tcp', 'udp', 'icmp'].includes(newRule.value.value)) {
        newRule.value = { ...newRule.value, value: 'tcp' }
      }
    } else if (
      kind === 'ip_is_private' ||
      kind === 'rule_set' ||
      prev === 'network' ||
      prev === 'ip_is_private' ||
      prev === 'rule_set'
    ) {
      // Auto-filled or select values don't make sense for another kind.
      newRule.value = { ...newRule.value, value: '' }
    }
  },
)

function onRuleEnter(event: KeyboardEvent): void {
  // Ignore Enter while an IME is composing (Chinese input confirms with Enter).
  if (event.isComposing || event.keyCode === 229) return
  event.preventDefault()
  addRule()
}

function normalizeRuleValue(kind: CustomRuleKind, raw: string): string {
  let v = raw.trim()
  if (kind === 'domain_suffix' || kind === 'domain' || kind === 'domain_keyword') {
    if (v.includes('://')) {
      try {
        v = new URL(v).hostname
      } catch {
        /* keep raw */
      }
    }
    v = v.replace(/^\*\./, '').replace(/^\.+/, '').replace(/\/+$/, '')
  } else if (kind === 'network' || kind === 'protocol') {
    v = v.toLowerCase()
  }
  return v
}

/** IPv4 / IPv6 address with optional CIDR prefix (`10.0.0.0/8`, `1.2.3.4`, `fd00::/8`). */
function validIpCidr(v: string): boolean {
  const parts = v.split('/')
  if (parts.length > 2) return false
  const [addr, prefix] = parts
  const isV4 = /^\d{1,3}(\.\d{1,3}){3}$/.test(addr)
  const isV6 =
    !isV4 &&
    addr.includes(':') &&
    !addr.includes(':::') &&
    (addr.match(/::/g)?.length ?? 0) <= 1 &&
    /^[0-9a-fA-F:]+$/.test(addr)
  if (!isV4 && !isV6) return false
  if (isV4 && addr.split('.').some((o) => Number(o) > 255)) return false
  if (prefix !== undefined) {
    if (!/^\d{1,3}$/.test(prefix)) return false
    const n = Number(prefix)
    if (n > (isV4 ? 32 : 128)) return false
  }
  return true
}

/** Port or port range: `443`, `1000:2000`, `:3000`, `4000:`. */
function validPortRange(v: string): boolean {
  const m = /^(\d{0,5})(?::(\d{0,5}))?$/.exec(v)
  if (!m) return false
  if (m[2] === undefined) {
    if (!m[1]) return false
    const n = Number(m[1])
    return n >= 1 && n <= 65535
  }
  if (!m[1] && !m[2]) return false
  const a = m[1] ? Number(m[1]) : 0
  const b = m[2] ? Number(m[2]) : 65535
  if (m[1] && (a < 1 || a > 65535)) return false
  if (m[2] && (b < 1 || b > 65535)) return false
  return a <= b
}

function addRule(): void {
  if (!profile.value) return
  ruleError.value = ''
  const kind = newRule.value.kind
  if (kind === 'ip_is_private') {
    const item: CustomRule = {
      id: `rl_${Math.random().toString(36).slice(2, 10)}`,
      kind,
      value: 'true',
      action: newRule.value.action,
    }
    profile.value = { ...profile.value, custom: [...profile.value.custom, item] }
    return
  }
  const value = normalizeRuleValue(kind, newRule.value.value)
  if (!value) {
    ruleError.value = kind === 'rule_set' ? '请选择规则集标签' : '请填写要匹配的内容'
    return
  }
  if (kind === 'domain_suffix' || kind === 'domain_keyword' || kind === 'domain') {
    if (/\s/.test(value)) {
      ruleError.value = '域名中不能包含空格'
      return
    }
  } else if (kind === 'domain_regex') {
    if (/\s/.test(value)) {
      ruleError.value = '域名正则中不能包含空格'
      return
    }
    if (/\(\?[=!<]|\\[1-9]/.test(value)) {
      ruleError.value = '域名正则不支持前瞻 / 后顾 / 反向引用（sing-box 使用 RE2 语法）'
      return
    }
    try {
      new RegExp(value)
    } catch {
      ruleError.value = '域名正则格式不正确'
      return
    }
  } else if (kind === 'ip_cidr' || kind === 'source_ip_cidr') {
    if (!validIpCidr(value)) {
      ruleError.value = 'IP 段格式应类似 10.0.0.0/8、1.2.3.4 或 fd00::/8'
      return
    }
  } else if (kind === 'port_range' || kind === 'source_port_range') {
    if (!validPortRange(value)) {
      ruleError.value = '端口格式应类似 443、1000:2000、:3000 或 4000:'
      return
    }
  } else if (kind === 'network') {
    if (!['tcp', 'udp', 'icmp'].includes(value)) {
      ruleError.value = '网络类型只能是 tcp、udp 或 icmp'
      return
    }
  } else if (kind === 'protocol' || kind === 'rule_set') {
    if (/\s/.test(value)) {
      ruleError.value = '内容中不能包含空格'
      return
    }
  } else if (kind === 'process_name') {
    if (value.length > 255) {
      ruleError.value = '进程名过长（最多 255 个字符）'
      return
    }
  }
  const item: CustomRule = {
    id: `rl_${Math.random().toString(36).slice(2, 10)}`,
    kind,
    value,
    action: newRule.value.action,
  }
  profile.value = { ...profile.value, custom: [...profile.value.custom, item] }
  newRule.value = { ...newRule.value, value: kind === 'network' ? newRule.value.value : '' }
}

function ruleValueLabel(r: CustomRule): string {
  return r.kind === 'ip_is_private' ? '私有 / 局域网地址' : r.value
}

/** Short card description for a custom rule, keyed by its match kind. */
const CUSTOM_RULE_DESC: Record<CustomRuleKind, string> = {
  domain_suffix: '匹配该域名及其所有子域名',
  domain_keyword: '域名包含该关键字即命中',
  domain: '只匹配完整域名本身',
  domain_regex: '按正则（RE2）匹配域名',
  ip_cidr: '匹配目标 IP 段',
  source_ip_cidr: '匹配来源 IP 段',
  ip_is_private: '匹配私有 / 局域网地址',
  port_range: '匹配目标端口 / 端口范围',
  source_port_range: '匹配来源端口 / 端口范围',
  network: '按传输层协议匹配',
  protocol: '按嗅探出的应用协议匹配',
  process_name: '按进程名匹配',
  rule_set: '匹配规则集内的条目',
}

function customRuleDesc(r: CustomRule): string {
  return CUSTOM_RULE_DESC[r.kind] ?? ''
}

function setCustomTarget(id: string, target: string): void {
  if (!profile.value) return
  profile.value = {
    ...profile.value,
    custom: profile.value.custom.map((r) => (r.id === id ? { ...r, action: target } : r)),
  }
}

function removeRule(id: string): void {
  if (!profile.value) return
  profile.value = { ...profile.value, custom: profile.value.custom.filter((r) => r.id !== id) }
}

/** Move a custom rule up/down in match order (earlier rules win). Takes
 *  effect after「保存并应用」like every other edit in this panel. */
function moveCustomRule(index: number, delta: number): void {
  if (!profile.value || saving.value) return
  const list = [...profile.value.custom]
  const to = index + delta
  if (index < 0 || to < 0 || to >= list.length) return
  const [moved] = list.splice(index, 1)
  list.splice(to, 0, moved)
  profile.value = { ...profile.value, custom: list }
}

/** Move a custom rule-set up/down in the list. Order is display-only (rules
 *  match by tag reference), so it is persisted right away. */
async function moveRuleSet(index: number, delta: number): Promise<void> {
  if (rsSaving.value || rulesetBusy.value) return
  const items = ruleSets.value?.items ?? []
  const to = index + delta
  if (index < 0 || to < 0 || to >= items.length) return
  const next = [...items]
  const [moved] = next.splice(index, 1)
  next.splice(to, 0, moved)
  rsNote.value = ''
  if (await persistRuleSets(next.map(toRuleSetInput))) {
    if (!rsFormError.value) {
      rsNote.value = `已调整规则集顺序：${moved.tag} ${delta < 0 ? '上移' : '下移'}`
    }
  }
}

function removeOther(id: string): void {
  if (!profile.value) return
  profile.value = { ...profile.value, others: profile.value.others.filter((r) => r.id !== id) }
}

/* ------------------------------ save & apply ----------------------------- */
async function saveAll(): Promise<void> {
  if (!policy.value || !profile.value) return
  // Snapshot the profile being saved: if the user flips a mode/switch while
  // the request is in flight, don't clobber those edits with the saved copy.
  const profileAtSave = profile.value
  saving.value = true
  progress.value = ''
  error.value = ''
  try {
    // 1. Make sure the built-in rule-sets this profile needs are on disk.
    const downloaded = await ensureRuleSets(profileAtSave, (msg) => {
      progress.value = msg
    })
    if (downloaded.length) progress.value = `已下载规则集：${downloaded.join('、')}`

    // 2. Rebuild the policy document (inbound port / listen are kept as-is
    //    and are edited on the 系统设置 page).
    const next = buildPolicyForProfile(policy.value, profileAtSave)

    // 3. Save and apply (waits for the apply task so check errors surface).
    progress.value = '正在保存并应用配置…'
    const { policy: saved, outcome } = await saveAndApply(next, '保存规则与设置')
    policy.value = saved
    if (profile.value === profileAtSave) {
      profile.value = parseRuleProfile(saved)
    }
    applyDnsState(saved)
    await refreshGeo()
    await loadDnsGuard()
    if (outcome.ok) toast.success('已保存并应用，内核配置已更新')
    else toast.error(`配置已保存，但应用失败：${outcome.message}`)
  } catch (e) {
    error.value = getErrorMessage(e)
    toast.error(getErrorMessage(e))
  } finally {
    saving.value = false
    progress.value = ''
  }
}

/* ------------------------------- DNS upstream ----------------------------- */
interface DnsRow {
  uid: number
  value: string
}
let dnsUid = 0
const newDnsRow = (value = ''): DnsRow => ({ uid: ++dnsUid, value })
const dnsDomesticRows = ref<DnsRow[]>([])
const dnsForeignRows = ref<DnsRow[]>([])
const dnsSavedList = ref<string[]>([DNS_DEFAULT_SERVER])
const dnsForeignSavedList = ref<string[]>([DNS_FOREIGN_DEFAULT])
const dnsFallbackLabel = ref(DNS_DEFAULT_SERVER)
const dnsFallbackInput = ref(DNS_DEFAULT_SERVER)
const dnsFallbackIsDefault = ref(true)
const dnsBusy = ref(false)
const dnsChecking = ref(false)
const dnsError = ref('')
const dnsNote = ref('')
const dnsGuard = ref<DnsGuardStatus | null>(null)

const dnsIsDefault = computed(() => dnsSavedList.value.every((v) => v === DNS_DEFAULT_SERVER))
const dnsForeignIsDefault = computed(() =>
  dnsForeignSavedList.value.every((v) => v === DNS_FOREIGN_DEFAULT),
)
const dnsCustom = computed(
  () => !dnsIsDefault.value || !dnsForeignIsDefault.value || !dnsFallbackIsDefault.value,
)
const dnsResetDisabled = computed(
  () => dnsIsDefault.value && dnsForeignIsDefault.value && dnsFallbackIsDefault.value,
)

const dnsBadge = computed<{ label: string; cls: string }>(() => {
  const g = dnsGuard.value
  const custom = !dnsIsDefault.value
  if (custom && g?.active && g.degraded) return { label: '已切到默认 DNS', cls: 'warn' }
  if (custom && g?.active && g.healthy === false) return { label: '主上游无响应', cls: 'warn' }
  if (!dnsForeignIsDefault.value && g?.foreign_degraded) return { label: '国外已切备用', cls: 'warn' }
  if (custom && g?.active && g.healthy === true) return { label: '主上游正常', cls: 'ok' }
  if (dnsCustom.value) return { label: '自定义上游', cls: 'info' }
  return { label: '使用默认 DNS', cls: 'info' }
})

const dnsGuardMeta = computed(() => {
  // Recompute when the display timezone changes (timestamps below).
  void panelSettings.value.timezone
  const g = dnsGuard.value
  if (!g) return ''
  const parts: string[] = []
  if (g.active) {
    if (g.probe_supported) {
      if (g.last_check) parts.push(`国内检测 ${fmtShortDateTime(g.last_check)}`)
      if (g.degraded) parts.push(`国内主上游已连续失败 ${g.failures} 次，当前走备用/默认 DNS ${g.fallback}`)
      else if (g.healthy === false && g.last_error) parts.push(g.last_error)
      else if (g.healthy === true && g.recover_streak > 0) parts.push(`恢复确认 ${g.recover_streak}/3`)
    } else {
      parts.push('国内协议不支持自动检测，失效时可手动恢复默认')
    }
  }
  if (g.foreign_probe_supported) {
    if (g.foreign_degraded) parts.push(`国外 DNS 已切到备用${g.foreign ? `（${g.foreign}）` : ''}`)
    else if (g.foreign_healthy === false) parts.push('国外主上游探测失败，正在尝试备用 DNS')
  }
  return parts.join(' · ')
})

function applyDnsState(p: PolicyConfig): void {
  const view = dnsUpstreamOf(p)
  dnsSavedList.value = view.domestic
  dnsForeignSavedList.value = view.foreignList
  dnsFallbackLabel.value = view.fallback
  dnsFallbackIsDefault.value = view.fallbackIsDefault
  dnsFallbackInput.value = view.fallback
  dnsDomesticRows.value = view.domestic.map((v) => newDnsRow(v))
  dnsForeignRows.value = view.foreignList.map((v) => newDnsRow(v))
}

async function loadDnsGuard(): Promise<void> {
  try {
    dnsGuard.value = await dnsApi.status()
  } catch {
    dnsGuard.value = null
  }
}

watch(
  [dnsDomesticRows, dnsForeignRows, dnsFallbackInput],
  () => {
    if (dnsError.value) dnsError.value = ''
  },
  { deep: true },
)

function addDnsRow(kind: 'domestic' | 'foreign'): void {
  const rows = kind === 'domestic' ? dnsDomesticRows : dnsForeignRows
  if (rows.value.length >= MAX_DNS_UPSTREAMS) return
  rows.value.push(newDnsRow(''))
}

function removeDnsRow(kind: 'domestic' | 'foreign', index: number): void {
  const rows = kind === 'domestic' ? dnsDomesticRows : dnsForeignRows
  if (rows.value.length <= 1) return
  rows.value.splice(index, 1)
}

async function saveDnsUpstream(): Promise<void> {
  if (dnsBusy.value || !policy.value) return
  const domesticInputs: { kind: string; server: string }[] = []
  for (let i = 0; i < dnsDomesticRows.value.length; i++) {
    const raw = dnsDomesticRows.value[i].value
    if (!raw.trim() && dnsDomesticRows.value.length > 1) continue
    const parsed = parseDnsUpstreamInput(raw)
    if (!parsed.ok) {
      dnsError.value = `国内 DNS 第 ${i + 1} 项：${parsed.error}`
      document.getElementById(i === 0 ? 'dns-upstream' : `dns-upstream-${i + 1}`)?.focus()
      return
    }
    domesticInputs.push({ kind: parsed.kind, server: parsed.server })
  }
  const foreignInputs: { kind: string; server: string }[] = []
  for (let i = 0; i < dnsForeignRows.value.length; i++) {
    const raw = dnsForeignRows.value[i].value
    if (!raw.trim() && dnsForeignRows.value.length > 1) continue
    const parsed = parseDnsForeignInput(raw)
    if (!parsed.ok) {
      dnsError.value = `国外 DNS 第 ${i + 1} 项：${parsed.error}`
      document.getElementById(i === 0 ? 'dns-foreign' : `dns-foreign-${i + 1}`)?.focus()
      return
    }
    foreignInputs.push({ kind: parsed.kind, server: parsed.server })
  }
  if (!domesticInputs.length) domesticInputs.push({ kind: 'udp', server: `udp://${DNS_DEFAULT_SERVER}` })
  if (!foreignInputs.length) foreignInputs.push({ kind: 'https', server: DNS_FOREIGN_DEFAULT })
  const fbParsed = parseDnsFallbackInput(dnsFallbackInput.value)
  if (!fbParsed.ok) {
    dnsError.value = `默认 DNS：${fbParsed.error}`
    document.getElementById('dns-fallback')?.focus()
    return
  }
  dnsError.value = ''
  dnsNote.value = ''
  dnsBusy.value = true
  try {
    // The split rules reference `geosite-cn`; make sure the list is on disk.
    await ensureRuleSets(profile.value ?? { mode: 'direct', adsBlock: false }, (msg) => {
      dnsNote.value = msg
    })
    const next = withDnsServers(policy.value, {
      domestic: domesticInputs,
      foreign: foreignInputs,
      fallback: { kind: fbParsed.kind, server: fbParsed.server },
    })
    const { policy: saved, outcome } = await saveAndApply(next, '更新 DNS 上游')
    policy.value = saved
    applyDnsState(saved)
    await loadDnsGuard()
    if (outcome.ok) {
      const view = dnsUpstreamOf(saved)
      const forLabel = view.foreignList.join('、')
      if (view.isDefault && view.foreignIsDefault && view.fallbackIsDefault) {
        dnsNote.value = `已恢复默认 DNS ${DNS_DEFAULT_SERVER} 并应用，国外域名走 ${forLabel}`
      } else if (view.isDefault) {
        dnsNote.value = `已恢复默认国内 DNS ${DNS_DEFAULT_SERVER} 并应用，国外域名走 ${forLabel}，默认备用 ${view.fallback}`
      } else {
        const count = view.domestic.length > 1 ? `（共 ${view.domestic.length} 个国内 DNS）` : ''
        dnsNote.value = `主 DNS 上游已设为 ${view.local}${count} 并应用，国外域名走 ${forLabel}，默认备用 ${view.fallback}`
      }
      toast.success('DNS 上游已保存并应用')
    } else {
      dnsError.value = `配置已保存，但应用到内核失败：${outcome.message}`
      toast.error(dnsError.value)
    }
  } catch (e) {
    dnsError.value = getErrorMessage(e)
    toast.error(dnsError.value)
  } finally {
    dnsBusy.value = false
  }
}

async function resetDnsUpstream(): Promise<void> {
  if (dnsBusy.value || !policy.value) return
  dnsDomesticRows.value = [newDnsRow('')]
  dnsForeignRows.value = [newDnsRow('')]
  dnsFallbackInput.value = ''
  await saveDnsUpstream()
}

function rowsMatchSaved(rows: DnsRow[], saved: string[]): boolean {
  const vals = rows.map((r) => r.value.trim())
  while (vals.length && vals[vals.length - 1] === '') vals.pop()
  return vals.length === saved.length && vals.every((v, i) => v === saved[i])
}

async function checkDnsUpstream(): Promise<void> {
  if (dnsChecking.value || dnsBusy.value) return
  dnsChecking.value = true
  dnsError.value = ''
  dnsNote.value = ''
  try {
    const g = await dnsApi.check()
    dnsGuard.value = g
    // The guard may have switched `final_dns` / split rules; pick up the policy.
    const prevDom = dnsSavedList.value.slice()
    const prevFor = dnsForeignSavedList.value.slice()
    const prevFb = dnsFallbackLabel.value
    const domDirty = !rowsMatchSaved(dnsDomesticRows.value, prevDom)
    const forDirty = !rowsMatchSaved(dnsForeignRows.value, prevFor)
    const fbDirty = dnsFallbackInput.value.trim() !== prevFb
    const p = await fetchPolicy()
    policy.value = p
    const view = dnsUpstreamOf(p)
    dnsSavedList.value = view.domestic
    dnsForeignSavedList.value = view.foreignList
    dnsFallbackLabel.value = view.fallback
    dnsFallbackIsDefault.value = view.fallbackIsDefault
    // Mirror guard-driven route changes into the inputs only when the user has
    // no unsaved edits, so typed values are not discarded.
    if (!domDirty) dnsDomesticRows.value = view.domestic.map((v) => newDnsRow(v))
    if (!forDirty) dnsForeignRows.value = view.foreignList.map((v) => newDnsRow(v))
    if (!fbDirty) dnsFallbackInput.value = view.fallback
    if (!g.active && !g.foreign_probe_supported) {
      dnsNote.value = `当前使用默认 DNS ${DNS_DEFAULT_SERVER}，无需检测`
    } else if (g.degraded) {
      dnsNote.value = `主上游无响应，已自动切换到默认 DNS ${g.fallback}`
    } else if (g.foreign_degraded) {
      dnsNote.value = `国外 DNS 主上游无响应，已切换到备用${g.foreign ? `（${g.foreign}）` : ''}`
    } else if (!g.probe_supported && !g.foreign_probe_supported) {
      dnsNote.value = '该协议不支持自动检测；如主上游失效，可点「恢复默认」'
    } else if (g.active && g.healthy === false) {
      dnsNote.value = `主上游无响应（${g.failures}/2）：${g.last_error}`
    } else if (g.foreign_probe_supported && g.foreign_healthy === false) {
      dnsNote.value = '国外主上游探测失败，正在尝试备用 DNS'
    } else if ((g.active && g.healthy === true) || (g.foreign_probe_supported && g.foreign_healthy === true)) {
      dnsNote.value = '上游响应正常'
    } else {
      dnsNote.value = g.last_error || '检测完成'
    }
  } catch (e) {
    dnsError.value = getErrorMessage(e)
    toast.error(dnsError.value)
  } finally {
    dnsChecking.value = false
  }
}
</script>

<template>
  <div :aria-busy="saving">
    <div class="page-head">
      <div>
        <h1>规则与设置</h1>
        <div class="sub">选择分流模式、开关内置规则，按需添加自定义规则与规则集，然后保存并应用</div>
      </div>
      <span class="spacer"></span>
      <div class="page-meta">
        <span class="page-chip"><span class="page-chip-k">分流模式</span><strong>{{ profile ? MODE_META[profile.mode].label : '—' }}</strong></span>
      </div>
      <Button class="btn btn-sm page-refresh" :loading="loading" :disabled="loading" @click="load">
        <Icon v-if="!loading" name="refresh" :size="14" />
        刷新
      </Button>
      <Button
        class="btn btn-sm btn-primary"
        :loading="saving"
        :disabled="saving || loading || rulesetBusy || !profile"
        @click="saveAll"
      >
        <Icon v-if="!saving" name="check" :size="14" />
        保存并应用
      </Button>
    </div>

    <div v-if="error" class="alert error" role="alert" style="margin-bottom: 16px">{{ error }}</div>
    <div v-if="progress" class="alert" role="status" aria-live="polite" style="margin-bottom: 16px">{{ progress }}</div>

    <div v-if="loading && !loaded && !error" aria-hidden="true">
      <section class="panel skeleton-panel" style="margin-bottom: 16px">
        <span class="skeleton skeleton-title"></span>
        <div class="grid cols-2">
          <span class="skeleton skeleton-line" style="height: 74px; border-radius: 12px"></span>
          <span class="skeleton skeleton-line" style="height: 74px; border-radius: 12px"></span>
          <span class="skeleton skeleton-line" style="height: 74px; border-radius: 12px"></span>
          <span class="skeleton skeleton-line" style="height: 74px; border-radius: 12px"></span>
        </div>
      </section>
      <div class="grid cols-2 fill">
        <section class="panel skeleton-panel">
          <span class="skeleton skeleton-title"></span>
          <span class="skeleton skeleton-line"></span>
          <span class="skeleton skeleton-line" style="width: 72%"></span>
          <span class="skeleton skeleton-line" style="width: 46%"></span>
        </section>
        <section class="panel skeleton-panel">
          <span class="skeleton skeleton-title"></span>
          <span class="skeleton skeleton-line"></span>
          <span class="skeleton skeleton-line" style="width: 64%"></span>
        </section>
      </div>
    </div>

    <template v-if="profile">
      <section class="panel" style="margin-bottom: 16px">
        <div class="panel-head">
          <span class="panel-title">分流模式</span>
          <span class="panel-sub">规则模式按规则分流，全局代理全部走所选出口，直连模式全部直连</span>
        </div>
        <div class="mode-grid" role="radiogroup" aria-label="分流模式">
          <label
            v-for="m in modeOptions"
            :key="m.value"
            class="mode-card"
            :class="{ active: profile.mode === m.value }"
          >
            <input
              type="radio"
              name="route-mode"
              :value="m.value"
              :checked="profile.mode === m.value"
              @change="setMode(m.value)"
            />
            <span class="mode-icon" aria-hidden="true">
              <Icon :name="m.icon" :size="18" />
            </span>
            <div class="mode-text">
              <div class="mode-name">{{ m.label }}</div>
              <div class="mode-desc">{{ m.desc }}</div>
            </div>
          </label>
        </div>
      </section>

      <div class="grid cols-2 fill" style="margin-bottom: 16px">
        <section class="panel">
          <div class="panel-head">
            <span class="panel-title">内置规则</span>
            <span class="panel-sub">规则集默认直连（DIRECT）/ 去广告 REJECT / DoT 853 默认走代理；每条规则的出口都可改选某个节点或节点组</span>
          </div>
          <div class="rule-card-list">
            <div v-if="profile.mode === 'rule'" class="rule-card" :class="{ 'is-off': !profile.dotProxy }">
              <span class="rule-card-icon" aria-hidden="true"><Icon name="lock" :size="15" /></span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <ToggleSwitch
                    :model-value="profile.dotProxy"
                    label="DoT 853 走代理"
                    title="把 DNS over TLS（TCP / UDP 853 端口）流量交给代理，避免直连超时"
                    @update:model-value="setDot"
                  />
                  <span class="rule-code mono">port_range 853</span>
                </div>
                <div class="rule-card-desc">
                  目标端口 853（DNS over TLS）的流量交给代理组；默认开启，国外 DoT 服务器（如 8.8.8.8:853、1.1.1.1:853）直连常被超时或阻断
                </div>
              </div>
              <div class="rule-card-target">
                <span class="rule-target-k">出口</span>
                <Select
                  input-id="builtin-dot-target"
                  class="rule-target-select"
                  :model-value="profile.dotOutbound"
                  :options="targetOptions"
                  option-label="label"
                  option-value="value"
                  :disabled="!profile.dotProxy"
                  aria-label="DoT 853 规则的出口"
                  @update:model-value="(v: string) => setBuiltinTarget('dotOutbound', v)"
                />
              </div>
            </div>

            <div class="rule-card" :class="{ 'is-off': !profile.lanDirect }">
              <span class="rule-card-icon" aria-hidden="true"><Icon name="server" :size="15" /></span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <ToggleSwitch
                    :model-value="profile.lanDirect"
                    label="局域网 / 私有地址直连"
                    title="私有 IP 与局域网地址不经过代理"
                    @update:model-value="setLan"
                  />
                  <span class="rule-code mono">ip_is_private</span>
                </div>
                <div class="rule-card-desc">192.168.x.x、10.x.x.x、127.0.0.1 等私有地址不经过代理</div>
              </div>
              <div class="rule-card-target">
                <span class="rule-target-k">出口</span>
                <Select
                  input-id="builtin-lan-target"
                  class="rule-target-select"
                  :model-value="profile.lanOutbound"
                  :options="targetOptions"
                  option-label="label"
                  option-value="value"
                  :disabled="!profile.lanDirect"
                  aria-label="局域网 / 私有地址规则的出口"
                  @update:model-value="(v: string) => setBuiltinTarget('lanOutbound', v)"
                />
              </div>
            </div>

            <div class="rule-card" :class="{ 'is-off': !profile.adsBlock }">
              <span class="rule-card-icon" aria-hidden="true"><Icon name="shield" :size="15" /></span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <ToggleSwitch
                    :model-value="profile.adsBlock"
                    label="广告拦截"
                    title="命中广告域名的连接直接拒绝"
                    @update:model-value="setAds"
                  />
                  <span class="rule-code mono">geosite-category-ads-all</span>
                </div>
                <div class="rule-card-desc">命中广告域名列表的连接直接拒绝；默认 REJECT（拦截）</div>
              </div>
              <div class="rule-card-target">
                <span class="rule-target-k">出口</span>
                <Select
                  input-id="builtin-ads-target"
                  class="rule-target-select"
                  :model-value="profile.adsOutbound"
                  :options="targetOptions"
                  option-label="label"
                  option-value="value"
                  :disabled="!profile.adsBlock"
                  aria-label="广告拦截规则的出口"
                  @update:model-value="(v: string) => setBuiltinTarget('adsOutbound', v)"
                />
              </div>
            </div>

            <template v-if="profile.mode === 'rule'">
              <div class="rule-card">
                <span class="rule-card-icon" aria-hidden="true"><Icon name="globe" :size="15" /></span>
                <div class="rule-card-main">
                  <div class="rule-card-title">
                    <span class="rule-card-name">大陆域名</span>
                    <span class="rule-code mono">geosite-cn</span>
                  </div>
                  <div class="rule-card-desc">命中大陆域名列表的连接；默认 DIRECT（直连）</div>
                </div>
                <div class="rule-card-target">
                  <span class="rule-target-k">出口</span>
                  <Select
                    input-id="builtin-cn-domain-target"
                    class="rule-target-select"
                    :model-value="profile.cnDomainOutbound"
                    :options="targetOptions"
                    option-label="label"
                    option-value="value"
                    aria-label="大陆域名规则的出口"
                    @update:model-value="(v: string) => setBuiltinTarget('cnDomainOutbound', v)"
                  />
                </div>
              </div>

              <div class="rule-card">
                <span class="rule-card-icon" aria-hidden="true"><Icon name="dns" :size="15" /></span>
                <div class="rule-card-main">
                  <div class="rule-card-title">
                    <span class="rule-card-name">大陆 IP</span>
                    <span class="rule-code mono">geoip-cn</span>
                  </div>
                  <div class="rule-card-desc">命中大陆 IP 列表的连接；默认 DIRECT（直连）</div>
                </div>
                <div class="rule-card-target">
                  <span class="rule-target-k">出口</span>
                  <Select
                    input-id="builtin-cn-ip-target"
                    class="rule-target-select"
                    :model-value="profile.cnIpOutbound"
                    :options="targetOptions"
                    option-label="label"
                    option-value="value"
                    aria-label="大陆 IP 规则的出口"
                    @update:model-value="(v: string) => setBuiltinTarget('cnIpOutbound', v)"
                  />
                </div>
              </div>

              <div class="rule-card rule-card-final">
                <span class="rule-card-icon" aria-hidden="true"><Icon name="arrow-right" :size="15" /></span>
                <div class="rule-card-main">
                  <div class="rule-card-title">
                    <span class="rule-card-name">默认出站</span>
                    <span class="rule-code mono">final</span>
                  </div>
                  <div class="rule-card-desc">未命中以上规则时的兜底出口；默认直连（DIRECT），可选节点或节点组</div>
                </div>
                <div class="rule-card-target">
                  <span class="rule-target-k">出口</span>
                  <Select
                    input-id="rule-final-target"
                    class="rule-target-select"
                    :model-value="profile.finalOutbound"
                    :options="targetOptions"
                    option-label="label"
                    option-value="value"
                    aria-label="规则模式默认出站"
                    @update:model-value="(v: string) => setBuiltinTarget('finalOutbound', v)"
                  />
                </div>
              </div>
            </template>

            <div v-else-if="profile.mode === 'global'" class="rule-card rule-card-final">
              <span class="rule-card-icon" aria-hidden="true"><Icon name="arrow-right" :size="15" /></span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <span class="rule-card-name">全局出口</span>
                  <span class="rule-code mono">final</span>
                </div>
                <div class="rule-card-desc">全局代理：未命中局域网 / 广告规则的流量都走这里；默认「全球加速」proxy 节点组</div>
              </div>
              <div class="rule-card-target">
                <span class="rule-target-k">出口</span>
                <Select
                  input-id="rule-final-target"
                  class="rule-target-select"
                  :model-value="profile.finalOutbound"
                  :options="targetOptions"
                  option-label="label"
                  option-value="value"
                  aria-label="全局代理出口"
                  @update:model-value="(v: string) => setBuiltinTarget('finalOutbound', v)"
                />
              </div>
            </div>

            <div v-else class="rule-card rule-card-final">
              <span class="rule-card-icon" aria-hidden="true"><Icon name="arrow-right" :size="15" /></span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <span class="rule-card-name">直连模式</span>
                  <span class="rule-code mono">final</span>
                </div>
                <div class="rule-card-desc">除局域网直连与广告拦截外，所有流量直连（DIRECT）</div>
              </div>
              <span class="rule-fixed-target">全部 DIRECT</span>
            </div>
          </div>

          <div class="ruleset-list">
            <div class="ruleset-head">
              <span class="field-label">内置规则集</span>
              <span class="spacer"></span>
              <Button
                class="btn btn-sm"
                label="更新规则集"
                :loading="rulesetBusy"
                :disabled="rulesetBusy || saving"
                title="重新在线下载全部内置规则集，并重启内核使其生效"
                @click="updateAllRuleSets"
              />
            </div>
            <div class="custom-ruleset-list builtin-ruleset-list">
              <div v-for="r in builtinRuleSets" :key="r.tag" class="custom-ruleset-row builtin-ruleset-row">
                <div class="crs-main">
                  <div class="crs-title">
                    <span class="mono crs-tag">{{ r.tag }}</span>
                    <span class="crs-name">{{ r.label }}</span>
                    <span class="badge" :class="r.installed ? 'ok' : r.needed ? 'warn' : 'info'">
                      {{ r.installed ? '已下载' : r.needed ? '保存时自动下载' : '未安装' }}
                    </span>
                    <span class="crs-format">{{ r.formatLabel }}</span>
                    <span v-if="!r.needed" class="crs-off-tag">未启用</span>
                  </div>
                  <div class="crs-url-row">
                    <span class="mono crs-url" :title="r.url">{{ r.url }}</span>
                  </div>
                  <div class="crs-meta">
                    <template v-if="r.installed">
                      <span class="crs-meta-item">
                        <span class="crs-meta-k">大小</span>{{ r.sizeLabel }}
                      </span>
                      <span class="crs-meta-item">
                        <span class="crs-meta-k">更新</span>{{ r.modifiedLabel }}
                      </span>
                    </template>
                    <span v-else class="crs-meta-hint">尚未下载，点击「更新规则集」获取</span>
                  </div>
                </div>
                <div class="crs-actions">
                  <span class="crs-builtin-pill" title="由 sing-box 官方 geosite / geoip 仓库提供，随内置规则自动启用">系统内置</span>
                </div>
              </div>
            </div>
            <div v-if="rulesetNote" class="field-hint" role="status" aria-live="polite">{{ rulesetNote }}</div>
            <div v-if="rulesetError" class="field-error" role="alert">{{ rulesetError }}</div>
          </div>
        </section>

        <section class="panel">
          <div class="panel-head">
            <span class="panel-title">自定义规则</span>
            <span class="panel-sub">按从上到下顺序匹配，命中即停；排在内置规则之前，可用 ↑ ↓ 调整优先级（保存并应用后生效）</span>
          </div>
          <div class="custom-rule-form">
            <div class="field">
              <label class="field-label" for="rule-kind">匹配方式</label>
              <Select
                input-id="rule-kind"
                v-model="newRule.kind"
                :options="kindOptions"
                option-label="label"
                option-value="value"
              />
            </div>
            <div class="field">
              <label class="field-label" for="rule-value">内容</label>
              <Select
                v-if="newRule.kind === 'rule_set'"
                input-id="rule-value"
                v-model="newRule.value"
                :options="ruleSetTagOptions"
                option-label="label"
                option-value="value"
                placeholder="选择规则集标签"
                :aria-invalid="ruleError ? 'true' : undefined"
                :aria-describedby="ruleError ? 'rule-error' : undefined"
              />
              <Select
                v-else-if="newRule.kind === 'network'"
                input-id="rule-value"
                v-model="newRule.value"
                :options="networkOptions"
                option-label="label"
                option-value="value"
                :aria-invalid="ruleError ? 'true' : undefined"
                :aria-describedby="ruleError ? 'rule-error' : undefined"
              />
              <div v-else-if="newRule.kind === 'ip_is_private'" class="rule-private-note">
                无需填写内容，自动匹配私有 / 局域网地址
              </div>
              <InputText
                v-else
                id="rule-value"
                v-model="newRule.value"
                :aria-invalid="ruleError ? 'true' : undefined"
                :aria-describedby="ruleError ? 'rule-error' : undefined"
                :placeholder="RULE_PLACEHOLDER[newRule.kind]"
                spellcheck="false"
                @keydown.enter="onRuleEnter"
              />
            </div>
            <div class="field">
              <label class="field-label" for="rule-action">出口（节点 / 节点组）</label>
              <Select
                input-id="rule-action"
                v-model="newRule.action"
                :options="targetOptions"
                option-label="label"
                option-value="value"
              />
            </div>
            <Button class="btn" label="添加" @click="addRule" />
          </div>
          <p class="custom-rule-hint field-hint" aria-live="polite">{{ RULE_HINT[newRule.kind] }}</p>
          <div v-if="ruleError" id="rule-error" class="field-error" role="alert" style="margin-top: 8px">{{ ruleError }}</div>
          <TransitionGroup v-if="profile.custom.length" name="rule-list" tag="div" class="custom-list">
            <div v-for="(r, idx) in profile.custom" :key="r.id" class="custom-row rule-card">
              <div class="order-ctl" role="group" :aria-label="`调整 ${ruleValueLabel(r)} 的顺序`">
                <button
                  type="button"
                  class="order-btn"
                  :disabled="idx === 0 || saving"
                  :aria-label="`上移 ${ruleValueLabel(r)}`"
                  :title="idx === 0 ? '已在最前' : '上移（优先匹配）'"
                  @click="moveCustomRule(idx, -1)"
                >
                  <Icon name="arrow-up" :size="13" />
                </button>
                <button
                  type="button"
                  class="order-btn"
                  :disabled="idx === profile.custom.length - 1 || saving"
                  :aria-label="`下移 ${ruleValueLabel(r)}`"
                  :title="idx === profile.custom.length - 1 ? '已在最后' : '下移（降低优先级）'"
                  @click="moveCustomRule(idx, 1)"
                >
                  <Icon name="arrow-down" :size="13" />
                </button>
              </div>
              <span class="rule-kind-badge">{{ RULE_KIND_LABEL[r.kind] }}</span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <span class="custom-value mono">{{ ruleValueLabel(r) }}</span>
                  <span
                    v-if="r.kind === 'rule_set' && ruleSetMissing(r.value)"
                    class="badge bad rule-rs-missing"
                    title="规则集列表中没有这个标签（可能已被重命名或删除），请在下方规则集中确认"
                  >规则集不存在</span>
                </div>
                <div class="rule-card-desc">{{ customRuleDesc(r) }}</div>
              </div>
              <span class="rule-target-k">出口</span>
              <Select
                class="rule-target-select custom-target-select"
                :model-value="r.action"
                :options="targetOptions"
                option-label="label"
                option-value="value"
                :aria-label="`${ruleValueLabel(r)} 的出口`"
                @update:model-value="(v: string) => setCustomTarget(r.id, v)"
              />
              <Button class="btn btn-sm btn-danger" label="删除" @click="removeRule(r.id)" />
            </div>
          </TransitionGroup>
          <div v-else class="empty rule-empty">还没有自定义规则，用上方表单添加一条</div>
          <div v-if="profile.others.length" class="other-rules">
            <div class="field-label" style="margin-bottom: 8px">保留的已有规则</div>
            <div v-for="r in profile.others" :key="r.id" class="custom-row rule-card">
              <span class="rule-kind-badge">{{ ruleTargetLabel(r.outbound) }}</span>
              <div class="rule-card-main">
                <div class="rule-card-title">
                  <span class="custom-value">{{ r.name || '未命名规则' }}</span>
                </div>
                <div class="rule-card-desc">未识别的规则条件，保存时原样保留</div>
              </div>
              <Button class="btn btn-sm btn-danger" label="删除" @click="removeOther(r.id)" />
            </div>
          </div>
        </section>
      </div>

      <section class="panel ruleset-manage-panel" :aria-busy="rulesetBusy || rsSaving || updateBusy">
        <div class="panel-head">
          <span class="panel-title">规则集与在线更新</span>
          <span class="panel-sub">管理自定义规则集地址（.srs / .json / Surge 规则集）与在线更新；默认已内置 4 个 Loyalsoldier 规则集，删除后可在下方重新添加；内容变化时自动重启内核生效</span>
          <span class="spacer"></span>
          <Button
            class="btn btn-sm rules-ref-open"
            label="规则参考"
            title="查看默认规则、sing-box 内置规则、兼容的路由 / DNS 条件、规则动作、规则集格式与版本变更"
            @click="openRef"
          />
        </div>

        <div class="rs-update-card">
          <div class="rs-update-row">
            <div class="field rs-update-field">
              <label class="field-label" for="rule-update-interval">定时在线更新</label>
              <Select
                input-id="rule-update-interval"
                :model-value="updateHours"
                :options="RULE_UPDATE_OPTIONS"
                option-label="label"
                option-value="value"
                :disabled="updateBusy || saving"
                @update:model-value="saveUpdateInterval"
              />
            </div>
            <Button
              class="btn rs-update-btn"
              :loading="rulesetBusy"
              :disabled="rulesetBusy || saving"
              title="重新下载全部内置规则集与已启用的自定义规则集，内容有变化时自动重新应用并重启内核"
              @click="updateAllRuleSets"
            >
              <Icon v-if="!rulesetBusy" name="refresh" :size="13" />
              立即在线更新
            </Button>
            <div class="rs-update-meta">
              <span class="rs-pill" :class="{ 'is-on': updateHours > 0 }">
                <span class="rs-pill-dot"></span>
                {{ updateHours > 0 ? `每 ${updateHours} 小时自动更新` : '仅手动更新' }}
              </span>
              <span class="field-hint rs-last">
                <template v-if="ruleSets?.last_run">上次更新 {{ fmtShortDateTime(ruleSets.last_run) }}</template>
                <template v-else>尚未在线更新过</template>
              </span>
            </div>
          </div>
          <p class="field-hint rs-update-hint">后台任务按间隔检查并更新全部内置规则集与已启用的自定义规则集，不依赖浏览器打开</p>
        </div>
        <div v-if="updateError" class="field-error rs-msg" role="alert">{{ updateError }}</div>
        <div v-if="updateNote" class="field-hint rs-msg" role="status" aria-live="polite">{{ updateNote }}</div>
        <div v-if="rulesetError" class="field-error rs-msg" role="alert">{{ rulesetError }}</div>
        <div v-if="rulesetNote" class="field-hint rs-msg" role="status" aria-live="polite">{{ rulesetNote }}</div>

        <div class="rs-section">
          <div class="rs-section-head">
            <span class="rs-section-title">自定义规则集</span>
            <span class="badge info">{{ (ruleSets?.items ?? []).length }} / {{ ruleSets?.max ?? 24 }}</span>
            <span class="field-hint rs-dir">
              下载到 Geo 目录 <span class="mono">{{ ruleSets?.dir || '—' }}</span>，启用且已下载后以 <span class="mono">local</span> 规则集注入配置
            </span>
          </div>

          <div class="rs-form-card" :class="{ 'is-editing': !!editingId }">
            <div class="rs-form-grid">
              <div class="field">
                <label class="field-label" for="ruleset-tag">标签（tag）<span class="req">*</span></label>
                <InputText
                  id="ruleset-tag"
                  v-model="rsForm.tag"
                  placeholder="如 my-ads"
                  spellcheck="false"
                  autocomplete="off"
                />
              </div>
              <div class="field">
                <label class="field-label" for="ruleset-name">名称（可选）</label>
                <InputText
                  id="ruleset-name"
                  v-model="rsForm.name"
                  placeholder="如 我的广告规则"
                  spellcheck="false"
                  autocomplete="off"
                />
              </div>
              <div class="field">
                <label class="field-label" for="ruleset-format">格式</label>
                <Select
                  input-id="ruleset-format"
                  v-model="rsForm.format"
                  :options="formatOptions"
                  option-label="label"
                  option-value="value"
                />
              </div>
              <div class="field rs-enabled-field">
                <span class="field-label">启用</span>
                <ToggleSwitch
                  :model-value="rsForm.enabled"
                  :label="rsForm.enabled ? '启用该规则集' : '暂不启用'"
                  title="启用后才会注入配置并参与在线更新"
                  @update:model-value="(v: boolean) => (rsForm.enabled = v)"
                />
              </div>
              <div class="field rs-url-field">
                <label class="field-label" for="ruleset-url">规则集地址<span class="req">*</span></label>
                <InputText
                  id="ruleset-url"
                  v-model="rsForm.url"
                  placeholder="https://example.com/rules.srs、.json 或 Surge .list"
                  spellcheck="false"
                  autocomplete="off"
                  @keydown.enter="submitRuleSet"
                />
              </div>
            </div>
            <div class="rs-form-foot">
              <span class="field-hint rs-form-tip">
                <template v-if="editingId">正在编辑 <span class="mono">{{ rsForm.tag || '规则集' }}</span>；保存后如地址或内容有变化，请点击「立即在线更新」</template>
                <template v-else>标签用于在自定义规则中引用，不能以 geosite- / geoip- 开头；地址支持 .srs、.json 及 Surge RULE-SET / DOMAIN-SET（.conf/.list/.txt，下载后自动转换为 sing-box 源规则集，GEOIP 等无法转换的行会被忽略）</template>
              </span>
              <Button v-if="editingId" class="btn" label="取消" :disabled="rsSaving" @click="resetRuleSetForm" />
              <Button class="btn btn-primary" :loading="rsSaving" :disabled="rsSaving || rulesetBusy" @click="submitRuleSet">
                <Icon v-if="!rsSaving" :name="editingId ? 'check' : 'plus'" :size="13" />
                {{ editingId ? '保存修改' : '添加规则集' }}
              </Button>
            </div>
          </div>
          <div v-if="rsFormError" class="field-error rs-msg" role="alert">{{ rsFormError }}</div>
          <div v-if="rsNote" class="field-hint rs-msg" role="status" aria-live="polite">{{ rsNote }}</div>

          <TransitionGroup
            v-if="(ruleSets?.items ?? []).length"
            name="rule-list"
            tag="div"
            class="custom-ruleset-list"
          >
            <div
              v-for="(item, idx) in ruleSets?.items"
              :key="item.id"
              class="custom-ruleset-row"
              :class="{ 'is-off': !item.enabled }"
            >
              <div class="order-ctl" role="group" :aria-label="`调整 ${item.tag} 的显示顺序`">
                <button
                  type="button"
                  class="order-btn"
                  :disabled="idx === 0 || rsSaving || rulesetBusy"
                  :aria-label="`上移 ${item.tag}`"
                  :title="idx === 0 ? '已在最前' : '上移'"
                  @click="moveRuleSet(idx, -1)"
                >
                  <Icon name="arrow-up" :size="13" />
                </button>
                <button
                  type="button"
                  class="order-btn"
                  :disabled="idx === (ruleSets?.items?.length ?? 0) - 1 || rsSaving || rulesetBusy"
                  :aria-label="`下移 ${item.tag}`"
                  :title="idx === (ruleSets?.items?.length ?? 0) - 1 ? '已在最后' : '下移'"
                  @click="moveRuleSet(idx, 1)"
                >
                  <Icon name="arrow-down" :size="13" />
                </button>
              </div>
              <div class="crs-main">
                <div class="crs-title">
                  <span class="mono crs-tag">{{ item.tag }}</span>
                  <span v-if="item.name && item.name !== item.tag" class="crs-name" :title="item.name">{{ item.name }}</span>
                  <span class="badge" :class="item.installed ? 'ok' : item.last_error ? 'bad' : 'info'">
                    {{ item.installed ? '已下载' : item.last_error ? '下载失败' : '未下载' }}
                  </span>
                  <span class="crs-format">{{ formatLabel(item.format) }}</span>
                  <span v-if="!item.enabled" class="crs-off-tag">已停用</span>
                </div>
                <div class="crs-url-row">
                  <span class="mono crs-url" :title="item.url">{{ item.url }}</span>
                </div>
                <div class="crs-meta">
                  <span v-if="item.installed" class="crs-meta-item">
                    <span class="crs-meta-k">大小</span>{{ fmtBytes(item.size) }}
                  </span>
                  <span v-if="item.installed" class="crs-meta-item">
                    <span class="crs-meta-k">更新</span>
                    {{ item.updated_at ? fmtShortDateTime(item.updated_at) : fmtShortDateTime(item.modified) }}
                  </span>
                  <span v-else-if="item.checked_at" class="crs-meta-item">
                    <span class="crs-meta-k">上次检查</span>{{ fmtShortDateTime(item.checked_at) }}
                  </span>
                  <span v-else class="crs-meta-hint">尚未下载，点击「立即在线更新」获取</span>
                  <span
                    v-if="item.fetched_via && item.fetched_via !== item.url"
                    class="crs-via"
                    :title="`经 ${item.fetched_via} 下载`"
                  >
                    经 {{ viaHost(item.fetched_via) }}
                  </span>
                  <span v-if="item.last_error" class="field-error crs-error" role="alert">{{ item.last_error }}</span>
                </div>
              </div>
              <div class="crs-actions">
                <ToggleSwitch
                  :model-value="item.enabled"
                  :label="item.enabled ? '已启用' : '已停用'"
                  :title="item.enabled ? '点击停用（保存并应用后生效）' : '点击启用（保存并应用后生效）'"
                  :disabled="rsSaving || rulesetBusy"
                  @update:model-value="(v: boolean) => toggleRuleSet(item, v)"
                />
                <Button class="btn btn-sm" label="编辑" :disabled="rsSaving || rulesetBusy" @click="editRuleSet(item)" />
                <Button class="btn btn-sm btn-danger" label="删除" :disabled="rsSaving || rulesetBusy" @click="removeRuleSet(item)" />
              </div>
            </div>
          </TransitionGroup>
          <div v-else class="rs-empty">
            <span class="rs-empty-title">还没有自定义规则集</span>
            <span class="field-hint">填写上方标签与地址即可添加，添加后点击「立即在线更新」下载规则内容</span>
          </div>
        </div>
      </section>

      <section class="panel dns-panel" :aria-busy="dnsBusy">
        <div class="panel-head">
          <span class="panel-title">DNS 分流</span>
          <span class="panel-sub">国内域名走国内 DNS，国外域名走国外 DNS（经代理）；支持多个上游，失效时自动切换备用或默认 DNS</span>
          <span class="spacer"></span>
          <span class="badge" :class="dnsBadge.cls">
            <span class="dot" :class="dnsBadge.cls === 'ok' ? 'ok' : ''"></span>
            {{ dnsBadge.label }}
          </span>
        </div>

        <div class="dns-grid">
          <div class="dns-card dns-card-domestic">
            <div class="dns-card-head">
              <span class="dns-card-ico"><Icon name="globe" :size="15" /></span>
              <div class="dns-card-titles">
                <div class="dns-card-title">国内 DNS <span class="dns-tag">直连</span></div>
                <div class="dns-card-desc">解析国内域名（geosite-cn），主上游失效时自动切到下一个备用</div>
              </div>
            </div>
            <div class="dns-list">
              <div v-for="(row, i) in dnsDomesticRows" :key="row.uid" class="dns-row">
                <InputText
                  :id="i === 0 ? 'dns-upstream' : `dns-upstream-${i + 1}`"
                  v-model="row.value"
                  :placeholder="i === 0 ? `主 DNS，默认 ${DNS_DEFAULT_SERVER}；如 127.0.0.1:5353` : '备用国内 DNS，如 119.29.29.29'"
                  spellcheck="false"
                  autocomplete="off"
                  :aria-label="`国内 DNS 第 ${i + 1} 项`"
                  :aria-invalid="dnsError ? 'true' : undefined"
                  :aria-describedby="dnsError ? 'dns-error' : i === 0 ? 'dns-upstream-hint' : undefined"
                />
                <button
                  type="button"
                  class="dns-row-del"
                  :aria-label="`删除国内 DNS 第 ${i + 1} 项`"
                  :disabled="dnsDomesticRows.length <= 1 || dnsBusy"
                  @click="removeDnsRow('domestic', i)"
                >
                  <Icon name="close" :size="14" />
                </button>
              </div>
            </div>
            <div class="dns-list-foot">
              <Button
                class="btn btn-sm"
                :disabled="dnsDomesticRows.length >= MAX_DNS_UPSTREAMS || dnsBusy"
                @click="addDnsRow('domestic')"
              >
                <Icon name="plus" :size="13" />
                添加国内 DNS
              </Button>
              <span class="dns-count">{{ dnsDomesticRows.length }} / {{ MAX_DNS_UPSTREAMS }}</span>
            </div>
            <p id="dns-upstream-hint" class="dns-card-hint">
              默认 {{ DNS_DEFAULT_SERVER }}（阿里 DNS）；可填本机 OxiDNS / mosdns（如 127.0.0.1:5353），支持 udp / tcp / tls / https / quic
            </p>
          </div>

          <div class="dns-card dns-card-foreign">
            <div class="dns-card-head">
              <span class="dns-card-ico"><Icon name="shield" :size="15" /></span>
              <div class="dns-card-titles">
                <div class="dns-card-title">国外 DNS <span class="dns-tag">经代理</span></div>
                <div class="dns-card-desc">经代理组出站解析其余域名，主上游探测失败时自动切到备用国外 DNS</div>
              </div>
            </div>
            <div class="dns-list">
              <div v-for="(row, i) in dnsForeignRows" :key="row.uid" class="dns-row">
                <InputText
                  :id="i === 0 ? 'dns-foreign' : `dns-foreign-${i + 1}`"
                  v-model="row.value"
                  :placeholder="i === 0 ? `主 DNS，默认 ${DNS_FOREIGN_DEFAULT}` : '备用国外 DNS，如 https://8.8.8.8'"
                  spellcheck="false"
                  autocomplete="off"
                  :aria-label="`国外 DNS 第 ${i + 1} 项`"
                  :aria-invalid="dnsError ? 'true' : undefined"
                  :aria-describedby="dnsError ? 'dns-error' : i === 0 ? 'dns-foreign-hint' : undefined"
                />
                <button
                  type="button"
                  class="dns-row-del"
                  :aria-label="`删除国外 DNS 第 ${i + 1} 项`"
                  :disabled="dnsForeignRows.length <= 1 || dnsBusy"
                  @click="removeDnsRow('foreign', i)"
                >
                  <Icon name="close" :size="14" />
                </button>
              </div>
            </div>
            <div class="dns-list-foot">
              <Button
                class="btn btn-sm"
                :disabled="dnsForeignRows.length >= MAX_DNS_UPSTREAMS || dnsBusy"
                @click="addDnsRow('foreign')"
              >
                <Icon name="plus" :size="13" />
                添加国外 DNS
              </Button>
              <span class="dns-count">{{ dnsForeignRows.length }} / {{ MAX_DNS_UPSTREAMS }}</span>
            </div>
            <p id="dns-foreign-hint" class="dns-card-hint">
              默认 {{ DNS_FOREIGN_DEFAULT }}（Cloudflare DoH），避免 DNS 污染；建议填 IP 形式，如 https://8.8.8.8、tls://8.8.8.8
            </p>
          </div>

          <div class="dns-card dns-card-fallback dns-fallback-box">
            <div class="dns-card-head">
              <span class="dns-card-ico"><Icon name="server" :size="15" /></span>
              <div class="dns-card-titles">
                <div class="dns-card-title">
                  默认 DNS（备用）
                  <span class="badge" :class="dnsGuard?.degraded ? 'warn' : 'ok'">
                    {{ dnsGuard?.degraded ? '正在接管解析' : '待命' }}
                  </span>
                </div>
                <div class="dns-card-desc">国内 DNS 连续 2 次无响应且没有可用备用时自动接管解析，恢复后自动切回</div>
              </div>
            </div>
            <div class="dns-list">
              <div class="dns-row">
                <InputText
                  id="dns-fallback"
                  v-model="dnsFallbackInput"
                  :placeholder="`留空恢复默认 ${DNS_DEFAULT_SERVER}；如 119.29.29.29`"
                  spellcheck="false"
                  autocomplete="off"
                  aria-label="默认 DNS（备用）"
                  :aria-invalid="dnsError ? 'true' : undefined"
                  :aria-describedby="dnsError ? 'dns-error' : 'dns-fallback-hint'"
                />
              </div>
            </div>
            <p id="dns-fallback-hint" class="dns-card-hint">
              解析失败时的最后兜底，必须直连可用；默认 {{ DNS_DEFAULT_SERVER }}，支持 udp / tcp / tls / https / quic，建议填 IP 形式
            </p>
          </div>
        </div>

        <details class="dns-dot-note" role="note" open>
          <summary>
            <Icon name="lock" :size="14" />
            <span>为什么国外 DNS 需要「DoT 853 走代理」这条内置规则</span>
            <Icon class="dns-dot-note-chevron" name="chevron-down" :size="14" />
          </summary>
          <div class="dns-dot-note-body">
            <ul>
              <li>
                手机 / 电脑开启「私人 DNS（DNS over TLS，简称 DoT）」后，系统或 App 会把解析请求直接发往目标 DNS 的
                <span class="mono">853</span> 端口（TCP / UDP），不经过本面板的 DNS 分流模块，因此需要路由规则单独接管。
              </li>
              <li>
                国外 DoT 服务器（如 <span class="mono">8.8.8.8:853</span>、<span class="mono">1.1.1.1:853</span>、<span class="mono">dns.google:853</span>）在直连网络下经常超时、被阻断或被污染，表现为网页打不开、解析失败、App 提示无网络。
              </li>
              <li>
                面板已内置规则「DoT 853 走代理」：匹配目标端口 <span class="mono">853</span>（<span class="mono">port_range 853</span>）的连接并交给
                <span class="mono">proxy</span>（全球加速）节点组，<strong>规则模式下默认开启</strong>，可在上方「内置规则」卡片里关闭或改选其它节点 / 节点组；自定义规则优先于它匹配。
              </li>
              <li>
                这条规则与上面的「国外 DNS」输入框互不影响：输入框里的 DoH 上游（默认 <span class="mono">{{ DNS_FOREIGN_DEFAULT }}</span>）通过 DNS 服务器的
                <span class="mono">detour = proxy</span> 出站，负责面板 / 内核自身的域名解析；「DoT 853 走代理」负责设备上 App 自己发起的 DoT 连接，两者都经代理，缺一不可。
              </li>
              <li>
                如果使用的 DoT 服务器不是 853 端口（例如自建 DoT 的 8853），请在上方「自定义规则」里另加一条「目标端口 / 范围」规则指向代理；
                切到「全局代理」模式时所有流量已经走代理，切到「直连模式」时全部直连，这条内置规则只在规则模式下生效。
              </li>
            </ul>
          </div>
        </details>

        <div v-if="dnsError" id="dns-error" class="field-error" role="alert" style="margin-top: 10px">{{ dnsError }}</div>
        <div v-if="dnsNote" class="field-hint dns-note" role="status" aria-live="polite">{{ dnsNote }}</div>

        <div class="dns-actions">
          <Button
            class="btn btn-primary"
            label="保存并应用"
            :loading="dnsBusy"
            :disabled="dnsBusy || dnsChecking || loading || saving"
            @click="saveDnsUpstream"
          />
          <Button
            class="btn"
            label="恢复默认"
            :loading="dnsBusy"
            :disabled="dnsBusy || dnsChecking || loading || saving || dnsResetDisabled"
            @click="resetDnsUpstream"
          />
          <Button
            class="btn"
            label="立即检测"
            :loading="dnsChecking"
            :disabled="dnsBusy || dnsChecking || loading"
            @click="checkDnsUpstream"
          />
          <span v-if="dnsGuardMeta" class="field-hint">{{ dnsGuardMeta }}</span>
        </div>
        <div class="dns-meta">
          <div class="dns-meta-row">
            <span class="dns-meta-k">已保存上游</span>
            国内 <span class="mono">{{ dnsSavedList.join('、') }}</span>
            <span class="dns-meta-sep">·</span> 国外 <span class="mono">{{ dnsForeignSavedList.join('、') }}</span>
            <span class="dns-meta-sep">·</span> 默认备用 <span class="mono">{{ dnsFallbackLabel }}</span>
          </div>
          <div class="dns-meta-row dns-meta-sub">
            国内域名（geosite-cn）走国内 DNS，其余域名走国外 DNS；切换由面板后台完成（每 10 秒探测一次，UDP / TCP 国内上游与 DoH 国外上游支持自动检测）
          </div>
        </div>
      </section>
    </template>

    <div v-if="refOpen" class="modal-backdrop" @click.self="closeRef">
      <div
        ref="refModal"
        class="modal wide rules-ref-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="rules-ref-title"
        tabindex="-1"
        @keydown.esc="closeRef"
      >
        <div class="modal-head">
          <div class="rules-ref-head">
            <div id="rules-ref-title" class="panel-title">sing-box 规则参考</div>
            <p>默认规则、内置规则、兼容的路由 / DNS 条件、规则动作、规则集格式与版本变更（整理自 sing-box 官方文档）</p>
          </div>
          <span class="spacer"></span>
          <button type="button" class="node-edit-x" aria-label="关闭规则参考" @click="closeRef">×</button>
        </div>
        <div class="modal-body rules-ref-body">
          <div class="seg ref-tabs" role="tablist" aria-label="规则参考分类">
            <button
              v-for="s in RULE_REFERENCE"
              :key="s.key"
              type="button"
              role="tab"
              class="seg-item"
              :class="{ active: refTab === s.key }"
              :aria-selected="refTab === s.key"
              @click="refTab = s.key"
            >
              {{ s.label }}
            </button>
          </div>
          <div v-if="refSection.intro" class="ref-intro">{{ refSection.intro }}</div>
          <div v-if="refSection.defaults?.length" class="ref-default-grid">
            <div v-for="d in refSection.defaults" :key="d.label" class="ref-default-item">
              <div class="ref-default-head">
                <span class="ref-default-label">{{ d.label }}</span>
                <span class="ref-default-badge" :class="'is-' + (d.tone ?? 'default')">{{ d.badge }}</span>
              </div>
              <div class="ref-default-value">{{ d.value }}</div>
              <div v-if="d.hint" class="ref-default-hint">{{ d.hint }}</div>
            </div>
          </div>
          <div v-for="g in refSection.groups" :key="g.title" class="ref-group">
            <div class="ref-group-title">{{ g.title }}</div>
            <div v-if="g.desc" class="field-hint ref-group-desc">{{ g.desc }}</div>
            <div class="ref-table" role="table" :aria-label="g.title">
              <div class="ref-row ref-row-head" role="row">
                <span role="columnheader">名称</span>
                <span role="columnheader">字段 / 写法</span>
                <span role="columnheader">取值</span>
                <span role="columnheader">说明</span>
              </div>
              <div v-for="(r, i) in g.rows" :key="i" class="ref-row" role="row">
                <span class="ref-name" role="cell">{{ r.name }}</span>
                <span class="ref-field mono" role="cell">{{ r.field }}</span>
                <span class="ref-value" role="cell">{{ r.value }}</span>
                <span class="ref-desc" role="cell">
                  {{ r.desc }}
                  <em v-if="r.note" class="ref-note">{{ r.note }}</em>
                </span>
              </div>
            </div>
          </div>
          <div v-for="c in refSection.code ?? []" :key="c.title" class="ref-code">
            <div class="ref-code-title">{{ c.title }}</div>
            <pre class="mono">{{ c.body }}</pre>
          </div>
          <ul v-if="refSection.notes?.length" class="ref-notes">
            <li v-for="(n, i) in refSection.notes" :key="i">{{ n }}</li>
          </ul>
        </div>
        <div class="modal-foot">
          <span class="field-hint rules-ref-foot">整理自 sing-box 官方文档，具体行为以所装内核版本为准</span>
          <span class="spacer"></span>
          <Button class="btn btn-primary" label="关闭" @click="closeRef" />
        </div>
      </div>
    </div>
  </div>
</template>
