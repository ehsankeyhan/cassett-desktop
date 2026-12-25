import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { DRAG_TYPE } from '@/components/dj/Browser';
import { enqueue } from '@/lib/dj/queue';
import { openFolder } from './desktop';
import { toLocalTrack, type LocalRow } from './library';

/**
 * The window keeps the system's drag and drop for files that come in from Finder, so a page gets
 * none of its own. The console drags songs with it, everywhere: here the same events are made
 * from the pointer, and its own code answers them as in a browser.
 */
const send = (type: string, to: EventTarget, at: { clientX: number; clientY: number }, dataTransfer: DataTransfer, relatedTarget: EventTarget | null = null) =>
  !to.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, composed: true, clientX: at.clientX, clientY: at.clientY, dataTransfer, relatedTarget }));

function follow(data: DataTransfer) {
  let over: Element | null = null, taken = false;
  return {
    move(at: { clientX: number; clientY: number }) {
      const now = document.elementFromPoint(at.clientX, at.clientY);
      if (now !== over) {
        if (now) send('dragenter', now, at, data);
        if (over) send('dragleave', over, at, data, now);
        over = now;
      }
      taken = !!over && send('dragover', over, at, data);
    },
    drop(at: { clientX: number; clientY: number }) { if (over) send(taken ? 'drop' : 'dragleave', over, at, data); over = null; },
    leave(at: { clientX: number; clientY: number }) { if (over) send('dragleave', over, at, data); over = null; },
  };
}

export function installDrag() {
  const inside = (e: Event) => (e.target as Element | null)?.closest?.('.dj') ?? null;
  // The browser's own drag would take the pointer away, and never drop.
  addEventListener('dragstart', e => { if (e.isTrusted && inside(e)) e.preventDefault(); }, true);
  addEventListener('pointerdown', start => {
    const row = (start.target as Element).closest?.<HTMLElement>('[draggable=true]');
    if (start.button !== 0 || start.pointerType === 'touch' || !row || !inside(start) || (start.target as Element).closest('input, select, .dj-table__load, .dj-row-queue')) return;
    let ghost: HTMLElement | null = null, drag: ReturnType<typeof follow> | null = null;
    const move = (e: PointerEvent) => {
      if (!drag) {
        if (Math.hypot(e.clientX - start.clientX, e.clientY - start.clientY) < 5) return;
        const data = new DataTransfer();
        if (send('dragstart', row, start, data)) { end(e); return; }
        drag = follow(data);
        ghost = Object.assign(document.createElement('div'), { className: 'dj-drag-ghost' });
        const raw = data.getData(DRAG_TYPE), song = raw && JSON.parse(raw) as { name: string; artist?: string };
        ghost.textContent = song ? [song.name, song.artist].filter(Boolean).join(' – ') : row.textContent;
        document.body.append(ghost);
        document.body.dataset.dragging = '';
        getSelection()?.removeAllRanges();
      }
      ghost!.style.transform = `translate(${e.clientX + 12}px, ${e.clientY + 10}px)`;
      drag.move(e);
    };
    const end = (e: PointerEvent) => {
      for (const [type, fn] of [['pointermove', move], ['pointerup', end], ['pointercancel', end]] as const) removeEventListener(type, fn);
      if (!drag) return;
      ghost?.remove();
      delete document.body.dataset.dragging;
      if (e.type === 'pointerup') { drag.move(e); drag.drop(e); } else drag.leave(e);
      send('dragend', row, e, new DataTransfer());
      // The click that ends a drag is none.
      const no = (click: Event) => { click.stopPropagation(); click.preventDefault(); };
      addEventListener('click', no, { capture: true, once: true });
      setTimeout(() => removeEventListener('click', no, true), 0);
    };
    addEventListener('pointermove', move);
    addEventListener('pointerup', end);
    addEventListener('pointercancel', end);
  }, true);

  // From Finder: a song goes to the deck it is dropped on, more of them to the queue, and a folder joins the library.
  let files: ReturnType<typeof follow> | null = null, last = { clientX: 0, clientY: 0 };
  void getCurrentWebview().onDragDropEvent(async ({ payload: p }) => {
    if (!document.querySelector('.dj')) return;
    if (p.type === 'leave') { files?.leave(last); files = null; return; }
    const ratio = devicePixelRatio || 1, at = last = { clientX: p.position.x / ratio, clientY: p.position.y / ratio };
    if (p.type !== 'drop') {
      if (!files) { const some = new DataTransfer(); some.setData(DRAG_TYPE, ''); files = follow(some); }
      files.move(at);
      return;
    }
    files?.leave(at);
    files = null;
    const dropped = await invoke<{ folders: string[]; tracks: LocalRow[] }>('library_drop', { paths: p.paths }).catch(() => null);
    if (!dropped) return;
    const songs = dropped.tracks.map(toLocalTrack), first = songs[0], target = document.elementFromPoint(at.clientX, at.clientY);
    if (first && target && !target.closest('.dj-browser, .dj-side, .dj-auto')) {
      const data = new DataTransfer();
      data.setData(DRAG_TYPE, JSON.stringify(first));
      const deck = follow(data);
      deck.move(at);
      deck.drop(at);
      enqueue(songs.slice(1));
    } else if (first) enqueue(songs);
    for (const folder of dropped.folders) await openFolder(folder).catch(() => undefined);
  });
}
