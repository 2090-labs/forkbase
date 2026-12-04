"use client";

import { ReactNode } from "react";
import { Run } from "@/lib/api";
import { useKey } from "@/lib/hooks";
import { ago } from "@/lib/format";

/** The colour each run status takes in bars and legends. */
export const RUN_COLOR: Record<string, string> = {
  open: "var(--info)",
  merging: "var(--info)",
  held: "var(--warning)",
  merged: "var(--success)",
  rejected: "var(--destructive)",
  undone: "var(--violet)",
  discarded: "var(--fg-muted)",
  expired: "var(--fg-lighter)",
};

export const RUN_ORDER = ["open", "held", "merged", "rejected", "undone", "discarded", "expired"] as const;

export const cap = (s: string) => (s ? s[0].toUpperCase() + s.slice(1) : s);

/** The server caps a list of runs at this many, newest first. */
export const RUN_LIMIT = 500;

const DAY = 86_400_000;

/** Counts of timestamps per day, oldest day first, the last being today (local time). */
export function perDay(ts: number[], days = 14): number[] {
  const end = new Date();
  end.setHours(0, 0, 0, 0);
  const start = end.getTime() - (days - 1) * DAY;
  const out = new Array(days).fill(0);
  for (const t of ts) {
    const i = Math.floor((t - start) / DAY);
    if (i >= 0 && i < days) out[i]++;
  }
  return out;
}

/** Counts of runs by status. */
export function byStatus(runs: Run[]): Record<string, number> {
  const m: Record<string, number> = {};
  for (const r of runs) m[r.status] = (m[r.status] ?? 0) + 1;
  return m;
}

/** Merged out of the runs decided (merged, rejected, undone), as a percentage; null when none were decided. */
export function mergeRate(c: Record<string, number>): number | null {
  const merged = (c.merged ?? 0) + (c.undone ?? 0);
  const decided = merged + (c.rejected ?? 0);
  return decided ? (merged / decided) * 100 : null;
}

/** Counts of items by a key, largest first. */
export function countBy<T>(xs: T[], key: (x: T) => string): [string, number][] {
  const m = new Map<string, number>();
  for (const x of xs) {
    const k = key(x);
    m.set(k, (m.get(k) ?? 0) + 1);
  }
  return [...m.entries()].sort((a, b) => b[1] - a[1]);
}

/** "/" focuses the page's search field (the one inside `.ag-find`). */
export function useSlashFind() {
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(".ag-find input");
    if (!el) return;
    e.preventDefault();
    el.focus();
  });
}

/** A search field wrapper `/` can find. */
export function Find({ children }: { children: ReactNode }) {
  return <span className="ag-find">{children}</span>;
}

/** An age, toned when it's been waiting long: over a day warns, over a week is bad. */
export function Age({ t, bare }: { t: number; bare?: boolean }) {
  const d = Date.now() - t;
  const tone = d > 7 * DAY ? "bad" : d > DAY ? "warn" : "";
  const s = ago(t);
  return <span className={`num ag-age ${tone}`}>{bare ? s.replace(" ago", "") : s}</span>;
}

/** Wait-time buckets for runs held now. */
export function waitBuckets(ts: number[]) {
  const now = Date.now();
  const b = [
    { key: "h1", label: "Under 1h", n: 0, color: "var(--success)" },
    { key: "d1", label: "1h to 1d", n: 0, color: "var(--info)" },
    { key: "w1", label: "1d to 7d", n: 0, color: "var(--warning)" },
    { key: "old", label: "Over 7d", n: 0, color: "var(--destructive)" },
  ];
  for (const t of ts) {
    const d = now - t;
    b[d < 3_600_000 ? 0 : d < DAY ? 1 : d < 7 * DAY ? 2 : 3].n++;
  }
  return b;
}

export function median(xs: number[]): number | null {
  if (!xs.length) return null;
  const s = [...xs].sort((a, b) => a - b);
  const m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

/** A duration in ms as "3m", "5h", "2d". */
export function span(ms: number | null): string {
  if (ms === null) return "—";
  const s = Math.round(ms / 1000);
  return s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m` : s < 86400 ? `${Math.floor(s / 3600)}h` : `${Math.floor(s / 86400)}d`;
}
