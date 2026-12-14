<script setup lang="ts">
import { computed } from "vue";
import MIcon from "@/shared/MIcon.vue";
import type { MIconName } from "@/shared/icons";

/** Dock control for a capture device: on/off button plus a caret that opens the device menu. */
const props = withDefaults(
  defineProps<{
    on: boolean;
    icon: MIconName;
    offIcon: MIconName;
    /** e.g. "麥克風" — used for the button titles. */
    label: string;
    menuTitle: string;
    menuOpen: boolean;
    /** 0–1 live input level; shown as a rising lime fill on the main button. */
    level?: number | null;
  }>(),
  { level: null },
);
const emit = defineEmits<{ toggle: []; menu: [] }>();

const tone = computed(() => (props.on ? "tone-on" : "tone-off"));
const levelStyle = computed(() =>
  props.level == null
    ? undefined
    : {
        boxShadow: `inset 0 -${(2 + props.level * 10).toFixed(1)}px 0 0 color-mix(in srgb, var(--color-signal) 70%, transparent)`,
      },
);
</script>

<template>
  <div class="flex shrink-0 items-center">
    <button
      type="button"
      class="flex h-11 w-11 items-center justify-center rounded-l-xl transition-[background-color,box-shadow] duration-100"
      :class="tone"
      :style="levelStyle"
      :title="on ? `關閉${label}` : `開啟${label}`"
      @click="emit('toggle')"
    >
      <MIcon :name="on ? icon : offIcon" />
    </button>
    <button
      type="button"
      class="flex h-11 w-6 items-center justify-center rounded-r-xl border-l border-ink-950/60 transition-colors"
      :class="[tone, menuOpen ? 'text-signal!' : '']"
      :title="menuTitle"
      @click="emit('menu')"
    >
      <MIcon name="chevron_up" :size="14" :stroke="2.25" />
    </button>
  </div>
</template>
