import { invoke } from '@tauri-apps/api/core';

/** Sound-output devices on the desktop: Rust can reach all of them, with no permission to ask. */
export type OutputDevice = { id: string; label: string };

export const canRouteHeadset = () => true;
export const canRouteMaster = () => true;

export async function listOutputs(): Promise<OutputDevice[]> {
  const devices = await invoke<{ id: string; name: string }[]>('audio_list_outputs').catch(() => []);
  return devices.map(device => ({ id: device.id, label: device.name }));
}

export const revealOutputs = async () => true;
