<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import {
  resourceApi,
  type PeerSummary,
  type ResourceDescriptor,
  type RoomSessionInfo,
} from "@/shared/tauri";

const props = defineProps<{
  session: RoomSessionInfo;
  peers: PeerSummary[];
  grantedResources: ResourceDescriptor[];
  lastResult: { request_id: string; ok: boolean; data: unknown; error: string | null } | null;
}>();

const isHost = computed(() => props.session.role === "host");
const admittedGuests = computed(() =>
  props.peers.filter((p) => p.role === "guest" && p.status === "admitted"),
);

// Host state: register & grant local internal resources
const hostResources = ref<ResourceDescriptor[]>([]);
const resName = ref("內部技術 RAG");
const endpointUrl = ref("http://127.0.0.1:8000/v1/chat/completions");
const model = ref("local-llm");

// Guest state: invoke granted resource
const promptInput = ref("");

onMounted(async () => {
  if (isHost.value) {
    hostResources.value = await resourceApi.list();
  }
});

async function registerAi() {
  const id = `ai-${Date.now()}`;
  hostResources.value = await resourceApi.register({
    kind: "private_ai",
    resource_id: id,
    name: resName.value.trim(),
    endpoint_url: endpointUrl.value.trim(),
    model: model.value.trim(),
  });
}

async function invokeAi(resourceId: string) {
  const prompt = promptInput.value.trim();
  if (!prompt) return;
  await resourceApi.invoke(`req-${Date.now()}`, resourceId, "chat", { prompt });
  promptInput.value = "";
}
</script>

<template>
  <div class="space-y-4">
    <!-- Host Resource Registration & Grants -->
    <template v-if="isHost">
      <div class="rounded-xl border border-slate-800 bg-slate-900/70 p-4">
        <h3 class="text-sm font-semibold text-white">註冊內網私有 AI（僅房主可見設定）</h3>
        <form class="mt-3 grid grid-cols-1 gap-2 text-xs" @submit.prevent="registerAi">
          <input
            v-model="resName"
            placeholder="資源名稱"
            class="rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-white"
          />
          <input
            v-model="endpointUrl"
            placeholder="內部 OpenAI-Compatible Endpoint URL"
            class="rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 font-mono text-white"
          />
          <input
            v-model="model"
            placeholder="Model 名稱"
            class="rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 font-mono text-white"
          />
          <button
            type="submit"
            class="mt-1 rounded-lg bg-indigo-600 py-1.5 font-medium text-white hover:bg-indigo-500"
          >
            新增資源至白名單
          </button>
        </form>
      </div>

      <div class="space-y-2">
        <div
          v-for="r in hostResources"
          :key="r.resource_id"
          class="rounded-xl border border-slate-800 bg-slate-900/70 p-3 text-xs"
        >
          <div class="font-medium text-white">{{ r.name }} ({{ r.kind }})</div>
          <div v-if="admittedGuests.length === 0" class="mt-1 text-slate-500">
            尚無已核准訪客可授權
          </div>
          <div v-else class="mt-2 flex flex-wrap gap-2">
            <div v-for="g in admittedGuests" :key="g.peer_id" class="flex items-center gap-1">
              <span class="text-slate-300">{{ g.display_name }}:</span>
              <button
                type="button"
                class="rounded bg-emerald-600 px-2 py-0.5 text-[11px] text-white"
                @click="resourceApi.grant(g.peer_id, r.resource_id)"
              >
                授權
              </button>
              <button
                type="button"
                class="rounded bg-rose-600 px-2 py-0.5 text-[11px] text-white"
                @click="resourceApi.revoke(g.peer_id, r.resource_id)"
              >
                撤銷
              </button>
            </div>
          </div>
        </div>
      </div>
    </template>

    <!-- Guest Authorized Resources View -->
    <template v-else>
      <div
        v-if="grantedResources.length === 0"
        class="rounded-xl border border-dashed border-slate-800 p-6 text-center text-sm text-slate-500"
      >
        尚未獲得房主授權任何企業資源
      </div>

      <div
        v-for="r in grantedResources"
        :key="r.resource_id"
        class="relative overflow-hidden rounded-xl border border-slate-800 bg-slate-900/70 p-4 text-xs"
      >
        <div
          class="pointer-events-none absolute inset-0 flex items-center justify-center opacity-10 select-none text-lg font-bold -rotate-12"
        >
          {{ session.display_name }} · {{ session.peer_id.slice(0, 8) }}
        </div>

        <div class="font-semibold text-white">{{ r.name }}</div>
        <form v-if="r.kind === 'private_ai'" class="mt-3 flex gap-2" @submit.prevent="invokeAi(r.resource_id)">
          <input
            v-model="promptInput"
            placeholder="向企業私有 AI 提問..."
            class="flex-1 rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-white"
          />
          <button type="submit" class="rounded bg-indigo-600 px-3 py-1.5 text-white">查詢</button>
        </form>
      </div>

      <pre
        v-if="lastResult"
        class="rounded-xl border border-slate-800 bg-slate-950 p-3 font-mono text-xs text-slate-300 overflow-x-auto"
      >{{ JSON.stringify(lastResult, null, 2) }}</pre>
    </template>
  </div>
</template>
