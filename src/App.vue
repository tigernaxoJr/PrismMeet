<script setup lang="ts">
import { ref } from "vue";
import LobbyView from "@/features/lobby/LobbyView.vue";
import RoomView from "@/features/room/RoomView.vue";
import type { RoomSessionInfo } from "@/shared/tauri";

const session = ref<RoomSessionInfo | null>(null);
</script>

<template>
  <main class="min-h-screen bg-slate-950 text-slate-100">
    <LobbyView v-if="!session" @entered="(info) => (session = info)" />
    <RoomView
      v-else
      :session="session"
      @session-updated="(next) => (session = next)"
      @left="session = null"
    />
  </main>
</template>
