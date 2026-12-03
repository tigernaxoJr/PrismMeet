<script setup lang="ts">
/** Visual-only switch; the parent element (a button with role="switch") owns the click. */
defineProps<{ on: boolean }>();
</script>

<template>
  <span
    class="flex h-5 w-9 shrink-0 items-center rounded-full p-0.5 transition-colors"
    :class="on ? 'bg-signal' : 'bg-ink-600'"
    aria-hidden="true"
  >
    <span class="h-4 w-4 rounded-full transition" :class="on ? 'translate-x-4 bg-signal-ink' : 'bg-fg'" />
  </span>
</template>
