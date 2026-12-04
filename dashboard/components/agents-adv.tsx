"use client";

// Power-user parts shared by the agents pages: a run's changed rows from its outcome, runs per day stacked by status,
// a selection with bulk actions, CSV export and an expiry countdown. Everything here reads real run data.
import { ReactNode, useMemo, useState } from "react";
import { Run } from "@/lib/api";
import { num, when } from "@/lib/format";
import { cap, RUN_COLOR, RUN_ORDER } from "@/components/agents-core-kit";

const DAY = 86_400_000;

/** A run's outcome says what it changed, per table: "customers: 0 deleted, 4 updated, 0 inserted; orders: …". */
export type Changed = { ins: number; upd: number; del: number; tables: string[] };

export function changedOf(r: Pick<Run, "outcome">): Changed | null {
  const raw = r.outcome?.changes;
  if (typeof raw !== "string" || !raw.trim()) return null;
  const out: Changed = { ins: 0, upd: 0, del: 0, tables: [] };
  for (const part of raw.split(/;\s*/)) {
    const m = part.match(/^\s*([^:]+):\s*(.*)$/);
    if (!m) continue;
    const n = (w: string) => Number(m[2].match(new RegExp(`(\\d+)\\s+${w}`))?.[1] ?? 0);
    const [i, u, d] = [n("inserted"), n("updated"), n("deleted")];
    if (i + u + d === 0) continue;
    out.tables.push(m[1].trim());
    out.ins += i;
    out.upd += u;
    out.del += d;
  }
  return out;
}

/** +inserted ~updated −deleted, then the tables; a dash when the run changed nothing (or hasn't been proposed). */
export function ChangedCell({ c }: { c: Changed | null }) {
  if (!c || c.ins + c.upd + c.del === 0) return <span className="muted">—</span>;
  return (
    <span className="av-chg" title={`${num(c.ins)} inserted, ${num(c.upd)} updated, ${num(c.del)} deleted in ${c.tables.join(", ")}`}>
      {c.ins > 0 && <b className="ins">+{num(c.ins)}</b>}
      {c.upd > 0 && <b className="upd">~{num(c.upd)}</b>}
      {c.del > 0 && <b className="del">−{num(c.del)}</b>}
      <span className="mono muted ellipsis">{c.tables.join(", ")}</span>
    </span>
  );
}

/** Runs started per day for the last `days` days, each day's bar split by the runs' status now. */
export function DayStack({ runs, days = 14, height = 120 }: { runs: Run[]; days?: number; height?: number }) {
  const { cols, max, used } = useMemo(() => {
    const end = new Date();
    end.setHours(0, 0, 0, 0);
    const start = end.getTime() - (days - 1) * DAY;
    const cols: { t: number; by: Record<string, number>; n: number }[] = Array.from({ length: days }, (_, i) => ({ t: start + i * DAY, by: {}, n: 0 }));
    const used = new Set<string>();
    for (const r of runs) {
      const i = Math.floor((r.created_at - start) / DAY);
      if (i < 0 || i >= days) continue;
      cols[i].by[r.status] = (cols[i].by[r.status] ?? 0) + 1;
      cols[i].n++;
      used.add(r.status);
    }
    return { cols, max: Math.max(1, ...cols.map((c) => c.n)), used };
  }, [runs, days]);
  const order = RUN_ORDER.filter((s) => used.has(s));
  const fmt = (t: number) => new Date(t).toLocaleDateString("en-US", { month: "short", day: "numeric" });
  return (
    <div className="av-days">
      <div className="av-bars" style={{ height }} role="img" aria-label={`Runs started per day, last ${days} days`}>
        {cols.map((c) => (
          <div key={c.t} className="av-col" title={`${fmt(c.t)}: ${num(c.n)} ${c.n === 1 ? "run" : "runs"}${c.n ? " (" + order.filter((s) => c.by[s]).map((s) => `${num(c.by[s])} ${s}`).join(", ") + ")" : ""}`}>
            <div className="av-stack" style={{ height: `${(c.n / max) * 100}%` }}>
              {order.map((s) => (c.by[s] ? <i key={s} style={{ flexGrow: c.by[s], background: RUN_COLOR[s] }} /> : null))}
            </div>
          </div>
        ))}
      </div>
      <div className="av-axis">
        <span>{fmt(cols[0].t)}</span>
        <span>{fmt(cols[Math.floor(cols.length / 2)].t)}</span>
        <span>Today</span>
      </div>
      {order.length > 0 && (
        <div className="av-legend">
          {order.map((s) => (
            <span key={s}><i style={{ background: RUN_COLOR[s] }} />{cap(s)}</span>
          ))}
        </div>
      )}
    </div>
  );
}

/** A set of selected ids, kept to the ones still listed. */
export function useSelection(ids: string[]) {
  const [sel, setSel] = useState<Set<string>>(new Set());
  const live = useMemo(() => new Set([...sel].filter((id) => ids.includes(id))), [sel, ids]);
  return {
    sel: live,
    has: (id: string) => live.has(id),
    toggle: (id: string) =>
      setSel((s) => {
        const n = new Set(s);
        if (n.has(id)) n.delete(id);
        else n.add(id);
        return n;
      }),
    all: live.size > 0 && live.size === ids.length,
    some: live.size > 0 && live.size < ids.length,
    toggleAll: () => setSel(live.size === ids.length ? new Set() : new Set(ids)),
    clear: () => setSel(new Set()),
  };
}

/** A checkbox cell that doesn't open the row it sits in. */
export function SelBox({ checked, mixed, onChange, label }: { checked: boolean; mixed?: boolean; onChange: () => void; label: string }) {
  return (
    <input
      type="checkbox"
      className="av-cb"
      aria-label={label}
      checked={checked}
      ref={(el) => {
        if (el) el.indeterminate = !!mixed;
      }}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => e.stopPropagation()}
      onChange={onChange}
    />
  );
}

/** The bar that shows while rows are selected: how many, the bulk actions, and a way out. */
export function SelBar({ n, noun, children, onClear }: { n: number; noun: string; children: ReactNode; onClear: () => void }) {
  if (!n) return null;
  return (
    <div className="av-selbar" role="region" aria-label="Selection">
      <b className="num">{num(n)}</b>
      <span>{n === 1 ? noun : `${noun}s`} selected</span>
      <span className="sp" />
      {children}
      <button type="button" className="av-x" onClick={onClear}>Clear</button>
    </div>
  );
}

/** Rows as CSV, downloaded with the given name. */
export function downloadCsv(name: string, head: string[], rows: (string | number | null | undefined)[][]) {
  const cell = (v: string | number | null | undefined) => {
    const s = v == null ? "" : String(v);
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const body = [head, ...rows].map((r) => r.map(cell).join(",")).join("\n");
  const url = URL.createObjectURL(new Blob([body], { type: "text/csv" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** Time left before `t`: "42m", "3h 10m", "expired". Toned warn under an hour. */
export function Left({ t }: { t: number }) {
  const ms = t - Date.now();
  if (ms <= 0) return <span className="muted" title={when(t)}>expired</span>;
  const m = Math.round(ms / 60_000);
  const s = m < 60 ? `${m}m` : m < 1440 ? `${Math.floor(m / 60)}h ${m % 60}m` : `${Math.floor(m / 1440)}d ${Math.floor((m % 1440) / 60)}h`;
  return <span className={`num ${ms < 3_600_000 ? "av-warn" : "muted"}`} title={`Expires ${when(t)}`}>{s}</span>;
}

/** Run a step on each id one after another; resolves to how many succeeded and the first error. */
export async function eachOf(ids: string[], step: (id: string) => Promise<unknown>) {
  let ok = 0;
  let err: string | null = null;
  for (const id of ids) {
    try {
      await step(id);
      ok++;
    } catch (e: any) {
      err ??= e?.message ?? String(e);
    }
  }
  return { ok, err };
}
