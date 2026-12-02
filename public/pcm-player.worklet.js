// Plays interleaved stereo f32 PCM pushed from the native system-audio capture.
// A small jitter buffer absorbs IPC timing noise; latency is capped by dropping the oldest audio.

const CHANNELS = 2;

class PcmPlayer extends AudioWorkletProcessor {
  constructor() {
    super();
    const rate = sampleRate; // AudioWorkletGlobalScope
    this.capacity = rate * CHANNELS; // 1 s ring
    this.ring = new Float32Array(this.capacity);
    this.read = 0;
    this.write = 0;
    this.size = 0;
    this.target = even(rate * CHANNELS * 0.06); // start playing after ~60 ms buffered
    this.maxLatency = even(rate * CHANNELS * 0.2); // never lag more than ~200 ms
    this.playing = false;
    this.port.onmessage = (e) => this.push(new Float32Array(e.data));
  }

  push(samples) {
    for (let i = 0; i < samples.length; i++) {
      this.ring[this.write] = samples[i];
      this.write = (this.write + 1) % this.capacity;
    }
    this.size += samples.length;
    if (this.size > this.capacity) this.dropOldest(this.size - this.capacity);
    if (this.size > this.maxLatency) this.dropOldest(this.size - this.target);
    if (!this.playing && this.size >= this.target) this.playing = true;
  }

  dropOldest(n) {
    n = even(n);
    this.read = (this.read + n) % this.capacity;
    this.size -= n;
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    const left = out[0];
    const right = out[1] ?? out[0];
    const frames = left.length;

    if (!this.playing || this.size < frames * CHANNELS) {
      left.fill(0);
      right.fill(0);
      this.playing = false; // re-prime after an underrun
      return true;
    }
    for (let i = 0; i < frames; i++) {
      left[i] = this.ring[this.read];
      right[i] = this.ring[(this.read + 1) % this.capacity];
      this.read = (this.read + CHANNELS) % this.capacity;
    }
    this.size -= frames * CHANNELS;
    return true;
  }
}

function even(n) {
  return Math.floor(n / 2) * 2;
}

registerProcessor("pcm-player", PcmPlayer);
