<script setup lang="ts">
import { computed } from "vue";
import MIcon from "@/shared/MIcon.vue";
import VoiceBars from "@/features/room/VoiceBars.vue";
import { avatarColor, initials } from "@/shared/avatar";

const props = withDefaults(
  defineProps<{
    peerId: string;
    name: string;
    /** Video to render in the tile (always muted; audio is played by hidden <audio> sinks). */
    video?: MediaStream | null;
    /** Change to force the <video> to re-attach after an in-place track swap. */
    videoVersion?: number;
    fit?: "cover" | "contain";
    mirror?: boolean;
    micOn: boolean;
    speaking?: boolean;
    level?: number;
    isSelf?: boolean;
    lowQuality?: boolean;
    compact?: boolean;
    /** Hide the voice indicator (e.g. for a presentation tile). */
    hideVoice?: boolean;
  }>(),
  { video: null, videoVersion: 0, fit: "cover", level: 0 },
);

const color = computed(() => avatarColor(props.peerId));
const avatarSize = computed(() =>
  props.compact ? "h-14 w-14 text-2xl" : "h-24 w-24 text-4xl lg:h-32 lg:w-32 lg:text-5xl",
);
/** Soft halo around the avatar that breathes with the voice level. */
const halo = computed(() => {
  if (!props.speaking) return "0 0 0 0 rgba(138,180,248,0)";
  const spread = (props.compact ? 4 : 8) + props.level * (props.compact ? 10 : 22);
  return `0 0 0 ${spread.toFixed(1)}px rgba(138,180,248,.28)`;
});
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
      :key="videoVersion"
      autoplay
      playsinline
      muted
      class="h-full w-full"
      :class="[fit === 'cover' ? 'object-cover' : 'object-contain', mirror ? '-scale-x-100' : '']"
      :srcObject="video"
    />
    <div
      v-else
      class="flex select-none items-center justify-center rounded-full font-medium text-white transition-shadow duration-100 ease-out"
      :class="avatarSize"
      :style="{ background: color, boxShadow: halo }"
    >
      {{ initials(name) }}
    </div>

    <!-- speaking outline -->
    <div
      class="pointer-events-none absolute inset-0 rounded-xl ring-inset transition-[box-shadow] duration-150"
      :class="speaking ? 'ring-[3px] ring-[#8ab4f8]' : 'ring-0'"
    />

    <!-- status (top-right) -->
    <div class="absolute right-2 top-2 flex items-center gap-1.5">
      <span
        v-if="lowQuality"
        class="flex h-6 items-center gap-1 rounded-full bg-black/55 px-2 text-[11px] text-amber-300"
        title="頻寬不足，已自動降畫質保語音"
      >
        <MIcon name="signal_low" :size="12" />
        省頻寬
      </span>
      <template v-if="!hideVoice">
        <span
          v-if="!micOn"
          class="flex h-6 w-6 items-center justify-center rounded-full bg-black/55 text-white"
          title="麥克風已關閉"
        >
          <MIcon name="mic_off" :size="15" />
        </span>
        <VoiceBars v-else :level="level" :active="speaking" :size="compact ? 'sm' : 'md'" />
      </template>
    </div>

    <!-- name (bottom-left) -->
    <span
      class="absolute bottom-2 left-3 max-w-[85%] truncate text-sm font-medium text-white [text-shadow:0_1px_2px_rgba(0,0,0,.6)]"
    >
      {{ name }}<template v-if="isSelf">（你）</template>
    </span>
  </div>
</template>
