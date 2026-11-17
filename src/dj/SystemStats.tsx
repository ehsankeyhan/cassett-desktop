import { invoke } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';

type Stats = { cpu: number; memory: number; memory_total: number; disk: number };

const gb = (bytes: number) => bytes >= 1024 ** 3 ? `${(bytes / 1024 ** 3).toFixed(1)} GB` : `${Math.round(bytes / 1024 ** 2)} MB`;

/**
 * In the DJ console's top bar: the computer's processor and memory use (all of it, so a DJ sees
 * when the machine is short), and what Cassett keeps on disk. Once every two seconds.
 */
export default function SystemStats() {
  const [host, setHost] = useState<HTMLElement | null>(null);
  const [stats, setStats] = useState<Stats | null>(null);
  useEffect(() => {
    // Looks again only once the bar it sits in is gone (or not there yet).
    const find = () => setHost(host => host?.isConnected ? host : document.querySelector<HTMLElement>('.dj__top'));
    find();
    const look = setInterval(find, 1000);
    return () => clearInterval(look);
  }, []);
  useEffect(() => {
    if (!host) return;
    let live = true;
    const read = () => void invoke<Stats>('app_stats').then(s => { if (live) setStats(s); }).catch(() => undefined);
    read();
    const timer = setInterval(read, 2000);
    return () => { live = false; clearInterval(timer); };
  }, [host]);
  if (!host || !stats) return null;
  const memory = stats.memory_total ? stats.memory / stats.memory_total : 0;
  return createPortal(
    <div className="dj-sysstats" dir="ltr" aria-label="System use">
      <span data-high={stats.cpu > 80 || undefined} title="Processor use (whole computer)"><i>CPU</i>{Math.round(stats.cpu)}%</span>
      <span data-high={memory > .9 || undefined} title={`Memory in use (whole computer): ${gb(stats.memory)} of ${gb(stats.memory_total)}`}><i>RAM</i>{gb(stats.memory)}<small>/{gb(stats.memory_total)}</small></span>
      <span title="What Cassett keeps on this computer: songs, stems, analysis, models"><i>Disk</i>{gb(stats.disk)}</span>
    </div>,
    host,
  );
}
