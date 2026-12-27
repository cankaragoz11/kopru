// Game keys: PC keys that touch fixed points of the phone screen. Everything
// here is plain logic; the overlay (ui/KeyOverlay.tsx) draws and edits it.

import { MotionAction } from './protocol';

/** Positions are fractions of the picture, so a layout fits every phone. */
export interface TapItem {
  kind: 'tap';
  /** KeyboardEvent.code: the physical key, whatever the keyboard language. */
  code: string;
  /** What is printed on that key on this keyboard. */
  label: string;
  x: number;
  y: number;
}

export interface StickItem {
  kind: 'stick';
  /** Up, left, down, right. */
  codes: [string, string, string, string];
  x: number;
  y: number;
  /** How far the finger is pulled, as a fraction of the short side. */
  r: number;
}

export type KeyItem = TapItem | StickItem;

export interface Layout {
  id: string;
  name: string;
  items: KeyItem[];
}

export interface Layouts {
  current: string;
  list: Layout[];
}

export const WASD: StickItem['codes'] = ['KeyW', 'KeyA', 'KeyS', 'KeyD'];
export const ARROWS: StickItem['codes'] = ['ArrowUp', 'ArrowLeft', 'ArrowDown', 'ArrowRight'];

/** Android follows at most ten fingers; the mouse keeps one. */
export const MAX_FINGERS = 9;
const MAX_ITEMS = 30;

const clamp = (v: number, lo = 0, hi = 1) => Math.min(hi, Math.max(lo, v));

const NAMES: Record<string, string> = {
  ArrowUp: '↑',
  ArrowLeft: '←',
  ArrowDown: '↓',
  ArrowRight: '→',
  Space: '␣',
  Enter: '⏎',
  NumpadEnter: '⏎',
  Tab: '⇥',
  Backspace: '⌫',
  ShiftLeft: '⇧',
  ShiftRight: '⇧',
  ControlLeft: 'Ctrl',
  ControlRight: 'Ctrl',
  AltLeft: 'Alt',
  AltRight: 'Alt',
};

/** Short text for a key cap. */
export function keyLabel(code: string, key = ''): string {
  if (NAMES[code]) return NAMES[code];
  if ([...key].length === 1 && key.trim()) return key === 'i' ? 'İ' : key === 'ı' ? 'I' : key.toUpperCase();
  return code.replace(/^(Key|Digit|Numpad)/, '').slice(0, 5);
}

/** Keys the window or Windows itself needs. */
export function canMap(code: string): boolean {
  return code !== '' && !/^(Escape|Meta|OS|F11|ContextMenu|PrintScreen|Unidentified)/.test(code);
}

export function codesOf(item: KeyItem): string[] {
  return item.kind === 'tap' ? [item.code] : item.codes;
}

/** Puts an item in the layout; a key belongs to one item only. */
export function place(items: KeyItem[], item: KeyItem): KeyItem[] {
  const mine = codesOf(item);
  const rest = items.filter((i) => !codesOf(i).some((c) => mine.includes(c)));
  return rest.length >= MAX_ITEMS ? items : [...rest, { ...item, x: clamp(item.x), y: clamp(item.y) }];
}

// ------------------------------------------------------------------ playing

export type Touch = (action: number, finger: number, x: number, y: number) => void;

interface Finger {
  id: number;
  x: number;
  y: number;
}

/** Turns key presses into fingers on the screen. */
export class KeyMapper {
  private held = new Set<string>();
  private fingers = new Map<KeyItem, Finger>();

  constructor(
    private items: KeyItem[],
    private touch: Touch,
    /** Picture size, for round sticks on a picture that is not square. */
    private size: () => { w: number; h: number },
  ) {}

  /** True when the key belongs to the layout (and must not be typed). */
  down(code: string): boolean {
    const item = this.items.find((i) => codesOf(i).includes(code));
    if (!item) return false;
    if (this.held.has(code)) return true;
    this.held.add(code);
    if (item.kind === 'tap') this.press(item, item.x, item.y);
    else this.steer(item);
    return true;
  }

  up(code: string): boolean {
    const item = this.items.find((i) => codesOf(i).includes(code));
    if (!item) return false;
    this.held.delete(code);
    if (item.kind === 'tap') this.lift(item);
    else this.steer(item);
    return true;
  }

  /** Lifts every finger (window lost focus, layout changed). */
  release() {
    this.held.clear();
    for (const item of [...this.fingers.keys()]) this.lift(item);
  }

  private press(item: KeyItem, x: number, y: number): boolean {
    if (this.fingers.has(item)) return true;
    if (this.fingers.size >= MAX_FINGERS) return false;
    const used = new Set([...this.fingers.values()].map((f) => f.id));
    let id = 0;
    while (used.has(id)) id++;
    this.fingers.set(item, { id, x, y });
    this.touch(MotionAction.Down, id, x, y);
    return true;
  }

  private lift(item: KeyItem) {
    const f = this.fingers.get(item);
    if (!f) return;
    this.fingers.delete(item);
    this.touch(MotionAction.Up, f.id, f.x, f.y);
  }

  private steer(item: StickItem) {
    const on = item.codes.map((c) => (this.held.has(c) ? 1 : 0));
    const dx = on[3] - on[1];
    const dy = on[2] - on[0];
    if (!dx && !dy) {
      this.lift(item);
      return;
    }
    if (!this.press(item, item.x, item.y)) return;
    const { w, h } = this.size();
    const reach = (item.r * Math.min(w, h)) / Math.hypot(dx, dy);
    const f = this.fingers.get(item)!;
    // Two steps: many games start a stick only after they have seen it move.
    const [fromX, fromY] = [f.x, f.y];
    const toX = clamp(item.x + (dx * reach) / (w || 1));
    const toY = clamp(item.y + (dy * reach) / (h || 1));
    for (const part of [0.5, 1]) {
      f.x = fromX + (toX - fromX) * part;
      f.y = fromY + (toY - fromY) * part;
      this.touch(MotionAction.Move, f.id, f.x, f.y);
    }
  }
}

// ------------------------------------------------------------------ storage

const STORE = 'kopru.keys';

const num = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const str = (v: unknown): v is string => typeof v === 'string';

/** Reads saved layouts and drops whatever does not look right. */
export function parseLayouts(raw: string | null): Layouts {
  let data: unknown;
  try {
    data = JSON.parse(raw ?? '');
  } catch {
    data = null;
  }
  const d = (data ?? {}) as { current?: unknown; list?: unknown };
  const list: Layout[] = [];
  for (const l of Array.isArray(d.list) ? d.list.slice(0, 50) : []) {
    if (!l || !str(l.id) || !l.id || !str(l.name) || !Array.isArray(l.items)) continue;
    if (list.some((x) => x.id === l.id)) continue;
    let items: KeyItem[] = [];
    for (const i of l.items as Record<string, unknown>[]) {
      if (!i || !num(i.x) || !num(i.y)) continue;
      const at = { x: i.x, y: i.y };
      if (i.kind === 'tap' && str(i.code) && canMap(i.code) && str(i.label)) {
        items = place(items, { kind: 'tap', code: i.code, label: i.label.slice(0, 5), ...at });
      } else if (i.kind === 'stick' && Array.isArray(i.codes) && i.codes.length === 4 && i.codes.every((c) => str(c) && canMap(c)) && num(i.r)) {
        items = place(items, { kind: 'stick', codes: i.codes as StickItem['codes'], r: clamp(i.r, 0.05, 0.4), ...at });
      }
    }
    list.push({ id: l.id, name: l.name.slice(0, 40), items });
  }
  const current = str(d.current) && list.some((l) => l.id === d.current) ? d.current : (list[0]?.id ?? '');
  return { current, list };
}

export function loadLayouts(): Layouts {
  return parseLayouts(localStorage.getItem(STORE));
}

export function saveLayouts(l: Layouts) {
  localStorage.setItem(STORE, JSON.stringify(l));
}

export function newLayout(name: string, taken: Layout[]): Layout {
  let n = 1;
  while (taken.some((l) => l.id === `k${n}`)) n++;
  return { id: `k${n}`, name, items: [] };
}
