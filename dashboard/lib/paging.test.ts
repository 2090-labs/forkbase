// node --test: runs paged with `before`, events with an advancing `after`, and stale answers dropped.
import { test } from "node:test";
import assert from "node:assert/strict";
import { collect, drainEvents, eventCursor, latest } from "./paging.ts";

test("collect follows `next` past the first page, and stops where asked", async () => {
  const all = Array.from({ length: 1234 }, (_, i) => `r${i}`);
  const get = async (c: string | null) => {
    const at = c ? all.indexOf(c) + 1 : 0;
    const items = all.slice(at, at + 500);
    return { items, next: items.length === 500 ? items[items.length - 1] : null };
  };
  const every = await collect(get, 40);
  assert.equal(every.items.length, 1234);
  assert.equal(every.next, null);
  const two = await collect(get, 2);
  assert.deepEqual([two.items.length, two.next], [1000, "r999"]);
});

test("the event cursor is the server's when it gives one, else the last event's time", () => {
  assert.equal(eventCursor([], "5:x"), null);
  assert.equal(eventCursor([{ id: "a", created_at: 7 }], "7:a"), "7:a");
  assert.equal(eventCursor([{ id: "a", created_at: 7 }], undefined), "7");
});

test("drainEvents reads past 1,000 events, then polls from the last", async () => {
  // 2,500 events, many sharing a millisecond, served with a (created_at, id) cursor
  const evs = Array.from({ length: 2500 }, (_, i) => ({ id: `e${String(i).padStart(5, "0")}`, created_at: 1000 + Math.floor(i / 7) }));
  const key = (e: { id: string; created_at: number }) => `${e.created_at}:${e.id}`;
  const get = async (after: string) => {
    const [t, id] = after.split(":");
    const rest = evs.filter((e) => e.created_at > +t || (id !== undefined && e.created_at === +t && e.id > id));
    const page = rest.slice(0, 1000);
    return { events: page, next: page.length ? key(page[page.length - 1]) : after };
  };
  const got = await drainEvents(get, "0", 1000);
  assert.equal(got.events.length, 2500);
  assert.equal(new Set(got.events.map((e) => e.id)).size, 2500);
  evs.push({ id: "e99999", created_at: 99_999 });
  const again = await drainEvents(get, got.cursor, 1000);
  assert.deepEqual(again.events.map((e) => e.id), ["e99999"]);
});

test("a late listing of the folder left behind is dropped", () => {
  let shown = "b\u0000a/";
  const req = latest(() => shown);
  const slow = req.begin(shown);
  shown = "b\u0000c/";
  const fast = req.begin(shown);
  assert.equal(req.current(fast), true);
  assert.equal(req.current(slow), false, "the old folder's answer must not replace the open one");
  // a request begun from an old closure for the old folder doesn't make the open folder's answer stale
  const stale = req.begin("b\u0000a/");
  assert.equal(req.current(fast), true);
  assert.equal(req.current(stale), false);
  // a second listing of the same folder supersedes the first
  const again = req.begin(shown);
  assert.equal(req.current(fast), false);
  assert.equal(req.current(again), true);
});
