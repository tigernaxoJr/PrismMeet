<script setup lang="ts">
import { computed } from "vue";
import MIcon from "@/shared/MIcon.vue";
import { avatarColor, initials } from "@/shared/avatar";

const props = defineProps<{
  peerId: string;
  name: string;
  /** Video to render in the tile (always muted; audio is played by hidden <audio> elements). */
  video?: MediaStream | null;
  micOn: boolean;
  isSelf?: boolean;
  lowQuality?: boolean;
  compact?: boolean;
  /** Shown over the video, e.g. "正在簡報". */
  badge?: string | null;
}>();

const color = computed(() => avatarColor(props.peerId));
const avatarSize = computed(() => (props.compact ? "h-14 w-14 text-2xl" : "h-24 w-24 text-4xl lg:h-32 lg:w-32 lg:text-5xl"));
</script>

<template>
  <div
    class="group relative flex h-full w-full items-center justify-center overflow-hidden rounded-xl"
    :style="
      video
        ? { background: '#000' }
        : { background: `radial-gradient(circle at center, color-mix(in srgb, ${color} 28%, #3c4043) 0%, #3c4043 75%)` }
    "
  >
    <video
      v-if="video"
      autoplay
      playsinline
      muted
      class="h-full w-full object-contain"
      :srcObject="video"
    />
    <div
      v-else
      class="flex select-none items-center justify-center rounded-full font-medium text-white"
      :class="avatarSize"
      :style="{ background: color }"
    >
      {{ initials(name) }}
    </div>

    <!-- mic state (top-right) -->
    <div class="absolute right-2 top-2 flex items-center gap-1.5">
      <span
        v-if="lowQuality"
        class="flex h-6 items-center gap-1 rounded-full bg-black/55 px-2 text-[11px] text-amber-300"
        title="頻寬不足，已自動降畫質保語音"
      >
        <MIcon name="signal_low" :size="12" />
        省頻寬
      </span>
      <span
        v-if="!micOn"
        class="flex h-6 w-6 items-center justify-center rounded-full bg-black/55 text-white"
        title="麥克風已關閉"
      >
        <MIcon name="mic_off" :size="15" />
      </span>
    </div>

    <span
      v-if="badge"
      class="absolute left-3 top-3 rounded-md bg-black/60 px-2 py-1 text-xs text-white"
    >
      {{ badge }}
    </span>

    <!-- name (bottom-left) -->
    <span
      class="absolute bottom-2 left-3 max-w-[85%] truncate text-sm font-medium text-white [text-shadow:0_1px_2px_rgba(0,0,0,.6)]"
    >
      {{ name }}<template v-if="isSelf">（你）</template>
    </span>
  </div>
</template>
