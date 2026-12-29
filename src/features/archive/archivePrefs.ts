import { reactive, watch } from "vue";

/** What the host saves of the meetings they host; remembered for the next meeting. */
export interface ArchivePrefs {
  /** `null`: the default folder (Documents/PrismMeet). */
  root: string | null;
  chat: boolean;
  files: boolean;
  /** Cap on copying shared files, so the call keeps its bandwidth; `null`: none. */
  rateMbps: number | null;
  /** Larger files wait for the host to ask; `null`: no cap. */
  maxMb: number | null;
}

export const RATE_CHOICES: readonly (number | null)[] = [2, 4, 10, null];
export const SIZE_CHOICES: readonly (number | null)[] = [50, 200, 1024, null];

const KEY = "meetp2p.archive";
const DEFAULTS: ArchivePrefs = { root: null, chat: true, files: true, rateMbps: 4, maxMb: 200 };

function pick<T>(value: unknown, choices: readonly T[], fallback: T): T {
  return choices.includes(value as T) ? (value as T) : fallback;
}

function load(): ArchivePrefs {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Record<keyof ArchivePrefs, unknown>>;
    return {
      root: typeof saved.root === "string" && saved.root ? saved.root : DEFAULTS.root,
      chat: typeof saved.chat === "boolean" ? saved.chat : DEFAULTS.chat,
      files: typeof saved.files === "boolean" ? saved.files : DEFAULTS.files,
      rateMbps: "rateMbps" in saved ? pick(saved.rateMbps, RATE_CHOICES, DEFAULTS.rateMbps) : DEFAULTS.rateMbps,
      maxMb: "maxMb" in saved ? pick(saved.maxMb, SIZE_CHOICES, DEFAULTS.maxMb) : DEFAULTS.maxMb,
    };
  } catch {
    return { ...DEFAULTS };
  }
}

export const archivePrefs = reactive<ArchivePrefs>(load());

watch(archivePrefs, (prefs) => {
  try {
    localStorage.setItem(KEY, JSON.stringify(prefs));
  } catch {
    // Blocked storage: the choice lasts for this session.
  }
});
