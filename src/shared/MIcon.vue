<script setup lang="ts">
import { ICON_PATHS, type MIconName } from "@/shared/icons";

withDefaults(defineProps<{ name: MIconName; size?: number; stroke?: number }>(), { size: 22, stroke: 1.75 });
</script>

<template>
  <svg
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    :stroke-width="stroke"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
    class="shrink-0"
  >
    <path v-for="(d, i) in ICON_PATHS[name]" :key="i" :d="d" />
  </svg>
</template>
