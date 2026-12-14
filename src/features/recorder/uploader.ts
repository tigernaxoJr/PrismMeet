import { recorderApi } from "@/shared/tauri";

/** 100 ms of 16 kHz mono s16le, as pcm.worklet.js posts it. */
const CHUNK_BYTES = 3_200;
/** Track index and chunk number (u32 LE each) before every chunk; see recorder.rs `ENTRY_BYTES`. */
const ENTRY_BYTES = 8 + CHUNK_BYTES;
/** Upper bound for one IPC call, so catching up after a stall does not build one huge body. */
const MAX_ENTRIES = 512;

/** A recorder track as the uploader sees it: its index once `recorder_add_track` answered. */
export interface UploadTarget {
  index: number | null;
  /** Registration failed: its chunks are dropped instead of waiting forever. */
  failed: boolean;
}

interface Pending {
  target: UploadTarget;
  seq: number;
  pcm: ArrayBuffer;
  at: number;
}

/**
 * Collects every track's chunks and sends them together every `intervalMs`, so the number of IPC
 * calls stays the same however many people are recorded. Calls are serialized; a chunk waits
 * until its track has an index, which keeps each track's chunks in order.
 */
export class ChunkUploader {
  private pending: Pending[] = [];
  /** Oldest chunk of the call in flight, for `lagMs`. */
  private sendingSince: number | null = null;
  private chain: Promise<void> = Promise.resolve();
  private timer: ReturnType<typeof setInterval> | null;

  constructor(
    private readonly onError: (error: unknown) => void,
    /** Called after every call with its duration and entry count (benchmarks). */
    private readonly onSent: (ms: number, entries: number) => void = () => {},
    intervalMs = 500,
  ) {
    this.timer = setInterval(() => void this.flush(), intervalMs);
  }

  add(target: UploadTarget, seq: number, pcm: ArrayBuffer) {
    this.pending.push({ target, seq, pcm, at: performance.now() });
  }

  /** How long the oldest chunk not yet written by Rust has been waiting. */
  lagMs() {
    const oldest = this.sendingSince ?? this.pending[0]?.at;
    return oldest === undefined ? 0 : performance.now() - oldest;
  }

  /** Sends everything sendable now (after any call already in flight). */
  flush(): Promise<void> {
    this.chain = this.chain.then(() => this.sendAll());
    return this.chain;
  }

  /** Final flush; stops the timer. */
  async close() {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    await this.flush();
  }

  private async sendAll() {
    for (;;) {
      const ready: Pending[] = [];
      const waiting: Pending[] = [];
      for (const item of this.pending) {
        if (item.target.failed) continue;
        if (item.target.index !== null && ready.length < MAX_ENTRIES) ready.push(item);
        else waiting.push(item);
      }
      this.pending = waiting;
      if (ready.length === 0) return;

      const body = new ArrayBuffer(ready.length * ENTRY_BYTES);
      const view = new DataView(body);
      ready.forEach(({ target, seq, pcm }, i) => {
        const at = i * ENTRY_BYTES;
        view.setUint32(at, target.index!, true);
        view.setUint32(at + 4, seq, true);
        new Uint8Array(body, at + 8, CHUNK_BYTES).set(new Uint8Array(pcm));
      });
      this.sendingSince = ready[0].at;
      const started = performance.now();
      try {
        await recorderApi.push(body);
      } catch (error) {
        this.onError(error);
      } finally {
        this.sendingSince = null;
      }
      this.onSent(performance.now() - started, ready.length);
      if (ready.length < MAX_ENTRIES) return;
    }
  }
}
