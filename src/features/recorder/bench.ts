/// <reference types="vite/client" />
import { recorderApi, type RecordingSummary } from "@/shared/tauri";
import { CHUNK_FRAMES, RECORDER_RATE } from "./useMeetingRecorder";
import workletUrl from "./pcm.worklet.js?url&no-inline";

declare global {
  interface Window {
    __prismRecorderBench?: typeof recorderBench;
    __prismRecorderMic?: typeof recorderMic;
  }
}

const delay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
let running = false;

function enabled() {
  if (localStorage.getItem("meetp2p.recorderBench") !== "1") throw new Error("Recorder bench disabled");
}

/** Starts a recording session whose timeline begins `LEAD` ahead of the context clock. */
async function session(context: AudioContext, label: string, format: "opus" | "wav") {
  await context.audioWorklet.addModule(workletUrl);
  await context.resume();
  if (context.sampleRate !== RECORDER_RATE) throw new Error(`Unexpected audio rate ${context.sampleRate}`);
  const startFrame = Math.ceil((context.currentTime + 0.15) * RECORDER_RATE / CHUNK_FRAMES) * CHUNK_FRAMES;
  await recorderApi.start({ stamp: label, roomName: crypto.randomUUID(), startedAtMs: Date.now(), format });
  return startFrame;
}

/**
 * Pushes `n` synthetic tracks for `seconds` through the meeting recorder (Opus, voice gate) and
 * reports IPC latency and backlog. Files go to PRISMMEET_RECORDINGS_DIR when it is set.
 */
export async function recorderBench(n: number, seconds: number) {
  enabled();
  const chunksPerTrack = seconds * 10;
  if (!Number.isInteger(n) || n < 0 || !Number.isSafeInteger(chunksPerTrack) || chunksPerTrack < 1) {
    throw new Error("Expected a nonnegative track count and a duration in 100 ms increments");
  }
  if (running) throw new Error("Recorder bench already running");
  running = true;
  try {
    return await run(n, seconds, chunksPerTrack);
  } finally {
    running = false;
  }
}

async function run(n: number, seconds: number, chunksPerTrack: number) {
  const latencies: number[] = [];
  const streams: { tail: Promise<void>; pending: number }[] = [];
  const captures: Promise<void>[] = [];
  let sent = 0;
  let outstanding = 0;
  let queued = 0;
  let peakOutstanding = 0;
  let peakQueued = 0;
  let atCaptureEnd = 0;
  let summary: RecordingSummary | null = null;
  let firstError: string | null = null;
  const noteError = (error: unknown) => { firstError ??= String(error); };
  const started = performance.now();

  if (n === 0) {
    await delay(seconds * 1000);
  } else {
    const context = new AudioContext({ sampleRate: RECORDER_RATE });
    let captureTimeout: ReturnType<typeof setTimeout> | undefined;
    try {
      const startFrame = await session(context, `bench ${n}x${seconds}s`, "opus");
      const muted = context.createGain();
      muted.gain.value = 0;
      muted.connect(context.destination);

      for (let i = 0; i < n; i++) {
        const track = await recorderApi.addTrack(`bench-${i}`, `Track ${i + 1}`, false);
        const stream = { tail: Promise.resolve(), pending: 0 };
        const oscillator = context.createOscillator();
        oscillator.frequency.value = 210 + 17 * i;
        const worklet = new AudioWorkletNode(context, "recorder-pcm", {
          processorOptions: { startFrame, chunks: chunksPerTrack, synthetic: { seed: 0x6d2b79f5 ^ (i + 1) * 7919 } },
        });
        captures.push(new Promise<void>((resolve, reject) => {
          worklet.onprocessorerror = () => reject(new Error(`AudioWorklet failed for track ${i}`));
          worklet.port.onmessage = ({ data }: MessageEvent<{ seq: number; pcm: ArrayBuffer } | { done: true }>) => {
            if ("done" in data) {
              resolve();
              return;
            }
            const waits = stream.pending++ > 0;
            if (waits) peakQueued = Math.max(peakQueued, ++queued);
            peakOutstanding = Math.max(peakOutstanding, ++outstanding);
            // Serialize each track's calls while allowing all tracks to send concurrently.
            stream.tail = stream.tail.then(async () => {
              if (waits) queued--;
              const before = performance.now();
              sent++;
              try {
                await recorderApi.push(track, data.seq, data.pcm);
                latencies.push(performance.now() - before);
              } catch (error) {
                noteError(error);
              } finally {
                outstanding--;
                stream.pending--;
              }
            });
          };
        }));
        oscillator.connect(worklet).connect(muted);
        oscillator.start(startFrame / RECORDER_RATE);
        oscillator.stop(startFrame / RECORDER_RATE + seconds);
        streams.push(stream);
      }

      await Promise.race([
        Promise.all(captures),
        new Promise<never>((_, reject) => {
          captureTimeout = setTimeout(() => reject(new Error("Timed out waiting for audio chunks")), (seconds + 10) * 1000);
        }),
      ]);
    } catch (error) {
      noteError(error);
    } finally {
      clearTimeout(captureTimeout);
      atCaptureEnd = outstanding;
      await context.close();
      await Promise.all(streams.map((stream) => stream.tail));
      summary = await recorderApi.stop().catch((error: unknown) => {
        noteError(error);
        return null;
      });
    }
  }

  const frames = summary?.tracks.reduce((sum, t) => sum + t.frames, 0) ?? 0;
  const keptMs = summary?.tracks.reduce((sum, t) => sum + t.speechMs, 0) ?? 0;
  latencies.sort((a, b) => a - b);
  const percentile = (p: number) => latencies[Math.ceil(p * latencies.length) - 1] ?? null;
  const expected = n * chunksPerTrack;
  const written = frames / 5;
  return {
    expected, sent, written, drops: expected - written, firstError,
    gateKeptPct: frames ? (keptMs / (frames * 20)) * 100 : null,
    elapsedMs: performance.now() - started,
    latencyMs: { p50: percentile(0.5), p95: percentile(0.95), p99: percentile(0.99), max: latencies.at(-1) ?? null },
    backlog: { peakOutstanding, peakQueued, atCaptureEnd, afterDrain: outstanding },
    dir: summary?.dir ?? null,
  };
}

/**
 * Records the real microphone for `seconds` through the same constraints a meeting uses
 * (browser AEC / noise suppression / AGC on) and stores lossless 16 kHz PCM as WAV.
 * `deviceLabel` picks the first input whose label contains it; default device otherwise.
 */
export async function recorderMic(seconds: number, deviceLabel = "") {
  enabled();
  const chunks = seconds * 10;
  if (!Number.isSafeInteger(chunks) || chunks < 1) throw new Error("Duration must be in 100 ms steps");
  if (running) throw new Error("Recorder bench already running");
  running = true;
  let mic: MediaStream | undefined;
  let recording = false;
  const context = new AudioContext({ sampleRate: RECORDER_RATE });
  try {
    let deviceId: ConstrainDOMString | undefined;
    if (deviceLabel) {
      // Labels are only visible after a permission grant; ask once with the default device.
      (await navigator.mediaDevices.getUserMedia({ audio: true })).getTracks().forEach((t) => t.stop());
      const match = (await navigator.mediaDevices.enumerateDevices())
        .find((d) => d.kind === "audioinput" && d.label.includes(deviceLabel));
      if (!match) throw new Error(`No microphone label contains "${deviceLabel}"`);
      deviceId = { exact: match.deviceId };
    }
    mic = await navigator.mediaDevices.getUserMedia({
      audio: { deviceId, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      video: false,
    });
    const micTrack = mic.getAudioTracks()[0];
    const startFrame = await session(context, `mic ${new Date().toISOString().replace(/[:.]/g, "-")}`, "wav");
    recording = true;
    const track = await recorderApi.addTrack("mic", micTrack.label || "mic", true);
    const worklet = new AudioWorkletNode(context, "recorder-pcm", { processorOptions: { startFrame, chunks } });
    let tail = Promise.resolve();
    let firstError: string | null = null;
    const done = new Promise<void>((resolve, reject) => {
      worklet.onprocessorerror = () => reject(new Error("AudioWorklet failed"));
      worklet.port.onmessage = ({ data }: MessageEvent<{ seq: number; pcm: ArrayBuffer } | { done: true }>) => {
        if ("done" in data) {
          resolve();
          return;
        }
        tail = tail.then(() => recorderApi.push(track, data.seq, data.pcm))
          .catch((error: unknown) => { firstError ??= String(error); });
      };
    });
    const silent = context.createGain();
    silent.gain.value = 0;
    context.createMediaStreamSource(mic).connect(worklet).connect(silent).connect(context.destination);
    await done;
    await tail;
    recording = false;
    const summary = await recorderApi.stop();
    if (firstError) throw new Error(firstError);
    const wav = summary?.tracks[0];
    if (!wav) throw new Error("Recorder lost the track");
    return { device: micTrack.label, settings: micTrack.getSettings(), seconds: wav.frames / 50, path: wav.path };
  } finally {
    mic?.getTracks().forEach((t) => t.stop());
    if (recording) await recorderApi.stop().catch(() => {});
    await context.close();
    running = false;
  }
}
