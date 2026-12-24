import { ref } from 'vue'
import { api } from '@/api/client'

const user = ref<string | null>(null)
const mode = ref('mock')
const loaded = ref(false)
let pending: Promise<void> | null = null

export function useSession() {
  async function ensure(force = false): Promise<void> {
    if (loaded.value && !force) return
    if (pending) return pending
    pending = (async () => {
      try {
        const me = await api.get<{ user: string; mode: string }>('/api/v1/auth/me')
        user.value = me.user
        mode.value = me.mode
      } catch {
        user.value = null
      } finally {
        loaded.value = true
        pending = null
      }
    })()
    return pending
  }

  // Local-only console: the server defaults the username to SB_ADMIN_USER.
  async function login(password: string): Promise<void> {
    const res = await api.post<{ user: string; mode: string }>('/api/v1/auth/login', {
      password,
    })
    user.value = res.user
    mode.value = res.mode
    loaded.value = true
  }

  async function logout(): Promise<void> {
    try {
      await api.post<unknown>('/api/v1/auth/logout')
    } finally {
      user.value = null
      loaded.value = true
    }
  }

  return { user, mode, loaded, ensure, login, logout }
}
