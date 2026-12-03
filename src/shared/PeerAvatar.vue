<script setup lang="ts">
import { avatarColor, initials } from "@/shared/avatar";

/** Rounded-square initial avatar. Size, radius and font size come from the caller's class. */
defineProps<{ seed: string; name: string }>();
</script>

<template>
  <span
    class="flex shrink-0 select-none items-center justify-center font-semibold text-white"
    :style="{ background: avatarColor(seed) }"
  >
    {{ initials(name) }}
  </span>
</template>
