/**
 * Paging the API's lists past one page: runs newest first (`before`), events oldest first (`after`), and a guard that
 * keeps a late answer from replacing a newer one. Pure, so it is tested on its own (`paging.test.ts`).
 */

/** One page of a list: its items and the cursor of the page after it (none: the last page). */
export type Page<T> = { items: T[]; next: string | null };

/**
 * Pages from the first one (no cursor) on, each with the cursor the one before it gave, until a page has no `next` or
 * `pages` pages are in: every item, in the server's order, and the cursor where it stopped (null: nothing more).
 */
export async function collect<T>(get: (cursor: string | null) => Promise<Page<T>>, pages: number): Promise<Page<T>> {
  const items: T[] = [];
  let cursor: string | null = null;
  for (let i = 0; i < Math.max(1, pages); i++) {
    const p = await get(cursor);
    items.push(...p.items);
    cursor = p.next;
    if (!cursor) break;
  }
  return { items, next: cursor };
}

/** An agent event as `/agents/v1/events` lists it (oldest first). */
export type Ev = { id: string; created_at: number };

/**
 * The `after` for the events after this page: the server's `next` when it gives one (`<created_at>:<id>`, exact even
 * when events share a millisecond), else the last event's time (an older server pages by time alone). Null for an
 * empty page: the cursor stays where it was.
 */
export function eventCursor(events: Ev[], next: string | null | undefined): string | null {
  if (!events.length) return null;
  return next || String(events[events.length - 1].created_at);
}

/**
 * Every event after `cursor`, a page of `limit` at a time, until a short page (caught up) or `pages` pages: the events,
 * oldest first, and the cursor to poll from next.
 */
export async function drainEvents<E extends Ev>(
  get: (after: string) => Promise<{ events: E[]; next?: string | null }>,
  cursor: string,
  limit: number,
  pages = 50,
): Promise<{ events: E[]; cursor: string }> {
  const out: E[] = [];
  for (let i = 0; i < pages; i++) {
    const p = await get(cursor);
    const c = eventCursor(p.events, p.next);
    if (c) cursor = c;
    out.push(...p.events);
    if (p.events.length < limit) break;
  }
  return { events: out, cursor };
}

/**
 * The newest request for what is shown now wins. `live()` names what is shown (a bucket and folder, say); `begin(key)`
 * before a request, `current(token)` when its answer comes. An answer is dropped when what is shown has moved on to
 * another key, or when a newer request for the same key was begun. A late request for a key no longer shown never
 * makes the shown key's answers stale.
 */
export function latest(live: () => string) {
  const last = new Map<string, number>();
  let n = 0;
  return {
    begin(key: string) {
      last.set(key, ++n);
      return { n, key };
    },
    current(t: { n: number; key: string }) {
      return t.key === live() && last.get(t.key) === t.n;
    },
  };
}
