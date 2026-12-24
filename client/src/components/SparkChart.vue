<script setup lang="ts">
/**
 * One traffic line, optionally a second quieter one.
 *
 * The dashboard used to show four equal sparklines (blue / green / violet / …)
 * side by side, which is a rainbow of equal-weight charts: nothing leads and
 * the colour of each line means nothing. Here the main series takes the accent
 * and the optional second series stays in the neutral ramp, so the chart reads
 * as "this is the thing to watch, that is context".
 *
 * With `axis` the chart fills its box edge to edge and draws guide lines at
 * 0 / 25 / 50 / 75 / 100 % of `max`, so HTML tick labels placed at the same
 * percentages line up exactly with the plot.
 */
import { computed } from 'vue'

const props = withDefaults(
  defineProps<{
    values: number[]
    color?: string
    height?: number
    fill?: boolean
    /** Second, quieter series drawn on the same scale. */
    values2?: number[]
    color2?: string
    /** Draw horizontal guide lines at 25 / 50 / 75%. */
    grid?: boolean
    /** Full-height scale with guide lines at 0/25/50/75/100% of `max`. */
    axis?: boolean
    /** Explicit upper bound of the scale; defaults to the largest value. */
    max?: number
    /** Text summary for screen readers; omit when the chart is decorative. */
    label?: string
  }>(),
  { color: 'var(--accent)', height: 64, fill: true, color2: 'var(--chart-2)', grid: false, axis: false, max: 0, label: '' },
)

const uid = Math.random().toString(36).slice(2, 8)

const gridLines = computed(() => (props.axis ? [0, 25, 50, 75, 100] : [25, 50, 75]))

function line(values: number[], max: number): string {
  const vs = values.length > 1 ? values : [0, 0]
  const step = 100 / (vs.length - 1)
  const pts = vs.map((v, i) => {
    const ratio = Math.min(1, Math.max(0, v) / max)
    // Axis mode maps 0..max onto the full height so ticks align; the default
    // mode keeps 12% headroom so a peak never touches the panel edge.
    const y = props.axis ? 100 - ratio * 100 : 96 - ratio * 84
    return { x: i * step, y }
  })
  // Catmull-Rom → cubic Bézier: a gentle curve through every sample without
  // the overshoot a raw spline would show on spiky traffic. Control points
  // are clamped to the plot box so the fill never bleeds outside it.
  const clampY = (y: number) => Math.min(100, Math.max(0, y))
  const f = (n: number) => n.toFixed(2)
  let d = `M${f(pts[0].x)},${f(pts[0].y)}`
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[i - 1] ?? pts[i]
    const p1 = pts[i]
    const p2 = pts[i + 1]
    const p3 = pts[i + 2] ?? p2
    const c1x = p1.x + (p2.x - p0.x) / 6
    const c1y = clampY(p1.y + (p2.y - p0.y) / 6)
    const c2x = p2.x - (p3.x - p1.x) / 6
    const c2y = clampY(p2.y - (p3.y - p1.y) / 6)
    d += ` C${f(c1x)},${f(c1y)} ${f(c2x)},${f(c2y)} ${f(p2.x)},${f(p2.y)}`
  }
  return d
}

const geom = computed(() => {
  const a = props.values
  const b = props.values2 ?? []
  const autoMax = Math.max(...a, ...b, 1)
  const max = props.max > 0 ? props.max : autoMax
  const main = line(a, max)
  return {
    line: main,
    area: `${main} L100,100 L0,100 Z`,
    second: b.length ? line(b, max) : '',
  }
})
</script>

<template>
  <svg
    class="spark"
    :style="{ height: `${height}px` }"
    viewBox="0 0 100 100"
    preserveAspectRatio="none"
    :aria-hidden="label ? undefined : 'true'"
    :role="label ? 'img' : undefined"
    :aria-label="label || undefined"
    focusable="false"
  >
    <defs>
      <linearGradient :id="`spark-${uid}`" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" :stop-color="color" stop-opacity="0.18" />
        <stop offset="100%" :stop-color="color" stop-opacity="0" />
      </linearGradient>
    </defs>
    <g v-if="grid || axis" class="spark-grid">
      <line v-for="p in gridLines" :key="p" x1="0" :y1="p" x2="100" :y2="p" />
    </g>
    <path v-if="fill" :d="geom.area" :fill="`url(#spark-${uid})`" />
    <path
      v-if="geom.second"
      :d="geom.second"
      fill="none"
      :stroke="color2"
      stroke-width="1.2"
      vector-effect="non-scaling-stroke"
      stroke-linejoin="round"
      stroke-linecap="round"
    />
    <path
      :d="geom.line"
      fill="none"
      :stroke="color"
      stroke-width="1.6"
      vector-effect="non-scaling-stroke"
      stroke-linejoin="round"
      stroke-linecap="round"
    />
  </svg>
</template>

<style scoped>
.spark { width: 100%; display: block; overflow: visible; }
.spark-grid line { stroke: var(--border-soft); stroke-width: 1; vector-effect: non-scaling-stroke; }
</style>
