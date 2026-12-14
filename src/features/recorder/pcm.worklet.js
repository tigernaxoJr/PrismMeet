// 48 kHz -> 16 kHz mono Int16, posted in 100 ms chunks (1600 samples) numbered on a timeline
// shared by every track: chunk `n` covers context frames startFrame + (n - firstSeq) * 4800 onwards.
// Options:
//   startFrame:  context frame where chunk `firstSeq` begins
//   firstSeq:    number of the first chunk (default 0)
//   chunks:      finish after this many chunks (0 = until told to stop)
//   skipSilence: do not post chunks that are all zero; the recorder fills the gaps with silence
//   synthetic:   { seed } mixes the input with white noise (benchmark sources only)
// Posts { seq, pcm } per chunk, then { done: true, next } where `next` is the first chunk not
// covered. Send "stop" to pad the current chunk with silence, post it and finish.
// With nothing connected the input counts as silence, so the timeline keeps running.
const chunkSamples = 1600;
const factor = 3;
const quantum = 128;

// Windowed-sinc low-pass at 7 kHz (Hamming, 47 taps) before decimating by three. The old
// 9-tap binomial filter was already about -5 dB at 6 kHz, which dulls speech.
const taps = (() => {
  const n = 47;
  const cutoff = 7000 / 48000;
  const h = new Float32Array(n);
  let sum = 0;
  for (let i = 0; i < n; i++) {
    const x = i - (n - 1) / 2;
    const sinc = x === 0 ? 2 * cutoff : Math.sin(2 * Math.PI * cutoff * x) / (Math.PI * x);
    h[i] = sinc * (0.54 - 0.46 * Math.cos((2 * Math.PI * i) / (n - 1)));
    sum += h[i];
  }
  return h.map((v) => v / sum);
})();

class RecorderPcm extends AudioWorkletProcessor {
  constructor({ processorOptions: { startFrame = 0, firstSeq = 0, chunks = 0, skipSilence = false, synthetic = null } }) {
    super();
    this.startFrame = startFrame;
    this.firstSeq = firstSeq;
    this.chunks = chunks;
    this.skipSilence = skipSilence;
    this.seed = synthetic?.seed ?? 0;
    this.synthetic = !!synthetic;
    // Doubled ring buffer: every window is contiguous, so the FIR loop needs no modulo.
    this.history = new Float32Array(taps.length * 2);
    this.head = 0;
    this.phase = 0;
    this.chunk = new Int16Array(chunkSamples);
    this.offset = 0;
    this.silent = true;
    this.seq = firstSeq;
    this.started = false;
    this.stopping = false;
    this.finished = false;
    this.port.onmessage = ({ data }) => {
      if (data === "stop") this.stopping = true;
    };
  }

  process(inputs) {
    if (this.finished) return false;
    if (this.stopping) {
      // The rest of the chunk is already zero: buffers are fresh after each post.
      if (this.offset > 0) this.post();
      return this.finish();
    }
    const input = inputs[0]?.[0];
    const length = input?.length ?? quantum;
    if (!this.started) {
      if (currentFrame + length <= this.startFrame) return true;
      this.started = true;
      // Created after its start frame: count the frames it missed as silence to stay on the grid.
      for (let frame = this.startFrame; frame < currentFrame; frame++) {
        if (this.consume(0)) return this.finish();
      }
    }
    for (let i = Math.max(0, this.startFrame - currentFrame); i < length; i++) {
      if (this.consume(input ? input[i] : 0)) return this.finish();
    }
    return true;
  }

  /** Takes one 48 kHz sample; returns true once the requested number of chunks is complete. */
  consume(value) {
    if (this.synthetic) {
      this.seed ^= this.seed << 13;
      this.seed ^= this.seed >>> 17;
      this.seed ^= this.seed << 5;
      value = value * 0.12 + (this.seed / 0x80000000) * 0.08;
    }
    const n = taps.length;
    this.history[this.head] = value;
    this.history[this.head + n] = value;
    this.head = (this.head + 1) % n;
    if (++this.phase < factor) return false;
    this.phase = 0;

    let sample = 0;
    for (let tap = 0; tap < n; tap++) sample += taps[tap] * this.history[this.head + tap];
    const s = Math.max(-32768, Math.min(32767, Math.round(sample * 32767)));
    this.chunk[this.offset++] = s;
    if (s !== 0) this.silent = false;
    if (this.offset < chunkSamples) return false;
    this.post();
    return this.chunks > 0 && this.seq - this.firstSeq === this.chunks;
  }

  post() {
    if (!(this.skipSilence && this.silent)) {
      const pcm = this.chunk.buffer;
      this.port.postMessage({ seq: this.seq, pcm }, [pcm]);
      this.chunk = new Int16Array(chunkSamples);
    }
    this.seq++;
    this.offset = 0;
    this.silent = true;
  }

  finish() {
    this.finished = true;
    this.port.postMessage({ done: true, next: this.seq });
    return false;
  }
}

registerProcessor("recorder-pcm", RecorderPcm);
