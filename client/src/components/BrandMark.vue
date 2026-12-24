<script setup lang="ts">
// Monochrome hollow cube — a wireframe "box" for sing-box. Only strokes, no
// fills: it inherits the surrounding ink colour (black in light mode, white
// in dark mode) so it reads as a cut-out mark rather than a coloured app tile.
withDefaults(defineProps<{ size?: number }>(), { size: 32 })
</script>

<template>
  <svg
    class="brand-mark"
    :width="size"
    :height="size"
    viewBox="0 0 32 32"
    fill="none"
    aria-hidden="true"
    focusable="false"
  >
    <!-- Outer hexagon of the isometric box. -->
    <path
      d="M16 4.6 26 10.4v11.2L16 27.4 6 21.6V10.4Z"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linejoin="round"
      stroke-linecap="round"
    />
    <!-- Inner Y: the three faces, hollow (no fill). -->
    <path
      d="M6 10.4 16 16.2l10-5.8M16 16.2v11.2"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linejoin="round"
      stroke-linecap="round"
    />
  </svg>
</template>
