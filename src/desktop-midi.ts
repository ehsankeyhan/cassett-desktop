import { Channel, invoke, isTauri } from '@tauri-apps/api/core';

/** WebKit has no Web MIDI, so the console's controller code gets the same API backed by Rust. */
type PortInfo = { id: string; name: string };
type Ports = { inputs: PortInfo[]; outputs: PortInfo[] };

const HOTPLUG_POLL_MS = 2000;

class Input {
  readonly type = 'input';
  private handler: ((event: { data: Uint8Array }) => void) | null = null;
  private listening = false;
  constructor(readonly id: string, readonly name: string) {}
  get onmidimessage() { return this.handler; }
  set onmidimessage(handler) {
    this.handler = handler;
    if (handler && !this.listening) {
      this.listening = true;
      // Rust sends messages in batches (see midi.rs): each goes to the handler in order.
      const onMessage = new Channel<number[][]>(batch => { for (const bytes of batch) this.handler?.({ data: new Uint8Array(bytes) }); });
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
