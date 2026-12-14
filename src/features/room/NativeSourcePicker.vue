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
  <div class="modal-backdrop" @click.self="emit('cancel')">
    <div
      class="flex max-h-[80vh] w-[min(720px,100%)] flex-col overflow-hidden rounded-2xl border border-line-strong bg-ink-900 text-sm text-fg shadow-2xl"
      role="dialog"
      aria-modal="true"
      aria-labelledby="native-picker-title"
    >
      <div class="flex items-start justify-between gap-4 px-6 pb-4 pt-5">
        <div>
          <h2 id="native-picker-title" class="text-lg font-semibold">選擇要分享的內容</h2>
          <p class="mt-1 text-xs text-fg-muted">原生擷取：畫面直接由作業系統擷取並傳送，不經過網頁層。</p>
        </div>
        <div class="seg shrink-0 rounded-lg text-xs font-medium" role="tablist">
          <button
            v-for="t in [
              { key: 'screen', text: '整個螢幕', icon: 'monitor' },
              { key: 'window', text: '視窗', icon: 'window' },
            ] as const"
            :key="t.key"
            type="button"
            role="tab"
            :aria-selected="tab === t.key"
            class="seg-item rounded-md px-3 py-1.5"
            @click="tab = t.key"
          >
            <MIcon :name="t.icon" :size="14" />
            {{ t.text }}
          </button>
        </div>
      </div>

      <div class="min-h-[220px] flex-1 overflow-y-auto border-t border-line">
        <p v-if="sources === null" class="px-6 py-6 text-fg-muted">正在讀取可分享的來源…</p>
        <p v-else-if="shown.length === 0" class="px-6 py-6 text-fg-muted">
          {{ tab === "screen" ? "找不到可分享的螢幕。" : "找不到可分享的視窗。" }}
        </p>
        <div v-else class="grid grid-cols-2 gap-3 p-5 sm:grid-cols-3">
          <button
            v-for="s in shown"
            :key="`${s.kind}-${s.id}`"
            type="button"
            class="group flex flex-col rounded-xl border border-line p-2 text-left transition hover:border-signal/60 hover:bg-white/[0.03]"
            @click="emit('pick', s, label(s))"
          >
            <div class="flex aspect-video w-full items-center justify-center overflow-hidden rounded-lg bg-ink-950">
              <img v-if="s.thumbnail" :src="s.thumbnail" :alt="label(s)" class="h-full w-full object-contain" />
              <MIcon v-else :name="s.kind === 'screen' ? 'monitor' : 'window'" :size="28" class="text-fg-faint" />
            </div>
            <span class="mt-2 w-full truncate text-xs font-medium text-fg-muted group-hover:text-fg" :title="label(s)">
              {{ label(s) }}
            </span>
          </button>
        </div>
      </div>

      <div class="flex justify-end border-t border-line px-4 py-3">
        <button
          type="button"
          class="btn-ghost rounded-lg px-4 py-2 font-medium"
          @click="emit('cancel')"
        >
          取消
        </button>
      </div>
    </div>
  </div>
</template>
