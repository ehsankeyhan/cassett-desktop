import { useEffect, useLayoutEffect, useRef, useState } from 'react';

/** A right-click menu in the console's own look. `'-'` is a divider; `items` opens a submenu. */
export type MenuItem = '-' | { label: string; hint?: string; disabled?: boolean; danger?: boolean; onSelect?: () => void; items?: MenuItem[] };
export type MenuState = { x: number; y: number; items: MenuItem[] } | null;

function List({ items, x, y, beside, onDone }: { items: MenuItem[]; x: number; y: number; beside?: DOMRect; onDone: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState({ left: x, top: y, shown: false });
  const [open, setOpen] = useState<{ index: number; rect: DOMRect } | null>(null);
  // Kept on screen: a menu near an edge opens the other way.
  useLayoutEffect(() => {
    const box = ref.current?.getBoundingClientRect();
    if (!box) return;
    let left = x, top = y;
    if (left + box.width > window.innerWidth - 6) left = beside ? Math.max(6, beside.left - box.width + 2) : Math.max(6, window.innerWidth - box.width - 6);
    if (top + box.height > window.innerHeight - 6) top = Math.max(6, window.innerHeight - box.height - 6);
    setPlace({ left, top, shown: true });
  }, [x, y, beside]);
  return (
    <div ref={ref} className="dj-menu" role="menu" dir="auto" style={{ left: place.left, top: place.top, visibility: place.shown ? 'visible' : 'hidden' }}>
      {items.map((item, i) => item === '-' ? <hr key={i} /> : (
        <button key={i} type="button" role="menuitem" disabled={item.disabled} data-danger={item.danger || undefined} data-open={open?.index === i || undefined}
          onPointerEnter={e => setOpen(item.items && !item.disabled ? { index: i, rect: e.currentTarget.getBoundingClientRect() } : null)}
          onClick={e => {
            if (item.items) { setOpen({ index: i, rect: e.currentTarget.getBoundingClientRect() }); return; }
            onDone();
            item.onSelect?.();
          }}>
          <span className="dj-menu__label">{item.label}</span>
          {item.hint && <span className="dj-menu__hint">{item.hint}</span>}
          {item.items && <span className="dj-menu__more" aria-hidden="true">▸</span>}
        </button>
      ))}
      {open && (() => {
        const item = items[open.index];
        return item !== '-' && item.items ? <List items={item.items} x={open.rect.right - 2} y={open.rect.top - 5} beside={open.rect} onDone={onDone} /> : null;
      })()}
    </div>
  );
}

export default function ContextMenu({ menu, onClose }: { menu: MenuState; onClose: () => void }) {
  useEffect(() => {
    if (!menu) return;
    const outside = (e: Event) => { if (!(e.target as HTMLElement | null)?.closest?.('.dj-menu')) onClose(); };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') onClose(); };
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('wheel', outside, true);
    window.addEventListener('keydown', key);
    window.addEventListener('blur', onClose);
    window.addEventListener('resize', onClose);
    return () => {
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('wheel', outside, true);
      window.removeEventListener('keydown', key);
      window.removeEventListener('blur', onClose);
      window.removeEventListener('resize', onClose);
    };
  }, [menu, onClose]);
  if (!menu) return null;
  return <List key={`${menu.x}:${menu.y}`} items={menu.items} x={menu.x} y={menu.y} onDone={onClose} />;
}
