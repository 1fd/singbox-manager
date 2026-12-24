import { ref } from 'vue'

export type ToastType = 'success' | 'error' | 'info' | 'warn'
export interface Toast {
  id: number
  type: ToastType
  text: string
}

const toasts = ref<Toast[]>([])
let seq = 0

export function useToast() {
  function dismiss(id: number) {
    toasts.value = toasts.value.filter((t) => t.id !== id)
  }

  function push(text: string, type: ToastType = 'info', ttl = 4500) {
    const id = ++seq
    toasts.value.push({ id, type, text })
    if (ttl > 0) window.setTimeout(() => dismiss(id), ttl)
    return id
  }

  const success = (text: string) => push(text, 'success')
  const error = (text: string) => push(text, 'error', 7000)
  const warn = (text: string) => push(text, 'warn', 6000)
  const info = (text: string) => push(text, 'info')

  return { toasts, push, dismiss, success, error, warn, info }
}
