<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import MIcon from "@/shared/MIcon.vue";
import { nativeShareApi, type NativeSource } from "@/shared/tauri";

const emit = defineEmits<{
  pick: [source: NativeSource, label: string];
  cancel: [];
  /** Listing sources failed (permission, OS error): let the parent offer the fallback. */
  failed: [reason: string];
}>();

const sources = ref<NativeSource[] | null>(null);
const tab = ref<"screen" | "window">("screen");

onMounted(async () => {
  try {
    sources.value = await nativeShareApi.sources();
  } catch (err) {
    emit("failed", String(err));
  }
});

const screens = computed(() => (sources.value ?? []).filter((s) => s.kind === "screen"));
const windows = computed(() => (sources.value ?? []).filter((s) => s.kind === "window"));
const shown = computed(() => (tab.value === "screen" ? screens.value : windows.value));

function label(s: NativeSource) {
  if (s.kind === "window") return s.title || "未命名視窗";
  const i = screens.value.indexOf(s);
  return s.title || `螢幕 ${i + 1}`;
}
</script>

<template>
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4" @click.self="emit('cancel')">
    <div
      class="flex max-h-[80vh] w-[min(700px,100%)] flex-col overflow-hidden rounded-2xl bg-white text-sm text-[#202124] shadow-2xl"
      role="dialog"
      aria-modal="true"
      aria-labelledby="native-picker-title"
    >
      <div class="px-6 pb-2 pt-5">
        <h2 id="native-picker-title" class="text-lg">選擇要分享的內容</h2>
        <p class="mt-1 text-xs text-[#5f6368]">原生擷取：畫面直接由作業系統擷取並傳送，不經過網頁層。</p>
      </div>

      <div class="flex gap-1 border-b border-[#e8eaed] px-4" role="tablist">
        <button
          v-for="t in [
            { key: 'screen', text: '整個螢幕' },
            { key: 'window', text: '視窗' },
          ] as const"
          :key="t.key"
          type="button"
          role="tab"
          :aria-selected="tab === t.key"
          class="border-b-2 px-3 py-2.5 font-medium"
          :class="tab === t.key ? 'border-[#1a73e8] text-[#1a73e8]' : 'border-transparent text-[#5f6368] hover:text-[#202124]'"
          @click="tab = t.key"
        >
          {{ t.text }}
        </button>
      </div>

      <div class="min-h-[200px] flex-1 overflow-y-auto">
        <p v-if="sources === null" class="px-6 py-6 text-[#5f6368]">正在讀取可分享的來源…</p>
        <p v-else-if="shown.length === 0" class="px-6 py-6 text-[#5f6368]">
          {{ tab === "screen" ? "找不到可分享的螢幕。" : "找不到可分享的視窗。" }}
        </p>
        <div v-else class="grid grid-cols-2 gap-3 px-6 py-4 sm:grid-cols-3">
          <button
            v-for="s in shown"
            :key="`${s.kind}-${s.id}`"
            type="button"
            class="group flex flex-col rounded-xl border border-[#e8eaed] p-2 text-left transition hover:border-[#1a73e8] hover:bg-[#f1f3f4]"
            @click="emit('pick', s, label(s))"
          >
            <div class="flex aspect-video w-full items-center justify-center overflow-hidden rounded-lg border border-[#dadce0] bg-[#f8f9fa]">
              <img v-if="s.thumbnail" :src="s.thumbnail" :alt="label(s)" class="h-full w-full object-contain" />
              <MIcon v-else :name="s.kind === 'screen' ? 'present' : 'apps'" :size="28" class="text-[#5f6368]" />
            </div>
            <span class="mt-2 w-full truncate text-xs font-medium text-[#202124]" :title="label(s)">{{ label(s) }}</span>
          </button>
        </div>
      </div>

      <div class="flex justify-end border-t border-[#e8eaed] px-4 py-3">
        <button
          type="button"
          class="rounded-full px-4 py-2 font-medium text-[#1a73e8] hover:bg-[#1a73e8]/10"
          @click="emit('cancel')"
        >
          取消
        </button>
      </div>
    </div>
  </div>
</template>
