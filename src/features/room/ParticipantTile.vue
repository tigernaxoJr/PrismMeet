<script setup lang="ts">
import { computed } from "vue";
import MIcon from "@/shared/MIcon.vue";
import VoiceBars from "@/features/room/VoiceBars.vue";
import PeerAvatar from "@/shared/PeerAvatar.vue";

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
    /** Whether this remote participant's playback is locally muted. */
    muted?: boolean;
    /** Show a quick mute/unmute speaker button on the tile. */
    canMute?: boolean;
  }>(),
  { video: null, videoVersion: 0, fit: "cover", level: 0 },
);

const emit = defineEmits<{ toggleMute: [] }>();

const avatarSize = computed(() =>
  props.compact ? "h-12 w-12 rounded-xl text-xl" : "h-20 w-20 rounded-2xl text-3xl lg:h-28 lg:w-28 lg:rounded-3xl lg:text-5xl",
);
/** Concentric outline around the avatar that grows with the voice level. */
const ring = computed(() => {
  if (!props.speaking) return `0 0 0 0 transparent`;
  const spread = (props.compact ? 3 : 5) + props.level * (props.compact ? 8 : 16);
  return `0 0 0 3px var(--color-ink-850), 0 0 0 ${(3 + spread).toFixed(1)}px color-mix(in srgb, var(--color-signal) 22%, transparent)`;
});
</script>

<template>
  <div
    class="group relative flex h-full w-full items-center justify-center overflow-hidden rounded-xl border border-line"
    :class="video ? 'bg-black' : 'dot-grid bg-ink-850'"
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
    <PeerAvatar
      v-else
      :seed="peerId"
      :name="name"
      class="transition-shadow duration-100 ease-out"
      :class="avatarSize"
      :style="{ boxShadow: ring }"
    />

    <!-- speaking outline -->
    <div
      class="pointer-events-none absolute inset-0 rounded-xl transition-[box-shadow] duration-150"
      :class="speaking ? 'shadow-[inset_0_0_0_2px_var(--color-signal)]' : ''"
    />

    <!-- status (top-right) -->
    <span
      v-if="lowQuality"
      class="absolute right-2 top-2 flex h-6 items-center gap-1 rounded-md bg-black/60 px-2 font-mono text-[10px] text-amber backdrop-blur"
      title="頻寬不足，已自動降畫質保語音"
    >
      <MIcon name="signal_low" :size="12" :stroke="2.25" />
      LOW BW
    </span>

    <!-- name tag (bottom-left) -->
    <span
      class="absolute bottom-2 left-2 flex items-center gap-2 rounded-lg bg-black/55 py-1 pl-2 pr-2.5 text-[13px] font-medium text-white backdrop-blur"
      :class="canMute ? 'max-w-[calc(100%-3.25rem)]' : 'max-w-[calc(100%-1rem)]'"
    >
      <template v-if="!hideVoice">
        <MIcon v-if="!micOn" name="mic_off" :size="14" :stroke="2" class="text-coral" />
        <VoiceBars v-else :level="level" :active="speaking" size="sm" />
      </template>
      <span class="truncate">{{ name }}</span>
      <span v-if="isSelf" class="shrink-0 font-mono text-[10px] text-white/50">YOU</span>
    </span>

    <!-- quick speaker mute (bottom-right) -->
    <button
      v-if="canMute"
      type="button"
      class="absolute bottom-2 right-2 flex h-7 w-7 items-center justify-center rounded-lg backdrop-blur transition"
      :class="
        muted
          ? 'bg-coral/85 text-white hover:bg-coral'
          : 'bg-black/55 text-white/80 hover:bg-black/80 hover:text-white'
      "
      :title="muted ? '解除靜音' : '將對方靜音'"
      :aria-label="muted ? '解除靜音' : '將對方靜音'"
      @click.stop="emit('toggleMute')"
    >
      <MIcon :name="muted ? 'volume_off' : 'volume'" :size="14" />
    </button>
  </div>
</template>
