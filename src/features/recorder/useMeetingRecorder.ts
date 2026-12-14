/// <reference types="vite/client" />
import { ref } from "vue";
import { recorderApi, type RecordingSummary } from "@/shared/tauri";
import workletUrl from "./pcm.worklet.js?url&no-inline";

export const RECORDER_RATE = 48_000;
/** 100 ms at 48 kHz: one chunk on the recording timeline. */
export const CHUNK_FRAMES = 4_800;
/** How far ahead a new track starts, so its worklet is running before its first frame. */
const LEAD_SECONDS = 0.15;
/** How long stop waits for the worklets' last chunks before closing anyway. */
const DRAIN_MS = 2_000;

export interface RecordedParticipant {
  peerId: string;
  name: string;
  isSelf: boolean;
  /** Mic track, or null while the participant has no audio. */
  track: MediaStreamTrack | null;
}

interface Lane {
  node: AudioWorkletNode;
  source: MediaStreamAudioSourceNode | null;
  trackId: string | null;
  /** Serializes this participant's pushes. */
  tail: Promise<void>;
  /** Resolves when the worklet has posted its last chunk. */
  done: Promise<void>;
}

export type RecorderStatus = "idle" | "starting" | "recording" | "stopping";

/** Chunk numbers on one timeline for every participant (see pcm.worklet.js). */
export function firstChunk(context: BaseAudioContext, timelineStart: number) {
  const ahead = (context.currentTime + LEAD_SECONDS) * RECORDER_RATE - timelineStart;
  return Math.max(0, Math.ceil(ahead / CHUNK_FRAMES));
}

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
 */
export function useMeetingRecorder(onError: (message: string) => void) {
  const status = ref<RecorderStatus>("idle");
  /** Wall-clock time of the recording's first sample. */
  const startedAt = ref<number | null>(null);
  let context: AudioContext | null = null;
  let sink: GainNode | null = null;
  let timelineStart = 0;
  let starting: Promise<unknown> | null = null;
  let reported = false;
  const lanes = new Map<string, Lane>();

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
      const lane = lanes.get(p.peerId) ?? (live ? openLane(context, p) : null);
      if (lane) connect(context, lane, live);
    }
    for (const [peerId, lane] of lanes) {
      if (!present.has(peerId)) connect(context, lane, null);
    }
  }

  function connect(ctx: AudioContext, lane: Lane, track: MediaStreamTrack | null) {
    if (lane.trackId === (track?.id ?? null)) return;
    lane.source?.disconnect();
    lane.source = track ? ctx.createMediaStreamSource(new MediaStream([track])) : null;
    lane.source?.connect(lane.node);
    lane.trackId = track?.id ?? null;
  }

  function openLane(ctx: AudioContext, p: RecordedParticipant): Lane {
    const firstSeq = firstChunk(ctx, timelineStart);
    const node = new AudioWorkletNode(ctx, "recorder-pcm", {
      channelCount: 1,
      channelCountMode: "explicit",
      channelInterpretation: "speakers",
      processorOptions: { startFrame: timelineStart + firstSeq * CHUNK_FRAMES, firstSeq, skipSilence: true },
    });
    node.connect(sink!);
    let index: number | null = null;
    let finished!: () => void;
    const lane: Lane = {
      node,
      source: null,
      trackId: null,
      tail: recorderApi.addTrack(p.peerId, p.name, p.isSelf).then((i) => void (index = i), report),
      done: new Promise<void>((resolve) => (finished = resolve)),
    };
    node.port.onmessage = ({ data }: MessageEvent<{ seq: number; pcm: ArrayBuffer } | { done: true }>) => {
      if ("done" in data) {
        finished();
        return;
      }
      lane.tail = lane.tail.then(() => (index === null ? undefined : recorderApi.push(index, data.seq, data.pcm))).catch(report);
    };
    node.onprocessorerror = () => {
      report("錄音處理器停止運作");
      finished();
    };
    lanes.set(p.peerId, lane);
    return lane;
  }

  /** Stops and finishes every file; null when nothing was recording. */
  async function stop(): Promise<RecordingSummary | null> {
    if (starting) await starting.catch(() => {});
    if (status.value !== "recording" || !context) return null;
    status.value = "stopping";
    const ctx = context;
    const all = [...lanes.values()];
    try {
      for (const lane of all) {
        lane.source?.disconnect();
        lane.node.port.postMessage("stop");
      }
      let timer: ReturnType<typeof setTimeout> | undefined;
      await Promise.race([
        Promise.all(all.map((lane) => lane.done)),
        new Promise<void>((resolve) => (timer = setTimeout(resolve, DRAIN_MS))),
      ]);
      clearTimeout(timer);
      await Promise.all(all.map((lane) => lane.tail));
      return await recorderApi.stop();
    } finally {
      for (const lane of all) lane.node.port.onmessage = null;
      lanes.clear();
      context = null;
      sink = null;
      startedAt.value = null;
      status.value = "idle";
      await ctx.close().catch(() => {});
    }
  }

  return { status, startedAt, start, sync, stop };
}
