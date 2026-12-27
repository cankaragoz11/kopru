// "Is there a newer version?" Asked only when the user presses the button: nothing is sent but the request itself.
const API = 'https://api.github.com/repos/cankaragoz11/kopru/releases/latest';
export const RELEASE_PAGE = 'https://github.com/cankaragoz11/kopru/releases/latest';

const parts = (v: unknown): number[] | null => {
  const m = typeof v === 'string' ? /^v?(\d{1,5})\.(\d{1,5})\.(\d{1,5})$/.exec(v.trim()) : null;
  return m ? m.slice(1).map(Number) : null;
};

/** The newer version as "1.2.0", or null when `current` is up to date (or either version can't be read). */
export function newerThan(current: string, tag: unknown): string | null {
  const a = parts(current);
  const b = parts(tag);
  if (!a || !b) return null;
  const i = b.findIndex((n, k) => n !== a[k]);
  return i >= 0 && b[i] > a[i] ? b.join('.') : null;
}

/** Throws when GitHub can't be reached or answers with something else. */
export async function findUpdate(current: string, get: typeof fetch = fetch): Promise<string | null> {
  const res = await get(API, { credentials: 'omit', referrerPolicy: 'no-referrer', signal: AbortSignal.timeout(10_000) });
  if (!res.ok) throw new Error(`GitHub ${res.status}`);
  const tag = ((await res.json()) as { tag_name?: unknown }).tag_name;
  if (!parts(tag)) throw new Error('unexpected answer');
  return newerThan(current, tag);
}
