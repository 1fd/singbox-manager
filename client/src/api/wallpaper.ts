import { api } from './client'

export type WallpaperMode = 'random' | 'fixed' | 'bing' | 'gradient'

export interface WallpaperLocal {
  id: string
  url: string
  title: string
  builtin: boolean
}

export interface WallpaperConfig {
  mode: WallpaperMode
  fixed: string
  local: WallpaperLocal[]
}

export interface WallpaperBingItem {
  id: string
  /** Remote Bing URL (fallback when the panel proxy is not used). */
  url: string
  /** Panel-proxied, disk-cached image URL. */
  src: string
  fallback?: string
  title: string
  copyright: string
  date?: string
}

export interface WallpaperBingResponse {
  items: WallpaperBingItem[]
  fetched_at: number
  stale: boolean
  error?: string | null
}

export const wallpaperApi = {
  /** Public: read the login-page wallpaper config + local pool. */
  get: () => api.get<WallpaperConfig>('/api/v1/wallpaper'),
  /** Protected: update the wallpaper preference (settings page). */
  save: (body: { mode: WallpaperMode; fixed: string }) =>
    api.put<WallpaperConfig>('/api/v1/wallpaper', body),
  /** Public: Bing daily wallpaper list (cached server-side; `refresh` forces a fetch). */
  bing: (refresh = false) =>
    api.get<WallpaperBingResponse>(`/api/v1/wallpaper/bing${refresh ? '?refresh=1' : ''}`),
}
