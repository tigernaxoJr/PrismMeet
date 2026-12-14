/// <reference types="vite/client" />
import { ref } from "vue";
import { recorderApi, type RecordingSummary } from "@/shared/tauri";
import { ChunkUploader, type UploadTarget } from "./uploader";
import workletUrl from "./pcm.worklet.js?url&no-inline";

export const RECORDER_RATE = 48_000;
/** 100 ms at 48 kHz: one chunk on the recording timeline. */
export const CHUNK_FRAMES = 4_800;
/** How far ahead a new track starts, so its worklet is running before its first frame. */
const LEAD_SECONDS = 0.15;
/** How long stop waits for the worklets' last chunks before closing anyway. */
const DRAIN_MS = 2_000;
/** Audio waiting this long for Rust means it cannot keep up with this many tracks. */
const OVERLOAD_LAG_MS = 3_000;

export interface RecordedParticipant {
  peerId: string;
  name: string;
  isSelf: boolean;
  /** Mic track, or null while the participant has no audio. */
  track: MediaStreamTrack | null;
}

export interface RecorderOptions {
  onError: (message: string) => void;
  /** Participants past this many own tracks share the mixed track (the host never is mixed). */
  maxSeparate: () => number;
  /** Called once when Rust falls behind; participants recorded from then on are mixed. */
  onOverload: () => void;
}

/** One worklet producing one recorder track (a participant's own, or the shared mix). */
interface Lane extends UploadTarget {
  node: AudioWorkletNode;
  /** Resolves when the worklet has posted its last chunk. */
  done: Promise<void>;
}

/** A participant's audio going into a lane. */
interface Feed {
  lane: Lane;
  source: MediaStreamAudioSourceNode | null;
  trackId: string | null;
}

export type RecorderStatus = "idle" | "starting" | "recording" | "stopping";

/** `2026-12-14 15.30.05` in local time, for the folder name. */
function stamp(ms: number) {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}.${p(d.getMinutes())}.${p(d.getSeconds())}`;
}

/**
 * Records each participant's mic as its own file on the host (Rust encodes; see
 * src-tauri/src/features/recorder.rs). A participant gets a track once they first have audio,
 * and keeps it: mic off, leaving and rejoining all continue the same file, as silence meanwhile.
 * Past `maxSeparate` participants (or once Rust falls behind), newcomers share one mixed track;
 * Web Audio sums everything connected to the mixed worklet.
 */
export function useMeetingRecorder({ onError, maxSeparate, onOverload }: RecorderOptions) {
  const status = ref<RecorderStatus>("idle");
  /** Wall-clock time of the recording's first sample. */
  const startedAt = ref<number | null>(null);
  /** Participants recorded into the mixed track. */
  const mixedCount = ref(0);
  let context: AudioContext | null = null;
  let sink: GainNode | null = null;
  let uploader: ChunkUploader | null = null;
  let watchdog: ReturnType<typeof setInterval> | null = null;
  let timelineStart = 0;
  let starting: Promise<unknown> | null = null;
  let reported = false;
  let overloaded = false;
  const lanes: Lane[] = [];
  let mixLane: Lane | null = null;
  const feeds = new Map<string, Feed>();

  function report(error: unknown) {
    if (reported) return;
    reported = true;
    onError(String(error).replace(/^Error:\s*/, ""));
  }

  /** Starts recording; returns the folder it writes to. */
  async function start(roomName: string, participants: RecordedParticipant[]) {
    if (status.value !== "idle") return null;
    status.value = "starting";
    reported = false;
    overloaded = false;
    const ctx = new AudioContext({ sampleRate: RECORDER_RATE });
    const run = (async () => {
      await ctx.audioWorklet.addModule(workletUrl);
      await ctx.resume();
      if (ctx.sampleRate !== RECORDER_RATE) throw new Error(`音訊取樣率不是 48 kHz（${ctx.sampleRate}）`);
      timelineStart = Math.ceil((ctx.currentTime + LEAD_SECONDS) * RECORDER_RATE);
      const startedAtMs = Math.round(Date.now() + (timelineStart / RECORDER_RATE - ctx.currentTime) * 1000);
      const dir = await recorderApi.start({ stamp: stamp(startedAtMs), roomName, startedAtMs });
      // Worklets only run while something pulls them; route them to a muted gain.
      sink = ctx.createGain();
      sink.gain.value = 0;
      sink.connect(ctx.destination);
      const up = new ChunkUploader(report);
      uploader = up;
      watchdog = setInterval(() => {
        if (overloaded || up.lagMs() < OVERLOAD_LAG_MS) return;
        overloaded = true;
        onOverload();
      }, 1_000);
      context = ctx;
      startedAt.value = startedAtMs;
      status.value = "recording";
      sync(participants);
      return dir;
    })();
    starting = run;
    try {
      return await run;
    } catch (error) {
      await ctx.close().catch(() => {});
      status.value = "idle";
      throw error;
    } finally {
      starting = null;
    }
  }

  /** Reconciles tracks with the participants and their current mic tracks. */
  function sync(participants: RecordedParticipant[]) {
    if (status.value !== "recording" || !context) return;
    const present = new Set<string>();
    for (const p of participants) {
      present.add(p.peerId);
      const live = p.track?.readyState === "live" ? p.track : null;
      const feed = feeds.get(p.peerId) ?? (live ? assign(context, p) : null);
      if (feed) connect(context, feed, live);
    }
    for (const [peerId, feed] of feeds) {
      if (!present.has(peerId)) connect(context, feed, null);
    }
  }

  function assign(ctx: AudioContext, p: RecordedParticipant): Feed {
    const separate = lanes.length - (mixLane ? 1 : 0);
    const mixed = !p.isSelf && (overloaded || separate >= maxSeparate());
    const lane = mixed ? (mixLane ??= openLane(ctx)) : openLane(ctx);
    void recorderApi.addTrack(p.peerId, p.name, p.isSelf, mixed).then(
      (index) => void (lane.index = index),
      (error: unknown) => {
        if (lane.index === null) lane.failed = true;
        report(error);
      },
    );
    if (mixed) mixedCount.value++;
    const feed: Feed = { lane, source: null, trackId: null };
    feeds.set(p.peerId, feed);
    return feed;
  }

  function connect(ctx: AudioContext, feed: Feed, track: MediaStreamTrack | null) {
    if (feed.trackId === (track?.id ?? null)) return;
    feed.source?.disconnect();
    feed.source = track ? ctx.createMediaStreamSource(new MediaStream([track])) : null;
    feed.source?.connect(feed.lane.node);
    feed.trackId = track?.id ?? null;
  }

  function openLane(ctx: AudioContext): Lane {
    const ahead = (ctx.currentTime + LEAD_SECONDS) * RECORDER_RATE - timelineStart;
    const firstSeq = Math.max(0, Math.ceil(ahead / CHUNK_FRAMES));
    const node = new AudioWorkletNode(ctx, "recorder-pcm", {
      channelCount: 1,
      channelCountMode: "explicit",
      channelInterpretation: "speakers",
      processorOptions: { startFrame: timelineStart + firstSeq * CHUNK_FRAMES, firstSeq, skipSilence: true },
    });
    node.connect(sink!);
    let finished!: () => void;
    const lane: Lane = { index: null, failed: false, node, done: new Promise<void>((resolve) => (finished = resolve)) };
    node.port.onmessage = ({ data }: MessageEvent<{ seq: number; pcm: ArrayBuffer } | { done: true }>) => {
      if ("done" in data) finished();
      else uploader?.add(lane, data.seq, data.pcm);
    };
    node.onprocessorerror = () => {
      report("錄音處理器停止運作");
      finished();
    };
    lanes.push(lane);
    return lane;
  }

  /** Stops and finishes every file; null when nothing was recording. */
  async function stop(): Promise<RecordingSummary | null> {
    if (starting) await starting.catch(() => {});
    if (status.value !== "recording" || !context || !uploader) return null;
    status.value = "stopping";
    const ctx = context;
    const up = uploader;
    try {
      for (const feed of feeds.values()) feed.source?.disconnect();
      for (const lane of lanes) lane.node.port.postMessage("stop");
      let timer: ReturnType<typeof setTimeout> | undefined;
      await Promise.race([
        Promise.all(lanes.map((lane) => lane.done)),
        new Promise<void>((resolve) => (timer = setTimeout(resolve, DRAIN_MS))),
      ]);
      clearTimeout(timer);
      await up.close();
      return await recorderApi.stop();
    } finally {
      if (watchdog) clearInterval(watchdog);
      watchdog = null;
      for (const lane of lanes) lane.node.port.onmessage = null;
      lanes.length = 0;
      mixLane = null;
      feeds.clear();
      mixedCount.value = 0;
      uploader = null;
      context = null;
      sink = null;
      startedAt.value = null;
      status.value = "idle";
      await ctx.close().catch(() => {});
    }
  }

  return { status, startedAt, mixedCount, start, sync, stop };
}
