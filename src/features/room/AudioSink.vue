<script setup lang="ts">
import { onMounted, ref, watch } from "vue";

/** Hidden audio element that plays a remote stream on the selected output device. */
const props = defineProps<{ stream: MediaStream; sinkId: string; muted?: boolean }>();

const el = ref<HTMLAudioElement | null>(null);

async function applySink() {
  const audio = el.value as (HTMLAudioElement & { setSinkId?: (id: string) => Promise<void> }) | null;
  if (!audio?.setSinkId) return;
  try {
    await audio.setSinkId(props.sinkId);
  } catch {
    // Device vanished; the element keeps playing on the previous output.
  }
}

onMounted(applySink);
watch(() => props.sinkId, applySink);
</script>

<template>
  <audio ref="el" autoplay :muted="!!muted" class="hidden" :srcObject="stream" />
</template>
