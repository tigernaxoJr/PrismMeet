<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import type { UnlistenFn } from "@tauri-apps/api/event";
import ResourcePanel from "@/features/resources/ResourcePanel.vue";
import { useWebRtcMesh, type QualityTier } from "@/features/room/useWebRtcMesh";
import {
  roomApi,
  type PeerSummary,
  type ResourceDescriptor,
  type RoomSessionInfo,
} from "@/shared/tauri";

const props = defineProps<{ session: RoomSessionInfo }>();
const emit = defineEmits<{
  left: [];
  sessionUpdated: [session: RoomSessionInfo];
}>();

type ChatItem =
  | { kind: "text"; id: string; from: string; text: string }
  | { kind: "system"; text: string }
  | { kind: "file"; id: string; from: string; filename: string; sizeBytes: number };

interface TransferState {
  transferred: number;
  total: number;
  done: boolean;
  savedPath: string | null;
  error: string | null;
}

const peers = ref<PeerSummary[]>([]);
const resources = ref<ResourceDescriptor[]>([]);
const messages = ref<ChatItem[]>([]);
const transfers = ref<Record<string, TransferState>>({});
const lastResourceResult = ref<{ request_id: string; ok: boolean; data: unknown; error: string | null } | null>(null);
const chatInput = ref("");
const fileError = ref<string | null>(null);
const activeTab = ref<"media" | "resources">("media");
const copied = ref(false);
const ticketChanged = ref(false);
const hostChangeNotice = ref<string | null>(null);

const rtc = useWebRtcMesh();
let unlisten: UnlistenFn | null = null;

const isHost = computed(() => props.session.role === "host");
const otherAdmittedPeerIds = computed(() =>
  peers.value
    .filter((p) => p.status === "admitted" && p.peer_id !== props.session.peer_id)
    .map((p) => p.peer_id),
);

const remoteVideoEntries = computed(() =>
  Object.entries(rtc.remoteStreams.value).filter(([, s]) => s.getVideoTracks().length > 0),
);
const remoteAudioOnlyEntries = computed(() =>
  Object.entries(rtc.remoteStreams.value).filter(
    ([, s]) => s.getVideoTracks().length === 0 && s.getAudioTracks().length > 0,
  ),
);

function peerName(peerId: string) {
  return peers.value.find((p) => p.peer_id === peerId)?.display_name ?? peerId.slice(0, 8);
}

function qualityLabel(tier?: QualityTier) {
  if (tier === "low") return "省頻寬保語音";
  if (tier === "medium") return "中畫質";
  return "高畫質";
}

watch(
  otherAdmittedPeerIds,
  (ids) => {
    void rtc.syncPeers(ids);
  },
  { deep: true },
);

onMounted(async () => {
  unlisten = await roomApi.onRoomEvent((ev) => {
    switch (ev.event) {
      case "peers_updated":
        peers.value = ev.peers;
        break;
      case "chat_received":
        if (!ev.msg_id || !messages.value.some((m) => m.kind === "text" && m.id === ev.msg_id)) {
          messages.value.push({ kind: "text", id: ev.msg_id, from: ev.display_name, text: ev.text });
        }
        break;
      case "file_announced":
        if (!messages.value.some((m) => m.kind === "file" && m.id === ev.file_id)) {
          messages.value.push({
            kind: "file",
            id: ev.file_id,
            from: ev.display_name,
            filename: ev.filename,
            sizeBytes: ev.size_bytes,
          });
        }
        break;
      case "file_transfer_progress":
        transfers.value = {
          ...transfers.value,
          [ev.file_id]: {
            transferred: ev.transferred_bytes,
            total: ev.total_bytes,
            done: ev.done,
            savedPath: ev.saved_path,
            error: ev.error,
          },
        };
        break;
      case "rtc_signal_received":
        void rtc.handleSignal(ev.from_peer_id, ev.payload);
        break;
      case "resources_updated":
        resources.value = ev.resources;
        break;
      case "resource_result_received":
        lastResourceResult.value = ev;
        break;
      case "host_changed": {
        ticketChanged.value = true;
        emit("sessionUpdated", {
          ...props.session,
          role: ev.is_self_host ? "host" : "guest",
          ticket: ev.new_ticket,
        });
        const notice = ev.is_self_host
          ? "原房主已離開，您已自動接任新房主。舊邀請碼已失效，請改用新的邀請碼邀請成員。"
          : `房主已變更為「${ev.new_host_display_name}」，會議已自動接續。原邀請碼已失效，如需邀請新人請向新房主取得新邀請碼。`;
        hostChangeNotice.value = notice;
        messages.value.push({ kind: "system", text: notice });
        break;
      }
      case "revoked":
        rtc.closeAll();
        emit("left");
        break;
    }
  });
});

onUnmounted(() => {
  unlisten?.();
  rtc.closeAll();
});

async function copyTicket() {
  if (!props.session.ticket) return;
  await navigator.clipboard.writeText(props.session.ticket);
  copied.value = true;
  setTimeout(() => (copied.value = false), 1500);
}

async function sendChat() {
  const text = chatInput.value.trim();
  if (!text) return;
  chatInput.value = "";
  await roomApi.sendChat(text);
}

async function pickAndShareFile() {
  fileError.value = null;
  try {
    await roomApi.pickAndShareFile();
  } catch (err) {
    fileError.value = String(err);
  }
}

async function downloadFile(item: Extract<ChatItem, { kind: "file" }>) {
  fileError.value = null;
  try {
    await roomApi.downloadFile(item.id, item.filename, item.sizeBytes);
  } catch (err) {
    fileError.value = String(err);
  }
}

function formatBytes(n: number) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

async function toggleMic() {
  fileError.value = null;
  try {
    await rtc.toggleMic(otherAdmittedPeerIds.value);
  } catch (err) {
    fileError.value = `麥克風開啟失敗：${String(err)}`;
  }
}

async function toggleScreenShare() {
  if (rtc.localStream.value) {
    await rtc.stopScreenShare();
    return;
  }
  activeTab.value = "media";
  await rtc.publishScreenShare(otherAdmittedPeerIds.value);
}

async function leave() {
  rtc.closeAll();
  await roomApi.leaveRoom();
  emit("left");
}
</script>

<template>
  <div class="flex h-screen flex-col">
    <!-- Top Bar -->
    <header class="flex items-center justify-between border-b border-slate-800 bg-slate-900 px-4 py-3">
      <div class="flex items-center gap-3">
        <span class="font-semibold text-white">{{ session.room_name }}</span>
        <span class="rounded bg-indigo-500/20 px-2 py-0.5 text-xs text-indigo-300">
          {{ isHost ? "Room Master" : "Guest" }}
        </span>
      </div>

      <div class="flex items-center gap-2">
        <button
          v-if="session.ticket"
          type="button"
          class="rounded-lg border px-3 py-1.5 text-xs hover:bg-slate-800"
          :class="
            ticketChanged
              ? 'border-amber-500/70 bg-amber-500/10 text-amber-200'
              : 'border-slate-700 text-slate-200'
          "
          @click="copyTicket"
        >
          {{ copied ? "已複製邀請碼" : ticketChanged ? "複製新邀請碼" : "複製邀請碼" }}
        </button>
        <button
          type="button"
          class="rounded-lg px-3 py-1.5 text-xs font-medium text-white"
          :class="rtc.isMicEnabled.value ? 'bg-sky-600 hover:bg-sky-500' : 'border border-slate-700 bg-slate-800 hover:bg-slate-700'"
          @click="toggleMic"
        >
          {{ rtc.isMicEnabled.value ? "關閉麥克風" : "開啟麥克風" }}
        </button>
        <button
          type="button"
          class="rounded-lg px-3 py-1.5 text-xs font-medium text-white"
          :class="rtc.localStream.value ? 'bg-amber-600 hover:bg-amber-500' : 'bg-emerald-600 hover:bg-emerald-500'"
          @click="toggleScreenShare"
        >
          {{ rtc.localStream.value ? "停止分享" : "分享螢幕" }}
        </button>
        <button
          type="button"
          class="rounded-lg bg-rose-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-rose-500"
          @click="leave"
        >
          離開
        </button>
      </div>
    </header>

    <!-- Host Failover / Ticket Changed Notice -->
    <div
      v-if="hostChangeNotice"
      class="flex items-center justify-between gap-3 border-b border-amber-500/40 bg-amber-500/15 px-4 py-2 text-xs text-amber-200"
    >
      <span>{{ hostChangeNotice }}</span>
      <div class="flex shrink-0 items-center gap-2">
        <button
          v-if="session.ticket"
          type="button"
          class="rounded bg-amber-500 px-2.5 py-1 text-[11px] font-medium text-slate-950 hover:bg-amber-400"
          @click="copyTicket"
        >
          {{ copied ? "已複製" : "複製新邀請碼" }}
        </button>
        <button
          type="button"
          class="rounded border border-amber-400/50 px-2 py-1 text-[11px] text-amber-100 hover:bg-amber-500/20"
          @click="hostChangeNotice = null"
        >
          知道了
        </button>
      </div>
    </div>

    <!-- Main 3-Column Layout -->
    <div class="grid flex-1 grid-cols-12 overflow-hidden">
      <!-- Left: Participants -->
      <aside class="col-span-3 border-r border-slate-800 bg-slate-900/50 p-3 overflow-y-auto">
        <h2 class="text-xs font-semibold uppercase tracking-wider text-slate-400">
          參與者 ({{ peers.length }})
        </h2>
        <ul class="mt-3 space-y-2">
          <li
            v-for="p in peers"
            :key="p.peer_id"
            class="rounded-lg border border-slate-800 bg-slate-950/70 p-2.5 text-xs"
          >
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-white">{{ p.display_name }}</span>
              <div class="flex items-center gap-1.5">
                <span
                  v-if="rtc.peerQuality.value[p.peer_id]"
                  class="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-300"
                >
                  {{ qualityLabel(rtc.peerQuality.value[p.peer_id]) }}
                </span>
                <span class="text-[10px] text-slate-400">{{ p.status }}</span>
              </div>
            </div>
            <div v-if="isHost && p.role === 'guest'" class="mt-2 flex gap-1.5">
              <button
                v-if="p.status === 'waiting_approval'"
                type="button"
                class="rounded bg-emerald-600 px-2 py-1 text-[11px] text-white"
                @click="roomApi.admitPeer(p.peer_id)"
              >
                核准
              </button>
              <button
                type="button"
                class="rounded bg-rose-600/80 px-2 py-1 text-[11px] text-white"
                @click="roomApi.revokePeer(p.peer_id)"
              >
                撤銷
              </button>
            </div>
          </li>
        </ul>
      </aside>

      <!-- Center: Media / Authorized Resources -->
      <section class="col-span-6 flex flex-col overflow-hidden p-4">
        <div class="mb-3 flex gap-2">
          <button
            type="button"
            class="rounded-lg px-3 py-1.5 text-xs font-medium"
            :class="activeTab === 'media' ? 'bg-indigo-600 text-white' : 'bg-slate-800 text-slate-300'"
            @click="activeTab = 'media'"
          >
            影音與螢幕分享
          </button>
          <button
            type="button"
            class="rounded-lg px-3 py-1.5 text-xs font-medium"
            :class="activeTab === 'resources' ? 'bg-indigo-600 text-white' : 'bg-slate-800 text-slate-300'"
            @click="activeTab = 'resources'"
          >
            企業授權資源 ({{ resources.length }})
          </button>
        </div>

        <div v-if="activeTab === 'media'" class="grid flex-1 grid-cols-1 gap-3 overflow-y-auto">
          <div
            v-if="!rtc.localStream.value && remoteVideoEntries.length === 0"
            class="flex h-full items-center justify-center rounded-xl border border-dashed border-slate-800 text-sm text-slate-500"
          >
            尚未有螢幕或視訊串流（誰分享螢幕即由誰直傳，頻寬不足自動降畫質保語音）
          </div>
          <div v-if="rtc.localStream.value" class="relative overflow-hidden rounded-xl bg-black">
            <span class="absolute left-2 top-2 z-10 rounded bg-slate-900/80 px-2 py-0.5 text-[11px] text-emerald-300">
              我的螢幕分享（預覽）
            </span>
            <video
              autoplay
              playsinline
              muted
              class="w-full"
              :srcObject="rtc.localStream.value"
            />
          </div>
          <div
            v-for="[pid, stream] in remoteVideoEntries"
            :key="pid"
            class="relative overflow-hidden rounded-xl bg-black"
          >
            <span class="absolute left-2 top-2 z-10 rounded bg-slate-900/80 px-2 py-0.5 text-[11px] text-indigo-300">
              {{ peerName(pid) }}
            </span>
            <span
              v-if="rtc.peerQuality.value[pid]"
              class="absolute right-2 top-2 z-10 rounded bg-slate-900/80 px-2 py-0.5 text-[10px] text-slate-300"
            >
              {{ qualityLabel(rtc.peerQuality.value[pid]) }}
            </span>
            <video
              autoplay
              playsinline
              class="w-full"
              :srcObject="stream"
            />
          </div>
          <!-- Hidden audio elements for peers sharing microphone without screen video -->
          <audio
            v-for="[pid, stream] in remoteAudioOnlyEntries"
            :key="`audio-${pid}`"
            autoplay
            :srcObject="stream"
          />
        </div>

        <ResourcePanel
          v-else
          class="flex-1 overflow-y-auto"
          :session="session"
          :peers="peers"
          :granted-resources="resources"
          :last-result="lastResourceResult"
        />
      </section>

      <!-- Right: Chat & File Transfer -->
      <aside class="col-span-3 flex flex-col border-l border-slate-800 bg-slate-900/50 p-3">
        <h2 class="text-xs font-semibold uppercase tracking-wider text-slate-400">會議聊天 / 傳檔</h2>
        <div class="mt-2 flex-1 space-y-2 overflow-y-auto text-xs">
          <div v-for="(m, i) in messages" :key="i" class="rounded-lg bg-slate-950/70 p-2">
            <template v-if="m.kind === 'text'">
              <span class="font-semibold text-indigo-300">{{ m.from }}:</span>
              <span class="ml-1 text-slate-200">{{ m.text }}</span>
            </template>
            <template v-else-if="m.kind === 'system'">
              <span class="text-amber-300">{{ m.text }}</span>
            </template>
            <template v-else>
              <div class="flex items-center justify-between gap-2">
                <div class="min-w-0">
                  <div class="font-semibold text-indigo-300">{{ m.from }} 分享檔案</div>
                  <div class="truncate text-slate-200">{{ m.filename }}</div>
                  <div class="text-[10px] text-slate-400">{{ formatBytes(m.sizeBytes) }}</div>
                </div>
                <button
                  type="button"
                  class="shrink-0 rounded bg-emerald-600 px-2 py-1 text-[11px] text-white hover:bg-emerald-500"
                  @click="downloadFile(m)"
                >
                  下載
                </button>
              </div>
              <div v-if="transfers[m.id]" class="mt-1.5 text-[10px]">
                <div v-if="transfers[m.id].error" class="text-rose-400">
                  {{ transfers[m.id].error }}
                </div>
                <div v-else-if="transfers[m.id].done" class="text-emerald-400">
                  已完成：{{ transfers[m.id].savedPath }}
                </div>
                <div v-else class="text-indigo-300">
                  傳輸中 {{ formatBytes(transfers[m.id].transferred) }} / {{ formatBytes(transfers[m.id].total) }}
                </div>
              </div>
            </template>
          </div>
        </div>
        <p v-if="fileError" class="mt-1 text-[11px] text-rose-400">{{ fileError }}</p>
        <form class="mt-2 flex gap-1.5" @submit.prevent="sendChat">
          <button
            type="button"
            class="rounded-lg border border-slate-700 px-2.5 py-1.5 text-xs text-slate-300 hover:bg-slate-800"
            title="選擇本機任意大小檔案分享（按需串流傳輸）"
            @click="pickAndShareFile"
          >
            傳檔
          </button>
          <input
            v-model="chatInput"
            placeholder="輸入訊息..."
            class="min-w-0 flex-1 rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-white focus:border-indigo-500 focus:outline-none"
          />
          <button type="submit" class="rounded-lg bg-indigo-600 px-3 py-1.5 text-xs text-white">
            送出
          </button>
        </form>
      </aside>
    </div>
  </div>
</template>
