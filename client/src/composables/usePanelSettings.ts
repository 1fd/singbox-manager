/**
 * Panel-level runtime preferences stored by the backend in `data/panel.json`
 * (display timezone + journal log retention). The timezone is applied to the
 * shared formatters in `@/api/format` so every timestamp on the page renders
 * in the configured zone (default UTC+8 Asia/Shanghai).
 */
import { ref } from 'vue'
import { api } from '@/api/client'
import { setDisplayTimeZone } from '@/api/format'

export interface PanelSettings {
  timezone: string
  log_retention_days: number
  /** Rule-set auto-update interval in hours (0 = manual only). */
  rule_update_interval_hours: number
}

/** Keep in sync with `src/panel.rs` TIMEZONES. */
export const TIMEZONE_OPTIONS: { label: string; value: string }[] = [
  { label: 'UTC+8 中国上海（默认）', value: 'Asia/Shanghai' },
  { label: 'UTC+8 中国香港', value: 'Asia/Hong_Kong' },
  { label: 'UTC+8 新加坡', value: 'Asia/Singapore' },
  { label: 'UTC+9 日本东京', value: 'Asia/Tokyo' },
  { label: 'UTC+9 韩国首尔', value: 'Asia/Seoul' },
  { label: 'UTC+5:30 印度', value: 'Asia/Kolkata' },
  { label: 'UTC+3 莫斯科', value: 'Europe/Moscow' },
  { label: 'UTC+1 柏林', value: 'Europe/Berlin' },
  { label: 'UTC+0 伦敦', value: 'Europe/London' },
  { label: 'UTC+0 协调世界时', value: 'UTC' },
  { label: 'UTC-5 纽约', value: 'America/New_York' },
  { label: 'UTC-6 芝加哥', value: 'America/Chicago' },
  { label: 'UTC-8 洛杉矶', value: 'America/Los_Angeles' },
  { label: 'UTC+11 悉尼', value: 'Australia/Sydney' },
]

export const LOG_RETENTION_OPTIONS: { label: string; value: number }[] = [
  { label: '保存 1 天', value: 1 },
  { label: '保存 3 天', value: 3 },
  { label: '保存 7 天（默认）', value: 7 },
  { label: '保存 14 天', value: 14 },
  { label: '保存 30 天', value: 30 },
  { label: '永久保留', value: 0 },
]

export const RULE_UPDATE_OPTIONS: { label: string; value: number }[] = [
  { label: '关闭自动更新（仅手动）', value: 0 },
  { label: '每 6 小时自动更新', value: 6 },
  { label: '每 12 小时自动更新', value: 12 },
  { label: '每天自动更新', value: 24 },
  { label: '每 3 天自动更新', value: 72 },
  { label: '每 7 天自动更新', value: 168 },
]

const settings = ref<PanelSettings>({
  timezone: 'Asia/Shanghai',
  log_retention_days: 7,
  rule_update_interval_hours: 0,
})
const loaded = ref(false)
let pending: Promise<void> | null = null

function apply(next: PanelSettings): void {
  settings.value = {
    timezone: next.timezone || 'Asia/Shanghai',
    log_retention_days: Number.isFinite(next.log_retention_days) ? next.log_retention_days : 7,
    rule_update_interval_hours: Number.isFinite(next.rule_update_interval_hours)
      ? Math.max(0, Math.min(720, Math.round(next.rule_update_interval_hours)))
      : 0,
  }
  setDisplayTimeZone(settings.value.timezone)
}

export function usePanelSettings() {
  async function load(force = false): Promise<void> {
    if (loaded.value && !force) return
    // A forced reload that overlaps an in-flight load waits for it first, then
    // fetches again so callers always end up with fresh server values.
    if (pending) {
      await pending
      if (!force) return
    }
    pending = (async () => {
      try {
        const res = await api.get<PanelSettings>('/api/v1/settings/panel')
        apply(res)
      } catch {
        /* keep defaults (UTC+8 Asia/Shanghai, 7 days) */
      } finally {
        loaded.value = true
        pending = null
      }
    })()
    return pending
  }

  async function save(next: PanelSettings): Promise<PanelSettings> {
    const res = await api.put<PanelSettings>('/api/v1/settings/panel', next)
    apply(res)
    loaded.value = true
    return res
  }

  return { settings, loaded, load, save }
}

export function timezoneLabel(tz: string): string {
  return TIMEZONE_OPTIONS.find((o) => o.value === tz)?.label || tz
}
