<script setup lang="ts">
import { ref } from "vue";
import { roomApi, type RoomSessionInfo } from "@/shared/tauri";

const emit = defineEmits<{ entered: [info: RoomSessionInfo] }>();

const mode = ref<"host" | "guest">("host");
const displayName = ref("Host");
const roomName = ref("Private Sync");
const ticket = ref("");
const busy = ref(false);
const error = ref<string | null>(null);

async function submit() {
  error.value = null;
  busy.value = true;
  try {
    const info =
      mode.value === "host"
        ? await roomApi.createRoom(roomName.value.trim(), displayName.value.trim())
        : await roomApi.joinRoom(ticket.value.trim(), displayName.value.trim());
    emit("entered", info);
  } catch (err) {
    error.value = String(err);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="mx-auto flex min-h-screen max-w-md flex-col justify-center px-6">
    <div class="rounded-2xl border border-slate-800 bg-slate-900/80 p-6 shadow-xl">
      <h1 class="text-2xl font-semibold tracking-tight text-white">MeetP2P</h1>
      <p class="mt-1 text-sm text-slate-400">
        Zero-Server P2P 安全協作・免 VPN・即用即焚
      </p>

      <div class="mt-5 grid grid-cols-2 gap-2 rounded-lg bg-slate-950 p-1">
        <button
          type="button"
          class="rounded-md py-2 text-sm font-medium transition"
          :class="mode === 'host' ? 'bg-indigo-600 text-white' : 'text-slate-400 hover:text-white'"
          @click="mode = 'host'"
        >
          建立房間 (Master)
        </button>
        <button
          type="button"
          class="rounded-md py-2 text-sm font-medium transition"
          :class="mode === 'guest' ? 'bg-indigo-600 text-white' : 'text-slate-400 hover:text-white'"
          @click="mode = 'guest'"
        >
          加入房間 (Guest)
        </button>
      </div>

      <form class="mt-5 space-y-4" @submit.prevent="submit">
        <div>
          <label class="block text-xs font-medium text-slate-300">顯示名稱</label>
          <input
            v-model="displayName"
            required
            class="mt-1 w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white focus:border-indigo-500 focus:outline-none"
          />
        </div>

        <div v-if="mode === 'host'">
          <label class="block text-xs font-medium text-slate-300">房間名稱</label>
          <input
            v-model="roomName"
            required
            class="mt-1 w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white focus:border-indigo-500 focus:outline-none"
          />
        </div>

        <div v-else>
          <label class="block text-xs font-medium text-slate-300">房間邀請碼 (Ticket)</label>
          <textarea
            v-model="ticket"
            required
            rows="3"
            placeholder="mp2p_..."
            class="mt-1 w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 font-mono text-xs text-white focus:border-indigo-500 focus:outline-none"
          />
        </div>

        <p v-if="error" class="rounded-lg bg-rose-950/60 p-2 text-xs text-rose-300">
          {{ error }}
        </p>

        <button
          type="submit"
          :disabled="busy"
          class="w-full rounded-lg bg-indigo-600 py-2.5 text-sm font-medium text-white hover:bg-indigo-500 disabled:opacity-50"
        >
          {{ busy ? "連線中..." : mode === "host" ? "啟動 Room Master" : "打洞加入房間" }}
        </button>
      </form>
    </div>
  </div>
</template>
