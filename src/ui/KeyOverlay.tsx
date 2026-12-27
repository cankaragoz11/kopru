import { useEffect, useRef } from 'react';
import { Trash, X } from '@phosphor-icons/react';
import { ARROWS, canMap, codesOf, keyLabel, place, WASD, type KeyItem, type Layout } from '../mirror/keymap';
import { useT } from '../store';

interface OverlayProps {
  items: KeyItem[];
  editing: boolean;
  /** Shorter side of the picture in CSS pixels. */
  shortSide: number;
  onChange: (items: KeyItem[]) => void;
}

/** The key caps on the phone picture; while editing they can be added, dragged and removed. */
export function KeyOverlay({ items, editing, shortSide, onChange }: OverlayProps) {
  const t = useT();
  const ref = useRef<HTMLDivElement>(null);
  const mouse = useRef<{ x: number; y: number } | null>(null);
  const drag = useRef<{ codes: string; dx: number; dy: number } | null>(null);
  const now = useRef({ items, onChange });
  now.current = { items, onChange };

  const at = (e: { clientX: number; clientY: number }) => {
    const r = ref.current!.getBoundingClientRect();
    return { x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height };
  };

  // A key press puts that key where the mouse is.
  useEffect(() => {
    if (!editing) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement).closest?.('input, select') || e.repeat || !canMap(e.code)) return;
      // Tab, Enter and Space keep working on the buttons unless the mouse is on the phone.
      if (!mouse.current) return;
      e.preventDefault();
      e.stopPropagation();
      now.current.onChange(place(now.current.items, { kind: 'tap', code: e.code, label: keyLabel(e.code, e.key), ...mouse.current }));
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [editing]);

  const idOf = (i: KeyItem) => codesOf(i).join();

  return (
    <div
      ref={ref}
      className={`key-overlay${editing ? ' editing' : ''}`}
      onPointerLeave={() => (mouse.current = null)}
      onPointerMove={(e) => {
        mouse.current = at(e);
        const d = drag.current;
        if (d) onChange(items.map((i) => (idOf(i) === d.codes ? { ...i, x: clamp01(mouse.current!.x - d.dx), y: clamp01(mouse.current!.y - d.dy) } : i)));
      }}
      onPointerUp={() => (drag.current = null)}
      onPointerCancel={() => (drag.current = null)}
      onContextMenu={(e) => e.preventDefault()}
    >
      {items.map((i) => (
        <div
          key={idOf(i)}
          className={`key-cap ${i.kind}`}
          style={{ left: `${i.x * 100}%`, top: `${i.y * 100}%`, ...(i.kind === 'stick' && { width: 2 * i.r * shortSide, height: 2 * i.r * shortSide }) }}
          onPointerDown={(e) => {
            if (!editing || e.button !== 0 || (e.target as HTMLElement).closest('button')) return;
            const p = at(e);
            drag.current = { codes: idOf(i), dx: p.x - i.x, dy: p.y - i.y };
            ref.current!.setPointerCapture(e.pointerId);
          }}
        >
          {i.kind === 'tap' ? (
            <b>{i.label}</b>
          ) : (
            i.codes.map((c, n) => (
              <b key={c} className={`d${n}`}>
                {keyLabel(c)}
              </b>
            ))
          )}
          {editing && (
            <button title={t('keys.remove')} onClick={() => onChange(items.filter((x) => x !== i))}>
              <X size={10} weight="bold" />
            </button>
          )}
        </div>
      ))}
    </div>
  );
}

const clamp01 = (v: number) => Math.min(1, Math.max(0, v));

interface BarProps {
  layout: Layout;
  all: Layout[];
  onPick: (id: string) => void;
  onNew: () => void;
  onDelete: () => void;
  onChange: (l: Layout) => void;
  onDone: () => void;
}

/** The controls under the phone while editing. */
export function KeyBar({ layout, all, onPick, onNew, onDelete, onChange, onDone }: BarProps) {
  const t = useT();
  const stick = (codes: typeof WASD) => onChange({ ...layout, items: place(layout.items, { kind: 'stick', codes, x: 0.17, y: 0.72, r: 0.14 }) });
  return (
    <div className="key-bar">
      <p>{t('keys.how')}</p>
      <div className="row">
        <button className="btn sm" onClick={() => stick(WASD)}>
          {t('keys.wasd')}
        </button>
        <button className="btn sm" onClick={() => stick(ARROWS)}>
          {t('keys.arrows')}
        </button>
      </div>
      <div className="row">
        <input className="input" aria-label={t('keys.name')} value={layout.name} maxLength={40} onChange={(e) => onChange({ ...layout, name: e.target.value })} />
        {all.length > 1 && (
          <select className="select" aria-label={t('keys.pick')} value={layout.id} onChange={(e) => onPick(e.target.value)}>
            {all.map((l) => (
              <option key={l.id} value={l.id}>
                {l.name || t('keys.unnamed')}
              </option>
            ))}
          </select>
        )}
        <button className="btn sm" onClick={onNew}>
          {t('keys.new')}
        </button>
        <button className="icon-btn" title={t('keys.delete')} onClick={onDelete}>
          <Trash size={17} />
        </button>
        <button className="btn sm primary" onClick={onDone}>
          {t('keys.done')}
        </button>
      </div>
    </div>
  );
}
