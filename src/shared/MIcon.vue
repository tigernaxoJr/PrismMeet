<script setup lang="ts">
import { ICON_PATHS, type MIconName } from "@/shared/icons";

withDefaults(defineProps<{ name: MIconName; size?: number }>(), { size: 24 });
</script>

<template>
  <svg
    :width="size"
    :height="size"
    viewBox="0 0 24 24"
    fill="currentColor"
    aria-hidden="true"
    class="shrink-0"
  >
    <path :d="ICON_PATHS[name]" />
  </svg>
</template>
