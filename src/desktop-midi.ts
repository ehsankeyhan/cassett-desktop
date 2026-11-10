import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { hardware } from './hardware';

/** WebKit has no Web MIDI, so the console's controller code gets the same API backed by Rust. */
type PortInfo = { id: string; name: string };
type Ports = { inputs: PortInfo[]; outputs: PortInfo[] };
type Binding = { s: number; n: number; l?: number; r?: string; i?: 1 };
type Preset = { jogTicks: number; padStatus?: number[]; padShiftStatus?: number[]; padLayers?: { cues?: number; loop?: number }; padShiftNote?: boolean; padJumpLayer?: number };

/** What Rust acts on itself, the moment it moves: everything else waits for the page as before. */
const DIRECT = /^(?:(?:volume|gain|eqHigh|eqMid|eqLow|filter|tempo|jogTouch|jogTurn|jogBend|play|cue|pad[1-8]|loop|loopHalf|loopDouble|loopIn|loopOut|jumpBack|jumpForward|headsetCue):[01]|crossfader|master|headsetVolume|headsetMix)$/;

const HOTPLUG_POLL_MS = 2000;

class Input {
  readonly type = 'input';
  private handler: ((event: { data: Uint8Array }) => void) | null = null;
  private listening = false;
  private routed = '';
  constructor(readonly id: string, readonly name: string) {}

  /**
   * The console's controller code calls this with its map whenever the map changes (it is empty
   * while a control is being learnt). Pads have their own statuses, read before the map: a
   * binding on one of those is left to the page.
   */
  route(map: Record<string, Binding>, preset: Preset) {
    const pads = new Set([...(preset.padStatus ?? []), ...(preset.padShiftStatus ?? [])]);
    const bindings = Object.entries(map).filter(([key, b]) => DIRECT.test(key) && !pads.has(b.s)).map(([key, b]) => ({ ...b, key }));
    // Pads with modes of their own: Rust takes a plain press in the Hot Cue, Loop and Jump modes, the rest is here.
    const learning = !Object.keys(map).length;
    const layer = !learning && preset.padStatus?.length === 2 && preset.padLayers?.cues !== undefined
      ? { status: preset.padStatus, cues: preset.padLayers.cues, loop: preset.padLayers.loop ?? null, jump: preset.padJumpLayer ?? null, shiftNote: !!preset.padShiftNote } : null;
    const next = JSON.stringify([bindings, preset.jogTicks, layer]);
    if (next === this.routed) return;
    this.routed = next;
    void invoke('midi_route', { id: this.id, bindings, jogTicks: preset.jogTicks, pads: layer }).catch(() => { this.routed = ''; });
  }
  get onmidimessage() { return this.handler; }
  set onmidimessage(handler) {
    this.handler = handler;
    if (handler && !this.listening) {
      this.listening = true;
      // Rust sends messages in batches (see midi.rs): each goes to the handler in order.
      // Each with its number: what the handler then asks of the audio engine is known to come after it.
      const onMessage = new Channel<[number, number[]][]>(batch => {
        for (const [number, bytes] of batch) {
          if (number > hardware.seen) hardware.seen = number;
          hardware.during = number;
          try { this.handler?.({ data: new Uint8Array(bytes) }); } finally { hardware.during = 0; }
        }
      });
      void invoke('midi_listen', { id: this.id, onMessage }).catch(() => { this.listening = false; });
    } else if (!handler && this.listening) {
      this.listening = false;
      void invoke('midi_stop', { id: this.id });
    }
  }
}

class Output {
  readonly type = 'output';
  constructor(readonly id: string, readonly name: string) {}
  send(data: number[] | Uint8Array) { void invoke('midi_send', { id: this.id, bytes: [...data] }).catch(() => undefined); }
}

class Access {
  readonly inputs = new Map<string, Input>();
  readonly outputs = new Map<string, Output>();
  readonly sysexEnabled = false;
  onstatechange: (() => void) | null = null;

  async refresh() {
    const { inputs, outputs } = await invoke<Ports>('midi_ports');
    const changed = sync(this.inputs, inputs, p => new Input(p.id, p.name));
    if (sync(this.outputs, outputs, p => new Output(p.id, p.name)) || changed) this.onstatechange?.();
  }
}

function sync<T>(map: Map<string, T>, ports: PortInfo[], make: (port: PortInfo) => T) {
  let changed = false;
  for (const id of map.keys()) if (!ports.some(p => p.id === id)) { map.delete(id); changed = true; }
  for (const port of ports) if (!map.has(port.id)) { map.set(port.id, make(port)); changed = true; }
  return changed;
}

export function installDesktopMidi() {
  if (!isTauri()) return;
  let access: Promise<Access> | null = null;
  const request = () => access ??= (async () => {
    const created = new Access();
    await created.refresh();
    setInterval(() => void created.refresh().catch(() => undefined), HOTPLUG_POLL_MS);
    return created;
  })();
  Object.defineProperty(navigator, 'requestMIDIAccess', { configurable: true, value: request });
}
