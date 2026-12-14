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
  <div class="space-y-4 text-sm text-fg">
    <!-- Host Resource Registration & Grants -->
    <template v-if="isHost">
      <p class="rounded-xl border border-line bg-ink-950 p-3 text-xs leading-relaxed text-fg-muted">
        將內網私有 AI 加入白名單後，可個別授權給已加入的參與者使用。端點設定只有你看得到。
      </p>

      <form class="space-y-3" @submit.prevent="registerAi">
        <label class="block">
          <span class="caption">資源名稱</span>
          <input
            v-model="resName"
            class="mt-1.5 w-full rounded-lg field px-3 py-2"
          />
        </label>
        <label class="block">
          <span class="caption">OpenAI 相容端點 URL</span>
          <input
            v-model="endpointUrl"
            class="mt-1.5 w-full rounded-lg field px-3 py-2 font-mono text-xs"
          />
        </label>
        <label class="block">
          <span class="caption">Model 名稱</span>
          <input
            v-model="model"
            class="mt-1.5 w-full rounded-lg field px-3 py-2 font-mono text-xs"
          />
        </label>
        <button
          type="submit"
          class="btn-primary w-full rounded-lg py-2"
        >
          新增至白名單
        </button>
      </form>

      <div v-if="hostResources.length" class="space-y-2">
        <h3 class="pt-2 caption">已註冊資源</h3>
        <div v-for="r in hostResources" :key="r.resource_id" class="rounded-xl border border-line bg-ink-850 p-3">
          <div class="font-medium">{{ r.name }}</div>
          <div class="font-mono text-[11px] text-fg-faint">{{ r.kind }}</div>
          <div v-if="admittedGuests.length === 0" class="mt-2 text-xs text-fg-muted">尚無已加入的參與者可授權</div>
          <div v-else class="mt-2 divide-y divide-line">
            <div v-for="g in admittedGuests" :key="g.peer_id" class="flex items-center gap-2 py-1.5">
              <span class="min-w-0 flex-1 truncate text-xs">{{ g.display_name }}</span>
              <button
                type="button"
                class="rounded-md px-2.5 py-1 text-xs font-medium text-coral hover:bg-coral/10"
                @click="resourceApi.revoke(g.peer_id, r.resource_id)"
              >
                撤銷
              </button>
              <button
                type="button"
                class="rounded-md bg-signal/15 px-2.5 py-1 text-xs font-medium text-signal hover:bg-signal/25"
                @click="resourceApi.grant(g.peer_id, r.resource_id)"
              >
                授權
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
        class="rounded-xl border border-dashed border-line-strong p-6 text-center text-fg-muted"
      >
        尚未獲得房主授權任何企業資源
      </div>

      <div
        v-for="r in grantedResources"
        :key="r.resource_id"
        class="relative overflow-hidden rounded-xl border border-line bg-ink-850 p-4"
      >
        <div
          class="pointer-events-none absolute inset-0 flex -rotate-12 select-none items-center justify-center font-mono text-lg font-bold text-fg opacity-[0.05]"
        >
          {{ session.display_name }} · {{ session.peer_id.slice(0, 8) }}
        </div>

        <div class="font-medium">{{ r.name }}</div>
        <form
          v-if="r.kind === 'private_ai'"
          class="mt-3 flex items-center gap-1 field rounded-lg py-1 pl-3 pr-1"
          @submit.prevent="invokeAi(r.resource_id)"
        >
          <input
            v-model="promptInput"
            placeholder="向企業私有 AI 提問..."
            class="min-w-0 flex-1 bg-transparent py-1.5 text-sm focus:outline-none"
          />
          <button
            type="submit"
            class="btn-primary rounded-md px-3 py-1.5 text-xs"
          >
            查詢
          </button>
        </form>
      </div>

      <pre
        v-if="lastResult"
        class="overflow-x-auto rounded-xl border border-line bg-ink-950 p-3 font-mono text-xs text-fg-muted"
      >{{ JSON.stringify(lastResult, null, 2) }}</pre>
    </template>
  </div>
</template>
