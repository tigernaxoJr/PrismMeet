<script setup lang="ts">
withDefaults(defineProps<{ size?: number }>(), { size: 28 });
</script>

<template>
  <!-- public/app-icon.svg is the single source for the mark; scale past its launcher padding. -->
  <span class="inline-flex shrink-0 overflow-hidden" :style="{ width: `${size}px`, height: `${size}px` }" aria-hidden="true">
    <img src="/app-icon.svg" alt="" class="h-full w-full scale-[1.16]" draggable="false" />
  </span>
</template>
