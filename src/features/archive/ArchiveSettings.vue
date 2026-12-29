<script setup lang="ts">
import { computed } from "vue";
import MIcon from "@/shared/MIcon.vue";
import SwitchTrack from "@/shared/SwitchTrack.vue";
import type { ArchiveFile, ArchiveStatus } from "@/shared/tauri";
import { archivePrefs, RATE_CHOICES, SIZE_CHOICES } from "./archivePrefs";

/** Host settings: where this meeting's chat, shared files and recordings are saved. */
const props = defineProps<{ status: ArchiveStatus | null }>();
const emit = defineEmits<{ pick: []; reveal: []; fetch: [fileId: string]; cancel: [fileId: string] }>();

function size(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let n = bytes / 1024;
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(n < 10 ? 1 : 0)} ${units[i]}`;
}

const rateLabel = (mbps: number | null) => (mbps === null ? "不限" : `${mbps} Mbps`);
const sizeLabel = (mb: number | null) => (mb === null ? "不限" : mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`);

const saved = computed(() => {
  const s = props.status;
  if (!s) return "";
  const files = s.shared.filter((f) => f.state === "saved").length;
  const parts = [s.messages && `${s.messages} 則訊息`, files && `${files} 個檔案`].filter(Boolean);
  return parts.length ? `已存 ${parts.join("、")}` : "";
});

/** Files that are moving or need the host: everything but the saved ones. */
const pending = computed(() =>
  (props.status?.shared ?? []).filter((f) => f.state !== "saved" && f.state !== "meeting_ended"),
);

function describe(f: ArchiveFile) {
  switch (f.state) {
    case "copying":
      return props.status?.paused
        ? `已暫停 ${size(f.transferred)} / ${size(f.sizeBytes)}`
        : `下載中 ${size(f.transferred)} / ${size(f.sizeBytes)}`;
    case "queued":
      return `排隊中 · ${size(f.sizeBytes)}`;
    case "too_large":
      return `${size(f.sizeBytes)}，超過大小上限，沒有自動下載`;
    case "cancelled":
      return `${size(f.sizeBytes)}，已取消`;
    case "saving_off":
      return `${size(f.sizeBytes)}，分享時沒有開啟存檔案`;
    case "failed":
      return `下載失敗${f.error ? `：${f.error}` : ""}`;
    default:
      return "";
  }
}

const switches = [
  { key: "chat", title: "儲存聊天紀錄", detail: "chat.md 給人看，chat.jsonl 給程式讀，也記下誰分享了檔案、誰進出" },
  { key: "files", title: "儲存分享的檔案", detail: "一次下載一個，小檔先下；通話品質變差時自動暫停" },
] as const;
</script>

<template>
  <section class="space-y-3 rounded-xl border border-line p-3 text-sm">
    <div class="flex items-center gap-2">
      <MIcon name="folder" :size="16" class="text-signal" />
      <span class="flex-1 font-medium">會議存檔</span>
      <button type="button" class="btn-ghost rounded-md px-2 py-1 text-xs" @click="emit('reveal')">開啟資料夾</button>
    </div>

    <div>
      <p class="caption">存檔位置</p>
      <div class="mt-1.5 flex gap-2">
        <p
          class="field min-w-0 flex-1 truncate rounded-lg px-2 py-1.5 font-mono text-[11px] text-fg-muted"
          :title="status?.root"
        >
          {{ status?.root ?? "…" }}
        </p>
        <button
          type="button"
          class="shrink-0 rounded-lg border border-line-strong px-3 text-xs font-medium transition hover:border-signal/50"
          @click="emit('pick')"
        >
          變更
        </button>
      </div>
      <p class="mt-1.5 text-xs leading-relaxed text-fg-muted">
        每場會議一個資料夾，這場是「{{ status?.folderName ?? "…" }}」，錄音也存在裡面。
        <button
          v-if="archivePrefs.root"
          type="button"
          class="text-signal underline-offset-2 hover:underline"
          @click="archivePrefs.root = null"
        >
          改回預設位置
        </button>
      </p>
    </div>

    <button
      v-for="s in switches"
      :key="s.key"
      type="button"
      role="switch"
      :aria-checked="archivePrefs[s.key]"
      class="flex w-full items-start gap-3 text-left"
      @click="archivePrefs[s.key] = !archivePrefs[s.key]"
    >
      <SwitchTrack :on="archivePrefs[s.key]" class="mt-0.5" />
      <span>
        <span class="block font-medium">{{ s.title }}</span>
        <span class="mt-0.5 block text-xs text-fg-muted">{{ s.detail }}</span>
      </span>
    </button>

    <div v-if="archivePrefs.files" class="grid grid-cols-2 gap-2 pl-12 text-xs">
      <label class="block">
        <span class="text-fg-muted">下載速度上限</span>
        <select v-model="archivePrefs.rateMbps" class="field mt-1 h-8 w-full rounded-lg px-2">
          <option v-for="r in RATE_CHOICES" :key="String(r)" :value="r">{{ rateLabel(r) }}</option>
        </select>
      </label>
      <label class="block">
        <span class="text-fg-muted">自動下載大小上限</span>
        <select v-model="archivePrefs.maxMb" class="field mt-1 h-8 w-full rounded-lg px-2">
          <option v-for="m in SIZE_CHOICES" :key="String(m)" :value="m">{{ sizeLabel(m) }}</option>
        </select>
      </label>
    </div>

    <ul v-if="pending.length" class="space-y-2 border-t border-line pt-2">
      <li v-for="f in pending" :key="f.fileId" class="flex items-center gap-2 text-xs">
        <div class="min-w-0 flex-1">
          <p class="truncate font-medium text-fg" :title="`${f.name}（${f.from} 分享）`">{{ f.name }}</p>
          <p class="truncate text-fg-muted" :class="{ 'text-coral': f.state === 'failed' }" :title="describe(f)">
            {{ describe(f) }}
          </p>
          <div v-if="f.state === 'copying'" class="mt-1 h-1 overflow-hidden rounded-full bg-ink-700">
            <div
              class="h-full rounded-full bg-signal transition-[width]"
              :style="{ width: `${Math.min(100, (f.transferred / Math.max(1, f.sizeBytes)) * 100)}%` }"
            />
          </div>
        </div>
        <button
          v-if="f.state === 'copying' || f.state === 'queued'"
          type="button"
          class="btn-ghost shrink-0 rounded-md px-2 py-1"
          @click="emit('cancel', f.fileId)"
        >
          取消
        </button>
        <button
          v-else
          type="button"
          class="shrink-0 rounded-md border border-line-strong px-2 py-1 font-medium transition hover:border-signal/50"
          @click="emit('fetch', f.fileId)"
        >
          {{ f.state === "failed" ? "重試" : "下載" }}
        </button>
      </li>
    </ul>

    <p v-if="status?.paused && pending.some((f) => f.state === 'copying' || f.state === 'queued')" class="text-xs text-amber">
      通話品質不佳，檔案下載已暫停，恢復後會自動繼續。
    </p>
    <p v-if="status?.problem" class="text-xs text-coral">{{ status.problem }}</p>
    <p v-if="saved" class="border-t border-line pt-2 text-xs text-fg-muted">{{ saved }}</p>
  </section>
</template>
