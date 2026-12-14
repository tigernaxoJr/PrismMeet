<script setup lang="ts">
import { computed } from "vue";

/** Four-bar ascending signal meter. Bars light up in order as `level` rises while `active`. */
const props = withDefaults(
  defineProps<{ level?: number; active?: boolean; size?: "sm" | "md"; tone?: "dark" | "light" }>(),
  { level: 0, active: false, size: "md", tone: "dark" },
);

const BARS = [0.35, 0.55, 0.78, 1];
const dims = computed(() => (props.size === "sm" ? { h: 12, w: 2.5, gap: 1.5 } : { h: 14, w: 3, gap: 2 }));

const lit = computed(() => {
  if (!props.active) return 0;
  return Math.max(1, Math.ceil(Math.min(1, props.level * 1.6) * BARS.length));
});
</script>

<template>
  <span
    class="inline-flex shrink-0 items-end"
    :style="{ height: `${dims.h}px`, gap: `${dims.gap}px` }"
    aria-hidden="true"
  >
    <span
      v-for="(f, i) in BARS"
      :key="i"
      class="rounded-[1px] transition-colors duration-75"
      :class="i < lit ? 'bg-signal' : tone === 'dark' ? 'bg-white/25' : 'bg-fg-faint/50'"
      :style="{ width: `${dims.w}px`, height: `${dims.h * f}px` }"
    />
  </span>
</template>
