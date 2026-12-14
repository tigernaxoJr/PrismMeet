import { ref, watch } from "vue";

/** Choices for how many participants get a file of their own; the rest share one mixed file. */
export const SEPARATE_TRACK_CHOICES: readonly number[] = [4, 8, 12, 16, 20, 24];
const KEY = "meetp2p.recordSeparateTracks";
const DEFAULT = 16;

function load() {
  try {
    const n = Number(localStorage.getItem(KEY));
    return SEPARATE_TRACK_CHOICES.includes(n) ? n : DEFAULT;
  } catch {
    return DEFAULT;
  }
}

/** Applies to participants who start being recorded after it changes. */
export const maxSeparateTracks = ref(load());

watch(maxSeparateTracks, (n) => {
  try {
    localStorage.setItem(KEY, String(n));
  } catch {
    // Blocked storage: the choice lasts for this session.
  }
});
