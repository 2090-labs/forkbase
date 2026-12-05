"use client";

// The version graph, drawn as a vertical history in the manner of `git log --graph`: newest at the top, one event per
// row, every row the same height so nothing overlaps. main is the first column and always a solid line. Dev branches
// and agent runs take columns to its right, reused once free; their fork and merge curves stay in the gap between two
// rows. Beside the rail each row reads as a line: outcome, title, details and time. The list is virtualized.

import { KeyboardEvent, ReactNode, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import { Agent } from "@/lib/api";
import { ago, bytes, num, when } from "@/lib/format";
import { AgentName } from "./run";
import { span } from "./agents-core-kit";
import { BranchNode, History, MarkNode, Mig, RunNode } from "./graph-data";

export type Kind = "branches" | "runs" | "migrations" | "backups";
export type Filters = { kinds: Set<Kind>; agent: string; hidden: Set<string>; text: string; since: number };

export function group(s: string) {
  return s === "merging" ? "open" : s === "expired" ? "discarded" : s;
}
export const GROUPS: { id: string; label: string }[] = [
  { id: "merged", label: "Merged" },
  { id: "held", label: "Held" },
  { id: "open", label: "Open" },
  { id: "rejected", label: "Rejected" },
  { id: "undone", label: "Undone" },
  { id: "discarded", label: "Discarded" },
];
const agentOf = (r: RunNode, agents: Map<string, Agent>) => agents.get(r.agentId ?? "")?.name ?? "service";

// ---- rows ----
export type Row =
  | { type: "sep"; id: string; t: number; day: string; hour: string; first: boolean }
  | { type: "run"; id: string; t: number; r: RunNode; agent: string }
  | { type: "group"; id: string; t: number; runs: RunNode[]; agents: string[]; open: boolean }
  | { type: "mark"; id: string; t: number; m: MarkNode }
  | { type: "bcreate"; id: string; t: number; b: BranchNode }
  | { type: "bdelete"; id: string; t: number; b: BranchNode }
  | { type: "bmig"; id: string; t: number; b: BranchNode; mig: Mig };
export type EventRow = Exclude<Row, { type: "sep" }>;

/** When a run sits in the history: where it ended, or where it began to wait, or (still open) its last activity. */
export function runTime(r: RunNode) {
  return r.end ?? r.heldAt ?? Math.max(r.start, r.run.updated_at ?? r.start);
}

const GROUP_MIN = 3;
const dayKey = (t: number) => new Date(t).toDateString();
function dayLabel(t: number, now: number) {
  const d = dayKey(t);
  if (d === dayKey(now)) return "Today";
  if (d === dayKey(now - 86_400_000)) return "Yesterday";
  return new Date(t).toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
}
const hourLabel = (t: number) => {
  const d = new Date(t);
  d.setMinutes(0, 0, 0);
  return d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
};

function matches(text: string, ...parts: (string | null | undefined)[]) {
  if (!text) return true;
  const q = text.toLowerCase();
  return parts.some((p) => p && p.toLowerCase().includes(q));
}

/** The history as rows, newest first, with day and hour separators and routine merges of one agent folded. */
export function buildRows(h: History, f: Filters, agents: Map<string, Agent>, expanded: Set<string>): EventRow[] {
  const ev: EventRow[] = [];
  const keep = (t: number) => t >= f.since;
  if (f.kinds.has("runs"))
    for (const r of h.runs) {
      const a = agentOf(r, agents);
      const t = runTime(r);
      if (!keep(t) || f.hidden.has(group(r.status)) || (f.agent && a !== f.agent)) continue;
      if (!matches(f.text, a, r.run.intent, r.id, r.status, ...(r.changed?.tables ?? []))) continue;
      ev.push({ type: "run", id: `run:${r.id}`, t, r, agent: a });
    }
  if (f.kinds.has("branches") && !f.agent)
    for (const b of h.branches) {
      if (b.start !== null && keep(b.start) && matches(f.text, b.name, "branch")) ev.push({ type: "bcreate", id: b.id, t: b.start, b });
      if (b.deletedAt !== null && keep(b.deletedAt) && matches(f.text, b.name, "branch", "deleted")) ev.push({ type: "bdelete", id: `bgone:${b.id}`, t: b.deletedAt, b });
      for (const m of b.own) if (keep(m.applied_at) && matches(f.text, b.name, m.name, m.version)) ev.push({ type: "bmig", id: `bmig:${b.name}:${m.version}`, t: m.applied_at, b, mig: m });
    }
  if (!f.agent)
    for (const m of h.marks) {
      const k: Kind = m.kind === "migration" ? "migrations" : "backups";
      if (!f.kinds.has(k) || !keep(m.t)) continue;
      if (m.kind === "migration" && !matches(f.text, m.mig.name, m.mig.version, m.fromBranch, "migration")) continue;
      if (m.kind !== "migration" && !matches(f.text, m.name, m.kind)) continue;
      ev.push({ type: "mark", id: m.id, t: m.t, m });
    }
  ev.sort((a, b) => b.t - a.t || (a.id < b.id ? -1 : 1));

  // fold a run of routine merges by one agent into one row
  const out: EventRow[] = [];
  for (let i = 0; i < ev.length; ) {
    const e = ev[i];
    if (e.type === "run" && e.r.status === "merged") {
      let j = i + 1;
      while (j < ev.length) {
        const n = ev[j];
        if (n.type !== "run" || n.r.status !== "merged") break;
        j++;
      }
      if (j - i >= GROUP_MIN) {
        const members = ev.slice(i, j) as Extract<EventRow, { type: "run" }>[];
        const runs = members.map((x) => x.r);
        const names = [...new Set(members.map((x) => x.agent))];
        const id = `grp:${runs[runs.length - 1].id}`;
        const open = expanded.has(id);
        out.push({ type: "group", id, t: e.t, runs, agents: names, open });
        if (open) out.push(...ev.slice(i, j));
        i = j;
        continue;
      }
    }
    out.push(e);
    i++;
  }
  return out;
}

/** Events with a separator above each new hour. */
export function withSeps(ev: EventRow[], now: number): Row[] {
  const out: Row[] = [];
  let key = "";
  let day = "";
  for (const e of ev) {
    const d = new Date(e.t);
    const k = `${dayKey(e.t)} ${d.getHours()}`;
    if (k !== key) {
      const dl = dayLabel(e.t, now);
      out.push({ type: "sep", id: `sep:${k}`, t: e.t, day: dl, hour: hourLabel(e.t), first: dl !== day });
      key = k;
      day = dl;
    }
    out.push(e);
  }
  return out;
}

// ---- lanes ----
export type Lane = {
  id: string;
  col: number;
  /** the row the lane's node sits on */
  top: number;
  /** the row on main it forked from; rows.length when that is below the list */
  fork: number;
  /** a running branch reaches to the top of the list */
  toTop: boolean;
  tone: string;
  dash: boolean;
  merge: "none" | "solid" | "dash";
  quiet: boolean;
};
export type Geo = { rows: Row[]; tops: number[]; total: number; lanes: Lane[]; cols: number; nodeCol: Map<string, number>; branchMerge: Map<number, number> };

const MAX_COLS = 9;

export function runTone(status: string) {
  const g = group(status);
  return g === "merged" ? "merged" : g === "held" ? "held" : g === "open" ? "open" : g === "rejected" ? "rejected" : g === "undone" ? "undone" : "discarded";
}

export function geometry(rows: Row[], h: History, rowH: number, sepH: number): Geo {
  const n = rows.length;
  const tops: number[] = new Array(n + 1);
  let y = 0;
  for (let i = 0; i < n; i++) {
    tops[i] = y;
    y += rows[i].type === "sep" ? sepH : rowH;
  }
  tops[n] = y;
  // the first event row at or after index i whose time is at or before t: where main was when something forked
  const forkAt = (i: number, t: number) => {
    for (let j = i + 1; j < n; j++) {
      const r = rows[j];
      if (r.type !== "sep" && r.t <= t) return j;
    }
    return n;
  };
  const busyTo: number[] = []; // per column (1-based index into this array), the last row it is taken to
  const take = (from: number, to: number) => {
    for (let c = 1; c <= MAX_COLS; c++) {
      if ((busyTo[c] ?? -2) < from) {
        busyTo[c] = to;
        return c;
      }
    }
    return MAX_COLS;
  };
  const lanes: Lane[] = [];
  const nodeCol = new Map<string, number>();
  // by branch id; main's migrations merged from a branch, by version, to the branch they came from
  const branchCol = new Map<string, number>();
  const branchMerge = new Map<number, number>();
  const mergedFrom = new Map<string, string>();
  for (const b of h.branches) for (const m of b.merges) mergedFrom.set(m.version, b.id);

  // branches first: a running branch holds its column from the top down to where it was made, a deleted one from
  // where it was deleted
  for (const b of h.branches) {
    const mine = (r: Row) => (r.type === "bcreate" || r.type === "bmig" || r.type === "bdelete") && r.b.id === b.id;
    const at = rows.findIndex(mine);
    const mergedHere = rows.findIndex((r) => r.type === "mark" && r.m.kind === "migration" && mergedFrom.get(r.m.mig.version) === b.id);
    if (at === -1 && mergedHere === -1) continue;
    const create = rows.findIndex((r) => r.type === "bcreate" && r.b.id === b.id);
    const gone = rows.findIndex((r) => r.type === "bdelete" && r.b.id === b.id);
    const fork = create === -1 ? n : forkAt(create, b.start ?? -Infinity);
    const top = gone !== -1 ? gone : create;
    const toTop = b.deletedAt === null ? b.status === "running" || create === -1 : gone === -1;
    const c = take(toTop ? -1 : top - 1, fork);
    branchCol.set(b.id, c);
    lanes.push({ id: b.id, col: c, top: toTop ? -1 : top, fork, toTop, tone: b.deletedAt !== null ? "branch gone" : "branch", dash: b.deletedAt !== null, merge: "none", quiet: b.deletedAt !== null });
  }
  for (let i = 0; i < n; i++) {
    const r = rows[i];
    if (r.type === "sep") continue;
    if (r.type === "mark") {
      nodeCol.set(r.id, 0);
      const from = r.m.kind === "migration" ? mergedFrom.get(r.m.mig.version) : undefined;
      if (from && branchCol.has(from)) branchMerge.set(i, branchCol.get(from)!);
      continue;
    }
    if (r.type === "bcreate" || r.type === "bmig" || r.type === "bdelete") {
      nodeCol.set(r.id, branchCol.get(r.b.id) ?? 0);
      continue;
    }
    if (r.type === "group" && r.open) continue;
    // a folded series, or a merge with nothing else between its fork and its merge, landed on main as it stood:
    // it sits on main, like a fast-forward, with no column of its own
    if (r.type === "group") {
      nodeCol.set(r.id, 0);
      continue;
    }
    const start = r.r.start;
    const fork = forkAt(i, start);
    let between = false;
    for (let j = i + 1; j < fork && j < n; j++) if (rows[j].type !== "sep") between = true;
    if (r.r.status === "merged" && !between) {
      nodeCol.set(r.id, 0);
      continue;
    }
    const c = take(i - 1, fork);
    nodeCol.set(r.id, c);
    const tone = runTone(r.r.status);
    lanes.push({
      id: r.id,
      col: c,
      top: i,
      fork,
      toTop: false,
      tone,
      dash: tone === "held" || tone === "open",
      merge: tone === "merged" ? "solid" : tone === "undone" ? "dash" : "none",
      quiet: tone === "merged" || tone === "discarded",
    });
  }
  const cols = Math.max(0, busyTo.length - 1);
  return { rows, tops, total: y, lanes, cols, nodeCol, branchMerge };
}

// ---- drawing ----
const curve = (x1: number, y1: number, x2: number, y2: number) => {
  const m = (y1 + y2) / 2;
  return `M${x1},${y1}C${x1},${m} ${x2},${m} ${x2},${y2}`;
};

type RailProps = { geo: Geo; from: number; to: number; colW: number; x0: number; rowH: number; sel: string | null; hover: string | null };

/** The lines and nodes for rows from..to (with the lanes that pass through them). */
export function Rail({ geo, from, to, colW, x0, rowH, sel, hover }: RailProps) {
  const { rows, tops, total, lanes } = geo;
  const cx = (c: number) => x0 + c * colW;
  const cy = (i: number) => (i >= rows.length ? total + rowH : tops[i] + (rows[i].type === "sep" ? 0 : rowH / 2));
  const yTop = tops[from] ?? 0;
  const yBot = tops[Math.min(to, rows.length)] ?? total;
  const width = x0 * 2 + geo.cols * colW;
  const mid = (i: number) => tops[i] ?? total;
  const items: ReactNode[] = [];

  for (const l of lanes) {
    const top = l.toTop ? 0 : cy(l.top);
    const end = l.fork;
    if (end < from - 1 || (!l.toTop && l.top > to + 1)) continue;
    const x = cx(l.col);
    const yf = cy(end);
    // the fork curve sits in the gap above the fork row
    const gapTop = end > 0 ? Math.max(top, (end >= rows.length ? total : mid(end)) - rowH / 2) : top;
    const d = [`M${x},${top}L${x},${gapTop}`, end >= rows.length ? `L${x},${total}` : curve(x, gapTop, x0, yf)].join("");
    items.push(<path key={`l-${l.id}`} className={`vr-lane t-${l.tone} ${l.dash ? "dash" : ""} ${l.quiet ? "quiet" : ""}`} d={d} />);
    if (l.merge !== "none" && l.top >= 0) {
      // the merge curve rises from the node into main within the gap above it
      const y1 = cy(l.top);
      items.push(<path key={`m-${l.id}`} className={`vr-lane t-${l.tone} ${l.merge === "dash" ? "dash" : ""} ${l.quiet ? "quiet" : ""}`} d={curve(x, y1, x0, Math.max(0, y1 - rowH / 2 - 4))} />);
    }
  }
  // a branch's migration reaching main: a curve up from the branch's column into this row
  for (const [i, c] of geo.branchMerge) {
    if (i < from - 1 || i > to + 1) continue;
    const y = cy(i);
    items.push(<path key={`bm-${i}`} className="vr-lane t-branch" d={curve(cx(c), y + rowH / 2 + 4, x0, y)} />);
  }

  const nodes: ReactNode[] = [];
  for (let i = from; i < Math.min(to, rows.length); i++) {
    const r = rows[i];
    if (r.type === "sep" || (r.type === "group" && r.open)) continue;
    const x = cx(geo.nodeCol.get(r.id) ?? 0);
    const y = cy(i);
    const on = sel === r.id || hover === r.id;
    nodes.push(
      <g key={r.id} className={`vr-node ${on ? "on" : ""} ${sel === r.id ? "sel" : ""}`}>
        {on && <circle className="vr-halo" cx={x} cy={y} r={9} />}
        <Node r={r} x={x} y={y} />
      </g>,
    );
  }

  return (
    <svg className="vr-rail" width={width} height={yBot - yTop} viewBox={`0 ${yTop} ${width} ${yBot - yTop}`} style={{ top: yTop }} aria-hidden="true">
      <line className="vr-main" x1={x0} x2={x0} y1={yTop} y2={yBot} />
      {items}
      {nodes}
    </svg>
  );
}

function Node({ r, x, y }: { r: EventRow; x: number; y: number }) {
  if (r.type === "mark") {
    if (r.m.kind === "migration") return <rect className={`vr-n-mig ${r.m.fromBranch ? "from-branch" : ""}`} x={x - 5} y={y - 5} width={10} height={10} rx={2} />;
    if (r.m.kind === "backup") return <circle className="vr-n-backup" cx={x} cy={y} r={5} />;
    return <path className="vr-n-cp" d={`M${x - 3},${y + 6}L${x - 3},${y - 6}L${x + 5},${y - 3}L${x - 3},${y}`} />;
  }
  if (r.type === "bcreate") return <circle className={`vr-n-branch ${r.b.deletedAt !== null ? "gone" : ""}`} cx={x} cy={y} r={4.5} />;
  if (r.type === "bdelete") return <path className="vr-n-bgone" d={`M${x - 4},${y - 4}L${x + 4},${y + 4}M${x + 4},${y - 4}L${x - 4},${y + 4}`} />;
  if (r.type === "bmig") return <rect className="vr-n-bmig" x={x - 4.5} y={y - 4.5} width={9} height={9} rx={2} />;
  if (r.type === "group")
    return (
      <>
        <rect className="vr-n-group" x={x - 4.5} y={y - 7} width={9} height={14} rx={4.5} />
      </>
    );
  const t = runTone(r.r.status);
  if (t === "rejected") return <path className="vr-n-x" d={`M${x - 4},${y - 4}L${x + 4},${y + 4}M${x + 4},${y - 4}L${x - 4},${y + 4}`} />;
  if (t === "undone") return <path className="vr-n-undone" d={`M${x},${y - 5.5}L${x + 5.5},${y}L${x},${y + 5.5}L${x - 5.5},${y}Z`} />;
  return <circle className={`vr-n-run t-${t}`} cx={x} cy={y} r={t === "merged" ? 3.5 : 5} />;
}

// ---- the text of a row ----
const BADGE: Record<string, string> = {
  merged: "Merged",
  held: "Held",
  open: "Open",
  rejected: "Rejected",
  undone: "Undone",
  discarded: "Discarded",
};

export function Delta({ c }: { c: RunNode["changed"] }) {
  if (!c) return null;
  return (
    <span className="delta">
      {c.ins > 0 && <span className="d-add">+{num(c.ins)}</span>}
      {c.upd > 0 && <span className="d-chg">~{num(c.upd)}</span>}
      {c.del > 0 && <span className="d-del">−{num(c.del)}</span>}
      {!c.ins && !c.upd && !c.del && <span className="d-0">no rows</span>}
    </span>
  );
}

export function RowText({ r, now, compact, onToggle }: { r: EventRow; now: number; compact: boolean; onToggle: (id: string) => void }) {
  let badge: ReactNode;
  let title: ReactNode;
  let meta: ReactNode = null;
  let act: ReactNode = null;
  let tone = "";
  if (r.type === "run") {
    const x = r.r;
    const t = runTone(x.status);
    tone = t;
    badge = <span className={`vr-badge b-${t}`}>{BADGE[t]}</span>;
    title = (
      <>
        <AgentName name={r.agent === "service" ? null : r.agent} />
        {x.run.intent && <span className="vr-intent">{x.run.intent}</span>}
      </>
    );
    meta = (
      <>
        {x.mode !== "live" && <span className="vr-trial">{x.mode} trial</span>}
        <Delta c={x.changed} />
        {x.changed && x.changed.tables.length > 0 && <span>{x.changed.tables.join(", ")}</span>}
        {x.end !== null ? x.end - x.start >= 1000 && <span>{span(x.end - x.start)}</span> : <span>{t === "held" && x.heldAt ? `waiting ${span(now - x.heldAt)}` : `open ${span(now - x.start)}`}</span>}
        {x.run.decided_by && x.run.decided_by !== "policy" && t !== "held" && <span>by {x.run.decided_by}</span>}
      </>
    );
    if (t === "held")
      act = (
        <Link className="btn btn-sm vr-review" href={`/agents/approvals/?id=${x.id}`} onClick={(e) => e.stopPropagation()}>
          Review
        </Link>
      );
  } else if (r.type === "group") {
    tone = "merged group";
    const rows = r.runs.reduce((s, x) => s + (x.changed ? x.changed.ins + x.changed.upd + x.changed.del : 0), 0);
    const a = r.runs[r.runs.length - 1].start;
    const b = runTime(r.runs[0]);
    badge = <span className="vr-badge b-merged">Merged</span>;
    const shown = r.agents.slice(0, compact ? 1 : 2);
    title = (
      <>
        {shown.map((a) => (
          <AgentName key={a} name={a === "service" ? null : a} />
        ))}
        {r.agents.length > shown.length && <span className="vr-plus">+{num(r.agents.length - shown.length)}</span>}
        <span className="vr-intent">merged {num(r.runs.length)} runs</span>
      </>
    );
    meta = (
      <>
        {rows > 0 && <span>{num(rows)} rows</span>}
        <span>{clock(a) === clock(b) ? clock(a) : `${clock(a)}–${clock(b)}`}</span>
      </>
    );
    act = (
      <button
        type="button"
        className="vr-fold"
        aria-expanded={r.open}
        aria-label={r.open ? `Fold ${r.runs.length} runs` : `Show ${r.runs.length} runs`}
        onClick={(e) => {
          e.stopPropagation();
          onToggle(r.id);
        }}
      >
        <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">
          <path d={r.open ? "M3 7.5 6 4.5 9 7.5" : "M3 4.5 6 7.5 9 4.5"} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        {r.open ? "Fold" : "Show"}
      </button>
    );
  } else if (r.type === "mark") {
    const m = r.m;
    tone = "main";
    if (m.kind === "migration") {
      badge = <span className={`vr-badge ${m.fromBranch ? "b-branch" : "b-main"}`}>{m.fromBranch ? "Branch merged" : "Migration"}</span>;
      title = <span className="vr-strong">{m.mig.name}</span>;
      meta = (
        <>
          <code>{m.mig.version}</code>
          {m.fromBranch && <span>from {m.fromBranch}</span>}
          {m.mig.applied_by && !m.fromBranch && <span>by {m.mig.applied_by}</span>}
          {m.mig.ms != null && <span>{num(m.mig.ms)} ms</span>}
        </>
      );
    } else if (m.kind === "backup") {
      badge = <span className="vr-badge b-main">Backup</span>;
      title = <span className="vr-strong">{m.name}</span>;
      meta = (
        <>
          <span>{m.type}</span>
          <span>{bytes(m.bytes)}</span>
        </>
      );
    } else {
      badge = <span className="vr-badge b-main">Checkpoint</span>;
      title = <span className="vr-strong">{m.name}</span>;
    }
  } else if (r.type === "bcreate") {
    tone = "branch";
    badge = <span className="vr-badge b-branch">Branch created</span>;
    title = <span className="vr-strong mono">{r.b.name}</span>;
    meta = (
      <>
        <span>{r.b.from === "copy" ? "copy of main" : r.b.from === "migrations" ? "main's migrations" : r.b.status}</span>
        {r.b.createdBy && <span>by {r.b.createdBy}</span>}
        {r.b.deletedAt !== null && <span>deleted since</span>}
      </>
    );
  } else if (r.type === "bdelete") {
    tone = "branch";
    badge = <span className="vr-badge b-branch-soft">Branch deleted</span>;
    title = <span className="vr-strong mono">{r.b.name}</span>;
    meta = (
      <>
        <span>{r.b.merges.length ? `${num(r.b.merges.length)} merged into main` : "never merged"}</span>
        {r.b.deletedBy && <span>by {r.b.deletedBy}</span>}
      </>
    );
  } else {
    tone = "branch";
    const merged = r.b.merges.some((x) => x.version === r.mig.version);
    badge = <span className="vr-badge b-branch-soft">On {r.b.name}</span>;
    title = <span>{r.mig.name}</span>;
    meta = (
      <>
        <code>{r.mig.version}</code>
        <span>{merged ? "on main" : "not on main"}</span>
      </>
    );
  }
  return (
    <div className={`vr-text ${tone ? `k-${tone.split(" ").join(" k-")}` : ""} ${compact ? "compact" : ""}`}>
      <span className="vr-b">{badge}</span>
      <span className="vr-title">{title}</span>
      {meta && <span className="vr-meta">{meta}</span>}
      <span className="vr-end">
        {act}
        <time dateTime={new Date(r.t).toISOString()} title={when(r.t)}>
          {ago(r.t)}
        </time>
      </span>
    </div>
  );
}

const clock = (t: number) => new Date(t).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });

// ---- the list ----
type ListProps = {
  rows: Row[];
  h: History;
  sel: string | null;
  onPick: (id: string | null) => void;
  onToggle: (id: string) => void;
  compact: boolean;
  label: string;
  empty: ReactNode;
};

const OVERSCAN = 8;

export function HistoryList({ rows, h, sel, onPick, onToggle, compact, label, empty }: ListProps) {
  const rowH = compact ? 62 : 44;
  const sepH = 30;
  const colW = compact ? 8 : 15;
  const x0 = compact ? 10 : 16;
  const geo = useMemo(() => geometry(rows, h, rowH, sepH), [rows, h, rowH]);
  const box = useRef<HTMLDivElement>(null);
  const [scroll, setScroll] = useState(0);
  const [viewH, setViewH] = useState(600);
  const [hover, setHover] = useState<string | null>(null);

  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setViewH(el.clientHeight));
    ro.observe(el);
    setViewH(el.clientHeight);
    return () => ro.disconnect();
  }, []);

  // the rows in view, plus a few either side
  const n = rows.length;
  const find = (y: number) => {
    let lo = 0;
    let hi = n;
    while (lo < hi) {
      const m = (lo + hi) >> 1;
      if (geo.tops[m + 1] <= y) lo = m + 1;
      else hi = m;
    }
    return lo;
  };
  const from = Math.max(0, find(scroll) - OVERSCAN);
  const to = Math.min(n, find(scroll + viewH) + OVERSCAN + 1);

  // the separator in force at the top of the view, shown pinned
  let sticky: Extract<Row, { type: "sep" }> | null = null;
  for (let i = Math.min(find(scroll), n - 1); i >= 0; i--) {
    const r = rows[i];
    if (r && r.type === "sep") {
      sticky = r;
      break;
    }
  }

  // keep the selected row in view
  const selIndex = sel ? rows.findIndex((r) => r.id === sel) : -1;
  useEffect(() => {
    const el = box.current;
    if (!el || selIndex < 0) return;
    const top = geo.tops[selIndex];
    const bot = geo.tops[selIndex + 1];
    if (top < el.scrollTop + sepH) el.scrollTop = Math.max(0, top - sepH - 8);
    else if (bot > el.scrollTop + el.clientHeight) el.scrollTop = bot - el.clientHeight + 8;
  }, [selIndex, geo]);

  const events = useMemo(() => rows.map((r, i) => (r.type === "sep" ? -1 : i)).filter((i) => i >= 0), [rows]);
  const keys = (e: KeyboardEvent<HTMLDivElement>) => {
    const k = e.key;
    const at = events.indexOf(selIndex);
    let next: number | null = null;
    if (k === "j" || k === "J" || k === "ArrowDown") next = events[at === -1 ? 0 : Math.min(events.length - 1, at + 1)];
    else if (k === "k" || k === "K" || k === "ArrowUp") next = events[at === -1 ? 0 : Math.max(0, at - 1)];
    else if (k === "Home") next = events[0];
    else if (k === "End") next = events[events.length - 1];
    else if (k === "PageDown") next = events[Math.min(events.length - 1, Math.max(0, at) + 10)];
    else if (k === "PageUp") next = events[Math.max(0, at - 10)];
    else if (k === "Escape" && sel) onPick(null);
    else if ((k === "Enter" || k === " ") && selIndex >= 0 && rows[selIndex].type === "group") onToggle(rows[selIndex].id);
    else return;
    e.preventDefault();
    if (next !== null && next !== undefined) onPick(rows[next].id);
  };

  const railW = x0 * 2 + geo.cols * colW;
  const active = selIndex >= 0 ? `vr-row-${selIndex}` : undefined;

  return (
    <div
      className={`vr ${compact ? "compact" : ""}`}
      ref={box}
      onScroll={(e) => setScroll(e.currentTarget.scrollTop)}
      tabIndex={0}
      role="grid"
      aria-label={label}
      aria-rowcount={events.length}
      aria-activedescendant={active}
      onKeyDown={keys}
      data-no-tip=""
      style={{ ["--rail" as any]: `${railW}px`, ["--row" as any]: `${rowH}px`, ["--sep" as any]: `${sepH}px` }}
    >
      {n === 0 ? (
        empty
      ) : (
        <>
          {sticky && (
            <div className="vr-sticky" aria-hidden="true">
              <b>{sticky.day}</b>
              <span>{sticky.hour}</span>
            </div>
          )}
          <div className="vr-body" style={{ height: geo.total }}>
            <Rail geo={geo} from={from} to={to} colW={colW} x0={x0} rowH={rowH} sel={sel} hover={hover} />
            {rows.slice(from, to).map((r, k) => {
              const i = from + k;
              if (r.type === "sep")
                return (
                  <div key={r.id} className={`vr-sep ${r.first ? "day" : ""}`} style={{ top: geo.tops[i] }} role="presentation">
                    <b>{r.day}</b>
                    <span>{r.hour}</span>
                  </div>
                );
              return (
                <div
                  key={r.id}
                  id={`vr-row-${i}`}
                  className={`vr-row ${sel === r.id ? "sel" : ""} ${r.type === "group" && r.open ? "group-open" : ""}`}
                  style={{ top: geo.tops[i] }}
                  role="row"
                  aria-selected={sel === r.id}
                  onClick={() => onPick(sel === r.id ? null : r.id)}
                  onMouseEnter={() => setHover(r.id)}
                  onMouseLeave={() => setHover((x) => (x === r.id ? null : x))}
                >
                  <div role="gridcell" className="vr-cell">
                    <RowText r={r} now={h.now} compact={compact} onToggle={onToggle} />
                  </div>
                </div>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}

// ---- the key to the line styles ----
export function LineKey({ branches, runs }: { branches: boolean; runs: boolean }) {
  const item = (cls: string, label: string, node?: ReactNode) => (
    <span className="vr-key-i">
      <svg width="26" height="12" viewBox="0 0 26 12" aria-hidden="true">
        <path className={`vr-lane ${cls}`} d="M2,6L24,6" />
        {node}
      </svg>
      {label}
    </span>
  );
  return (
    <div className="vr-key" aria-label="Key">
      {item("vr-main-k", "main")}
      {branches && item("t-branch", "branch")}
      {runs && item("t-merged quiet", "merged run")}
      {runs && item("t-held dash", "held")}
      {runs && item("t-open dash", "open")}
      {runs && item("t-undone dash", "undone")}
    </div>
  );
}

/** One line naming a selected node, for the screen-reader announcement. */
export function titleOf(id: string, h: History, agents: Map<string, Agent>): string {
  if (id.startsWith("run:")) {
    const r = h.runs.find((r) => r.id === id.slice(4));
    return r ? `${BADGE[runTone(r.status)]} run by ${agentOf(r, agents)}${r.run.intent ? `: ${r.run.intent}` : ""}` : "";
  }
  if (id.startsWith("grp:")) return "Merged runs";
  if (id.startsWith("branch:") || id.startsWith("bgone:")) {
    const b = h.branches.find((b) => b.id === id.replace(/^bgone:/, ""));
    return b ? `${b.deletedAt !== null ? "Deleted branch" : "Branch"} ${b.name}` : "";
  }
  if (id.startsWith("bmig:")) return `Migration on branch ${id.split(":")[1]}`;
  const m = h.marks.find((m) => m.id === id);
  if (!m) return "";
  return m.kind === "migration" ? `Migration ${m.mig.name}` : m.kind === "backup" ? `Backup ${m.name}` : `Checkpoint ${m.name}`;
}
