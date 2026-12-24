<script setup lang="ts">
// A styled checkbox. The real <input> stays in the DOM (hidden but focusable)
// so keyboard, screen readers and form semantics keep working; only the visual
// is replaced by a track + thumb.
defineProps<{ modelValue: boolean; label: string; title?: string; disabled?: boolean }>()
const emit = defineEmits<{ (e: 'update:modelValue', value: boolean): void }>()

function onChange(event: Event): void {
  emit('update:modelValue', (event.target as HTMLInputElement).checked)
}
</script>

<template>
  <label class="switch" :class="{ disabled }" :title="title">
    <input
      type="checkbox"
      class="switch-input"
      :checked="modelValue"
      :disabled="disabled"
      @change="onChange"
    />
    <span class="switch-track" aria-hidden="true"><span class="switch-thumb"></span></span>
    <span class="switch-label">{{ label }}</span>
  </label>
</template>
