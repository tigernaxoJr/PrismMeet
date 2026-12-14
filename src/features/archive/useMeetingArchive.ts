import { onUnmounted, ref, watch } from "vue";
import { archiveApi, type ArchiveStatus } from "@/shared/tauri";
import { archivePrefs } from "./archivePrefs";

interface Options {
  isHost: () => boolean;
  roomName: () => string;
  /** The call is losing packets or slowed down: file copies wait. */
  congested: () => boolean;
  onError: (message: string) => void;
}

/** Copies resume only after the call has been fine this long, so they do not flap. */
const RESUME_AFTER_MS = 10_000;

function errorText(err: unknown) {
  return err instanceof Error ? err.message : String(err);
}

/**
 * The host's meeting archive: applies the remembered settings when this app hosts the meeting
 * (from the start, or after taking over), and again whenever they change.
 */
export function useMeetingArchive({ isHost, roomName, congested, onError }: Options) {
  const status = ref<ArchiveStatus | null>(null);
  /** Failures already shown, by file id. */
  const told = new Set<string>();
  let lastProblem: string | null = null;

  function show(next: ArchiveStatus) {
    for (const f of next.shared) {
      if (f.state !== "failed") told.delete(f.fileId);
      else if (!told.has(f.fileId)) {
        told.add(f.fileId);
        onError(`檔案「${f.name}」沒有存進會議資料夾${f.error ? `：${f.error}` : ""}`);
      }
    }
    if (next.problem && next.problem !== lastProblem) onError(`會議存檔：${next.problem}`);
    lastProblem = next.problem;
    status.value = next;
  }

  async function apply() {
    if (!isHost()) return;
    try {
      show(
        await archiveApi.configure({
          root: archivePrefs.root,
          roomName: roomName(),
          chat: archivePrefs.chat,
          files: archivePrefs.files,
          rateMbps: archivePrefs.rateMbps,
          maxMb: archivePrefs.maxMb,
        }),
      );
    } catch (err) {
      onError(`會議存檔設定失敗：${errorText(err)}`);
    }
  }

  watch([isHost, () => ({ ...archivePrefs })], () => void apply(), { immediate: true });

  // Pause at once when the call struggles; resume once it has been fine for a while.
  let resumeTimer: ReturnType<typeof setTimeout> | null = null;
  function setPaused(paused: boolean) {
    void archiveApi.setPaused(paused).catch(() => {});
  }
  watch(
    [isHost, congested],
    ([host, bad]) => {
      if (resumeTimer) clearTimeout(resumeTimer);
      resumeTimer = null;
      if (!host) return;
      if (bad) setPaused(true);
      else resumeTimer = setTimeout(() => setPaused(false), status.value?.paused ? RESUME_AFTER_MS : 0);
    },
    { immediate: true },
  );

  let unlisten: (() => void) | null = null;
  let disposed = false;
  void archiveApi
    .onStatus((next) => {
      if (isHost()) show(next);
    })
    .then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });
  onUnmounted(() => {
    disposed = true;
    unlisten?.();
    if (resumeTimer) clearTimeout(resumeTimer);
  });

  async function run(action: () => Promise<unknown>) {
    try {
      await action();
    } catch (err) {
      onError(errorText(err));
    }
  }

  return {
    status,
    pickRoot: () =>
      run(async () => {
        const dir = await archiveApi.pickRoot(status.value?.root ?? archivePrefs.root);
        if (dir) archivePrefs.root = dir;
      }),
    reveal: () => run(() => archiveApi.reveal()),
    fetch: (fileId: string) => run(() => archiveApi.fetch(fileId)),
    cancel: (fileId: string) => run(() => archiveApi.cancel(fileId)),
  };
}
