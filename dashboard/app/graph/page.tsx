"use client";

import "../graph.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Popover as PO } from "@animate-ui/react/primitives/radix-ui";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentName, reasons, useAgents } from "@/components/run";
import { Btn, Callout, Copy, Icon, Kv, Select, Sheet, StatusPill, useConfirm, useToast } from "@/components/ui";
import { ConsoleHead, Fact } from "@/components/console";
import { span } from "@/components/agents-core-kit";
import { BranchNode, History, MarkNode, RunNode, useHistory } from "@/components/graph-data";
import { buildRows, Delta, EventRow, Filters, group, GROUPS, HistoryList, Kind, LineKey, runTime, titleOf, withSeps } from "@/components/graph";
import { useWide } from "@/components/inbox";
import { api, ApiError, currentBranch, currentProject, openBranch } from "@/lib/api";
import { useQuery } from "@/lib/hooks";
import { ago, bytes, highlight, num, when } from "@/lib/format";

const DAY = 86_400_000;
const RANGES = [
  { id: "24h", ms: DAY },
  { id: "7d", ms: 7 * DAY },
  { id: "30d", ms: 30 * DAY },
  { id: "all", ms: 0 },
] as const;
type Range = (typeof RANGES)[number]["id"];
const KINDS: { id: Kind; label: string }[] = [
  { id: "runs", label: "Agent runs" },
  { id: "branches", label: "Branches" },
  { id: "migrations", label: "Migrations" },
  { id: "backups", label: "Backups" },
];
const PINNED = 4;

export default function VersionGraph() {
  const { project } = useProject();
  const agents = useAgents();
  const hist = useHistory(project.agents);
  const h = hist.data;
  const [q, setQ] = useQuery();
  const wide = useWide(1100);
  const compact = !useWide(720);

  // filters live in the URL, so a link opens the same view
  const kindsParam = q.get("kinds");
  const kinds = useMemo(() => new Set<Kind>(kindsParam ? (kindsParam.split(",").filter((k) => KINDS.some((x) => x.id === k)) as Kind[]) : KINDS.map((k) => k.id)), [kindsParam]);
  const hiddenParam = q.get("hide");
  const hidden = useMemo(() => new Set<string>(hiddenParam ? hiddenParam.split(",") : []), [hiddenParam]);
  const agent = q.get("agent") ?? "";
  const range = (RANGES.some((r) => r.id === q.get("range")) ? q.get("range") : "all") as Range;
  const [text, setText] = useState(q.get("q") ?? "");
  useEffect(() => {
    const t = setTimeout(() => setQ({ q: text || null }, false), 250);
    return () => clearTimeout(t);
  }, [text, setQ]);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const toggle = (id: string) =>
    setExpanded((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });

  const since = useMemo(() => {
    const ms = RANGES.find((r) => r.id === range)!.ms;
    return ms && h ? h.now - ms : -Infinity;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [range, h?.now]);
  const filters: Filters = useMemo(() => ({ kinds, agent, hidden, text: q.get("q") ?? "", since }), [kinds, agent, hidden, q, since]);
  const events = useMemo(() => (h ? buildRows(h, filters, agents, expanded) : []), [h, filters, agents, expanded]);
  const rows = useMemo(() => (h ? withSeps(events, h.now) : []), [events, h]);

  // the runs that need someone: held for review first, then worlds still open
  const attention = useMemo(() => {
    if (!h) return [] as RunNode[];
    const held = h.runs.filter((r) => r.status === "held").sort((a, b) => (b.heldAt ?? b.start) - (a.heldAt ?? a.start));
    const open = h.runs.filter((r) => group(r.status) === "open").sort((a, b) => b.start - a.start);
    return [...held, ...open];
  }, [h]);
  const [allPinned, setAllPinned] = useState(false);

  const sel = q.get("sel");
  const pick = (id: string | null) => setQ({ sel: id }, false);

  const agentNames = useMemo(() => {
    const s = new Set<string>();
    for (const r of h?.runs ?? []) s.add(agents.get(r.agentId ?? "")?.name ?? "service");
    return [...s].sort();
  }, [h, agents]);
  const byGroup = useMemo(() => {
    const m: Record<string, number> = {};
    for (const r of h?.runs ?? []) m[group(r.status)] = (m[group(r.status)] ?? 0) + 1;
    return m;
  }, [h]);
  const count = (k: Kind) => (!h ? 0 : k === "branches" ? h.branches.length : k === "runs" ? h.runs.length : k === "migrations" ? h.marks.filter((m) => m.kind === "migration").length : h.marks.filter((m) => m.kind !== "migration").length);
  const kindsShown = KINDS.filter((k) => (k.id === "branches" ? h?.branchesOn ?? true : k.id === "runs" ? project.agents : true));
  const filtered = kindsShown.filter((k) => !kinds.has(k.id)).length + hidden.size + (compact && agent ? 1 : 0);
  const nothing = h && !h.runs.length && !h.branches.length && !h.marks.length;
  const held = byGroup.held ?? 0;
  const lastOf = (k: MarkNode["kind"]) => {
    const m = h?.marks.filter((x) => x.kind === k).at(-1);
    return m ? ago(m.t) : "never";
  };
  const shownSel = sel && h ? sel : null;
  const setKind = (id: Kind) => {
    const n = new Set(kinds);
    if (n.has(id)) n.delete(id);
    else n.add(id);
    setQ({ kinds: n.size === KINDS.length ? null : [...n].join(",") || "none" }, false);
  };
  const setHidden = (id: string) => {
    const n = new Set(hidden);
    if (n.has(id)) n.delete(id);
    else n.add(id);
    setQ({ hide: n.size ? [...n].join(",") : null }, false);
  };
  const pinned = allPinned ? attention : attention.slice(0, PINNED);

  return (
    <Frame section="graph" wide>
      <ConsoleHead
        title="Version graph"
        info={<>Everything that changed main, newest first. Agent runs and dev branches fork from main in their own columns and join it again when merged.</>}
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
        <div className="vg-col">
          {attention.length > 0 && (
            <section className="vg-card vg-pin" aria-label="Needs review">
              <header className="vg-pin-head">
                <h2>Needs review</h2>
                <span className="vg-pin-n">{num(attention.length)}</span>
                <span className="sp" />
                {held > 0 && (
                  <Link className="vg-link" href="/agents/approvals/">
                    Approvals
                  </Link>
                )}
              </header>
              <ul>
                {pinned.map((r) => (
                  <PinnedRun key={r.id} r={r} now={h!.now} agent={agents.get(r.agentId ?? "")?.name ?? null} sel={sel === `run:${r.id}`} onPick={() => pick(sel === `run:${r.id}` ? null : `run:${r.id}`)} />
                ))}
              </ul>
              {attention.length > PINNED && (
                <button type="button" className="vg-more" onClick={() => setAllPinned(!allPinned)}>
                  {allPinned ? "Show fewer" : `Show ${num(attention.length - PINNED)} more`}
                </button>
              )}
            </section>
          )}

          <section className="vg-card" aria-label="History">
            <div className="vg-bar">
              <label className="field vg-find">
                <Icon name="search" size={14} />
                <input value={text} onChange={(e) => setText(e.target.value)} placeholder="Find agent, table, migration" aria-label="Find in the history" spellCheck={false} />
              </label>
              <div className="vg-range" role="group" aria-label="Time range">
                {RANGES.map((r) => (
                  <button key={r.id} type="button" aria-pressed={range === r.id} onClick={() => setQ({ range: r.id === "all" ? null : r.id }, false)}>
                    {r.id === "all" ? "All" : r.id}
                  </button>
                ))}
              </div>
              <span className="sp" />
              {project.agents && agentNames.length > 1 && !compact && (
                <Select
                  label="Agent"
                  value={agent || "*"}
                  onChange={(v) => setQ({ agent: v === "*" ? null : v }, false)}
                  width={150}
                  options={[{ value: "*", label: "All agents" }, ...agentNames.map((n) => ({ value: n, label: <AgentName name={n === "service" ? null : n} /> }))]}
                />
              )}
              <PO.Root>
                <PO.Trigger asChild>
                  <button type="button" className={`btn vg-filter ${filtered ? "on" : ""}`} aria-label={filtered ? `Filters, ${filtered} on` : "Filters"}>
                    <Icon name="filter" size={14} />
                    <span className="hide-sm">Filters</span>
                    {filtered > 0 && <span className="vg-filter-n">{filtered}</span>}
                  </button>
                </PO.Trigger>
                <PO.Portal>
                  <PO.Content className="pop vg-filters" align="end" sideOffset={6} collisionPadding={12} aria-label="Filters">
                    {compact && project.agents && agentNames.length > 1 && (
                      <>
                        <h3>Agent</h3>
                        <Select
                          label="Agent"
                          value={agent || "*"}
                          onChange={(v) => setQ({ agent: v === "*" ? null : v }, false)}
                          options={[{ value: "*", label: "All agents" }, ...agentNames.map((n) => ({ value: n, label: <AgentName name={n === "service" ? null : n} /> }))]}
                        />
                      </>
                    )}
                    <h3>Show</h3>
                    {kindsShown.map((k) => (
                      <label key={k.id} className="vg-check">
                        <input type="checkbox" checked={kinds.has(k.id)} onChange={() => setKind(k.id)} />
                        <span>{k.label}</span>
                        <span className="num">{h ? num(count(k.id)) : ""}</span>
                      </label>
                    ))}
                    {project.agents && kinds.has("runs") && (
                      <>
                        <h3>Agent runs</h3>
                        {GROUPS.filter((g) => byGroup[g.id]).map((g) => (
                          <label key={g.id} className="vg-check">
                            <input type="checkbox" checked={!hidden.has(g.id)} onChange={() => setHidden(g.id)} />
                            <span className={`vr-badge b-${g.id}`}>{g.label}</span>
                            <span className="num">{num(byGroup[g.id])}</span>
                          </label>
                        ))}
                      </>
                    )}
                    {filtered > 0 && (
                      <button type="button" className="vg-more" onClick={() => setQ({ kinds: null, hide: null, ...(compact ? { agent: null } : {}) }, false)}>
                        Show everything
                      </button>
                    )}
                  </PO.Content>
                </PO.Portal>
              </PO.Root>
            </div>
            {h && !nothing && !compact && (
              <div className="vg-keyrow">
                <LineKey branches={h.branchesOn} runs={h.agentsOn} />
                <span className="vg-hint">
                  <kbd>J</kbd> <kbd>K</kbd> move · <kbd>Esc</kbd> clear
                </span>
              </div>
            )}

            {!h ? (
              <div className="vg-loading" aria-busy="true">
                {Array.from({ length: 6 }, (_, i) => (
                  <span key={i} className="skel" />
                ))}
              </div>
            ) : (
              <HistoryList
                rows={rows}
                h={h}
                sel={shownSel}
                onPick={pick}
                onToggle={toggle}
                compact={compact}
                label="History of main, newest first. J and K or the arrow keys move between rows."
                empty={
                  nothing ? (
                    <div className="vg-empty">
                      <b>Nothing has happened on main yet</b>
                      <span>Branches, agent runs, migrations and backups show up here as they happen.</span>
                      <span className="vg-empty-acts">
                        {!currentProject() && <Link href="/settings/branches/?new=1">New branch</Link>}
                        {project.agents && <Link href="/agents/agents/">Add an agent</Link>}
                      </span>
                    </div>
                  ) : (
                    <div className="vg-empty">
                      <b>Nothing matches</b>
                      <span className="vg-empty-acts">
                        <button type="button" onClick={() => { setText(""); setQ({ kinds: null, hide: null, agent: null, range: null, q: null }, false); }}>
                          Clear filters
                        </button>
                      </span>
                    </div>
                  )
                }
              />
            )}
          </section>
        </div>

        {shownSel && h && wide && (
          <aside className="vg-panel" aria-label="Details">
            <Detail id={shownSel} h={h} agents={agents} events={events} onClose={() => pick(null)} onChanged={() => void hist.reload()} onPick={pick} />
          </aside>
        )}
      </div>
      {!wide && (
        <Sheet open={!!shownSel && !!h} onClose={() => pick(null)} title="Details">
          {shownSel && h && <Detail id={shownSel} h={h} agents={agents} events={events} onClose={() => pick(null)} onChanged={() => void hist.reload()} onPick={pick} bare />}
        </Sheet>
      )}
      <div className="sr" aria-live="polite">
        {shownSel && h ? titleOf(shownSel, h, agents) : ""}
      </div>
    </Frame>
  );
}

function PinnedRun({ r, now, agent, sel, onPick }: { r: RunNode; now: number; agent: string | null; sel: boolean; onPick: () => void }) {
  const isHeld = r.status === "held";
  return (
    <li className={`vg-pin-row ${sel ? "sel" : ""}`}>
      <button type="button" className="vg-pin-main" onClick={onPick} aria-pressed={sel}>
        <span className={`vr-badge b-${isHeld ? "held" : "open"}`}>{isHeld ? "Held" : "Open"}</span>
        <AgentName name={agent} />
        <span className="vg-pin-intent">{r.run.intent ?? r.id}</span>
        <span className="vr-meta">
          <Delta c={r.changed} />
          <span>{isHeld ? `waiting ${span(now - (r.heldAt ?? r.start))}` : `open ${span(now - r.start)}`}</span>
        </span>
      </button>
      {isHeld ? (
        <Link className="btn btn-sm vr-review" href={`/agents/approvals/?id=${r.id}`}>
          Review
        </Link>
      ) : (
        <Link className="btn btn-sm" href={`/agents/runs/?id=${r.id}`}>
          Open run
        </Link>
      )}
    </li>
  );
}

// ---- the side panel ----
function Detail({ id, h, agents, events, onClose, onChanged, onPick, bare }: { id: string; h: History; agents: ReturnType<typeof useAgents>; events: EventRow[]; onClose: () => void; onChanged: () => void; onPick: (id: string) => void; bare?: boolean }) {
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
  } else if (id.startsWith("grp:")) {
    const g = events.find((e) => e.id === id);
    if (g && g.type === "group") {
      title = `${num(g.runs.length)} merges`;
      body = <GroupDetail runs={g.runs} agents={g.agents} onPick={onPick} />;
    }
  } else if (id.startsWith("bmig:")) {
    const [, name] = id.split(":");
    const b = h.branches.find((b) => b.name === name);
    if (b) {
      title = b.name;
      body = <BranchDetail b={b} />;
    }
  } else if (id.startsWith("branch:") || id.startsWith("bgone:")) {
    const b = h.branches.find((b) => b.id === id.replace(/^bgone:/, ""));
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
          ...(h.created ? ([["Project made", <span key="c" title={when(h.created)}>{ago(h.created)}</span>]] as [string, React.ReactNode][]) : []),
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
          ...(r.mode !== "live" ? ([["Mode", `${r.mode} trial: nothing reaches main`]] as [string, React.ReactNode][]) : []),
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
          ...(b.deletedAt !== null ? ([["Deleted", <span key="d" title={when(b.deletedAt)}>{ago(b.deletedAt)}{b.deletedBy ? ` by ${b.deletedBy}` : ""}</span>]] as [string, React.ReactNode][]) : []),
          ...(b.url ? ([["URL", <Copy key="u" text={b.url} label={`${b.name}'s URL`} />]] as [string, React.ReactNode][]) : []),
          ...(b.deletedAt === null ? ([["Own migrations", num(b.own.length)]] as [string, React.ReactNode][]) : []),
          ["Merged into main", num(b.merges.length)],
          ...(b.mergedAt !== null ? ([["Last merged", <span key="lm" title={when(b.mergedAt)}>{ago(b.mergedAt)}</span>]] as [string, React.ReactNode][]) : []),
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
            {b.merges
              .filter((x) => !b.own.some((m) => m.version === x.version))
              .map((x) => (
                <li key={x.version}>
                  <code>{x.version}</code> {x.name}
                  <span className="ok">on main {ago(x.onMain)}</span>
                </li>
              ))}
          </ul>
        </div>
      )}
      <div className="vg-acts">
        {!here && b.deletedAt === null && (
          <Btn kind="primary" disabled={b.status !== "running"} onClick={() => openBranch(b.name)}>
            Switch to {b.name}
          </Btn>
        )}
        {b.deletedAt === null && (
          <Link className="btn" href="/settings/branches/">
            Merge, reset or delete
          </Link>
        )}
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


function GroupDetail({ runs, agents, onPick }: { runs: RunNode[]; agents: string[]; onPick: (id: string) => void }) {
  const total = runs.reduce((s, r) => s + (r.changed ? r.changed.ins + r.changed.upd + r.changed.del : 0), 0);
  const tables = [...new Set(runs.flatMap((r) => r.changed?.tables ?? []))];
  return (
    <>
      <p className="vg-kind-line">
        <StatusPill status="merged" />
        {agents.map((a) => (
          <AgentName key={a} name={a === "service" ? null : a} />
        ))}
      </p>
      <Kv
        rows={[
          ["Merges", num(runs.length)],
          ["From", <span key="a" title={when(runs[runs.length - 1].start)}>{ago(runs[runs.length - 1].start)}</span>],
          ["To", <span key="b" title={when(runTime(runs[0]))}>{ago(runTime(runs[0]))}</span>],
          ["Rows", num(total)],
          ...(tables.length ? ([["Tables", tables.join(", ")]] as [string, React.ReactNode][]) : []),
        ]}
      />
      <ul className="vg-runlist">
        {runs.map((r) => (
          <li key={r.id}>
            <button type="button" onClick={() => onPick(`run:${r.id}`)}>
              <span className="vg-runlist-t">{r.run.intent ?? r.id}</span>
              <Delta c={r.changed} />
              <time title={when(runTime(r))}>{ago(runTime(r))}</time>
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}
