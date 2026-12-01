import { systemAudioApi, type SystemAudioMessage, type SystemAudioSupport } from "@/shared/tauri";

/** Served from /public so it is never inlined as a data: URL (blocked by the CSP). */
const WORKLET_URL = "/pcm-player.worklet.js";

export interface NativeSystemAudio {
  track: MediaStreamTrack;
  stop: () => Promise<void>;
}

let supportPromise: Promise<SystemAudioSupport | null> | null = null;

/** Native capture support for this build/OS; null when not running inside Tauri. */
export function nativeSystemAudioSupport(): Promise<SystemAudioSupport | null> {
  supportPromise ??= systemAudioApi.status().catch(() => null);
  return supportPromise;
}

function toArrayBuffer(msg: Exclude<SystemAudioMessage, { ended: string }>): ArrayBuffer {
  if (msg instanceof ArrayBuffer) return msg;
  if (ArrayBuffer.isView(msg)) {
    return msg.buffer.slice(msg.byteOffset, msg.byteOffset + msg.byteLength) as ArrayBuffer;
  }
  return new Uint8Array(msg).buffer;
}

/**
 * Starts native system-audio capture (which excludes this app's own playback) and turns the
 * PCM stream from Rust into a MediaStreamTrack that can ride along with the screen share.
 */
export async function startNativeSystemAudio(
  onEnded: (reason: string) => void,
): Promise<NativeSystemAudio> {
  const ctx = new AudioContext({ sampleRate: 48_000, latencyHint: "interactive" });
  try {
    await ctx.audioWorklet.addModule(WORKLET_URL);
    const player = new AudioWorkletNode(ctx, "pcm-player", {
      numberOfInputs: 0,
      numberOfOutputs: 1,
      outputChannelCount: [2],
    });
    const dest = ctx.createMediaStreamDestination();
    dest.channelCount = 2;
    player.connect(dest);
    if (ctx.state === "suspended") await ctx.resume();

    await systemAudioApi.start((msg) => {
      if (msg && typeof msg === "object" && "ended" in msg) {
        onEnded(msg.ended);
        return;
      }
      const buf = toArrayBuffer(msg);
      player.port.postMessage(buf, [buf]);
    });

    const track = dest.stream.getAudioTracks()[0];
    track.contentHint = "music";

    let stopped = false;
    return {
      track,
      stop: async () => {
        if (stopped) return;
        stopped = true;
        await systemAudioApi.stop().catch(() => {});
        track.stop();
        player.disconnect();
        await ctx.close().catch(() => {});
      },
    };
  } catch (err) {
    await systemAudioApi.stop().catch(() => {});
    await ctx.close().catch(() => {});
    throw err;
  }
}
