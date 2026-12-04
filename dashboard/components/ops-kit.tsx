"use client";

import { ReactNode, useEffect, useState } from "react";
import { Btn, Tabs, useToast } from "./ui";
import type { Point } from "./chart";
import { num } from "@/lib/format";

/**
 * Parts shared by the jobs and logs pages. Everything here counts or buckets rows the page already loaded;
 * nothing makes up a number.
 */

/** Now, a tick at a time, so a time window moves with the clock. */
export function useNow(every = 10_000) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), every);
    return () => clearInterval(t);
  }, [every]);
  return now;
}

/** `n` buckets of `step` ms ending at the one holding `now`, each row counted in its class (-1: not counted). */
export function bucket<T>(rows: T[], at: (r: T) => number, classify: (r: T) => number, classes: number, step: number, n: number, now: number): Point[] {
  const start = Math.floor(now / step) * step - (n - 1) * step;
  const pts: Point[] = Array.from({ length: n }, (_, i) => ({ at: start + i * step, values: Array<number>(classes).fill(0) }));
  for (const r of rows) {
    const i = Math.floor((at(r) - start) / step);
    const k = classify(r);
    if (i >= 0 && i < n && k >= 0 && k < classes) pts[i].values[k] = (pts[i].values[k] ?? 0) + 1;
  }
  return pts;
}

/** The value at quantile `q` of an ascending list, or null when it is empty. */
export function quantile(sorted: number[], q: number): number | null {
  if (!sorted.length) return null;
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil(sorted.length * q) - 1))];
}

/** Counts of each key, largest first. */
export function countBy<T>(rows: T[], key: (r: T) => string | null | undefined): [string, number][] {
  const m = new Map<string, number>();
  for (const r of rows) {
    const k = key(r);
    if (k != null) m.set(k, (m.get(k) ?? 0) + 1);
  }
  return [...m.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}

/** A set toggled one value at a time. */
export function flip<V>(set: Set<V>, v: V): Set<V> {
  const n = new Set(set);
  if (n.has(v)) n.delete(v);
  else n.add(v);
  return n;
}

/** A small copy button for an id or a URL; the app shows its aria-label as a tooltip. */
export function CopyBtn({ text, what }: { text: string; what: string }) {
  const toast = useToast();
  return (
    <Btn
      kind="ghost"
      iconOnly
      small
      icon="copy"
      aria-label={`Copy ${what}`}
      onClick={(e) => {
        e.stopPropagation();
        void navigator.clipboard?.writeText(text);
        toast.ok(`Copied ${text.length > 48 ? what : text}`);
      }}
    />
  );
}

/**
 * A facet: options with their counts and a bar against the largest. Pressing an option narrows to it; several
 * pressed narrow to any of them.
 */
export function Facet({
  title,
  options,
  on,
  onToggle,
  onClear,
  mono,
  limit = 8,
}: {
  title: string;
  options: { key: string; label?: ReactNode; n: number; tone?: string }[];
  on: Set<string>;
  onToggle: (k: string) => void;
  onClear?: () => void;
  mono?: boolean;
  limit?: number;
}) {
  const [more, setMore] = useState(false);
  const max = Math.max(1, ...options.map((o) => o.n));
  const shown = more ? options : options.slice(0, limit);
  return (
    <div className="op-facet" role="group" aria-label={title}>
      <div className="op-facet-h">
        <h3>{title}</h3>
        <span className="sp" />
        {on.size > 0 && onClear && (
          <button type="button" className="op-link" onClick={onClear}>
            Clear
          </button>
        )}
      </div>
      {!options.length && <p className="op-facet-none">None in range</p>}
      <ul>
        {shown.map((o) => (
          <li key={o.key}>
            <button type="button" aria-pressed={on.has(o.key)} onClick={() => onToggle(o.key)} className={mono ? "mono" : undefined}>
              <span className={`op-facet-l ellipsis ${o.tone ?? ""}`}>{o.label ?? o.key}</span>
              <b className="num">{num(o.n)}</b>
              <span className="op-facet-bar" aria-hidden="true">
                <i style={{ width: `${(o.n / max) * 100}%` }} />
              </span>
            </button>
          </li>
        ))}
      </ul>
      {options.length > limit && (
        <button type="button" className="op-link op-facet-more" onClick={() => setMore(!more)}>
          {more ? "Fewer" : `${options.length - limit} more`}
        </button>
      )}
    </div>
  );
}

export type Density = "comfortable" | "compact";

export function DensityPick({ value, onChange }: { value: Density; onChange: (v: Density) => void }) {
  return (
    <Tabs
      small
      label="Row density"
      value={value}
      onChange={onChange}
      tabs={[
        { id: "comfortable", label: "Comfortable" },
        { id: "compact", label: "Compact" },
      ]}
    />
  );
}

/** A keyboard hint: the key as it is pressed. */
export function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="op-kbd">{children}</kbd>;
}
