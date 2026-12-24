export function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']
  let v = n
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i += 1
  }
  const digits = v >= 100 || i === 0 ? 0 : v >= 10 ? 1 : 2
  return `${v.toFixed(digits)} ${units[i]}`
}

export function fmtRate(n: number): string {
  return `${fmtBytes(n)}/s`
}

export function fmtNumber(n: number): string {
  return new Intl.NumberFormat('zh-CN').format(Math.round(n || 0))
}

export function pct(part: number, total: number): string {
  if (!total) return '0%'
  return `${((part / total) * 100).toFixed(1)}%`
}

export function timeAgo(iso: string | null): string {
  if (!iso) return '从未'
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return iso
  const diff = Math.max(0, Date.now() - t)
  const mins = Math.floor(diff / 60000)
  if (mins < 1) return '刚刚'
  if (mins < 60) return `${mins} 分钟前`
  const hours = Math.floor(mins / 60)
  if (hours < 24) return `${hours} 小时前`
  return `${Math.floor(hours / 24)} 天前`
}

/* ------------------------------- timezone --------------------------------- */

/** Panel display timezone (IANA name), set by `usePanelSettings`. */
let displayTimeZone = 'Asia/Shanghai'

export function setDisplayTimeZone(tz: string): void {
  displayTimeZone = tz && tz.trim() ? tz.trim() : 'Asia/Shanghai'
}

export function getDisplayTimeZone(): string {
  return displayTimeZone
}

interface DateParts {
  year: string
  month: string
  day: string
  hour: string
  minute: string
  second: string
}

const formatterCache = new Map<string, Intl.DateTimeFormat>()

function formatterFor(tz: string): Intl.DateTimeFormat {
  let f = formatterCache.get(tz)
  if (!f) {
    try {
      f = new Intl.DateTimeFormat('zh-CN', {
        timeZone: tz,
        hour12: false,
        hourCycle: 'h23',
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
      })
    } catch {
      f = new Intl.DateTimeFormat('zh-CN', {
        hour12: false,
        hourCycle: 'h23',
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
      })
    }
    formatterCache.set(tz, f)
  }
  return f
}

function dateParts(ms: number, tz = displayTimeZone): DateParts {
  const out: Record<string, string> = {}
  for (const p of formatterFor(tz).formatToParts(new Date(ms))) {
    if (p.type !== 'literal') out[p.type] = p.value
  }
  return {
    year: out.year || '0000',
    month: out.month || '00',
    day: out.day || '00',
    hour: out.hour === '24' ? '00' : out.hour || '00',
    minute: out.minute || '00',
    second: out.second || '00',
  }
}

export function fmtExpire(unix: number): string {
  if (!unix) return '长期'
  const p = dateParts(unix * 1000)
  return `${p.year}/${p.month}/${p.day}`
}

export function clockLabel(unix: number): string {
  const p = dateParts(unix * 1000)
  return `${p.hour}:${p.minute}`
}

/** HH:MM:SS — bucket labels are ~20s apart, so minute precision would repeat. */
export function clockLabelSecs(unix: number): string {
  const p = dateParts(unix * 1000)
  return `${p.hour}:${p.minute}:${p.second}`
}

/**
 * Compact timestamp for narrow tables: `HH:MM:SS` when the value is from today
 * (in the panel timezone), otherwise `MM-DD HH:MM:SS`.
 */
export function fmtShortDateTime(iso: string | null): string {
  if (!iso) return '—'
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return iso
  const d = dateParts(t)
  const now = dateParts(Date.now())
  const clock = `${d.hour}:${d.minute}:${d.second}`
  const today = d.year === now.year && d.month === now.month && d.day === now.day
  return today ? clock : `${d.month}-${d.day} ${clock}`
}

/** RFC3339 -> `YYYY-MM-DD HH:MM:SS` in the panel timezone. */
export function fmtDateTime(iso: string | null): string {
  if (!iso) return '—'
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return iso
  const d = dateParts(t)
  return `${d.year}-${d.month}-${d.day} ${d.hour}:${d.minute}:${d.second}`
}

/** Format a unix-seconds value as `YYYY-MM-DD HH:MM:SS` in panel timezone. */
export function fmtUnixDateTime(unix: number): string {
  const d = dateParts(unix * 1000)
  return `${d.year}-${d.month}-${d.day} ${d.hour}:${d.minute}:${d.second}`
}
