"use client";

import "../graph.css";
import Link from "next/link";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentName, reasons, useAgents } from "@/components/run";
import { Btn, Callout, Copy, Icon, Kv, Select, Sheet, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { ConsoleHead, Fact } from "@/components/console";
import { span } from "@/components/agents-core-kit";
import { BranchNode, History, MarkNode, RunNode, useHistory } from "@/components/graph-data";
import { clampView, Filters, GraphSvg, group, GROUPS, Hover, hoverText, Kind, Overview, useWidth, View } from "@/components/graph";
import { useWide } from "@/components/inbox";
import { api, ApiError, currentBranch, currentProject, openBranch } from "@/lib/api";
import { useQuery } from "@/lib/hooks";
import { ago, bytes, highlight, num, when } from "@/lib/format";

const MIN = 60_000;
const HOUR = 3_600_000;
const DAY = 86_400_000;
const PRESETS = [
  { id: "1h", ms: HOUR },
  { id: "6h", ms: 6 * HOUR },
  { id: "24h", ms: DAY },
  { id: "7d", ms: 7 * DAY },
  { id: "30d", ms: 30 * DAY },
  { id: "all", ms: 0 },
] as const;
type Preset = (typeof PRESETS)[number]["id"];
const KINDS: { id: Kind; label: string }[] = [
  { id: "branches", label: "Branches" },
  { id: "runs", label: "Agent runs" },
  { id: "migrations", label: "Migrations" },
  { id: "backups", label: "Backups" },
];
const reduced = () => typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

export default function VersionGraph() {
  const { project } = useProject();
  const agents = useAgents();
  const hist = useHistory(project.agents);
  const h = hist.data;
  const [q, setQ] = useQuery();
  const wide = useWide(1100);
  const narrow = !useWide(720);
  const [wrapRef, width] = useWidth<HTMLDivElement>();

  // filters, from the URL where given
  const kindsParam = q.get("kinds");
  const [kinds, setKinds] = useState<Set<Kind>>(() => new Set<Kind>(KINDS.map((k) => k.id)));
  useEffect(() => {
    if (kindsParam) setKinds(new Set(kindsParam.split(",").filter((k): k is Kind => KINDS.some((x) => x.id === k))));
  }, [kindsParam]);
  const [agent, setAgent] = useState("");
  const [hidden, setHidden] = useState<Set<string>>(new Set());
  const filters: Filters = useMemo(() => ({ kinds, agent, hidden }), [kinds, agent, hidden]);
  const [keepLanes, setKeepLanes] = useState(0);
  useEffect(() => setKeepLanes(0), [kinds, agent, hidden]);

  // the time window; "follow" keeps its right edge on now as time passes
  const [view, setView] = useState<View | null>(null);
  const [follow, setFollow] = useState(true);
  const [preset, setPreset] = useState<Preset | null>((q.get("range") as Preset) || null);
  const extent = useMemo<View>(() => {
    const now = h?.now ?? Date.now();
    const first = h?.first ?? now - HOUR;
    const pad = Math.max((now - first) * 0.04, 2 * MIN);
    return { a: Math.min(first - pad, now - 10 * MIN), b: now + pad * 0.6 };
  }, [h?.now, h?.first]);
  const presetView = useCallback(
    (p: Preset): View => {
      const now = h?.now ?? Date.now();
      const ms = PRESETS.find((x) => x.id === p)!.ms;
      if (!ms) return extent;
      return { a: now - ms, b: now + ms * 0.03 };
    },
    [extent, h?.now],
  );
  // the first view: the range asked for, or the whole history
  useEffect(() => {
    if (h && !view) setView(presetView(preset ?? "all"));
  }, [h, view, preset, presetView]);
  // following now: slide with each refresh
  useEffect(() => {
    if (!h || !follow || !view) return;
    const span = view.b - view.a;
    if (preset && preset !== "all") setView(presetView(preset));
    else if (preset === "all") setView(extent);
    else setView({ a: h.now + span * 0.03 - span, b: h.now + span * 0.03 });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [h?.now]);

  // eased moves for buttons, keys and presets; wheel and drag move at once
  const anim = useRef<number | null>(null);
  const viewRef = useRef(view);
  viewRef.current = view;
  const goTo = useCallback(
    (to: View, ease = true) => {
      const target = clampView(to, extent);
      if (anim.current) cancelAnimationFrame(anim.current);
      const from = viewRef.current;
      if (!ease || !from || reduced()) return setView(target);
      const t0 = performance.now();
      const step = (t: number) => {
        const k = Math.min(1, (t - t0) / 220);
        const e = 1 - Math.pow(1 - k, 3);
        setView({ a: from.a + (target.a - from.a) * e, b: from.b + (target.b - from.b) * e });
        if (k < 1) anim.current = requestAnimationFrame(step);
      };
      anim.current = requestAnimationFrame(step);
    },
    [extent],
  );
  const choose = (p: Preset) => {
    setPreset(p);
    setFollow(true);
    setQ({ range: p === "all" ? null : p }, false);
    goTo(presetView(p));
  };
  const zoom = useCallback(
    (factor: number, at?: number, ease = true) => {
      const v = viewRef.current;
      if (!v) return;
      const c = at ?? (v.a + v.b) / 2;
      const r = (c - v.a) / (v.b - v.a);
      const span = (v.b - v.a) * factor;
      const a = c - span * r;
      setPreset(null);
      if (factor < 1 && at !== undefined) setFollow(false);
      goTo({ a, b: a + span }, ease);
    },
    [goTo],
  );
  const pan = useCallback(
    (frac: number, ease = true) => {
      const v = viewRef.current;
      if (!v) return;
      const d = (v.b - v.a) * frac;
      setPreset(null);
      setFollow(false);
      goTo({ a: v.a + d, b: v.b + d }, ease);
    },
    [goTo],
  );

  const gutter = narrow ? 0 : 116;
  const plotW = Math.max(1, width - gutter - 12);
  const tAt = (px: number) => (view ? view.a + ((px - gutter) / plotW) * (view.b - view.a) : 0);

  // wheel: pinch or vertical wheel zooms at the pointer, horizontal scroll pans
  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const wheel = (e: WheelEvent) => {
      const v = viewRef.current;
      if (!v) return;
      e.preventDefault();
      const r = el.getBoundingClientRect();
      if (Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.shiftKey) {
        const d = e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX;
        pan(d / plotW, false);
      } else {
        const k = Math.exp(e.deltaY * (e.ctrlKey ? 0.012 : 0.0022));
        zoom(k, tAt(e.clientX - r.left), false);
      }
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  });

  // drag to pan, two fingers to pinch
  const pts = useRef(new Map<number, number>());
  const dragged = useRef(false);
  const last = useRef<{ x: number; d: number | null } | null>(null);
  const down = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    pts.current.set(e.pointerId, e.clientX);
    dragged.current = false;
    const xs = [...pts.current.values()];
    last.current = { x: xs.reduce((a, b) => a + b, 0) / xs.length, d: xs.length > 1 ? Math.abs(xs[0] - xs[1]) : null };
  };
  const moveDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!pts.current.has(e.pointerId) || !last.current) return;
    pts.current.set(e.pointerId, e.clientX);
    const xs = [...pts.current.values()];
    const cx = xs.reduce((a, b) => a + b, 0) / xs.length;
    const d = xs.length > 1 ? Math.abs(xs[0] - xs[1]) : null;
    const dx = cx - last.current.x;
    if (Math.abs(dx) > 2 || (d && last.current.d)) {
      if (!dragged.current) (e.currentTarget as Element).setPointerCapture(e.pointerId);
      dragged.current = true;
    }
    if (!dragged.current) return;
    if (d && last.current.d) {
      const r = e.currentTarget.getBoundingClientRect();
      zoom(last.current.d / d, tAt(cx - r.left), false);
    }
    pan(-dx / plotW, false);
    last.current = { x: cx, d };
  };
  const up = (e: React.PointerEvent<HTMLDivElement>) => {
    pts.current.delete(e.pointerId);
    if (!pts.current.size) last.current = null;
  };

  // selection, kept in the URL so a link opens the same node
  const sel = q.get("sel");
  const pick = (id: string | null) => {
    if (dragged.current) return;
    setQ({ sel: id }, false);
  };
  const [hover, setHover] = useState<Hover>(null);

  // everything selectable, in time order, for J and K
  const order = useMemo(() => {
    if (!h) return [] as { id: string; t: number }[];
    const out: { id: string; t: number }[] = [];
    if (kinds.has("runs")) for (const r of h.runs) if (!hidden.has(group(r.status)) && (!agent || (agents.get(r.agentId ?? "")?.name ?? "service") === agent)) out.push({ id: `run:${r.id}`, t: r.start });
    if (kinds.has("branches")) for (const b of h.branches) out.push({ id: b.id, t: b.start ?? 0 });
    for (const m of h.marks) if (m.kind === "migration" ? kinds.has("migrations") : kinds.has("backups")) out.push({ id: m.id, t: m.t });
    return out.sort((a, b) => a.t - b.t);
  }, [h, kinds, hidden, agent, agents]);
  const step = (d: 1 | -1) => {
    if (!order.length) return;
    const i = order.findIndex((o) => o.id === sel);
    const next = order[i === -1 ? (d === 1 ? 0 : order.length - 1) : Math.min(order.length - 1, Math.max(0, i + d))];
    setQ({ sel: next.id }, false);
    const v = viewRef.current;
    if (v && (next.t < v.a || next.t > v.b)) {
      const s = v.b - v.a;
      setFollow(false);
      setPreset(null);
      goTo({ a: next.t - s / 2, b: next.t + s / 2 });
    }
  };
  const keys = (e: React.KeyboardEvent) => {
    const k = e.key;
    if (k === "ArrowLeft") pan(-0.2);
    else if (k === "ArrowRight") pan(0.2);
    else if (k === "+" || k === "=") zoom(1 / 1.6);
    else if (k === "-" || k === "_") zoom(1.6);
    else if (k === "0") choose("all");
    else if (k.toLowerCase() === "n") choose(preset && preset !== "all" ? preset : "24h");
    else if (k.toLowerCase() === "j") step(1);
    else if (k.toLowerCase() === "k") step(-1);
    else if (k === "Escape" && sel) pick(null);
    else return;
    e.preventDefault();
  };

  const here = currentBranch() ?? "main";
  const agentNames = useMemo(() => {
    const s = new Set<string>();
    for (const r of h?.runs ?? []) s.add(agents.get(r.agentId ?? "")?.name ?? "service");
    return [...s].sort();
  }, [h, agents]);
  const count = (k: Kind) => (!h ? 0 : k === "branches" ? h.branches.length : k === "runs" ? h.runs.length : k === "migrations" ? h.marks.filter((m) => m.kind === "migration").length : h.marks.filter((m) => m.kind !== "migration").length);
  const byGroup = useMemo(() => {
    const m: Record<string, number> = {};
    for (const r of h?.runs ?? []) m[group(r.status)] = (m[group(r.status)] ?? 0) + 1;
    return m;
  }, [h]);
  const inView = useMemo(() => (h && view ? order.filter((o) => o.t >= view.a && o.t <= view.b).length : 0), [order, view, h]);
  const empty = h && !h.runs.length && !h.branches.length && !h.marks.length;
  const held = byGroup.held ?? 0;
  const card = hover && h ? (hoverText(hover.id, h, agents) ?? (hover.label ? { title: hover.label, lines: [] as React.ReactNode[] } : null)) : null;
  const shownSel = sel && h ? sel : null;
  const lastOf = (k: MarkNode["kind"]) => {
    const m = h?.marks.filter((x) => x.kind === k).at(-1);
    return m ? ago(m.t) : "never";
  };

  return (
    <Frame section="graph" wide>
      <ConsoleHead
        title="Version graph"
        info={
          <>
            main over time. Dev branches fork below it and their migrations climb back when merged. Each agent run forks above it into a world of its own and merges back, waits for review, is rejected or undone.
            Migrations and backups are marked on main.
          </>
        }
        facts={
          h ? (
            <>
              {h.agentsOn && <Fact label="Worlds open">{num(byGroup.open ?? 0)}</Fact>}
              {h.agentsOn && (
                <Fact label="Held for review" tone={held ? "warn" : undefined}>
                  {num(held)}
                </Fact>
              )}
              {h.branchesOn && <Fact label="Branches">{num(h.branches.length)}</Fact>}
              <Fact label="Last migration">{lastOf("migration")}</Fact>
              <Fact label="Last backup">{lastOf("backup")}</Fact>
            </>
          ) : undefined
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void hist.reload()} />
      </ConsoleHead>

      {hist.errors.length > 0 && (
        <Callout tone="warn" title="Part of the history couldn't be read">
          {hist.errors.map((e) => (
            <div key={e.what}>
              {e.what}: {e.error.status ? `${e.error.status} ` : ""}
              {e.error.message}
            </div>
          ))}
        </Callout>
      )}

      <div className={`vg ${shownSel && wide ? "with-panel" : ""}`}>
        <section className="vg-card" aria-label="Version graph">
          <div className="vg-bar">
            <Tabs small label="Time range" value={preset ?? ("" as Preset)} onChange={choose} tabs={PRESETS.map((p) => ({ id: p.id, label: p.id === "all" ? "All" : p.id }))} />
            <div className="vg-zoom" role="group" aria-label="Zoom">
              <Btn small iconOnly icon="minus" aria-label="Zoom out" onClick={() => zoom(1.6)} />
              <Btn small iconOnly icon="plus" aria-label="Zoom in" onClick={() => zoom(1 / 1.6)} />
              <Btn small onClick={() => choose(preset && preset !== "all" ? preset : "24h")} aria-pressed={follow}>
                Now
              </Btn>
            </div>
            <span className="sp" />
            {project.agents && agentNames.length > 1 && (
              <Select
                label="Agent"
                value={agent || "*"}
                onChange={(v) => setAgent(v === "*" ? "" : v)}
                width={150}
                options={[{ value: "*", label: "All agents" }, ...agentNames.map((n) => ({ value: n, label: <AgentName name={n === "service" ? null : n} /> }))]}
              />
            )}
          </div>

          <div
            className={`vg-canvas ${dragged.current ? "dragging" : ""}`}
            data-no-tip=""
            ref={wrapRef}
            tabIndex={0}
            role="application"
            aria-roledescription="version graph"
            aria-label="Version graph. Arrow keys move in time, plus and minus zoom, J and K step through events, 0 shows everything, N goes to now."
            onKeyDown={keys}
            onPointerDown={down}
            onPointerMove={moveDrag}
            onPointerUp={up}
            onPointerCancel={up}
            onClick={(e) => {
              if (!dragged.current && !(e.target as Element).closest("[data-id]")) pick(null);
            }}
          >
            {!h || !view || !width ? (
              <div className="vg-loading" aria-busy="true">
                <span className="skel" />
              </div>
            ) : (
              <>
                <GraphSvg
                  h={h}
                  view={view}
                  width={width}
                  gutter={gutter}
                  filters={filters}
                  agents={agents}
                  sel={shownSel}
                  hover={hover?.id ?? null}
                  here={here}
                  keepLanes={keepLanes}
                  onLanes={setKeepLanes}
                  onPick={pick}
                  onHover={setHover}
                  onZoomTo={(a, b) => {
                    setPreset(null);
                    setFollow(false);
                    goTo({ a, b });
                  }}
                />
                {empty && (
                  <div className="vg-empty">
                    <b>Nothing has happened on main yet</b>
                    <span>Branches, agent runs, migrations and backups show up here as they happen.</span>
                    <span className="vg-empty-acts">
                      {!currentProject() && <Link href="/settings/branches/?new=1">New branch</Link>}
                      {project.agents && <Link href="/agents/agents/">Add an agent</Link>}
                    </span>
                  </div>
                )}
                {card && hover && (
                  <div className="vg-hover" style={{ left: Math.min(hover.x + 14, width - 268), top: hover.y + 16 }} role="tooltip">
                    <b>{card.title}</b>
                    {card.lines.map((l, i) => (
                      <span key={i}>{l}</span>
                    ))}
                  </div>
                )}
              </>
            )}
          </div>

          {h && view && width > 0 && !empty && (
            <div className="vg-over" style={{ paddingLeft: gutter }}>
              <Overview
                h={h}
                view={view}
                extent={extent}
                width={Math.max(1, width - gutter - 12)}
                onView={(v) => {
                  setPreset(null);
                  setFollow(false);
                  goTo(v, false);
                }}
              />
            </div>
          )}

          <div className="vg-foot">
            <div className="vg-kinds" role="group" aria-label="Show">
              {KINDS.filter((k) => (k.id === "branches" ? h?.branchesOn ?? true : k.id === "runs" ? project.agents : true)).map((k) => (
                <button
                  key={k.id}
                  type="button"
                  className={`vg-kind k-${k.id}`}
                  aria-pressed={kinds.has(k.id)}
                  onClick={() => {
                    const n = new Set(kinds);
                    if (n.has(k.id)) n.delete(k.id);
                    else n.add(k.id);
                    setKinds(n);
                    setQ({ kinds: n.size === KINDS.length ? null : [...n].join(",") || "none" }, false);
                  }}
                >
                  <i aria-hidden="true" />
                  {k.label}
                  <span className="num">{h ? num(count(k.id)) : ""}</span>
                </button>
              ))}
            </div>
            {kinds.has("runs") && project.agents && Object.keys(byGroup).length > 0 && <span className="vg-div" aria-hidden="true" />}
            {kinds.has("runs") && project.agents && (
              <div className="vg-legend" role="group" aria-label="Agent runs by outcome">
                {GROUPS.filter((g) => byGroup[g.id]).map((g) => (
                  <button
                    key={g.id}
                    type="button"
                    className={`vg-st s-${g.id}`}
                    aria-pressed={!hidden.has(g.id)}
                    onClick={() => {
                      const n = new Set(hidden);
                      if (n.has(g.id)) n.delete(g.id);
                      else n.add(g.id);
                      setHidden(n);
                    }}
                  >
                    <i aria-hidden="true" />
                    {g.label}
                    <span className="num">{num(byGroup[g.id])}</span>
                  </button>
                ))}
              </div>
            )}
            <span className="sp" />
            <span className="vg-hint hide-sm">
              {h && view ? `${num(inView)} in view · ` : ""}
              <kbd>←</kbd> <kbd>→</kbd> move · <kbd>+</kbd> <kbd>−</kbd> zoom · <kbd>J</kbd> <kbd>K</kbd> step
            </span>
          </div>
        </section>

        {shownSel && h && wide && (
          <aside className="vg-panel" aria-label="Details">
            <Detail id={shownSel} h={h} agents={agents} onClose={() => pick(null)} onChanged={() => void hist.reload()} />
          </aside>
        )}
      </div>
      {!wide && (
        <Sheet open={!!shownSel && !!h} onClose={() => pick(null)} title="Details">
          {shownSel && h && <Detail id={shownSel} h={h} agents={agents} onClose={() => pick(null)} onChanged={() => void hist.reload()} bare />}
        </Sheet>
      )}
      <div className="sr" aria-live="polite">
        {shownSel && h ? hoverText(shownSel, h, agents)?.title : ""}
      </div>
    </Frame>
  );
}

// ---- the side panel ----
function Detail({ id, h, agents, onClose, onChanged, bare }: { id: string; h: History; agents: ReturnType<typeof useAgents>; onClose: () => void; onChanged: () => void; bare?: boolean }) {
  let body: React.ReactNode = <p className="muted">This is no longer in the history.</p>;
  let title = "Details";
  if (id === "main") {
    title = "main";
    body = <MainDetail h={h} />;
  } else if (id.startsWith("run:")) {
    const r = h.runs.find((r) => r.id === id.slice(4));
    if (r) {
      title = r.run.intent || r.id;
      body = <RunDetail r={r} h={h} agents={agents} onChanged={onChanged} />;
    }
  } else if (id.startsWith("branch:")) {
    const b = h.branches.find((b) => b.id === id);
    if (b) {
      title = b.name;
      body = <BranchDetail b={b} />;
    }
  } else {
    const m = h.marks.find((m) => m.id === id);
    if (m) {
      title = m.kind === "migration" ? m.mig.name : m.name;
      body = <MarkDetail m={m} />;
    }
  }
  return (
    <div className="vg-detail">
      {!bare && (
        <header>
          <h2 title={title}>{title}</h2>
          <Btn kind="ghost" small iconOnly icon="x" aria-label="Close details" onClick={onClose} />
        </header>
      )}
      {bare && <h2 className="vg-bare-title">{title}</h2>}
      {body}
    </div>
  );
}

function MainDetail({ h }: { h: History }) {
  const migs = h.marks.filter((m) => m.kind === "migration");
  const merged = h.runs.filter((r) => r.status === "merged").length;
  const lastBackup = h.marks.filter((m) => m.kind === "backup").at(-1);
  const here = currentBranch();
  return (
    <>
      <p className="vg-kind-line">
        <Icon name="db" size={14} /> The data apps and agents read. Changes reach it by migrations, branch merges and agent merges.
      </p>
      <Kv
        rows={[
          ["Migrations", num(migs.length)],
          ["Agent merges kept", num(merged)],
          ["Last migration", migs.length ? `${ago(migs[migs.length - 1].t)}` : "none yet"],
          ["Last backup", lastBackup ? ago(lastBackup.t) : "none yet"],
        ]}
      />
      <div className="vg-acts">
        {here && (
          <Btn kind="primary" onClick={() => openBranch(null)}>
            Switch to main
          </Btn>
        )}
        <Link className="btn" href="/database/backups/">
          Backups
        </Link>
      </div>
    </>
  );
}

function RunDetail({ r, h, agents, onChanged }: { r: RunNode; h: History; agents: ReturnType<typeof useAgents>; onChanged: () => void }) {
  const { operate } = useCan();
  const confirm = useConfirm();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const agent = agents.get(r.agentId ?? "")?.name ?? null;
  const c = r.changed;
  const why = reasons(r.run);
  const act = async (verb: "approve" | "reject" | "undo" | "discard", body: any = {}) => {
    setBusy(true);
    try {
      await api(`/agents/v1/runs/${r.id}/${verb}`, { method: "POST", body });
      toast.ok(verb === "approve" ? "Merged into main" : verb === "reject" ? "Rejected; nothing merged" : verb === "undo" ? "Undone; main has its rows back" : "World discarded");
      onChanged();
    } catch (e) {
      const err = e as ApiError;
      if (verb === "undo" && err.status === 409) {
        const ok = await confirm({ title: "Some rows changed since the merge", body: <>{err.message} Undo the rest and leave those rows as they are now?</>, ok: "Undo the rest" });
        if (ok) {
          setBusy(false);
          return act("undo", { skip_changed: true });
        }
      } else toast.bad(err.message);
    } finally {
      setBusy(false);
    }
  };
  const end = r.end;
  return (
    <>
      <p className="vg-kind-line">
        <StatusPill status={r.status} />
        <AgentName name={agent} />
      </p>
      <Kv
        rows={[
          ["Run", <Copy key="id" text={r.id} label="the run id" />],
          ["Forked", <span key="f" title={when(r.start)}>{ago(r.start)}</span>],
          ...(r.heldAt !== null ? ([["Held", <span key="h" title={when(r.heldAt)}>{ago(r.heldAt)}</span>]] as [string, React.ReactNode][]) : []),
          ...(r.mergedAt !== null ? ([["Merged", <span key="m" title={when(r.mergedAt)}>{ago(r.mergedAt)}</span>]] as [string, React.ReactNode][]) : []),
          ...(r.undoneAt !== null ? ([["Undone", <span key="u" title={when(r.undoneAt)}>{ago(r.undoneAt)}</span>]] as [string, React.ReactNode][]) : []),
          ...(r.status === "rejected" && end !== null ? ([["Rejected", <span key="r" title={when(end)}>{ago(end)}</span>]] as [string, React.ReactNode][]) : []),
          [end !== null ? "Lasted" : "Open for", span((end ?? h.now) - r.start)],
          ...(c
            ? ([
                [
                  "Rows",
                  <span key="c" className="delta">
                    <span className={c.ins ? "d-add" : "d-0"}>+{num(c.ins)}</span> <span className={c.upd ? "d-chg" : "d-0"}>~{num(c.upd)}</span> <span className={c.del ? "d-del" : "d-0"}>−{num(c.del)}</span>
                    <span className="muted"> in {c.tables.join(", ")}</span>
                  </span>,
                ],
              ] as [string, React.ReactNode][])
            : []),
          ...(r.run.policy ? ([["Policy", <code key="p" className="inline">{r.run.policy}</code>]] as [string, React.ReactNode][]) : []),
          ...(r.run.decided_by ? ([["Decided by", r.run.decided_by]] as [string, React.ReactNode][]) : []),
        ]}
      />
      {why.length > 0 && (
        <div className="vg-why">
          <h3>{r.status === "held" ? "Why it waits" : "Why it was held"}</h3>
          <ul>
            {why.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
        </div>
      )}
      {r.mergeUnknown && <p className="muted vg-note">The API has no merge time for this run, so its merge isn&apos;t drawn.</p>}
      <div className="vg-acts">
        {r.status === "held" && (
          <>
            <Link className="btn btn-primary" href={`/agents/approvals/?id=${r.id}`}>
              Review the rows
            </Link>
            {operate && (
              <>
                <Btn disabled={busy} onClick={() => void act("approve")}>
                  Approve
                </Btn>
                <Btn
                  kind="danger"
                  disabled={busy}
                  onClick={async () => {
                    if (await confirm({ title: "Reject this run?", body: "Nothing it changed reaches main, and its world is dropped.", ok: "Reject", danger: true })) void act("reject");
                  }}
                >
                  Reject
                </Btn>
              </>
            )}
          </>
        )}
        {r.status === "merged" && operate && (
          <Btn
            kind="danger"
            icon="undo"
            disabled={busy}
            onClick={async () => {
              if (await confirm({ title: "Undo this merge?", body: "Main gets back the rows this run changed. Rows changed again since are asked about.", ok: "Undo merge", danger: true })) void act("undo");
            }}
          >
            Undo merge
          </Btn>
        )}
        {(r.status === "open" || r.status === "merging") && operate && (
          <Btn
            kind="danger"
            disabled={busy}
            onClick={async () => {
              if (await confirm({ title: "Discard this world?", body: "The run's changes are dropped. Nothing reaches main.", ok: "Discard", danger: true })) void act("discard");
            }}
          >
            Discard
          </Btn>
        )}
        <Link className="btn" href={`/agents/runs/?id=${r.id}`}>
          Open run
        </Link>
      </div>
    </>
  );
}

function BranchDetail({ b }: { b: BranchNode }) {
  const here = (currentBranch() ?? "main") === b.name;
  return (
    <>
      <p className="vg-kind-line">
        <span className="pill info-p">branch</span>
        <StatusPill status={b.status === "running" ? "running" : b.status === "failed" ? "failed" : b.status} />
        {here && <span className="muted">shown now</span>}
      </p>
      {b.error && <Callout tone="bad" title="The branch failed">{b.error}</Callout>}
      <Kv
        rows={[
          ["Started as", b.from === "copy" ? "A copy of main's data" : b.from === "migrations" ? "Empty, with main's migrations" : "Unknown"],
          ["Made", b.start ? <span key="m" title={when(b.start)}>{ago(b.start)}{b.createdBy ? ` by ${b.createdBy}` : ""}</span> : "Unknown"],
          ...(b.url ? ([["URL", <Copy key="u" text={b.url} label={`${b.name}'s URL`} />]] as [string, React.ReactNode][]) : []),
          ["Own migrations", num(b.own.length)],
          ["Merged into main", num(b.merges.length)],
        ]}
      />
      {(b.own.length > 0 || b.merges.length > 0) && (
        <div className="vg-why">
          <h3>Migrations made on {b.name}</h3>
          <ul className="vg-migs">
            {b.own.map((m) => {
              const merged = b.merges.find((x) => x.version === m.version);
              return (
                <li key={m.version}>
                  <code>{m.version}</code> {m.name}
                  <span className={merged ? "ok" : "muted"}>{merged ? `on main ${ago(merged.onMain)}` : "not on main"}</span>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      <div className="vg-acts">
        {!here && (
          <Btn kind="primary" disabled={b.status !== "running"} onClick={() => openBranch(b.name)}>
            Switch to {b.name}
          </Btn>
        )}
        <Link className="btn" href="/settings/branches/">
          Merge, reset or delete
        </Link>
      </div>
    </>
  );
}

function MarkDetail({ m }: { m: MarkNode }) {
  const [sql, setSql] = useState<string | null>(null);
  useEffect(() => {
    setSql(null);
    if (m.kind !== "migration") return;
    let live = true;
    api<{ migrations: { version: string; sql?: string | null }[] }>("/platform/v1/migrations?sql=true").then(
      (r) => live && setSql(r.migrations.find((x) => x.version === m.mig.version)?.sql ?? ""),
      () => live && setSql(""),
    );
    return () => {
      live = false;
    };
  }, [m]);
  if (m.kind === "migration")
    return (
      <>
        <p className="vg-kind-line">
          <span className="pill">migration</span>
          {m.fromBranch && <span className="pill info-p">from {m.fromBranch}</span>}
        </p>
        <Kv
          rows={[
            ["Version", <code key="v" className="inline">{m.mig.version}</code>],
            ["Applied", <span key="a" title={when(m.t)}>{ago(m.t)}</span>],
            ...(m.mig.applied_by ? ([["By", m.mig.applied_by]] as [string, React.ReactNode][]) : []),
            ...(m.mig.ms != null ? ([["Took", `${num(m.mig.ms)} ms`]] as [string, React.ReactNode][]) : []),
          ]}
        />
        {sql === null ? <div className="skel" style={{ height: 60 }} /> : sql ? <pre className="sql vg-sql" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(sql) }} /> : <p className="muted vg-note">Its SQL wasn&apos;t kept.</p>}
      </>
    );
  if (m.kind === "backup")
    return (
      <>
        <p className="vg-kind-line">
          <span className="pill">backup</span>
          <span className="pill">{m.type}</span>
        </p>
        <Kv
          rows={[
            ["Made", <span key="a" title={when(m.t)}>{ago(m.t)}</span>],
            ["Size", bytes(m.bytes)],
            ...(m.files != null ? ([["Files", num(m.files)]] as [string, React.ReactNode][]) : []),
            ["Kept", m.location === "s3" ? "S3" : "Data folder"],
          ]}
        />
        <div className="vg-acts">
          <Link className="btn" href="/database/backups/">
            Backups and restore
          </Link>
        </div>
      </>
    );
  return (
    <>
      <p className="vg-kind-line">
        <span className="pill">checkpoint</span>
      </p>
      <Kv rows={[["Marked", <span key="a" title={when(m.t)}>{ago(m.t)}</span>]]} />
      <div className="vg-acts">
        <Link className="btn" href="/database/backups/">
          Restore to it
        </Link>
      </div>
    </>
  );
}

