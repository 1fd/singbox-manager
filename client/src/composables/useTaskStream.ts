import { onUnmounted, ref, watch, type Ref } from 'vue'
import { api } from '@/api/client'
import type { LogLine } from '@/api/types'

/** Subscribe to a task's SSE stream with log deduplication (Last-Event-ID replay). */
export function useTaskStream(taskId: Ref<string | null>) {
  const logs = ref<LogLine[]>([])
  const status = ref('')
  const error = ref<string | null>(null)
  const connected = ref(false)
  let source: EventSource | null = null

  function close() {
    if (source) {
      source.close()
      source = null
    }
    connected.value = false
  }

  function connect(id: string) {
    close()
    logs.value = []
    status.value = ''
    error.value = null

    const es = new EventSource(api.streamUrl(id), { withCredentials: true })
    source = es
    connected.value = true

    es.addEventListener('log', (event: Event) => {
      try {
        const line = JSON.parse((event as MessageEvent).data) as LogLine
        if (!logs.value.some((l) => l.seq === line.seq)) {
          logs.value.push(line)
        }
      } catch {
        /* ignore malformed frame */
      }
    })

    es.addEventListener('status', (event: Event) => {
      try {
        const payload = JSON.parse((event as MessageEvent).data) as {
          status?: string
          error?: string | null
        }
        if (payload.status) status.value = payload.status
        if (payload.error) error.value = payload.error
      } catch {
        /* ignore */
      }
    })

    es.addEventListener('done', (event: Event) => {
      try {
        const payload = JSON.parse((event as MessageEvent).data) as { status?: string }
        if (payload.status) status.value = payload.status
      } catch {
        /* ignore */
      }
      close()
    })

    // EventSource reconnects automatically; Last-Event-ID replay avoids gaps.
    es.onerror = () => {
      connected.value = false
    }
    es.onopen = () => {
      connected.value = true
    }
  }

  watch(
    taskId,
    (id) => {
      if (id) connect(id)
      else close()
    },
    { immediate: true },
  )

  onUnmounted(close)
  return { logs, status, error, connected, close }
}
