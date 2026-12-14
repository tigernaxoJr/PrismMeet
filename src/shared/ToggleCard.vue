<script setup lang="ts">
import SwitchTrack from "@/shared/SwitchTrack.vue";

/** Bordered switch row with a title and one line of detail. */
defineProps<{ on: boolean; title: string; detail: string }>();
const emit = defineEmits<{ toggle: [] }>();
</script>

<template>
  <button
    type="button"
    role="switch"
    :aria-checked="on"
    class="flex w-full items-start gap-3 rounded-xl border border-line px-3 py-3 text-left text-sm transition hover:border-line-strong"
    @click="emit('toggle')"
  >
    <SwitchTrack :on="on" class="mt-0.5" />
    <span>
      <span class="block font-medium">{{ title }}</span>
      <span class="mt-0.5 block text-xs text-fg-muted">{{ detail }}</span>
    </span>
  </button>
</template>
