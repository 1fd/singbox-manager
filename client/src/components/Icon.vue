<script setup lang="ts">
import { computed } from 'vue'
import { ICON_PATHS, type IconName } from './icons'

const props = withDefaults(
  defineProps<{
    name: IconName
    size?: number
    stroke?: number
    /** Set only when the icon is the sole content of a control. */
    label?: string
  }>(),
  { size: 16, stroke: 1.75, label: '' },
)

const inner = computed(() => ICON_PATHS[props.name] ?? '')
</script>

<template>
  <svg
    class="icon"
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    :stroke-width="stroke"
    stroke-linecap="round"
    stroke-linejoin="round"
    :aria-hidden="label ? undefined : 'true'"
    :role="label ? 'img' : undefined"
    :aria-label="label || undefined"
    focusable="false"
    v-html="inner"
  />
</template>

<style scoped>
.icon {
  display: block;
  flex: none;
}
</style>
