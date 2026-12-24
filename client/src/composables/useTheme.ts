import { computed, ref } from 'vue'

/**
 * Light / dark preference with "follow the system" as the default.
 *
 * The choice is stored in `localStorage` (`sb.theme`). Like the MaoFan theme,
 * clicking the side the system already prefers clears the override so the
 * panel goes back to following the OS. The active appearance is exposed as
 * `html[data-theme="light" | "dark"]`; when the attribute is absent the CSS
 * `prefers-color-scheme` rules apply.
 */
export type ThemeChoice = 'light' | 'dark'

const STORAGE_KEY = 'sb.theme'

function readStored(): ThemeChoice | null {
  try {
    const v = window.localStorage.getItem(STORAGE_KEY)
    return v === 'light' || v === 'dark' ? v : null
  } catch {
    return null
  }
}

const manual = ref<ThemeChoice | null>(readStored())
const mq =
  typeof window !== 'undefined' && typeof window.matchMedia === 'function'
    ? window.matchMedia('(prefers-color-scheme: dark)')
    : null
const systemDark = ref(mq ? mq.matches : false)

function apply(): void {
  const root = document.documentElement
  if (manual.value) root.dataset.theme = manual.value
  else delete root.dataset.theme
  root.style.colorScheme = manual.value ?? (systemDark.value ? 'dark' : 'light')
}

mq?.addEventListener?.('change', (e) => {
  systemDark.value = e.matches
  apply()
})
apply()

export function useTheme() {
  const theme = computed<ThemeChoice>(() => manual.value ?? (systemDark.value ? 'dark' : 'light'))
  const isDark = computed(() => theme.value === 'dark')

  /** Picking the side the system already prefers returns to "follow system". */
  function setTheme(choice: ThemeChoice): void {
    const system: ThemeChoice = systemDark.value ? 'dark' : 'light'
    manual.value = choice === system ? null : choice
    try {
      if (manual.value) window.localStorage.setItem(STORAGE_KEY, manual.value)
      else window.localStorage.removeItem(STORAGE_KEY)
    } catch {
      /* storage unavailable */
    }
    apply()
  }

  return { theme, isDark, setTheme }
}
