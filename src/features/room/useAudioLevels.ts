import { shallowRef } from "vue";

/** Level (0..1) at or above which someone counts as speaking. ≈ -43 dBFS. */
const SPEAKING_LEVEL = 0.34;
/** Keep the speaking state briefly after the voice drops, so the ring doesn't flicker between words. */
const SPEAKING_HOLD_MS = 450;
const POLL_MS = 80;

interface Monitor {
  trackId: string;
  source: MediaStreamAudioSourceNode;
  analyser: AnalyserNode;
  buf: Float32Array<ArrayBuffer>;
  smooth: number;
  lastLoudAt: number;
}

/**
 * Measures live audio levels for a set of keyed tracks (e.g. peer id -> mic track)
 * with one shared AudioContext, exposing a smoothed 0..1 level and a debounced speaking flag.
 */
export function useAudioLevels() {
  const levels = shallowRef<Record<string, number>>({});
  const speaking = shallowRef<Record<string, boolean>>({});
  const monitors = new Map<string, Monitor>();
  let ctx: AudioContext | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;

  function context() {
    if (!ctx) ctx = new AudioContext();
    if (ctx.state === "suspended") void ctx.resume();
    return ctx;
  }

  function drop(key: string) {
    const m = monitors.get(key);
    if (!m) return;
    m.source.disconnect();
    monitors.delete(key);
  }

  /** Reconcile monitored tracks with `tracks` (key -> track, or null for none). */
  function sync(tracks: Record<string, MediaStreamTrack | null | undefined>) {
    for (const key of [...monitors.keys()]) {
      const t = tracks[key];
      if (!t || t.readyState !== "live" || t.id !== monitors.get(key)!.trackId) drop(key);
    }
    for (const [key, t] of Object.entries(tracks)) {
      if (!t || t.readyState !== "live" || monitors.has(key)) continue;
      try {
        const ac = context();
        const source = ac.createMediaStreamSource(new MediaStream([t]));
        const analyser = ac.createAnalyser();
        analyser.fftSize = 512;
        source.connect(analyser);
        monitors.set(key, {
          trackId: t.id,
          source,
          analyser,
          buf: new Float32Array(analyser.fftSize),
          smooth: 0,
          lastLoudAt: 0,
        });
      } catch {
        // AudioContext unavailable; levels simply stay at 0.
      }
    }

    if (monitors.size > 0 && !timer) timer = setInterval(poll, POLL_MS);
    if (monitors.size === 0) {
      stopTimer();
      if (Object.keys(levels.value).length) levels.value = {};
      if (Object.keys(speaking.value).length) speaking.value = {};
    }
  }

  function poll() {
    const now = performance.now();
    const nextLevels: Record<string, number> = {};
    const nextSpeaking: Record<string, boolean> = {};
    let speakingChanged = false;

    for (const [key, m] of monitors) {
      m.analyser.getFloatTimeDomainData(m.buf);
      let sum = 0;
      for (let i = 0; i < m.buf.length; i++) sum += m.buf[i] * m.buf[i];
      const rms = Math.sqrt(sum / m.buf.length);
      const db = rms > 0 ? 20 * Math.log10(rms) : -100;
      const level = Math.min(1, Math.max(0, (db + 60) / 50));
      // Fast attack, slow release reads naturally on a meter.
      m.smooth = level > m.smooth ? level : m.smooth * 0.82 + level * 0.18;
      if (level >= SPEAKING_LEVEL) m.lastLoudAt = now;

      nextLevels[key] = Math.round(m.smooth * 100) / 100;
      nextSpeaking[key] = now - m.lastLoudAt < SPEAKING_HOLD_MS;
      if (nextSpeaking[key] !== !!speaking.value[key]) speakingChanged = true;
    }

    levels.value = nextLevels;
    if (speakingChanged || Object.keys(speaking.value).length !== monitors.size) {
      speaking.value = nextSpeaking;
    }
  }

  function stopTimer() {
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
  }

  function dispose() {
    for (const key of [...monitors.keys()]) drop(key);
    stopTimer();
    void ctx?.close();
    ctx = null;
    levels.value = {};
    speaking.value = {};
  }

  return { levels, speaking, sync, dispose };
}
