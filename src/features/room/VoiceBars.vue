<script setup lang="ts">
import { computed } from "vue";

/** Meet-style three-bar voice indicator. Bars rest as dots and grow with `level` while `active`. */
const props = withDefaults(
  defineProps<{ level?: number; active?: boolean; size?: "sm" | "md"; tone?: "dark" | "light" }>(),
  { level: 0, active: false, size: "md", tone: "dark" },
);

const FACTORS = [0.55, 1, 0.55];
const dims = computed(() => (props.size === "sm" ? { box: 20, min: 3, max: 9, w: 2.5 } : { box: 24, min: 3.5, max: 12, w: 3 }));

const heights = computed(() =>
  FACTORS.map((f) => {
    const lvl = props.active ? Math.max(0.15, props.level) : 0;
    return dims.value.min + (dims.value.max - dims.value.min) * Math.min(1, lvl * 1.4) * f;
  }),
);
</script>

<template>
  <span
    class="flex shrink-0 items-center justify-center rounded-full transition-colors duration-150"
    :class="
      active
        ? 'bg-[#1a73e8]'
        : tone === 'dark'
          ? 'bg-black/55'
          : 'bg-transparent'
    "
    :style="{ width: `${dims.box}px`, height: `${dims.box}px`, gap: `${dims.w * 0.7}px` }"
    aria-hidden="true"
  >
    <span
      v-for="(h, i) in heights"
      :key="i"
      class="rounded-full transition-[height] duration-100 ease-out"
      :class="active || tone === 'dark' ? 'bg-white' : 'bg-[#5f6368]'"
      :style="{ width: `${dims.w}px`, height: `${h}px` }"
    />
  </span>
</template>
