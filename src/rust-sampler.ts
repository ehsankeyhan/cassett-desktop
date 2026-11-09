import { invoke } from '@tauri-apps/api/core';

/**
 * What the web's SampleBank needs of Web Audio, with the sound made by Rust: sounds are decoded
 * and built here, then sent once and played on the master by the audio thread. The bank itself
 * stays the web's own code.
 */
const decoder = new OfflineAudioContext(2, 1, 44100);
const ids = new WeakMap<AudioBuffer, number>();
let nextId = 1;

export function idOf(buffer: AudioBuffer): number {
  let id = ids.get(buffer);
  if (id) return id;
  id = nextId++;
  ids.set(buffer, id);
  const left = buffer.getChannelData(0), right = buffer.numberOfChannels > 1 ? buffer.getChannelData(1) : left;
  const samples = new Array<number>(buffer.length * 2);
  for (let i = 0; i < buffer.length; i++) { samples[i * 2] = left[i]; samples[i * 2 + 1] = right[i]; }
  void invoke('sampler_load', { id, rate: buffer.sampleRate, samples });
  return id;
}

class Source {
  buffer: AudioBuffer | null = null;
  onended: (() => void) | null = null;
  private id = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  connect() { return this; }
  start(at = 0) {
    if (!this.buffer) return;
    this.id = idOf(this.buffer);
    const delay = Math.max(0, at - performance.now() / 1000);
    void invoke('sampler_play', { id: this.id, delay });
    this.timer = setTimeout(() => this.onended?.(), (delay + this.buffer.duration) * 1000);
  }
  stop() {
    clearTimeout(this.timer);
    void invoke('sampler_stop', { id: this.id });
    this.onended?.();
  }
}

class Gain {
  readonly gain = {
    set value(v: number) { void invoke('sampler_volume', { value: v }); },
    setTargetAtTime(v: number) { void invoke('sampler_volume', { value: v }); },
  };
  connect() { return this; }
}

export const samplerContext = () => ({
  get sampleRate() { return 44100; },
  get currentTime() { return performance.now() / 1000; },
  resume: async () => undefined,
  createGain: () => new Gain(),
  createBufferSource: () => new Source(),
  createBuffer: (channels: number, length: number, rate: number) => decoder.createBuffer(channels, length, rate),
  decodeAudioData: (data: ArrayBuffer) => decoder.decodeAudioData(data),
});

export const samplerOutput = () => ({});
