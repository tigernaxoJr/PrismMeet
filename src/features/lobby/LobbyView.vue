<script setup lang="ts">
import { computed, nextTick, ref } from "vue";
import MIcon from "@/shared/MIcon.vue";
import BrandMark from "@/shared/BrandMark.vue";
import ToggleCard from "@/shared/ToggleCard.vue";
import SpriteArt from "@/shared/SpriteArt.vue";
import PeerAvatar from "@/shared/PeerAvatar.vue";
import { roomApi, type RoomSessionInfo } from "@/shared/tauri";

const emit = defineEmits<{ entered: [info: RoomSessionInfo] }>();

const NAME_KEY = "meetp2p.displayName";

function loadName() {
  try {
    return localStorage.getItem(NAME_KEY) ?? "";
  } catch {
    return "";
  }
}

const displayName = ref(loadName());
const roomName = ref("");
const ticket = ref("");
const busy = ref<null | "host" | "guest">(null);
const error = ref<string | null>(null);
const mode = ref<"join" | "host">("join");
const nameInput = ref<HTMLInputElement | null>(null);
const roomInput = ref<HTMLInputElement | null>(null);
const ticketInput = ref<HTMLTextAreaElement | null>(null);
const autoAdmit = ref(false);

const features = [
  { tag: "P2P", title: "直接連線", text: "影音、訊息與檔案在參與者之間直傳，不經任何雲端伺服器。" },
  { tag: "E2E", title: "端對端加密", text: "只有會議中的人能解密內容；連線本身就是加密通道。" },
  { tag: "RAM", title: "用完即焚", text: "會議結束、所有人離開後，訊息與紀錄一併消失。" },
];

const nameValid = computed(() => displayName.value.trim().length > 0);
const canJoin = computed(() => ticket.value.trim().length > 0 && !busy.value);

function requireName(): boolean {
  if (nameValid.value) return true;
  error.value = "請先輸入你的顯示名稱";
  nameInput.value?.focus();
  return false;
}

async function switchMode(next: "join" | "host") {
  mode.value = next;
  error.value = null;
  await nextTick();
  if (next === "host") {
    if (!roomName.value && nameValid.value) roomName.value = `${displayName.value.trim()} 的會議`;
    roomInput.value?.focus();
  } else {
    ticketInput.value?.focus();
  }
}

async function run(kind: "host" | "guest") {
  error.value = null;
  if (!requireName()) return;
  const name = displayName.value.trim();
  try {
    localStorage.setItem(NAME_KEY, name);
  } catch {
    // Non-persistent storage is fine.
  }
  busy.value = kind;
  try {
    const info =
      kind === "host"
        ? await roomApi.createRoom(roomName.value.trim() || `${name} 的會議`, name, autoAdmit.value)
        : await roomApi.joinRoom(ticket.value.trim(), name);
    emit("entered", info);
  } catch (err) {
    error.value = String(err);
  } finally {
    busy.value = null;
  }
}
</script>

<template>
  <div class="dot-grid relative flex min-h-screen flex-col bg-ink-950 text-fg">
    <!-- soft signal glow behind the prism -->
    <div
      class="pointer-events-none absolute left-[18%] top-[30%] h-[420px] w-[420px] -translate-x-1/2 -translate-y-1/2 rounded-full bg-signal/[0.06] blur-3xl"
    />

    <header class="relative flex h-16 items-center justify-between px-6">
      <div class="flex items-center gap-2.5">
        <BrandMark :size="28" />
        <span class="font-mono text-[15px] font-semibold tracking-tight">prismmeet</span>
      </div>
      <span class="hidden items-center gap-2 font-mono text-xs text-fg-faint sm:flex">
        <span class="h-1.5 w-1.5 rounded-full bg-signal" />
        serverless · v0.1
      </span>
    </header>

    <main
      class="relative mx-auto grid w-full max-w-6xl flex-1 grid-cols-1 items-center gap-12 px-6 py-10 md:grid-cols-[minmax(0,1fr)_380px] xl:grid-cols-[minmax(0,1fr)_420px] xl:gap-20"
    >
      <!-- Left: pitch + prism -->
      <section class="min-w-0">
        <p class="font-mono text-xs uppercase tracking-[0.2em] text-signal">peer-to-peer meetings</p>
        <h1 class="mt-4 text-4xl font-semibold leading-[1.15] tracking-tight xl:text-5xl">
          直接連線。<br />
          <span class="text-fg-muted">中間沒有任何伺服器。</span>
        </h1>

        <div class="mt-10 flex items-center gap-10">
          <!-- Hero art only where there is room beside the console card. -->
          <div class="hidden shrink-0 xl:block"><SpriteArt name="prism" :size="240" /></div>

          <ul class="space-y-5">
            <li v-for="f in features" :key="f.tag" class="flex gap-4">
              <span
                class="mt-0.5 h-fit rounded-md border border-line-strong px-1.5 py-0.5 font-mono text-[10px] font-medium text-signal"
              >
                {{ f.tag }}
              </span>
              <div>
                <div class="text-sm font-medium">{{ f.title }}</div>
                <p class="mt-0.5 text-sm leading-relaxed text-fg-muted">{{ f.text }}</p>
              </div>
            </li>
          </ul>
        </div>
      </section>

      <!-- Right: console card -->
      <section class="w-full rounded-2xl border border-line-strong bg-ink-900/90 p-6 shadow-2xl shadow-black/40 backdrop-blur">
        <label class="block">
          <span class="caption">顯示名稱</span>
          <div
            class="field mt-2 flex items-center gap-3 rounded-xl px-3"
          >
            <PeerAvatar v-if="nameValid" :seed="displayName.trim()" :name="displayName" class="h-7 w-7 rounded-lg text-sm" />
            <span v-else class="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-ink-700 text-sm text-fg-faint">?</span>
            <input
              ref="nameInput"
              v-model="displayName"
              maxlength="40"
              placeholder="其他人會看到的名字"
              class="h-11 min-w-0 flex-1 bg-transparent text-[15px] placeholder:text-fg-faint focus:outline-none"
              @input="error = null"
            />
          </div>
        </label>

        <!-- Segmented mode switch -->
        <div class="seg mt-6 text-sm font-medium" role="tablist">
          <button
            v-for="t in [
              { key: 'join', text: '加入會議', icon: 'enter' },
              { key: 'host', text: '建立會議', icon: 'plus' },
            ] as const"
            :key="t.key"
            type="button"
            role="tab"
            :aria-selected="mode === t.key"
            class="seg-item h-9 gap-2"
            @click="switchMode(t.key)"
          >
            <MIcon :name="t.icon" :size="16" />
            {{ t.text }}
          </button>
        </div>

        <!-- Join -->
        <form v-if="mode === 'join'" class="mt-5" @submit.prevent="run('guest')">
          <label class="block">
            <span class="caption">邀請碼</span>
            <textarea
              ref="ticketInput"
              v-model="ticket"
              rows="3"
              spellcheck="false"
              placeholder="貼上主辦人給你的邀請碼"
              class="field mt-2 w-full resize-none rounded-xl px-3 py-2.5 font-mono text-xs leading-relaxed break-all placeholder:font-sans placeholder:text-sm"
              @input="error = null"
              @keydown.enter.exact.prevent="canJoin && run('guest')"
            />
          </label>
          <button
            type="submit"
            :disabled="!canJoin"
            class="btn-primary mt-4 h-11 w-full rounded-xl disabled:bg-ink-700 disabled:text-fg-faint disabled:opacity-100"
          >
            {{ busy === "guest" ? "連線中…" : "加入" }}
            <MIcon v-if="busy !== 'guest'" name="arrow_right" :size="18" :stroke="2" />
          </button>
        </form>

        <!-- Host -->
        <form v-else class="mt-5" @submit.prevent="run('host')">
          <label class="block">
            <span class="caption">會議名稱</span>
            <input
              ref="roomInput"
              v-model="roomName"
              maxlength="60"
              :placeholder="nameValid ? `${displayName.trim()} 的會議` : '例如：週會'"
              class="field mt-2 h-11 w-full rounded-xl px-3 text-[15px]"
            />
          </label>

          <ToggleCard
            class="mt-4"
            :on="autoAdmit"
            title="自動允許加入"
            detail="持有邀請碼即可直接進入，不需逐一核准"
            @toggle="autoAdmit = !autoAdmit"
          />

          <button
            type="submit"
            :disabled="!!busy"
            class="btn-primary mt-4 h-11 w-full rounded-xl"
          >
            {{ busy === "host" ? "建立中…" : "建立並開始" }}
            <MIcon v-if="busy !== 'host'" name="arrow_right" :size="18" :stroke="2" />
          </button>
          <p class="mt-3 text-xs leading-relaxed text-fg-faint">你會成為主辦人：負責分享邀請碼、核准或移除參與者。</p>
        </form>

        <p
          v-if="error"
          class="mt-4 flex items-start gap-2 rounded-xl border border-coral/30 bg-coral/10 px-3 py-2.5 text-sm text-coral"
        >
          <MIcon name="alert" :size="16" class="mt-0.5" />
          <span class="break-all">{{ error }}</span>
        </p>
      </section>
    </main>

    <footer class="relative flex items-center justify-center gap-2 px-6 pb-6 text-xs text-fg-faint">
      <MIcon name="shield" :size="14" />
      所有連線皆為端對端加密，會議結束後不留下任何紀錄
    </footer>
  </div>
</template>
