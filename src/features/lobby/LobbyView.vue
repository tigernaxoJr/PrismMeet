<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import MIcon from "@/shared/MIcon.vue";
import { avatarColor, initials } from "@/shared/avatar";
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
const showNewMeeting = ref(false);
const nameInput = ref<HTMLInputElement | null>(null);
const roomInput = ref<HTMLInputElement | null>(null);
const now = ref(new Date());
const slide = ref(0);
const autoAdmit = ref(false);

const slides = [
  { title: "取得可分享的邀請碼", text: "建立會議後複製邀請碼，傳給想邀請的人即可加入。" },
  { title: "免伺服器、點對點加密", text: "影音、訊息與檔案直接在參與者之間傳送，不經過任何雲端。" },
  { title: "房主核准才能加入", text: "新成員需要經過你的同意，也能隨時將人移出會議。" },
];

let timers: ReturnType<typeof setInterval>[] = [];
onMounted(() => {
  timers = [
    setInterval(() => (now.value = new Date()), 10_000),
    setInterval(() => (slide.value = (slide.value + 1) % slides.length), 6_000),
  ];
});
onUnmounted(() => timers.forEach(clearInterval));

const clockText = computed(() => {
  const time = new Intl.DateTimeFormat("zh-TW", { hour: "numeric", minute: "2-digit" }).format(now.value);
  const date = new Intl.DateTimeFormat("zh-TW", { month: "long", day: "numeric", weekday: "short" }).format(now.value);
  return `${time} • ${date}`;
});

const nameValid = computed(() => displayName.value.trim().length > 0);
const canJoin = computed(() => ticket.value.trim().length > 0 && !busy.value);

function requireName(): boolean {
  if (nameValid.value) return true;
  error.value = "請先輸入你的顯示名稱";
  nameInput.value?.focus();
  return false;
}

async function openNewMeeting() {
  error.value = null;
  if (!requireName()) return;
  if (!roomName.value) roomName.value = `${displayName.value.trim()} 的會議`;
  showNewMeeting.value = true;
  await nextTick();
  roomInput.value?.select();
}

async function run(mode: "host" | "guest") {
  error.value = null;
  if (!requireName()) return;
  const name = displayName.value.trim();
  try {
    localStorage.setItem(NAME_KEY, name);
  } catch {
    // Non-persistent storage is fine.
  }
  busy.value = mode;
  try {
    const info =
      mode === "host"
        ? await roomApi.createRoom(roomName.value.trim() || `${name} 的會議`, name, autoAdmit.value)
        : await roomApi.joinRoom(ticket.value.trim(), name);
    emit("entered", info);
  } catch (err) {
    error.value = String(err);
    showNewMeeting.value = false;
  } finally {
    busy.value = null;
  }
}
</script>

<template>
  <div class="flex min-h-screen flex-col bg-white text-[#202124]">
    <!-- Header -->
    <header class="flex h-16 items-center justify-between px-4 sm:px-6">
      <div class="flex items-center gap-2">
        <span class="flex h-9 w-9 items-center justify-center rounded-lg bg-[#1a73e8] text-white">
          <MIcon name="video_call" :size="22" />
        </span>
        <span class="text-[22px] text-[#5f6368]"><span class="font-medium text-[#202124]">MeetP2P</span></span>
      </div>
      <div class="flex items-center gap-4">
        <span class="hidden text-lg text-[#5f6368] sm:inline">{{ clockText }}</span>
        <span
          v-if="nameValid"
          class="flex h-9 w-9 items-center justify-center rounded-full text-sm font-medium text-white"
          :style="{ background: avatarColor(displayName.trim()) }"
          :title="displayName"
        >
          {{ initials(displayName) }}
        </span>
      </div>
    </header>

    <!-- Main -->
    <main class="mx-auto flex w-full max-w-6xl flex-1 flex-col items-center justify-center gap-12 px-6 py-10 lg:flex-row lg:gap-16">
      <!-- Left: actions -->
      <section class="w-full max-w-xl">
        <h1 class="text-[36px] leading-[44px] sm:text-[44px] sm:leading-[52px]">
          安全的視訊會議，<br class="hidden sm:inline" />不需要任何伺服器
        </h1>
        <p class="mt-4 text-lg text-[#5f6368]">
          點對點直連、免 VPN、即用即焚。螢幕分享、聊天與檔案傳輸都只在參與者之間流動。
        </p>

        <label class="mt-10 block max-w-sm">
          <span class="text-sm text-[#5f6368]">你的顯示名稱</span>
          <input
            ref="nameInput"
            v-model="displayName"
            maxlength="40"
            placeholder="例如：王小明"
            class="mt-1 w-full rounded-md border border-[#80868b] px-3 py-2.5 text-base hover:border-[#202124] focus:border-[#1a73e8] focus:outline-none focus:ring-1 focus:ring-[#1a73e8]"
            @input="error = null"
          />
        </label>

        <div class="mt-5 flex flex-wrap items-center gap-3">
          <button
            type="button"
            :disabled="!!busy"
            class="flex h-12 items-center gap-2 rounded-full bg-[#1a73e8] pl-4 pr-6 font-medium text-white shadow-sm transition hover:bg-[#1967d2] hover:shadow-md disabled:opacity-60"
            @click="openNewMeeting"
          >
            <MIcon name="video_call" :size="22" />
            新會議
          </button>

          <form class="flex min-w-0 flex-1 items-center gap-1" @submit.prevent="run('guest')">
            <label
              class="flex h-12 min-w-0 flex-1 items-center gap-3 rounded-md border border-[#80868b] px-3 text-[#5f6368] focus-within:border-[#1a73e8] focus-within:ring-1 focus-within:ring-[#1a73e8] hover:border-[#202124]"
            >
              <MIcon name="keyboard" />
              <input
                v-model="ticket"
                placeholder="輸入或貼上邀請碼"
                spellcheck="false"
                class="min-w-0 flex-1 bg-transparent font-mono text-sm text-[#202124] placeholder:font-sans placeholder:text-base placeholder:text-[#5f6368] focus:outline-none"
                @input="error = null"
              />
            </label>
            <button
              type="submit"
              :disabled="!canJoin"
              class="h-12 rounded-full px-4 font-medium text-[#1a73e8] hover:bg-[#1a73e8]/10 disabled:text-[#bdc1c6] disabled:hover:bg-transparent"
            >
              {{ busy === "guest" ? "加入中…" : "加入" }}
            </button>
          </form>
        </div>

        <p v-if="error" class="mt-4 flex items-start gap-2 text-sm text-[#d93025]">
          <MIcon name="info" :size="18" class="mt-px" />
          <span class="break-all">{{ error }}</span>
        </p>

        <hr class="mt-10 border-[#dadce0]" />
        <p class="mt-5 flex items-center gap-2 text-sm text-[#5f6368]">
          <MIcon name="lock" :size="16" />
          所有連線皆為端對端加密，會議結束後不留下任何紀錄。
        </p>
      </section>

      <!-- Right: illustration carousel -->
      <section class="flex w-full max-w-sm flex-col items-center text-center">
        <div class="relative flex h-72 w-72 items-center justify-center rounded-full bg-[#e8f0fe]">
          <div class="grid w-52 grid-cols-2 gap-2 rounded-2xl bg-[#202124] p-2 shadow-xl">
            <div
              v-for="(c, i) in ['#1a73e8', '#e8710a', '#188038', '#9334e6']"
              :key="i"
              class="flex aspect-video items-center justify-center rounded-lg bg-[#3c4043]"
            >
              <span class="h-6 w-6 rounded-full" :style="{ background: c }" />
            </div>
          </div>
          <span
            class="absolute bottom-10 right-6 flex h-12 w-12 items-center justify-center rounded-full bg-white text-[#1a73e8] shadow-lg"
          >
            <MIcon :name="slide === 0 ? 'link' : slide === 1 ? 'lock' : 'person_add'" />
          </span>
        </div>
        <transition mode="out-in" enter-from-class="opacity-0" enter-active-class="transition duration-300" leave-to-class="opacity-0" leave-active-class="transition duration-200">
          <div :key="slide" class="mt-8 min-h-[96px]">
            <h2 class="text-2xl">{{ slides[slide].title }}</h2>
            <p class="mt-2 text-sm text-[#5f6368]">{{ slides[slide].text }}</p>
          </div>
        </transition>
        <div class="mt-4 flex gap-2">
          <button
            v-for="(_, i) in slides"
            :key="i"
            type="button"
            class="h-2 w-2 rounded-full transition"
            :class="slide === i ? 'bg-[#1a73e8]' : 'bg-[#dadce0]'"
            :aria-label="`第 ${i + 1} 張`"
            @click="slide = i"
          />
        </div>
      </section>
    </main>

    <!-- New meeting dialog -->
    <div
      v-if="showNewMeeting"
      class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 px-4"
      @click.self="!busy && (showNewMeeting = false)"
    >
      <form
        class="w-full max-w-md rounded-3xl bg-white p-6 shadow-2xl"
        @submit.prevent="run('host')"
      >
        <h2 class="text-2xl">建立新會議</h2>
        <p class="mt-2 text-sm text-[#5f6368]">你將成為會議主辦人，負責核准參與者並分享邀請碼。</p>
        <label class="mt-6 block">
          <span class="text-sm text-[#5f6368]">會議名稱</span>
          <input
            ref="roomInput"
            v-model="roomName"
            maxlength="60"
            class="mt-1 w-full rounded-md border border-[#80868b] px-3 py-2.5 focus:border-[#1a73e8] focus:outline-none focus:ring-1 focus:ring-[#1a73e8]"
          />
        </label>
        <label class="mt-4 flex cursor-pointer items-start gap-2.5 text-sm text-[#3c4043]">
          <input
            v-model="autoAdmit"
            type="checkbox"
            class="mt-0.5 h-4 w-4 rounded border-[#80868b] text-[#1a73e8] focus:ring-[#1a73e8]"
          />
          <span>自動允許加入（持有邀請碼即可直接進入，無需手動核准）</span>
        </label>
        <div class="mt-8 flex justify-end gap-2 text-sm font-medium">
          <button
            type="button"
            :disabled="!!busy"
            class="rounded-full px-4 py-2.5 text-[#1a73e8] hover:bg-[#1a73e8]/10"
            @click="showNewMeeting = false"
          >
            取消
          </button>
          <button
            type="submit"
            :disabled="!!busy"
            class="rounded-full bg-[#1a73e8] px-6 py-2.5 text-white hover:bg-[#1967d2] disabled:opacity-60"
          >
            {{ busy === "host" ? "建立中…" : "開始會議" }}
          </button>
        </div>
      </form>
    </div>
  </div>
</template>
