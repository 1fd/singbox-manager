<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { RouterLink, RouterView, useRoute, useRouter } from 'vue-router'
import Button from 'primevue/button'
import { api } from '@/api/client'
import BrandMark from '@/components/BrandMark.vue'
import Icon from '@/components/Icon.vue'
import type { IconName } from '@/components/icons'
import { useCapabilities } from '@/composables/useCapabilities'
import { useSession } from '@/composables/useSession'
import { usePanelSettings } from '@/composables/usePanelSettings'
import { useTheme } from '@/composables/useTheme'
import { useToast } from '@/composables/useToast'
import type { StatusInfo } from '@/api/types'

interface NavItem {
  to: string
  label: string
  icon: IconName
  exact?: boolean
}

const route = useRoute()
const router = useRouter()
const { user, logout } = useSession()
const { toasts, dismiss } = useToast()
const { load: loadMeta } = useCapabilities()
const { theme, setTheme } = useTheme()
const { load: loadPanelSettings } = usePanelSettings()
const status = ref<StatusInfo | null>(null)
const mainEl = ref<HTMLElement | null>(null)
let timer: number | undefined

const nav: NavItem[] = [
  { to: '/', label: '概览', icon: 'gauge', exact: true },
  { to: '/nodes', label: '节点', icon: 'server' },
  { to: '/rules', label: '规则与设置', icon: 'policy' },
  { to: '/system', label: '系统设置', icon: 'settings' },
]

const version = computed(() => status.value?.version || (status.value?.installed ? '未知' : '未安装'))

/**
 * Kernel run state from the install flag, not from `active` alone. The old
 * badge said "服务未运行" on a panel that was obviously serving the page,
 * because `active` is false until the kernel is installed and started.
 */
const runState = computed(() => {
  const s = status.value
  if (!s) return { tone: 'info', label: '读取中…', title: '正在读取内核状态' }
  if (!s.installed) return { tone: 'idle', label: '未安装', title: '尚未安装 sing-box 内核' }
  if (!s.active) return { tone: 'stop', label: '已停止', title: 'sing-box 内核已停止' }
  return { tone: 'run', label: '运行中', title: 'sing-box 内核运行中' }
})
const appVersion = __APP_VERSION__

function isActive(item: NavItem): boolean {
  return item.exact ? route.path === '/' : route.path.startsWith(item.to)
}

async function refresh(): Promise<void> {
  try {
    status.value = await api.get<StatusInfo>('/api/v1/status')
  } catch {
    // keep the last known state; the dashboard shows its own error
  }
}

onMounted(() => {
  void refresh()
  void loadMeta()
  void loadPanelSettings()
  timer = window.setInterval(() => void refresh(), 5000)
})

onUnmounted(() => {
  if (timer !== undefined) window.clearInterval(timer)
})

async function onLogout(): Promise<void> {
  await logout()
  await router.push('/login')
}

function focusMain(): void {
  mainEl.value?.focus({ preventScroll: true })
}

// After a route change, move focus to the content region so keyboard and
// screen-reader users land on the new page instead of the nav link.
watch(
  () => route.path,
  async () => {
    await nextTick()
    focusMain()
  },
)
</script>

<template>
  <div class="shell">
    <a class="skip-link" href="#main" @click.prevent="focusMain">跳到主要内容</a>

    <!-- One horizontal top bar: brand, the main routes as ink-pill tabs, and
         the live status cluster with the light/dark switch. -->
    <header class="topbar">
      <div class="brand" :title="`sing-box ${version} · 面板 v${appVersion}`">
        <BrandMark :size="26" />
        <div class="brand-text">
          <div class="brand-name">sing-box</div>
          <div class="brand-sub">代理控制台</div>
        </div>
      </div>

      <nav class="nav" aria-label="主导航">
        <RouterLink
          v-for="item in nav"
          :key="item.to"
          :to="item.to"
          class="nav-link"
          :class="{ active: isActive(item) }"
        >
          <Icon :name="item.icon" :size="17" class="nav-icon" />
          <span class="nav-label">{{ item.label }}</span>
        </RouterLink>
      </nav>

      <div class="topbar-right">
        <span class="topbar-meta">v{{ appVersion }}</span>
        <span class="runstate-pill" :class="`is-${runState.tone}`" :title="runState.title">
          <span class="dot"></span>{{ runState.label }}
        </span>
        <span class="topbar-meta topbar-user">{{ user }}</span>
        <div class="mode-switch" role="group" aria-label="外观">
          <button
            type="button"
            class="mode-switch-btn"
            :class="{ active: theme === 'light' }"
            :aria-pressed="theme === 'light'"
            aria-label="浅色外观"
            title="浅色"
            @click="setTheme('light')"
          >
            <Icon name="sun" :size="15" />
          </button>
          <button
            type="button"
            class="mode-switch-btn"
            :class="{ active: theme === 'dark' }"
            :aria-pressed="theme === 'dark'"
            aria-label="深色外观"
            title="深色"
            @click="setTheme('dark')"
          >
            <Icon name="moon" :size="15" />
          </button>
        </div>
        <Button class="btn btn-sm topbar-logout" label="退出" @click="onLogout" />
      </div>
    </header>

    <main id="main" ref="mainEl" class="content" tabindex="-1">
      <RouterView />
    </main>

    <!-- Phones get a thumb-reachable capsule instead of a scrolling top bar. -->
    <nav class="bottom-nav" aria-label="移动导航">
      <RouterLink
        v-for="item in nav"
        :key="item.to"
        :to="item.to"
        class="bottom-nav-link"
        :class="{ active: isActive(item) }"
      >
        <Icon :name="item.icon" :size="19" />
        <span>{{ item.label }}</span>
      </RouterLink>
    </nav>

    <div class="toast-stack" aria-live="polite" aria-atomic="false">
      <div
        v-for="t in toasts"
        :key="t.id"
        class="toast"
        :class="t.type"
        :role="t.type === 'error' ? 'alert' : 'status'"
      >
        <span>{{ t.text }}</span>
        <button class="toast-close" aria-label="关闭提示" @click="dismiss(t.id)">
          <Icon name="close" :size="14" />
        </button>
      </div>
    </div>
  </div>
</template>
