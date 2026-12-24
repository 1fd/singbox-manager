export const API_BASE = (import.meta.env.VITE_API_BASE_URL || '').replace(/\/$/, '')

export class ApiError extends Error {
  status: number
  code: string
  details: { field: string; message: string }[]
  requestId: string
  /** Upstream cause for 5xx responses (e.g. why a Geo download failed). */
  cause: string

  constructor(status: number, body: unknown) {
    const envelope = (body ?? {}) as Record<string, unknown>
    const error = (envelope.error ?? {}) as Record<string, unknown>
    const message = typeof error.message === 'string' ? error.message : `请求失败 (${status})`
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = typeof error.code === 'string' ? error.code : 'UNKNOWN'
    this.requestId = typeof error.request_id === 'string' ? error.request_id : ''
    this.cause = typeof error.cause === 'string' ? error.cause : ''
    this.details = Array.isArray(error.details)
      ? (error.details as { field: string; message: string }[])
      : []
  }
}

function isAuthEndpoint(path: string): boolean {
  return path === '/api/v1/auth/login' || path === '/api/v1/auth/refresh'
}

async function raw<T>(path: string, init: RequestInit = {}, retried = false): Promise<T> {
  const headers = new Headers(init.headers)
  if (init.body !== undefined && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json')
  }

  const res = await fetch(API_BASE + path, {
    ...init,
    headers,
    credentials: 'include',
  })

  if (res.status === 401 && !retried && !isAuthEndpoint(path)) {
    try {
      await raw<unknown>('/api/v1/auth/refresh', { method: 'POST' }, true)
      return await raw<T>(path, init, true)
    } catch {
      // fall through to the original 401 below
    }
  }

  if (!res.ok) {
    const body = await res.json().catch(() => null)
    throw new ApiError(res.status, body)
  }
  if (res.status === 204) return undefined as T
  return (await res.json()) as T
}

export const api = {
  get: <T>(path: string) => raw<T>(path, { method: 'GET' }),
  post: <T>(path: string, body?: unknown) =>
    raw<T>(path, { method: 'POST', body: body === undefined ? undefined : JSON.stringify(body) }),
  put: <T>(path: string, body?: unknown) =>
    raw<T>(path, { method: 'PUT', body: body === undefined ? undefined : JSON.stringify(body) }),
  del: <T>(path: string) => raw<T>(path, { method: 'DELETE' }),
  streamUrl: (taskId: string) => `${API_BASE}/api/v1/tasks/${encodeURIComponent(taskId)}/stream`,
}
