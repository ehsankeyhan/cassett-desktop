import type { DjTrack } from '@/lib/dj/engine';

/**
 * Dragging inside the console, done with the pointer rather than HTML drag and drop, which the
 * window keeps for files coming in from Finder. Targets mark themselves in the markup:
 * `data-deck-drop="0|1"` (a deck), `data-queue-row="<index>"` (a row of the queue),
 * `data-queue-drop` (anywhere that adds to the queue) and `data-playlist-drop="<id>"` (a local playlist).
 */
export type DropTarget = { kind: 'deck'; deck: 0 | 1 } | { kind: 'queue-row'; index: number } | { kind: 'queue' } | { kind: 'playlist'; id: number } | { kind: 'library' } | null;

export function targetAt(x: number, y: number): DropTarget {
  const el = document.elementFromPoint(x, y);
  const deck = el?.closest<HTMLElement>('[data-deck-drop]');
  if (deck) return { kind: 'deck', deck: deck.dataset.deckDrop === '1' ? 1 : 0 };
  // The timeline: deck A's strip on top, B's underneath.
  const timeline = el?.closest<HTMLElement>('[data-timeline-drop]');
  if (timeline) { const box = timeline.getBoundingClientRect(); return { kind: 'deck', deck: y - box.top < box.height / 2 ? 0 : 1 }; }
  const row = el?.closest<HTMLElement>('[data-queue-row]');
  if (row) return { kind: 'queue-row', index: Number(row.dataset.queueRow) };
  if (el?.closest('[data-queue-drop]')) return { kind: 'queue' };
  const playlist = el?.closest<HTMLElement>('[data-playlist-drop]');
  if (playlist) return { kind: 'playlist', id: Number(playlist.dataset.playlistDrop) };
  if (el?.closest('.dj-browser')) return { kind: 'library' };
  return null;
}

/** Lights up whatever is under the pointer; null clears it. */
let lit: HTMLElement | null = null;
export function light(x: number | null, y = 0) {
  const el = x == null ? null : document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-deck-drop], [data-timeline-drop], [data-queue-row], [data-queue-drop], [data-playlist-drop]') ?? null;
  if (el === lit) return;
  lit?.removeAttribute('data-drop-over');
  lit = el;
  lit?.setAttribute('data-drop-over', '');
}

/**
 * Starts a drag from a row once the pointer has moved a few pixels, so a click stays a click.
 * `drop` gets where it landed.
 */
export function dragRow(event: React.PointerEvent, track: DjTrack, drop: (target: DropTarget) => void) {
  if (event.button !== 0 || (event.target as HTMLElement).closest('button, input, a')) return;
  // Without this WebKit starts selecting text or its own drag, and the release never arrives.
  event.preventDefault();
  const row = event.currentTarget as HTMLElement;
  const pointer = event.pointerId;
  try { row.setPointerCapture(pointer); } catch { /* Already released. */ }
  const start = { x: event.clientX, y: event.clientY };
  let ghost: HTMLDivElement | null = null;
  const move = (e: PointerEvent) => {
    if (!ghost) {
      if (Math.hypot(e.clientX - start.x, e.clientY - start.y) < 5) return;
      ghost = document.createElement('div');
      ghost.className = 'dj-drag-ghost';
      ghost.textContent = track.artist ? `${track.name} — ${track.artist}` : track.name;
      document.body.appendChild(ghost);
      document.body.dataset.dragging = '';
    }
    ghost.style.transform = `translate(${e.clientX + 12}px, ${e.clientY + 10}px)`;
    light(e.clientX, e.clientY);
  };
  let done = false;
  const end = (e: PointerEvent) => {
    if (done || e.pointerId !== pointer) return;
    done = true;
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', end);
    window.removeEventListener('pointercancel', end);
    row.removeEventListener('lostpointercapture', end);
    try { row.releasePointerCapture(pointer); } catch { /* Already released. */ }
    light(null);
    delete document.body.dataset.dragging;
    if (!ghost) return;
    ghost.remove();
    if (e.type === 'pointerup') drop(targetAt(e.clientX, e.clientY));
  };
  window.addEventListener('pointermove', move);
  window.addEventListener('pointerup', end);
  window.addEventListener('pointercancel', end);
  row.addEventListener('lostpointercapture', end);
}
