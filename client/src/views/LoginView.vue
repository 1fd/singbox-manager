<script setup lang="ts">
import { nextTick, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import Button from 'primevue/button'
import Password from 'primevue/password'
import BrandMark from '@/components/BrandMark.vue'
import Icon from '@/components/Icon.vue'
import { useSession } from '@/composables/useSession'
import { useTheme } from '@/composables/useTheme'
import { getErrorMessage } from '@/api/errors'
import {
  wallpaperApi,
  type WallpaperBingItem,
  type WallpaperLocal,
  type WallpaperMode,
} from '@/api/wallpaper'

const route = useRoute()
const router = useRouter()
const { login } = useSession()
const { theme, setTheme } = useTheme()

/* Four pure-CSS gradient backdrops (`.login-page.wp-*`) are always rendered
   underneath the photo layers, so the page still looks complete offline or
   while a wallpaper is loading / fails. */
const WALLPAPER_COUNT = 4
const gradient = ref(Math.floor(Math.random() * WALLPAPER_COUNT))

/* Photo layers: A/B cross-fade (same approach as luci-theme-maofan). */
const layerUrls = ref<[string, string]>(['', ''])
const layerVisible = ref<[boolean, boolean]>([false, false])
const activeLayer = ref(0)
const photoTitle = ref('')

const mode = ref<WallpaperMode>('gradient')
const fixed = ref('')
const local = ref<WallpaperLocal[]>([])
const bing = ref<WallpaperBingItem[]>([])
const bingLoaded = ref(false)
const bingIdx = ref(-1)
const localIdx = ref(-1)
const shuffling = ref(false)

function preload(url: string, timeoutMs: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    const timer = window.setTimeout(() => {
      img.onload = img.onerror = null
      reject(new Error('timeout'))
    }, timeoutMs)
    img.onload = () => {
      window.clearTimeout(timer)
      resolve()
    }
    img.onerror = () => {
      window.clearTimeout(timer)
      reject(new Error('error'))
    }
    img.src = url
  })
}

/** Preload then cross-fade to `url`. Resolves false when the image fails. */
async function showPhoto(url: string, title: string, timeoutMs = 15000): Promise<boolean> {
  try {
    await preload(url, timeoutMs)
  } catch {
    return false
  }
  const next = activeLayer.value === 0 ? 1 : 0
  layerUrls.value[next] = url
  await nextTick()
  layerVisible.value[next] = true
  layerVisible.value[activeLayer.value] = false
  activeLayer.value = next
  photoTitle.value = title
  return true
}

function layerStyle(i: 0 | 1): Record<string, string> | undefined {
  const url = layerUrls.value[i]
  return url ? { backgroundImage: `url("${url}")` } : undefined
}

function randomLocal(): WallpaperLocal | null {
  const list = local.value
  if (!list.length) return null
  let idx = Math.floor(Math.random() * list.length)
  if (list.length > 1 && idx === localIdx.value) idx = (idx + 1) % list.length
  localIdx.value = idx
  return list[idx]
}

async function showRandomLocal(): Promise<boolean> {
  const tries = Math.min(local.value.length, 3)
  for (let i = 0; i < tries; i++) {
    const item = randomLocal()
    if (!item) return false
    if (await showPhoto(item.url, item.title, 9000)) return true
  }
  return false
}

async function showNextLocal(): Promise<boolean> {
  const list = local.value
  if (!list.length) return false
  const tries = Math.min(list.length, 3)
  for (let i = 0; i < tries; i++) {
    localIdx.value = (localIdx.value + 1) % list.length
    const item = list[localIdx.value]
    if (await showPhoto(item.url, item.title, 9000)) return true
  }
  return false
}

async function loadBing(force = false): Promise<WallpaperBingItem[]> {
  if (bingLoaded.value && !force) return bing.value
  const res = await wallpaperApi.bing(force)
  const items = res.items ?? []
  bing.value = items
  if (items.length) bingLoaded.value = true
  return items
}

/** Fetch the Bing list (cached server-side) and cross-fade to the next image. */
async function showNextBing(maxTries = 2): Promise<boolean> {
  let items: WallpaperBingItem[] = []
  try {
    items = await loadBing()
  } catch {
    return false
  }
  if (!items.length) return false
  const tries = Math.min(maxTries, items.length)
  for (let i = 0; i < tries; i++) {
    bingIdx.value = (bingIdx.value + 1) % items.length
    const item = items[bingIdx.value]
    const ok = await showPhoto(item.src || item.url, item.title || 'Bing 壁纸', 20000)
    if (ok) return true
  }
  return false
}

async function bootstrap(): Promise<void> {
  try {
    const cfg = await wallpaperApi.get()
    mode.value = cfg.mode
    fixed.value = cfg.fixed
    local.value = cfg.local ?? []
  } catch {
    /* gradient only */
  }
  if (mode.value === 'gradient') return
  if (mode.value === 'fixed') {
    const item = local.value.find((x) => x.id === fixed.value) ?? local.value[0]
    if (item && (await showPhoto(item.url, item.title, 9000))) return
  }
  if (mode.value === 'bing') {
    if (await showNextBing(3)) return
  }
  await showRandomLocal()
}

/** 「换一张」: prefer the next Bing daily wallpaper, then local pool, then gradients. */
async function shuffleWallpaper(): Promise<void> {
  if (shuffling.value) return
  shuffling.value = true
  try {
    if (await showNextBing(2)) return
    if (await showNextLocal()) return
    gradient.value = (gradient.value + 1) % WALLPAPER_COUNT
  } finally {
    shuffling.value = false
  }
}

const password = ref('')
const busy = ref(false)
const errorMsg = ref('')

async function submit(): Promise<void> {
  if (busy.value) return
  busy.value = true
  errorMsg.value = ''
  try {
    await login(password.value)
    const redirect = typeof route.query.redirect === 'string' ? route.query.redirect : '/'
    await router.push(redirect)
  } catch (e) {
    errorMsg.value = getErrorMessage(e)
  } finally {
    busy.value = false
  }
}

onMounted(() => {
  void bootstrap()
})
</script>

<template>
  <div class="login-page" :class="`wp-${gradient}`">
    <div class="login-backdrop" aria-hidden="true"></div>
    <div class="login-photo" :class="{ visible: layerVisible[0] }" :style="layerStyle(0)" aria-hidden="true"></div>
    <div class="login-photo" :class="{ visible: layerVisible[1] }" :style="layerStyle(1)" aria-hidden="true"></div>

    <form class="login-card" @submit.prevent="submit">
      <div class="login-top">
        <div class="login-brand">
          <BrandMark :size="30" />
          <div>
            <div class="brand-name">sing-box</div>
            <div class="login-brand-sub">代理控制台</div>
          </div>
        </div>
        <div class="mode-switch login-mode-switch" role="group" aria-label="外观">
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
      </div>

      <h1>登录控制台</h1>
      <p class="sub">本机运行 · 输入密码即可</p>

      <div class="col">
        <div class="field">
          <label class="field-label" for="login-password">密码</label>
          <Password
            input-id="login-password"
            v-model="password"
            :feedback="false"
            toggle-mask
            :input-props="{
              autocomplete: 'current-password',
              'aria-invalid': errorMsg ? 'true' : undefined,
              'aria-describedby': errorMsg ? 'login-error' : undefined,
            }"
            placeholder="请输入密码"
            autofocus
          />
        </div>
        <div v-if="errorMsg" id="login-error" class="alert error" role="alert">{{ errorMsg }}</div>
        <Button class="btn btn-primary btn-block login-submit" type="submit" :loading="busy">
          <span>{{ busy ? '登录中…' : '登录' }}</span>
          <Icon v-if="!busy" name="arrow-right" :size="16" />
        </Button>
      </div>

      <p class="login-hint">
        <span>密码由 SB_ADMIN_PASSWORD 决定</span>
        <span>未设置时使用开发默认密码</span>
      </p>
    </form>

    <footer class="login-foot">
      <span>Powered by sing-box · 本机控制台</span>
      <span v-if="photoTitle" class="login-photo-title">{{ photoTitle }}</span>
      <span class="spacer"></span>
      <button
        type="button"
        class="login-shuffle"
        :class="{ 'is-loading': shuffling }"
        :disabled="shuffling"
        :title="photoTitle ? `当前：${photoTitle} · 点击换一张（获取 Bing 壁纸）` : '换一张（获取 Bing 壁纸）'"
        @click="shuffleWallpaper"
      >
        <Icon name="refresh" :size="13" />
        <span>{{ shuffling ? '加载中…' : '换一张' }}</span>
      </button>
    </footer>
  </div>
</template>
