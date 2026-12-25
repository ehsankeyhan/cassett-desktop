import { invoke } from '@tauri-apps/api/core';
import { openMicrophone } from './web-audio';

/** `lib/dj/outputs.ts` and `lib/dj/ios-audio.ts` on the desktop: Rust can reach every device, with no permission to ask. */
export type OutputDevice = { id: string; label: string };
type Routed = { setSinkId: (id: string) => Promise<void> };

export const canRouteHeadset = () => true;
export const canRouteMaster = () => true;

const list = async (inputs: boolean): Promise<OutputDevice[]> =>
  (await invoke<{ id: string; name: string }[]>('audio_devices', { inputs }).catch(() => [])).map(({ id, name }) => ({ id, label: name }));
export const listOutputs = () => list(false);
export const listInputs = () => list(true);
export const revealOutputs = async () => true;

const route = (target: unknown, id: string) => (target as Routed).setSinkId(id).then(() => true, () => false);
export const setContextOutput = route;
export const setElementOutput = route;

export const openMic = (audio: { deviceId?: string } | true) => openMicrophone(audio === true ? undefined : audio.deviceId);
/** Nothing here puts the sound to sleep. */
export const keepDjAudioAlive = () => () => undefined;
