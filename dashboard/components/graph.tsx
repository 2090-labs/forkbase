"use client";

// The version graph: main as a trunk over time, dev branches forking below it, agent runs as short forks above it
// that merge back, wait, end rejected or get undone, and main's migrations, backups and checkpoints as marks on the
// trunk. Hand-drawn SVG; time zooms and pans (wheel, drag, pinch, keys, buttons, presets).

import { PointerEvent as RPointerEvent, ReactNode, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Agent } from "@/lib/api";
import { ago, bytes, num, when } from "@/lib/format";
import { span } from "./agents-core-kit";
import { BranchNode, History, MarkNode, RunNode } from "./graph-data";

// ---- geometry ----
export const AXIS = 30;
const RUN_LANE = 18;
const RUN_LANES = 7;
const RUN_BASE = 22;
const BRANCH_TOP = 30;
const BRANCH_LANE = 30;
const PAD_B = 20;
const MIN_SPAN = 60_000;
const MAX_SPAN = 400 * 86_400_000;

export type Kind = "branches" | "runs" | "migrations" | "backups";
export type View = { a: number; b: number };
export type Filters = { kinds: Set<Kind>; agent: string; hidden: Set<string> };

const MIN = 60_000;
const HOUR = 3_600_000;
const DAY = 86_400_000;
const STEPS = [10_000, 30_000, MIN, 2 * MIN, 5 * MIN, 10 * MIN, 15 * MIN, 30 * MIN, HOUR, 2 * HOUR, 3 * HOUR, 6 * HOUR, 12 * HOUR, DAY, 2 * DAY, 7 * DAY, 14 * DAY, 30 * DAY];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const p2 = (n: number) => String(n).padStart(2, "0");
const day = (d: Date) => `${MONTHS[d.getMonth()]} ${d.getDate()}`;

/** Tick times and labels for a view `px` wide: steps aligned to local time, a date wherever the day changes. */
function ticks(v: View, px: number) {
  const span = v.b - v.a;
  const step = STEPS.find((s) => (s / span) * px >= 92) ?? 30 * DAY;
  const out: { t: number; label: string; major: boolean }[] = [];
  if (step >= DAY) {
    const d = new Date(v.a);
    d.setHours(0, 0, 0, 0);
    const n = Math.round(step / DAY);
    while (d.getTime() <= v.b) {
      if (d.getTime() >= v.a && (n === 1 || Math.round(d.getTime() / DAY) % n === 0)) out.push({ t: d.getTime(), label: day(d), major: d.getDate() === 1 });
      d.setDate(d.getDate() + 1);
    }
    return { step, out };
  }
  const off = -new Date(v.a).getTimezoneOffset() * MIN;
  let prevDay = -1;
  for (let t = Math.ceil((v.a + off) / step) * step - off; t <= v.b; t += step) {
    const d = new Date(t);
    const midnight = d.getHours() === 0 && d.getMinutes() === 0 && d.getSeconds() === 0;
    const hm = `${p2(d.getHours())}:${p2(d.getMinutes())}${step < MIN ? ":" + p2(d.getSeconds()) : ""}`;
    const newDay = prevDay !== -1 && d.getDate() !== prevDay;
    out.push({ t, label: midnight || newDay ? day(d) : hm, major: midnight });
    prevDay = d.getDate();
  }
  return { step, out };
}

// ---- layout ----
type Placed<T> = T & { x0: number; x1: number; lane: number };
export type Cluster = { id: string; x: number; runs: RunNode[]; a: number; b: number };
export type Layout = {
  height: number;
  trunkY: number;
  laneY: (lane: number) => number;
  branchY: (i: number) => number;
  runs: Placed<RunNode>[];
  bursts: (Cluster & { lane: number })[];
  clusters: Cluster[];
  overflowY: number | null;
  branches: (BranchNode & { y: number })[];
  marks: MarkNode[];
  lanesUsed: number;
};

export function layout(h: History, v: View, x: (t: number) => number, f: Filters, agents: Map<string, Agent>, keepLanes: number, plotX: number, width: number): Layout {
  const showRuns = f.kinds.has("runs");
  const runs = showRuns ? h.runs.filter((r) => !f.hidden.has(group(r.status)) && (!f.agent || (f.agent === "service" ? !r.agentId : agents.get(r.agentId ?? "")?.name === f.agent))) : [];
  // runs too short to see at this zoom are gathered where three or more start close together: a burst, opened by a click
  const spans = runs
    .map((r) => {
      const x0 = x(r.start);
      return { r, x0, x1: Math.max(x(r.end ?? h.now), x0 + 3) };
    })
    .filter((o) => o.x1 >= plotX - 40 && o.x0 <= width + 40);
  // sweep the short runs left to right; a group spans at most 30px
  const groups: (typeof spans)[] = [];
  for (const o of spans.filter((o) => o.x1 - o.x0 < 8 && o.r.end !== null).sort((a, b) => a.x0 - b.x0)) {
    const g = groups[groups.length - 1];
    if (g && o.x0 - g[0].x0 <= 30) g.push(o);
    else groups.push([o]);
  }
  const points = new Map(groups.map((g, i) => [i, g]));
  const inBurst = new Set<string>();
  type Item = { kind: "run"; o: (typeof spans)[number] } | { kind: "burst"; c: Cluster; x0: number; x1: number };
  const items: Item[] = [];
  for (const [, os] of points)
    if (os.length >= 3) {
      for (const o of os) inBurst.add(o.r.id);
      const rs = os.map((o) => o.r);
      const cx = os.reduce((a, o) => a + o.x0, 0) / os.length;
      items.push({ kind: "burst", c: { id: `burst:${rs[0].id}`, x: cx, runs: rs, a: Math.min(...rs.map((r) => r.start)), b: Math.max(...rs.map((r) => r.end ?? h.now)) }, x0: cx - 16, x1: cx + 16 });
    }
  for (const o of spans) if (!inBurst.has(o.r.id)) items.push({ kind: "run", o });
  items.sort((a, b) => (a.kind === "run" ? a.o.x0 : a.x0) - (b.kind === "run" ? b.o.x0 : b.x0));
  // pack into lanes in screen space, so a lane is reused once what was on it has ended (plus a gap)
  const laneEnd: number[] = [];
  const placed: Placed<RunNode>[] = [];
  const bursts: (Cluster & { lane: number })[] = [];
  const over: RunNode[] = [];
  for (const it of items) {
    const x0 = it.kind === "run" ? it.o.x0 : it.x0;
    const x1 = it.kind === "run" ? it.o.x1 : it.x1;
    let lane = laneEnd.findIndex((e) => e + 7 <= x0);
    if (lane === -1 && laneEnd.length < RUN_LANES) lane = laneEnd.length;
    if (lane === -1) {
      if (it.kind === "run") over.push(it.o.r);
      else over.push(...it.c.runs);
      continue;
    }
    laneEnd[lane] = x1;
    if (it.kind === "run") placed.push({ ...it.o.r, x0: it.o.x0, x1: it.o.x1, lane });
    else bursts.push({ ...it.c, lane });
  }
  // what doesn't fit a lane is grouped by where it starts; a click on a group zooms into it
  const bins = new Map<number, RunNode[]>();
  for (const r of over) {
    const k = Math.floor((x(r.start) - plotX) / 34);
    bins.set(k, [...(bins.get(k) ?? []), r]);
  }
  const clusters: Cluster[] = [...bins.entries()].map(([k, rs]) => ({
    id: `cluster:${k}:${rs[0].id}`,
    x: Math.max(plotX + 17, Math.min(width - 17, plotX + k * 34 + 17)),
    runs: rs,
    a: Math.min(...rs.map((r) => r.start)),
    b: Math.max(...rs.map((r) => r.end ?? h.now)),
  }));
  const lanesUsed = laneEnd.length;
  const lanes = Math.max(lanesUsed, keepLanes, showRuns && h.runs.length ? 1 : 0);
  const runArea = RUN_BASE + lanes * RUN_LANE + (clusters.length ? RUN_LANE + 6 : 0) + (lanes ? 4 : 10);
  const trunkY = AXIS + runArea;
  const laneY = (lane: number) => trunkY - RUN_BASE - lane * RUN_LANE;
  const branches = f.kinds.has("branches") ? h.branches : [];
  const branchY = (i: number) => trunkY + BRANCH_TOP + i * BRANCH_LANE;
  const height = trunkY + (branches.length ? BRANCH_TOP + (branches.length - 1) * BRANCH_LANE + PAD_B + 6 : PAD_B + 18);
  const marks = h.marks.filter((m) => (m.kind === "migration" ? f.kinds.has("migrations") : f.kinds.has("backups")));
  return {
    height,
    trunkY,
    laneY,
    branchY,
    runs: placed,
    bursts,
    clusters,
    overflowY: clusters.length ? laneY(lanes) - 6 : null,
    branches: branches.map((b, i) => ({ ...b, y: branchY(i) })),
    marks,
    lanesUsed,
  };
}

/** Run statuses as the legend groups them. */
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

// ---- drawing ----
/** A fork from the trunk up (or down) to a lane, along it, and back for a merge. */
function forkPath(xa: number, xb: number, yT: number, y: number, back: boolean) {
  const w = Math.max(0, xb - xa);
  const r = Math.min(10, back ? w / 2 : w);
  let d = `M${xa.toFixed(1)},${yT}C${xa.toFixed(1)},${y} ${xa.toFixed(1)},${y} ${(xa + r).toFixed(1)},${y}`;
  if (back) d += `L${(xb - r).toFixed(1)},${y}C${xb.toFixed(1)},${y} ${xb.toFixed(1)},${y} ${xb.toFixed(1)},${yT}`;
  else d += `L${xb.toFixed(1)},${y}`;
  return d;
}

export type Hover = { id: string; x: number; y: number; label: string | null } | null;

type GraphProps = {
  h: History;
  view: View;
  width: number;
  gutter: number;
  filters: Filters;
  agents: Map<string, Agent>;
  sel: string | null;
  hover: string | null;
  here: string;
  keepLanes: number;
  onLanes: (n: number) => void;
  onPick: (id: string | null) => void;
  onHover: (h: Hover) => void;
  onZoomTo: (a: number, b: number) => void;
};

/** The SVG itself: axis, lanes, trunk, forks, marks. Pure drawing; the page owns view and selection. */
export function GraphSvg({ h, view, width, gutter, filters, agents, sel, hover, here, keepLanes, onLanes, onPick, onHover, onZoomTo }: GraphProps) {
  const plotX = gutter;
  const W = Math.max(1, width - plotX - 12);
  const x = useCallback((t: number) => plotX + ((t - view.a) / (view.b - view.a)) * W, [plotX, W, view.a, view.b]);
  const L = useMemo(() => layout(h, view, x, filters, agents, keepLanes, plotX, width), [h, view, x, filters, agents, keepLanes, plotX, width]);
  useEffect(() => {
    if (L.lanesUsed > keepLanes) onLanes(L.lanesUsed);
  }, [L.lanesUsed, keepLanes, onLanes]);
  const tk = useMemo(() => ticks(view, W), [view, W]);
  const nowX = x(h.now);
  const startX = h.first !== null ? x(h.first) : plotX;
  const yT = L.trunkY;
  const on = (id: string) => sel === id || hover === id;
  const dimOthers = !!sel;

  // the hovered element, found from the pointer's target
  const move = (e: RPointerEvent<SVGSVGElement>) => {
    const g = (e.target as Element).closest?.("[data-id]");
    if (!g) return onHover(null);
    const box = (e.currentTarget as SVGSVGElement).getBoundingClientRect();
    onHover({ id: g.getAttribute("data-id")!, x: e.clientX - box.left, y: e.clientY - box.top, label: g.getAttribute("aria-label") });
  };
  const click = (id: string) => (e: React.MouseEvent) => {
    e.stopPropagation();
    if (id.startsWith("cluster:") || id.startsWith("burst:")) {
      const c = [...L.clusters, ...L.bursts].find((c) => c.id === id);
      if (c) {
        const pad = Math.max((c.b - c.a) * 0.15, MIN);
        onZoomTo(c.a - pad, c.b + pad);
      }
      return;
    }
    onPick(sel === id ? null : id);
  };
  const item = (id: string, label: string) => ({ "data-id": id, role: "button", "aria-label": label, tabIndex: -1, onClick: click(id), className: `g-hit ${on(id) ? "on" : ""} ${dimOthers && sel !== id ? "dim" : ""}` });

  return (
    <svg className="g-svg" width={width} height={L.height} viewBox={`0 0 ${width} ${L.height}`} onPointerMove={move} onPointerLeave={() => onHover(null)} aria-hidden={false} role="presentation">
      <defs>
        <clipPath id="g-plot">
          <rect x={plotX} y={0} width={width - plotX} height={L.height} />
        </clipPath>
      </defs>

      {/* grid and axis */}
      <g clipPath="url(#g-plot)">
        {tk.out.map((t) => (
          <g key={t.t}>
            <line className={`g-grid ${t.major ? "major" : ""}`} x1={x(t.t)} x2={x(t.t)} y1={AXIS - 6} y2={L.height} />
            {x(t.t) < width - 44 && !(x(t.t) > nowX - 84 && x(t.t) < nowX + 8) && (
              <text className="g-tick" x={x(t.t) + 5} y={AXIS - 12}>
                {t.label}
              </text>
            )}
          </g>
        ))}
        {nowX <= width && (
          <g className="g-now">
            <line x1={nowX} x2={nowX} y1={AXIS - 6} y2={L.height} />
            <text x={nowX - 5} y={AXIS - 12} textAnchor="end">
              now
            </text>
          </g>
        )}
      </g>
      <line className="g-axis" x1={plotX} x2={width} y1={AXIS - 6} y2={AXIS - 6} />

      <g clipPath="url(#g-plot)">
        {/* branches: fork below main at their creation, run to now, merges climb back to main */}
        {L.branches.map((b) => {
          const bx = b.start !== null ? x(b.start) : plotX - 20;
          const id = b.id;
          const bad = b.status === "failed" || b.status === "stopped";
          const isHere = here === b.name;
          return (
            <g key={id} {...item(id, `Branch ${b.name}, ${b.status}${b.start ? `, made ${when(b.start)}` : ""}`)} className={`${item(id, "").className} g-branch ${bad ? "bad" : ""} ${isHere ? "here" : ""}`}>
              <path className="g-wide" d={forkPath(bx, nowX, yT, b.y, false)} />
              <path className="g-line" d={forkPath(bx, nowX, yT, b.y, false)} />
              {b.merges.map((m) => {
                const mx = x(m.onMain);
                return <path key={m.version} className="g-merge-edge" d={`M${mx - 12},${b.y}C${mx},${b.y} ${mx},${b.y} ${mx},${yT}`} />;
              })}
              {b.own.map((m) => (
                <rect key={m.version} className="g-bmig" x={x(m.applied_at) - 3.5} y={b.y - 3.5} width={7} height={7} rx={1.5} />
              ))}
              {b.start !== null && <circle className="g-fork" cx={bx} cy={yT} r={3} />}
              {nowX <= width && <circle className="g-head" cx={nowX} cy={b.y} r={4.5} />}
              {b.start !== null && bx > plotX - 4 && (
                <text className="g-blabel" x={bx + 14} y={b.y - 7}>
                  {b.name}
                </text>
              )}
            </g>
          );
        })}

        {/* trunk */}
        {h.first !== null && startX > plotX && <line className="g-trunk-pre" x1={plotX} x2={startX} y1={yT} y2={yT} />}
        <line className={`g-trunk ${on("main") ? "on" : ""}`} x1={Math.max(plotX, startX)} x2={Math.min(nowX, width)} y1={yT} y2={yT} />
        <line className="g-trunk-hit" data-id="main" x1={Math.max(plotX, startX)} x2={Math.min(nowX, width)} y1={yT} y2={yT} onClick={click("main")} />

        {/* agent runs: forks above main */}
        {L.runs.map((r) => {
          const y = L.laneY(r.lane);
          const g = group(r.status);
          const back = (r.status === "merged" || r.status === "undone") && !r.mergeUnknown;
          const xb = r.x1;
          const heldX = r.heldAt !== null ? x(r.heldAt) : null;
          const agent = agents.get(r.agentId ?? "")?.name ?? "service";
          const label = `${r.run.intent || r.id}, ${agent}, ${r.status}`;
          return (
            <g key={r.id} {...item(`run:${r.id}`, label)} className={`${item(`run:${r.id}`, "").className} g-run s-${g}`}>
              <path className="g-wide" d={forkPath(r.x0, xb, yT, y, back)} />
              {g === "held" && heldX !== null && heldX < xb ? (
                <>
                  <path className="g-line" d={forkPath(r.x0, heldX, yT, y, false)} />
                  <path className="g-line wait" d={`M${heldX},${y}L${xb},${y}`} />
                </>
              ) : (
                <path className={`g-line ${g === "open" ? "live" : ""}`} d={forkPath(r.x0, xb, yT, y, back)} />
              )}
              {back && <circle className="g-mdot" cx={xb} cy={yT} r={4} />}
              {g === "held" && (
                <g className="g-wait">
                  <circle className="ring" cx={xb} cy={y} r={6.5} />
                  <circle className="core" cx={xb} cy={y} r={3.5} />
                </g>
              )}
              {g === "open" && <circle className="g-tip" cx={xb} cy={y} r={3.5} />}
              {g === "rejected" && <path className="g-x" d={`M${xb - 4},${y - 4}L${xb + 4},${y + 4}M${xb + 4},${y - 4}L${xb - 4},${y + 4}`} />}
              {g === "discarded" && <circle className="g-end" cx={xb} cy={y} r={3} />}
              {g === "undone" && r.undoneAt !== null && (() => {
                const ux = x(r.undoneAt);
                const lift = Math.min(14, Math.max(6, (ux - xb) / 3));
                return (
                  <>
                    {!r.mergeUnknown && ux - xb > 2 && <path className="g-undo-arc" d={`M${ux},${yT}C${ux},${yT + lift} ${xb},${yT + lift} ${xb},${yT + 4}`} />}
                    <rect className="g-undo" x={ux - 4} y={yT - 4} width={8} height={8} transform={`rotate(45 ${ux} ${yT})`} />
                  </>
                );
              })()}
            </g>
          );
        })}

        {/* bursts: runs too short to tell apart here, with their outcomes as a bar */}
        {L.bursts.map((c) => {
          const y = L.laneY(c.lane);
          const n = c.runs.length;
          const by: Record<string, number> = {};
          for (const r of c.runs) by[group(r.status)] = (by[group(r.status)] ?? 0) + 1;
          let acc = 0;
          const label = `${n} runs in ${span(c.b - c.a)}: ${Object.entries(by).map(([k, v]) => `${v} ${k}`).join(", ")}. Zoom in`;
          return (
            <g key={c.id} data-id={c.id} role="button" aria-label={label} tabIndex={-1} className={`g-hit g-burst ${on(c.id) ? "on" : ""}`} onClick={click(c.id)}>
              <path className="g-stem" d={`M${c.x},${yT}L${c.x},${y + 8}`} />
              <rect className="bg" x={c.x - 16} y={y - 8} width={32} height={16} rx={5} />
              <text x={c.x} y={y + 3} textAnchor="middle">{n}</text>
              {GROUPS.filter((g) => by[g.id]).map((g) => {
                const w = (by[g.id] / n) * 26;
                const el = <rect key={g.id} className={`bseg s-${g.id}`} x={c.x - 13 + acc} y={y + 5} width={Math.max(1, w - 0.5)} height={2} />;
                acc += w;
                return el;
              })}
            </g>
          );
        })}

        {/* runs that don't fit a lane, grouped */}
        {L.overflowY !== null &&
          L.clusters.map((c) => {
            const held = c.runs.filter((r) => r.status === "held").length;
            const label = `${c.runs.length} more runs${held ? `, ${held} held` : ""}: zoom in`;
            return (
              <g key={c.id} data-id={c.id} role="button" aria-label={label} tabIndex={-1} className={`g-hit g-cluster ${held ? "held" : ""}`} onClick={click(c.id)}>
                <rect x={c.x - 15} y={L.overflowY! - 8} width={30} height={16} rx={8} />
                <text x={c.x} y={L.overflowY! + 4} textAnchor="middle">
                  {c.runs.length > 99 ? "99+" : `+${c.runs.length}`}
                </text>
              </g>
            );
          })}

        {/* marks on main */}
        {L.marks.map((m) => {
          const mx = x(m.t);
          if (mx < plotX - 10 || mx > width + 10) return null;
          if (m.kind === "migration")
            return (
              <g key={m.id} {...item(m.id, `Migration ${m.mig.version} ${m.mig.name}${m.fromBranch ? `, from ${m.fromBranch}` : ""}`)} className={`${item(m.id, "").className} g-mig ${m.fromBranch ? "from-branch" : ""}`}>
                <circle className="g-target" cx={mx} cy={yT} r={9} />
                <rect x={mx - 5} y={yT - 5} width={10} height={10} rx={2} />
              </g>
            );
          if (m.kind === "backup")
            return (
              <g key={m.id} {...item(m.id, `Backup ${m.name}`)} className={`${item(m.id, "").className} g-backup`}>
                <circle className="g-target" cx={mx} cy={yT} r={9} />
                <circle cx={mx} cy={yT} r={5.5} />
                <circle className="in" cx={mx} cy={yT} r={2} />
              </g>
            );
          return (
            <g key={m.id} {...item(m.id, `Checkpoint ${m.name}`)} className={`${item(m.id, "").className} g-cp`}>
              <circle className="g-target" cx={mx} cy={yT} r={9} />
              <path d={`M${mx - 1},${yT + 5}L${mx - 1},${yT - 9}L${mx + 7},${yT - 6}L${mx - 1},${yT - 3}`} />
            </g>
          );
        })}
        {nowX <= width && <circle className="g-now-dot" cx={nowX} cy={yT} r={5} />}
      </g>

      {/* lane names */}
      {gutter > 0 && (
        <g className="g-gutter">
          <rect x={0} y={0} width={plotX - 4} height={L.height} />
          <text className="g-lane main" x={12} y={yT + 4}>
            main
          </text>
          {L.runs.length + L.bursts.length + L.clusters.length > 0 && (
            <text className="g-lane" x={12} y={L.laneY(0) + 4}>
              agent runs
            </text>
          )}
          {L.overflowY !== null && (
            <text className="g-lane" x={12} y={L.overflowY + 4}>
              more runs
            </text>
          )}
          {L.branches.map((b) => (
            <text key={b.id} className={`g-lane br ${here === b.name ? "here" : ""}`} x={12} y={b.y + 4}>
              {b.name.length > 14 ? b.name.slice(0, 13) + "…" : b.name}
            </text>
          ))}
        </g>
      )}
    </svg>
  );
}

/** The whole history in one strip, with the view as a window over it: drag the window, or click to center there. */
export function Overview({ h, view, extent, width, onView }: { h: History; view: View; extent: View; width: number; onView: (v: View) => void }) {
  const W = Math.max(1, width);
  const x = (t: number) => ((t - extent.a) / (extent.b - extent.a)) * W;
  const tOf = (px: number) => extent.a + (px / W) * (extent.b - extent.a);
  const N = Math.max(10, Math.floor(W / 4));
  const bins = useMemo(() => {
    const all = new Array(N).fill(0);
    const held = new Array(N).fill(0);
    for (const r of h.runs) {
      const i = Math.floor(((r.start - extent.a) / (extent.b - extent.a)) * N);
      if (i < 0 || i >= N) continue;
      all[i]++;
      if (r.status === "held") held[i]++;
    }
    return { all, held, max: Math.max(1, ...all) };
  }, [h.runs, extent.a, extent.b, N]);
  const drag = useRef<{ dx: number } | null>(null);
  const span = view.b - view.a;
  const wx = x(view.a);
  const ww = Math.max(6, x(view.b) - wx);
  const toView = (px: number) => {
    const a = tOf(px) - span / 2;
    onView({ a, b: a + span });
  };
  return (
    <svg
      className="g-over"
      width={W}
      height={36}
      onPointerDown={(e) => {
        const r = e.currentTarget.getBoundingClientRect();
        const px = e.clientX - r.left;
        (e.currentTarget as Element).setPointerCapture(e.pointerId);
        if (px >= wx && px <= wx + ww) drag.current = { dx: px - wx - ww / 2 };
        else {
          drag.current = { dx: 0 };
          toView(px);
        }
      }}
      onPointerMove={(e) => {
        if (!drag.current) return;
        const r = e.currentTarget.getBoundingClientRect();
        toView(e.clientX - r.left - drag.current.dx);
      }}
      onPointerUp={() => (drag.current = null)}
      aria-hidden="true"
    >
      {bins.all.map((n, i) =>
        n ? (
          <rect key={i} className={bins.held[i] ? "ov-b held" : "ov-b"} x={(i / N) * W + 0.5} width={Math.max(1, W / N - 1)} y={30 - (n / bins.max) * 22} height={(n / bins.max) * 22} />
        ) : null,
      )}
      {h.marks.map((m) => (
        <rect key={m.id} className={`ov-m ${m.kind}`} x={x(m.t) - 0.75} width={1.5} y={4} height={6} />
      ))}
      <line className="ov-base" x1={0} x2={W} y1={30.5} y2={30.5} />
      <rect className="ov-win" x={wx} y={1} width={ww} height={33} rx={4} />
    </svg>
  );
}

// ---- hover card ----
export function hoverText(id: string, h: History, agents: Map<string, Agent>): { title: ReactNode; lines: ReactNode[] } | null {
  if (id === "main") return { title: "main", lines: [`${num(h.marks.filter((m) => m.kind === "migration").length)} migrations · ${num(h.runs.filter((r) => r.status === "merged").length)} merges kept`] };
  if (id.startsWith("run:")) {
    const r = h.runs.find((r) => r.id === id.slice(4));
    if (!r) return null;
    const agent = agents.get(r.agentId ?? "")?.name ?? "service";
    const c = r.changed;
    return {
      title: r.run.intent || r.id,
      lines: [
        <>
          <span className={`g-st s-${group(r.status)}`}>{r.status}</span> · {agent}
        </>,
        `${ago(r.start)} · ${r.end !== null ? `lasted ${span(r.end - r.start)}` : `open ${span(h.now - r.start)}`}`,
        ...(c ? [`+${num(c.ins)} ~${num(c.upd)} −${num(c.del)} rows in ${c.tables.join(", ")}`] : []),
      ],
    };
  }
  if (id.startsWith("branch:")) {
    const b = h.branches.find((b) => b.id === id);
    if (!b) return null;
    return {
      title: b.name,
      lines: [`Branch · ${b.status}${b.from ? ` · ${b.from === "copy" ? "copy of main" : "from migrations"}` : ""}`, ...(b.start ? [`made ${ago(b.start)}`] : []), `${num(b.own.length)} own migrations · ${num(b.merges.length)} on main`],
    };
  }
  const m = h.marks.find((m) => m.id === id);
  if (!m) return null;
  if (m.kind === "migration") return { title: m.mig.name, lines: [<span className="mono" key="v">{m.mig.version}</span>, `Migration · ${ago(m.t)}${m.fromBranch ? ` · from ${m.fromBranch}` : ""}`] };
  if (m.kind === "backup") return { title: m.name, lines: [`Backup · ${m.type} · ${bytes(m.bytes)}`, ago(m.t)] };
  return { title: m.name, lines: [`Checkpoint · ${ago(m.t)}`] };
}

export const clampView = (v: View, extent: View): View => {
  let span = Math.min(MAX_SPAN, Math.max(MIN_SPAN, v.b - v.a));
  const mid = (v.a + v.b) / 2;
  let a = mid - span / 2;
  let b = mid + span / 2;
  // keep some of the history in sight
  const lo = extent.a - span * 0.8;
  const hi = extent.b + span * 0.8;
  if (a < lo) [a, b] = [lo, lo + span];
  if (b > hi) [a, b] = [hi - span, hi];
  span = b - a;
  return { a, b };
};

/** The graph's width, kept in step with its box. */
export function useWidth<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  const [w, setW] = useState(0);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setW(el.clientWidth));
    ro.observe(el);
    setW(el.clientWidth);
    return () => ro.disconnect();
  }, []);
  return [ref, w] as const;
}
