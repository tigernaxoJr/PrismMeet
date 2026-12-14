<script setup lang="ts">
import { computed } from "vue";

/**
 * One cell of the illustration sprite sheet (public/art/sprites.png): a 3×2 grid of 512px cells
 * on a transparent background (alpha unblended from the original ink render), so a cell sits on
 * any surface. Cell order below must match the sheet.
 */
const CELLS = ["prism", "waiting", "chat-empty", "resources-empty", "presenting", "disconnected"] as const;
type SpriteName = (typeof CELLS)[number];

const COLS = 3;
const ROWS = 2;

const props = withDefaults(defineProps<{ name: SpriteName; size?: number }>(), { size: 160 });

const style = computed(() => {
  const i = CELLS.indexOf(props.name);
  const col = i % COLS;
  const row = Math.floor(i / COLS);
  return {
    width: `${props.size}px`,
    height: `${props.size}px`,
    backgroundImage: "url(/art/sprites.png)",
    backgroundSize: `${COLS * 100}% ${ROWS * 100}%`,
    backgroundPosition: `${(col / (COLS - 1)) * 100}% ${(row / (ROWS - 1)) * 100}%`,
  };
});
</script>

<template>
  <span class="inline-block shrink-0 bg-no-repeat" :style="style" aria-hidden="true" />
</template>
