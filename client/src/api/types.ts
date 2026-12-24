/** Last observed exit geolocation of a node. Absent until probed. */
export interface ExitInfo {
  ip: string
  /** ISO-3166-1 alpha-2, upper-case. The key region locks compare against. */
  country_code: string
  country: string
  city: string
  isp: string
  /** Unix seconds. */
  probed_at: number
}

export interface NodeItem {
  id: string
  tag: string
  type: string
  server: string
  server_port: number
  enabled: boolean
  extra: Record<string, unknown>
  /** Owning subscription name; empty/absent means the node was added manually. */
  source?: string
  /** Where this node actually comes out. Cleared when server/port changes. */
  exit?: ExitInfo
}

export interface GroupItem {
  id: string
  tag: string
  strategy: string
  members: string[]
  default: string
  url: string
  interval: string
  enabled: boolean
}

export interface RuleItem {
  id: string
  name: string
  outbound: string
  conditions: Record<string, unknown>
  invert: boolean
  enabled: boolean
}

export interface InboundItem {
  id: string
  tag: string
  type: string
  listen: string
  listen_port: number
  enabled: boolean
  extra: Record<string, unknown>
}

export interface DnsServer {
  tag: string
  type: string
  server: string
  detour: string
  domain_strategy?: string
  domain_resolver?: string
  extra?: Record<string, unknown>
}

export interface DnsRule {
  id: string
  name: string
  server: string
  conditions: Record<string, unknown>
  invert: boolean
  enabled: boolean
}

export interface DnsConfig {
  strategy: string
  servers: DnsServer[]
  final_dns: string
  rules: DnsRule[]
}

export interface DnsPreset {
  tag: string
  type: string
  server: string
  label: string
}

export interface ImportResult {
  parsed: number
  added: number
  updated: number
  skipped: number
  rejected: string[]
  rejected_count: number
  policy: PolicyConfig
}

export interface GlobalSettings {
  log_level: string
  log_output?: string
  auto_detect_interface: boolean
  sniff: boolean
  cache_file?: boolean
  default_outbound: string
  clash_api: string
  clash_secret: string
}

export interface PolicyConfig {
  schema_version: number
  nodes: NodeItem[]
  groups: GroupItem[]
  rules: RuleItem[]
  inbounds: InboundItem[]
  dns: DnsConfig
  settings: GlobalSettings
}

export interface NodeForm {
  type: string
  fields: { key: string; label: string; kind: string; required: boolean }[]
}

export interface ConditionKey {
  key: string
  label: string
  kind: 'list' | 'bool' | 'number_list' | 'text'
}

export interface Catalog {
  schema_version: number
  node_types: string[]
  strategies: string[]
  inbound_types: string[]
  dns_strategies: string[]
  dns_server_types: string[]
  dns_presets: DnsPreset[]
  dns_rule_condition_keys: ConditionKey[]
  log_levels: string[]
  node_forms: NodeForm[]
  rule_condition_keys: ConditionKey[]
}

export type TaskStatus = 'pending' | 'running' | 'succeeded' | 'failed' | 'canceled'
export type TaskKind = 'install' | 'restart' | 'upgrade' | 'start' | 'stop' | 'apply'

export interface LogLine {
  seq: number
  ts: string
  level: string
  message: string
}

export interface Task {
  id: string
  kind: TaskKind
  status: TaskStatus
  params: Record<string, unknown>
  created_at: string
  started_at: string | null
  finished_at: string | null
  duration_ms: number | null
  error: string | null
  logs: LogLine[]
}

export interface Release {
  version: string
  published_at: string
  prerelease: boolean
  current: boolean
}

export interface StatusInfo {
  installed: boolean
  version: string | null
  active: boolean
  pid: number | null
  uptime_secs: number | null
  state_label: string
  mode: string
  latest_version: string | null
  system: {
    os: string
    arch: string
    mode: string
    bin_path: string
    config_path: string
    unit_path: string
    data_dir: string
  }
  active_task: Task | null
  policy_summary: {
    nodes: number
    groups: number
    rules: number
    inbounds: number
    default_outbound: string
  }
  config_path: string
}

export interface Backup {
  name: string
  size: number
  modified: string
}

export interface FieldError {
  field: string
  message: string
}

export interface FormField {
  key: string
  label: string
  kind: 'text' | 'number' | 'password' | 'checkbox' | 'select' | 'tags' | 'json' | 'textarea' | 'conditions'
  options?: string[]
  /** For `select`: derive the options from another `tags` field in this form
   *  (e.g. 默认成员 is limited to the members the user just picked). */
  optionsFrom?: string
  placeholder?: string
  hint?: string
  required?: boolean
  /** Text next to a `checkbox`. Defaults to 启用, which is wrong for anything
   *  that is not an on/off switch (e.g. 反转条件). */
  checkboxLabel?: string
  /** Only render while another field holds one of these values. Hidden fields
   *  are dropped from the payload, so a selector never carries a stale
   *  `interval` it does not support. */
  showWhen?: { key: string; values: string[] }
}

/* --------------------------- capability contract -------------------------- */

export interface FeatureState {
  available: boolean
  degraded: boolean
  reason: string
}

export interface MetaInfo {
  api_version: string
  contract: string
  product: { name: string; version: string }
  kernel: {
    mode: string
    installed: boolean
    active: boolean
    version: string | null
    latest_version: string | null
    pid: number | null
    state_label: string
    config_path: string
  }
  policy: {
    schema_version: number
    nodes: number
    groups: number
    rules: number
    inbounds: number
    default_outbound: string
  }
  features: Record<string, FeatureState>
  endpoints: Record<string, string>
  limits: { delay_history_points: number; plan_rules_preview: number }
}

/* -------------------------------- apply plan ------------------------------ */

export interface PlanChange {
  tag: string
  fields: string[]
}

export interface PlanRulePreview {
  /** Routing rules carry an outbound; DNS rules carry a server. */
  outbound: string
  detail: Record<string, unknown>
}

export interface ApplyPlan {
  plan_id: string
  empty: boolean
  outbounds: {
    added: string[]
    removed: string[]
    changed: PlanChange[]
    count_before: number
    count_after: number
  }
  inbounds: {
    added: string[]
    removed: string[]
    changed: PlanChange[]
    count_before: number
    count_after: number
  }
  rules: {
    added: PlanRulePreview[]
    removed: PlanRulePreview[]
    added_count: number
    removed_count: number
    reordered: boolean
    count_before: number
    count_after: number
  }
  dns: {
    servers: {
      added: string[]
      removed: string[]
      changed: PlanChange[]
      count_before: number
      count_after: number
    }
    rules_added: PlanRulePreview[]
    rules_removed: PlanRulePreview[]
    rules_added_count: number
    rules_removed_count: number
    final: { before: unknown; after: unknown; changed: boolean }
  }
  final: { before: string | null; after: string | null; changed: boolean }
  sections: string[]
  risks: { level: 'info' | 'warn' | 'danger'; message: string }[]
}

export interface PlanResponse {
  plan: ApplyPlan
  errors: FieldError[]
  warnings: { message: string }[]
  revision: number
  config_path: string
  has_current: boolean
}

/* ------------------------------ delay history ----------------------------- */

export interface DelayHistoryStats {
  samples: number
  ok: number
  failures: number
  availability: number | null
  p50: number | null
  p90: number | null
  jitter: number | null
  last: number | null
  score: number | null
}

export interface DelayHistory {
  window_hours: number
  points: number
  series: Record<string, { ts: number; delay: number | null }[]>
  stats: Record<string, DelayHistoryStats>
}
