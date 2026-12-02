<script setup lang="ts">
import { computed } from "vue";
import MIcon from "@/shared/MIcon.vue";
import type { MIconName } from "@/shared/icons";
import type { ScreenCaptureMode } from "@/features/room/screenCapturePref";
import type { NativeShareSupport } from "@/shared/tauri";

const props = defineProps<{
  kind: "audio" | "video";
  audioInputs: MediaDeviceInfo[];
  audioOutputs: MediaDeviceInfo[];
  videoInputs: MediaDeviceInfo[];
  selected: { mic: string; camera: string; speaker: string };
  micOn: boolean;
  micLevel: number;
  /** Screen-capture method (shown in the video menu). */
  captureMode: ScreenCaptureMode;
  nativeSupport: NativeShareSupport | null;
  presenting: boolean;
}>();

const emit = defineEmits<{
  select: [kind: "mic" | "camera" | "speaker", deviceId: string];
  captureMode: [mode: ScreenCaptureMode];
  close: [];
}>();

interface Section {
  key: "mic" | "camera" | "speaker";
  title: string;
  icon: MIconName;
  devices: MediaDeviceInfo[];
  fallback: string;
}

const sections = computed<Section[]>(() =>
  props.kind === "audio"
    ? [
        { key: "mic", title: "麥克風", icon: "mic", devices: props.audioInputs, fallback: "麥克風" },
        { key: "speaker", title: "喇叭", icon: "volume", devices: props.audioOutputs, fallback: "喇叭" },
      ]
    : [{ key: "camera", title: "攝影機", icon: "videocam", devices: props.videoInputs, fallback: "攝影機" }],
);

/** "" means "system default"; treat the browser's "default" entry as the same thing. */
function isSelected(key: Section["key"], d: MediaDeviceInfo, list: MediaDeviceInfo[]) {
  const sel = props.selected[key];
  if (sel) return sel === d.deviceId;
  return d.deviceId === "default" || (!list.some((x) => x.deviceId === "default") && list[0] === d);
}

function label(d: MediaDeviceInfo, i: number, fallback: string) {
  return d.label || `${fallback} ${i + 1}`;
}

const captureOptions = computed(() => [
  {
    mode: "system" as const,
    title: "系統預設",
    detail: "使用內建瀏覽器元件的分享功能（getDisplayMedia）。",
  },
  {
    mode: "native" as const,
    title: "原生擷取",
    detail: props.nativeSupport
      ? props.nativeSupport.supported
        ? "由作業系統直接擷取並以原生 WebRTC 傳送，畫面不經過網頁層。"
        : (props.nativeSupport.reason ?? "此作業系統尚未支援")
      : "正在檢查是否支援…",
  },
]);

const SEGMENTS = 14;
const litSegments = computed(() => Math.round(Math.min(1, props.micLevel * 1.3) * SEGMENTS));
</script>

<template>
  <div class="fixed inset-0 z-40" @click="emit('close')" />
  <div
    class="absolute bottom-[88px] left-1/2 z-50 w-[min(380px,calc(100vw-2rem))] -translate-x-1/2 overflow-hidden rounded-2xl bg-white py-2 text-sm text-[#202124] shadow-2xl"
    role="menu"
  >
    <template v-for="(s, si) in sections" :key="s.key">
      <hr v-if="si > 0" class="my-2 border-[#e8eaed]" />
      <div class="flex items-center gap-2 px-4 pb-1 pt-2 text-xs font-medium uppercase tracking-wide text-[#5f6368]">
        <MIcon :name="s.icon" :size="16" />
        {{ s.title }}
      </div>

      <p v-if="s.devices.length === 0" class="px-4 py-2 text-[#5f6368]">找不到可用的{{ s.title }}</p>
      <p
        v-else-if="s.devices.every((d) => !d.label)"
        class="px-4 pb-1 text-xs text-[#5f6368]"
      >
        開啟一次{{ s.key === "camera" ? "攝影機" : "麥克風" }}並允許存取後，就會顯示裝置名稱。
      </p>

      <button
        v-for="(d, i) in s.devices"
        :key="d.deviceId || i"
        type="button"
        role="menuitemradio"
        :aria-checked="isSelected(s.key, d, s.devices)"
        class="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-[#f1f3f4]"
        @click="emit('select', s.key, d.deviceId === 'default' ? '' : d.deviceId)"
      >
        <span class="w-5 text-[#1a73e8]">
          <MIcon v-if="isSelected(s.key, d, s.devices)" name="check" :size="20" />
        </span>
        <span class="min-w-0 flex-1 truncate" :title="label(d, i, s.fallback)">{{ label(d, i, s.fallback) }}</span>
      </button>

      <!-- Mic level meter -->
      <div v-if="s.key === 'mic'" class="px-4 pb-1 pt-2">
        <div v-if="micOn" class="flex items-center gap-3">
          <MIcon name="mic" :size="18" class="text-[#5f6368]" />
          <div class="flex flex-1 gap-[3px]" :aria-label="`輸入音量 ${Math.round(micLevel * 100)}%`">
            <span
              v-for="n in SEGMENTS"
              :key="n"
              class="h-2 flex-1 rounded-full transition-colors duration-75"
              :class="n <= litSegments ? 'bg-[#1a73e8]' : 'bg-[#e8eaed]'"
            />
          </div>
        </div>
        <p v-else class="flex items-center gap-2 text-xs text-[#5f6368]">
          <MIcon name="mic_off" :size="16" />
          開啟麥克風後即可測試輸入音量
        </p>
      </div>
    </template>

    <template v-if="kind === 'video'">
      <hr class="my-2 border-[#e8eaed]" />
      <div class="flex items-center gap-2 px-4 pb-1 pt-2 text-xs font-medium uppercase tracking-wide text-[#5f6368]">
        <MIcon name="present" :size="16" />
        螢幕擷取方式
      </div>
      <button
        v-for="o in captureOptions"
        :key="o.mode"
        type="button"
        role="menuitemradio"
        :aria-checked="captureMode === o.mode"
        class="flex w-full items-start gap-3 px-4 py-2.5 text-left hover:bg-[#f1f3f4]"
        @click="emit('captureMode', o.mode)"
      >
        <span class="mt-0.5 w-5 text-[#1a73e8]">
          <MIcon v-if="captureMode === o.mode" name="check" :size="20" />
        </span>
        <span class="min-w-0 flex-1">
          <span class="block">{{ o.title }}</span>
          <span class="block text-xs text-[#5f6368]">{{ o.detail }}</span>
        </span>
      </button>
      <p v-if="presenting" class="px-4 pb-1 pt-1 text-xs text-[#5f6368]">變更會在下次開始分享時生效。</p>
    </template>
  </div>
</template>
