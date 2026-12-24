/**
 * Capability contract, fetched once per session.
 *
 * The panel used to hard-code assumptions about the kernel (Clash API always
 * present, restart always possible, "running" badge regardless of install
 * state). Rendering from `/api/v1/meta` removes that class of bug: every
 * feature gate reads one server-published answer instead of guessing.
 *
 * State is module-level on purpose — it is a singleton per page load, and
 * views mounting/unmounting must not refetch it.
 */
import { computed, readonly, ref } from 'vue'
import { metaApi } from '@/api/runtime'
import type { MetaInfo } from '@/api/types'

const meta = ref<MetaInfo | null>(null)
const error = ref('')
let inflight: Promise<void> | null = null

async function load(force = false): Promise<void> {
  if (!force && meta.value) return
  if (inflight) return inflight
  inflight = metaApi
    .get()
    .then((value) => {
      meta.value = value
      error.value = ''
    })
    .catch((e: unknown) => {
      error.value = e instanceof Error ? e.message : String(e)
    })
    .finally(() => {
      inflight = null
    })
  return inflight
}

export function useCapabilities() {
  return {
    meta: readonly(meta),
    error: readonly(error),
    ready: computed(() => meta.value !== null),
    load,
    /** Feature exists and is usable. Unknown features are treated as off. */
    can: (key: string): boolean => meta.value?.features?.[key]?.available ?? false,
    /** Usable, but against simulated data or with a caveat worth surfacing. */
    degraded: (key: string): boolean => meta.value?.features?.[key]?.degraded ?? false,
    reason: (key: string): string => meta.value?.features?.[key]?.reason ?? '',
  }
}
