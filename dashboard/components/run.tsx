"use client";

import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Agent, api, Change, Run, onCloud } from "@/lib/api";
import { useApi, useKey } from "@/lib/hooks";
import { ago, cell, highlight, when } from "@/lib/format";
import { Btn, Callout, Check, Cli, Copy, Empty, Kv, Sheet, StatusPill, Tabs, useConfirm, useToast } from "./ui";
import { useProject } from "./shell";
import { MemoryOps, useRunMemory } from "./memory";

/** A colour per agent, from its name. */
export function agentColor(name: string) {
  let h = 0;
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) % 360;
  return `oklch(0.72 0.14 ${h})`;
}

export function AgentName({ name }: { name: string | null | undefined }) {
  if (!name) return <span className="agent muted">service</span>;
  return (
    <span className="agent">
      <span className="dot" style={{ ["--c" as any]: agentColor(name) }} />
      {name}
    </span>
  );
}

/** Agents by id, to name runs. */
export function useAgents() {
  const { project } = useProject();
  const a = useApi<{ agents: Agent[] }>(project.agents ? "/agents/v1/agents" : null);
  return useMemo(() => new Map((a.data?.agents ?? []).map((x) => [x.id, x])), [a.data]);
}

export type Summary = { total: number; tables: Record<string, number>; summary: { table: string; deleted: number; updated: number; inserted: number }[]; effects?: any[] };

/** `+0 ~2 −1` */
export function Delta({ s }: { s: { inserted: number; updated: number; deleted: number } | null | undefined }) {
  if (!s) return <span className="delta d-0">…</span>;
  const c = (n: number, cls: string, sign: string) => <span className={n ? cls : "d-0"}>{sign}{n.toLocaleString("en-US")}</span>;
  return (
    <span className="delta" aria-label={`${s.inserted} inserted, ${s.updated} updated, ${s.deleted} deleted`}>
      {c(s.inserted, "d-add", "+")}
      {c(s.updated, "d-chg", "~")}
      {c(s.deleted, "d-del", "−")}
    </span>
  );
}

export function sumOf(s: Summary | undefined) {
  if (!s) return null;
  return (s.summary ?? []).reduce((a, t) => ({ inserted: a.inserted + t.inserted, updated: a.updated + t.updated, deleted: a.deleted + t.deleted }), { inserted: 0, updated: 0, deleted: 0 });
}

/** Why a policy held a run, in words. */
export function reasons(run: Run): string[] {
  const r = run.outcome?.reasons;
  if (!r) return [];
  const list = Array.isArray(r) ? r : [r];
  return list.map((x: any) => (typeof x === "string" ? x : x?.message || x?.rule || JSON.stringify(x)));
}

/** The rule a reason names, for a pill: "deletes 1 row (at most 0)" is max_deletes. */
export function ruleOf(reason: string) {
  const named = reason.match(/\b(max_[a-z_]+|review_[a-z_]+)\b/)?.[1];
  if (named) return named;
  if (/delet/.test(reason)) return "max_deletes";
  if (/table/.test(reason)) return "review_tables";
  if (/old|age/.test(reason)) return "max_age";
  if (/row/.test(reason)) return "max_rows";
  return "policy";
}

function opOf(c: Change) {
  return c.before === null ? "add" : c.after === null ? "del" : "chg";
}

export function RowsView({ changes }: { changes: Change[] }) {
  const [onlyChanged, setOnlyChanged] = useState(true);
  const byTable = useMemo(() => {
    const m = new Map<string, Change[]>();
    for (const c of changes) {
      const t = c.key.split("/")[0];
      m.set(t, [...(m.get(t) ?? []), c]);
    }
    return [...m.entries()];
  }, [changes]);
  if (!changes.length) return <Empty icon="check" title="No changes">This world is the same as main.</Empty>;
  return (
    <div className="stack">
      <label className="check" style={{ fontSize: 13, alignSelf: "flex-start" }}>
        <Check checked={onlyChanged} onChange={setOnlyChanged} label="Only the columns that change" />
        Only the columns that change
      </label>
      {byTable.map(([t, cs]) => {
        const all = [...new Set(cs.flatMap((c) => Object.keys(c.after ?? c.before ?? {})))];
        // inserts and deletes change every column; updates only theirs. The row's key has its own column.
        const touched = new Set<string>();
        for (const c of cs) {
          if (opOf(c) !== "chg") all.forEach((k) => touched.add(k));
          else for (const k of all) if (cell(c.before?.[k]) !== cell(c.after?.[k])) touched.add(k);
        }
        const cols = onlyChanged ? all.filter((k) => touched.has(k)) : all;
        const n = { add: 0, chg: 0, del: 0 };
        for (const c of cs) n[opOf(c)]++;
        return (
          <div key={t} className="stack" style={{ gap: 8 }}>
            <div className="gap2">
              <span className="mono" style={{ color: "var(--fg)" }}>{t}</span>
              <Delta s={{ inserted: n.add, updated: n.chg, deleted: n.del }} />
              {onlyChanged && cols.length < all.length && <span className="muted">{all.length - cols.length} unchanged {all.length - cols.length === 1 ? "column" : "columns"} hidden</span>}
            </div>
            <div className="grid" tabIndex={0} role="region" aria-label={`Changed rows of ${t}`}>
              <table>
                <thead>
                  <tr>
                    <th className="op"><span className="sr">Change</span></th>
                    <th className="dv-key">Row</th>
                    {cols.map((c) => <th key={c}>{c}</th>)}
                  </tr>
                </thead>
                <tbody>
                  {cs.map((c) => {
                    const op = opOf(c);
                    const sign = op === "add" ? "+" : op === "del" ? "−" : "~";
                    const word = op === "add" ? "Inserted" : op === "del" ? "Deleted" : "Updated";
                    return (
                      <tr key={c.key} className={op === "del" ? "del" : op === "chg" ? "chg" : "add"}>
                        <td className={`op d-${op}`} title={word}>{sign}<span className="sr">{word}</span></td>
                        <td className="dv-key mono">{c.key.slice(c.key.indexOf("/") + 1)}</td>
                        {cols.map((k) => {
                          const b = c.before?.[k];
                          const a = c.after?.[k];
                          const changed = op === "chg" && cell(b) !== cell(a);
                          if (changed)
                            return (
                              <td key={k} className="dv-chg" title={`${cell(b)} → ${cell(a)}`}>
                                <span className="was">{cell(b)}</span><span className="now">{cell(a)}</span>
                              </td>
                            );
                          const v = op === "del" ? b : a;
                          return <td key={k} className={v === null || v === undefined ? "null" : undefined}>{cell(v)}</td>;
                        })}
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>
        );
      })}
    </div>
  );
}

function Words({ s, run }: { s: Summary | undefined; run: Run }) {
  if (!s) return <div className="skel" style={{ width: 240 }} />;
  const items = s.summary ?? [];
  return (
    <ul className="words">
      {items.map((t) => (
        <li key={t.table}>
          <Delta s={t} />
          <span>
            <code>{t.table}</code>: {[t.inserted && `${t.inserted} inserted`, t.updated && `${t.updated} updated`, t.deleted && `${t.deleted} deleted`].filter(Boolean).join(", ") || "no rows"}.
          </span>
        </li>
      ))}
      {!!s.effects?.length && (
        <li>
          <span className="mono muted">⇢</span>
          <span>
            Sends {s.effects.length} side {s.effects.length === 1 ? "effect" : "effects"} when merged: {s.effects.map((e: any) => <code key={e.id}>{e.channel}</code>)}
          </span>
        </li>
      )}
      {(run.actions ?? []).map((a, i) => (
        <li key={a.id ?? i}>
          <span className="mono muted">{a.status === "done" ? "✓" : a.problem || a.status === "failed" ? "!" : "⇢"}</span>
          <span>
            <code>{a.channel}</code> {a.summary ?? ""}
            {a.status ? <span className="muted"> · {a.status === "done" ? "sent" : a.status}</span> : <span className="muted"> · sent by Forkbase when merged</span>}
            {(a.problem || a.error) && <span className="bad"> · {a.problem ?? a.error}</span>}
          </span>
        </li>
      ))}
      {!!run.usage?.calls && (
        <li>
          <span className="mono muted">$</span>
          <span>
            {run.usage.calls} model {run.usage.calls === 1 ? "call" : "calls"}: {usd(run.usage.cost_usd)}, {run.usage.input_tokens.toLocaleString()} tokens in, {run.usage.output_tokens.toLocaleString()} out
            {!!run.usage.unmetered && <span className="muted"> · {run.usage.unmetered} unmetered</span>}
            {!!run.usage.unpriced && <span className="muted"> · {run.usage.unpriced} with no price</span>}
          </span>
        </li>
      )}
      {run.meta && (
        <li>
          <span className="mono muted">i</span>
          <span>Agent&apos;s note: {typeof run.meta === "string" ? run.meta : run.meta.note ?? JSON.stringify(run.meta)}</span>
        </li>
      )}
      {!items.length && <li className="muted">This world changes nothing.</li>}
    </ul>
  );
}

function Changes({ run }: { run: Run }) {
  const [view, setView] = useState<"rows" | "sql" | "words" | "memory">("rows");
  const live = run.status === "open" || run.status === "held";
  const mem = useRunMemory(live ? run.id : null, live);
  const rows = useApi<{ changes: Change[] }>(live ? `/agents/v1/runs/${run.id}/changes?limit=500` : null);
  const sql = useApi<{ sql: string | string[] }>(live && view === "sql" ? `/agents/v1/runs/${run.id}/changes?view=sql` : null);
  const sum = useApi<Summary>(live ? `/agents/v1/runs/${run.id}/changes?view=summary` : null);
  if (!live) return null;
  const sqlText = sql.data ? (Array.isArray(sql.data.sql) ? sql.data.sql.join(";\n") + ";" : String(sql.data.sql ?? "")) : "";
  return (
    <>
      <Tabs
        small
        label="Change view"
        value={view}
        onChange={setView}
        tabs={[
          { id: "rows", label: "Rows", n: sum.data?.total ?? rows.data?.changes.length },
          { id: "sql", label: "SQL" },
          { id: "words", label: "Summary" },
          ...(mem.ops.length ? [{ id: "memory" as const, label: "Memory", n: mem.ops.length }] : []),
        ]}
      />
      {view === "rows" && (rows.error ? <Callout tone="bad" title="Couldn't read the changes">{rows.error.message}</Callout> : rows.data ? <RowsView changes={rows.data.changes} /> : <div className="skel" />)}
      {view === "sql" &&
        (sql.error ? (
          <Callout tone="bad" title="Couldn't write the SQL">{sql.error.message}</Callout>
        ) : sql.data ? (
          <pre className="sql" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(`-- what merging ${run.id} applies to main, in one transaction\n${sqlText}`) }} />
        ) : (
          <div className="skel" />
        ))}
      {view === "words" && <Words s={sum.data} run={run} />}
      {view === "memory" &&
        (mem.error ? (
          <Callout tone="bad" title="Couldn't read the memory changes">{mem.error.message}</Callout>
        ) : (
          <>
            <p className="muted">What merging {run.id} applies to memory, in order. Nothing has touched memory yet.</p>
            <MemoryOps ops={mem.ops} />
          </>
        ))}
    </>
  );
}

type Snap = { changes: Change[]; total: number; truncated: boolean; effects?: unknown[]; mode: string; replay_of?: string | null; taken_at: number; would?: { decision: string; reasons: unknown } | null };

/** A decided run's memory changes: applied with its merge (dropped when it was rejected, discarded or expired). */
function MemoryChanged({ run }: { run: Run }) {
  const decided = run.status !== "open" && run.status !== "held";
  const mem = useRunMemory(decided ? run.id : null, false);
  if (!decided || !mem.ops.length) return mem.error ? <Callout tone="bad" title="Couldn't read the memory changes">{mem.error.message}</Callout> : null;
  return (
    <div className="stack">
      <div className="sec-head">
        <span className="label">Memory it changed</span>
        <span className="sp" />
        <span className="muted num">{mem.ops.length} {mem.ops.length === 1 ? "change" : "changes"}{run.status === "undone" ? ", put back by the undo" : ""}</span>
      </div>
      <MemoryOps ops={mem.ops} />
    </div>
  );
}

/** A decided run's snapshot: the rows it changed, kept when it was proposed (`agents.snapshots`). */
function SnapshotView({ run }: { run: Run }) {
  const decided = run.status !== "open" && run.status !== "held";
  const s = useApi<Snap>(decided ? `/agents/v1/runs/${run.id}/snapshot` : null);
  if (!decided || s.error?.status === 404) return null;
  if (s.error) return <Callout tone="bad" title="Couldn't load the snapshot">{s.error.message}</Callout>;
  const d = s.data;
  return (
    <div className="stack">
      <div className="sec-head">
        <span className="label">Rows it changed</span>
        <span className="sp" />
        {d && <span className="muted num" title={when(d.taken_at)}>{d.total} {d.total === 1 ? "row" : "rows"}{d.truncated ? `, first ${d.changes.length} kept` : ""}</span>}
      </div>
      {!d ? <div className="skel" /> : d.changes.length ? <RowsView changes={d.changes} /> : <p className="muted">No rows.</p>}
      {d?.replay_of && <p className="muted">Replay of <code>{d.replay_of}</code>.</p>}
    </div>
  );
}

type Cmp = {
  same: boolean;
  rows: { key: string; a: Record<string, unknown> | null; b: Record<string, unknown> | null; columns: string[] }[];
  only_a: string[];
  only_b: string[];
  effects: { a: unknown[]; b: unknown[]; same: boolean };
  would: { a: { decision?: string } | null; b: { decision?: string } | null };
  truncated: boolean;
  a: { run: string; mode: string; total: number };
  b: { run: string; mode: string; total: number };
};

/** Two runs' snapshots side by side, row by row (`GET /agents/v1/compare`). */
export function CompareView({ a, b }: { a: string; b: string }) {
  const c = useApi<Cmp>(`/agents/v1/compare?a=${encodeURIComponent(a)}&b=${encodeURIComponent(b)}`);
  if (c.error)
    return (
      <Callout tone="bad" title="Couldn't compare them">
        {c.error.message} <button type="button" className="link" onClick={() => void c.reload()}>Try again</button>
      </Callout>
    );
  const d = c.data;
  if (!d) return <div className="skel" />;
  const diff = d.rows.length + d.only_a.length + d.only_b.length;
  const show = (v: unknown) => (v === undefined ? "" : cell(v));
  return (
    <div className="stack cmp">
      {d.same ? (
        <Callout tone="ok" title="Same changes">Both change the same rows the same way{d.effects.a.length ? " and queue the same effects" : ""}.</Callout>
      ) : (
        <Callout tone="warn" title={diff ? `${diff} ${diff === 1 ? "row differs" : "rows differ"}` : "Different effects"}>
          {d.truncated ? "A snapshot was cut short, so rows past it aren't compared." : null}
        </Callout>
      )}
      <Kv
        rows={[
          ["A", <span key="a" className="gap2"><code>{d.a.run}</code><span className="muted">{d.a.mode}, {d.a.total} {d.a.total === 1 ? "row" : "rows"}{d.would.a?.decision ? `, would ${d.would.a.decision}` : ""}</span></span>],
          ["B", <span key="b" className="gap2"><code>{d.b.run}</code><span className="muted">{d.b.mode}, {d.b.total} {d.b.total === 1 ? "row" : "rows"}{d.would.b?.decision ? `, would ${d.would.b.decision}` : ""}</span></span>],
          ["Effects", d.effects.same ? `same (${d.effects.a.length})` : `A queues ${d.effects.a.length}, B queues ${d.effects.b.length}`],
        ]}
      />
      {d.rows.length > 0 && (
        <div className="scroll" tabIndex={0} role="region" aria-label="Rows that differ">
          <table className="cmp-t">
            <thead><tr><th>Row</th><th>Column</th><th>A</th><th>B</th></tr></thead>
            <tbody>
              {d.rows.flatMap((r) =>
                (r.columns.length ? r.columns : ["(row)"]).map((col, i) => (
                  <tr key={`${r.key}.${col}`}>
                    {i === 0 && <td rowSpan={Math.max(1, r.columns.length)} className="mono">{r.key}</td>}
                    <td className="mono">{col}</td>
                    <td className="mono">{col === "(row)" ? (r.a ? "changed" : "untouched") : show(r.a?.[col])}</td>
                    <td className="mono">{col === "(row)" ? (r.b ? "changed" : "untouched") : show(r.b?.[col])}</td>
                  </tr>
                )),
              )}
            </tbody>
          </table>
        </div>
      )}
      {d.only_a.length > 0 && <p><span className="label">Only A changes</span> <span className="mono">{d.only_a.join(", ")}</span></p>}
      {d.only_b.length > 0 && <p><span className="label">Only B changes</span> <span className="mono">{d.only_b.join(", ")}</span></p>}
    </div>
  );
}

type LedgerEntry = {
  id: string;
  at: number;
  kind: string;
  status: "ok" | "error";
  duration_ms: number | null;
  actor: string | null;
  summary: string;
  detail: Record<string, any>;
};

/** The run's ledger: every step it took (its SQL, tool calls, proposal, the decision, an undo), oldest first. */
function Ledger({ run }: { run: Run }) {
  const live = run.status === "open" || run.status === "held";
  const l = useApi<{ entries: LedgerEntry[]; next: string | null }>(`/agents/v1/runs/${run.id}/ledger?limit=500`, live ? 3000 : undefined);
  const [open, setOpen] = useState<string | null>(null);
  const list = l.data?.entries ?? [];
  if (l.error) return <Callout tone="bad" title="Couldn't load the ledger">{l.error.message}</Callout>;
  if (!list.length) return null;
  return (
    <div className="stack">
      <div className="sec-head">
        <span className="label">Ledger</span>
        <span className="sp" />
        <span className="muted">{list.length} {list.length === 1 ? "step" : "steps"}{l.data?.next ? ", more in the API" : ""}</span>
      </div>
      <ol className="ledger">
        {list.map((e) => {
          const sql = typeof e.detail?.sql === "string" ? e.detail.sql : null;
          const expanded = open === e.id;
          return (
            <li key={e.id} className={e.status === "error" ? "bad" : undefined}>
              <span className="mono muted num when" title={when(e.at)}>{ago(e.at)}</span>
              <span className="what">
                <span className="line">
                  <span>{e.summary}</span>
                  {e.duration_ms != null && <span className="muted num">{e.duration_ms} ms</span>}
                  {e.detail?.via && <span className="muted">via {String(e.detail.via)}</span>}
                  {sql && (
                    <button type="button" className="link" aria-expanded={expanded} onClick={() => setOpen(expanded ? null : e.id)}>
                      {expanded ? "Hide SQL" : "SQL"}
                    </button>
                  )}
                </span>
                <span className="muted mono meta"><code>{e.kind}</code>{e.actor ? ` · ${e.actor}` : ""}</span>
                {expanded && sql && <pre className="sql" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(sql) }} />}
              </span>
            </li>
          );
        })}
      </ol>
    </div>
  );
}

type RunViewProps = { id: string | null; onClose: () => void; onChanged: () => void; prev?: () => void; next?: () => void; agents: Map<string, Agent> };

/** One run, in a sheet: what it changes, why it's held, and what can be done. */
export function RunSheet(props: RunViewProps) {
  const v = useRunView(props);
  return (
    <Sheet open={!!props.id} onClose={props.onClose} wide title={v.title} head={v.head} foot={v.foot}>
      {v.body}
    </Sheet>
  );
}

/** One run, inline beside a list: the same review as the sheet, its changes first. */
export function RunPanel(props: RunViewProps) {
  const v = useRunView({ ...props, changesFirst: true });
  if (!props.id) return null;
  return (
    <section className="review" aria-label={v.title}>
      <header className="review-head">
        <h2>{v.title}</h2>
        {v.head}
        <Btn kind="ghost" iconOnly icon="x" aria-label="Close" onClick={props.onClose} />
      </header>
      <div className="review-body">{v.body}</div>
      {v.foot && <footer className="review-foot">{v.foot}</footer>}
    </section>
  );
}

function useRunView({ id, onClose: _onClose, onChanged, prev, next, agents, changesFirst }: RunViewProps & { changesFirst?: boolean }) {
  const r = useApi<Run>(id ? `/agents/v1/runs/${id}` : null);
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState(false);
  const [rejecting, setRejecting] = useState(false);
  const [why2, setWhy2] = useState("");
  const [replay, setReplay] = useState<{ job: string; run: string | null; status: string } | null>(null);
  const run = r.data && r.data.id === id ? r.data : undefined;
  useKey("j", () => next?.(), !!id);
  useKey("k", () => prev?.(), !!id);
  useEffect(() => {
    setBusy(false);
    setRejecting(false);
    setWhy2("");
    setReplay(null);
  }, [id]);

  /** Runs the run's job again as a trial from the rows as they were before it, then compares the two. */
  const replayRun = async () => {
    if (!run) return;
    setBusy(true);
    try {
      const job = await api(`/jobs/v1/replay?wait=30`, { method: "POST", body: { run: run.id } });
      setReplay({ job: job.id, run: job.run ?? null, status: job.status });
      if (job.status === "succeeded") toast.ok("Replayed; the comparison is below");
      else if (job.status === "failed") toast.bad(`The replay failed: ${job.error ?? "see the job"}`);
      else toast.ok(`Replay ${job.status}; check the job`);
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };

  const act = async (verb: string, body?: any, done?: string) => {
    if (!run) return;
    setBusy(true);
    try {
      const out = await api(`/agents/v1/runs/${run.id}/${verb}`, { method: "POST", body: body ?? {} });
      if (verb === "approve") toast.ok(<>Merged <code>{run.id}</code> into main</>, { label: "Undo", run: () => void act("undo", {}, "Merge undone; rows restored on main") });
      else toast.ok(done ?? `${verb}: ${out?.status ?? "done"}`);
      void r.reload();
      onChanged();
    } catch (e: any) {
      if (verb === "undo" && e.status === 409) {
        const ok = await confirm({ title: "Some rows changed since the merge", body: <>{e.message} Undo the rest and leave those rows as they are now?</>, ok: "Undo the rest" });
        if (ok) return act("undo", { skip_changed: true }, done);
      } else toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };

  const agent = run?.agent_id ? agents.get(run.agent_id) : undefined;
  const why = run ? reasons(run) : [];
  let actions = null;
  let cliCmd = run ? `GET /agents/v1/runs/${run.id}` : "";
  if (run?.status === "held") {
    cliCmd = `POST /agents/v1/runs/${run.id}/approve`;
    actions = (
      <>
        {rejecting ? (
          <>
            <Btn onClick={() => setRejecting(false)}>Cancel</Btn>
            <Btn kind="danger" disabled={busy} onClick={() => void act("reject", { reason: why2.trim() || null }, "Rejected; main is unchanged").then(() => setRejecting(false))}>
              Reject run
            </Btn>
          </>
        ) : (
          <>
            <Btn kind="danger" disabled={busy} onClick={() => setRejecting(true)}>
              Reject
            </Btn>
            <Btn kind="primary" icon="check" disabled={busy} onClick={() => void act("approve")}>
              Approve and merge
            </Btn>
          </>
        )}
      </>
    );
  } else if (run?.status === "open") {
    cliCmd = `POST /agents/v1/runs/${run.id}/propose`;
    actions = (
      <>
        <Btn
          kind="danger"
          disabled={busy}
          onClick={async () => (await confirm({ title: `Discard ${run.id}?`, body: "Its world and every change in it are dropped. Main is unchanged.", ok: "Discard", danger: true })) && void act("discard", {}, "Discarded")}
        >
          Discard
        </Btn>
        <Btn kind="primary" disabled={busy} onClick={() => void act("propose", {}, "Proposed")}>
          Propose merge
        </Btn>
      </>
    );
  } else if (run?.status === "merged") {
    cliCmd = `POST /agents/v1/runs/${run.id}/undo`;
    actions = (
      <>
      <Btn icon="play" disabled={busy} onClick={() => void replayRun()}>Replay</Btn>
      <Btn
        kind="danger"
        icon="undo"
        disabled={busy}
        onClick={async () => (await confirm({ title: `Undo the merge of ${run.id}?`, body: "Main gets back the rows as they were before it. Rows changed since are kept unless you choose otherwise.", ok: "Undo merge", danger: true })) && void act("undo", {}, "Merge undone; rows restored on main")}
      >
        Undo merge
      </Btn>
      </>
    );
  } else if (run) {
    cliCmd = `POST /jobs/v1/replay {"run": "${run.id}"}`;
    actions = <Btn icon="play" disabled={busy} onClick={() => void replayRun()}>Replay</Btn>;
  }

  const title = run?.status === "held" ? "Review run" : "Run";
  const head = (
        <>
          {id && <Copy text={id} label="run id" />}
          {run && <StatusPill status={run.status} />}
          {(prev || next) && (
            <>
              <span className="sp" />
              <Btn kind="ghost" iconOnly icon="up" aria-label="Previous run (K)" disabled={!prev} onClick={prev} />
              <Btn kind="ghost" iconOnly icon="down" aria-label="Next run (J)" disabled={!next} onClick={next} />
            </>
          )}
        </>
  );
  const foot = run && (
    <>
      <Cli cmd={cliCmd} />
      <span className="sp" />
      {actions}
    </>
  );
  const body = (
    <>
      {r.error && <Callout tone="bad" title="Couldn't load the run">{r.error.message}</Callout>}
      {run && (
        <>
          <div className="sh-title">{run.intent || <span className="muted">No intent given</span>}</div>
          {changesFirst && run.status === "held" && (
            <Callout title={<>Held by policy <code>{run.policy ?? "default"}</code></>}>
              {why.length ? why.join(" ") : "A person must approve this merge."} Nothing has touched <code>main</code> yet.
            </Callout>
          )}
          {changesFirst && <Changes run={run} />}
          <Kv
            rows={[
              ["Agent", <AgentName key="a" name={agent?.name} />],
              ["Acting as", <span key="w" className="gap2"><span className="mono">{run.act_as ?? "the agent's own role"}</span></span>],
              ["World", <span key="wo" className="gap2"><span className="mono">{run.world}</span><span className="muted">forked from main</span></span>],
              ["Policy", <span key="p" className="mono">{run.policy ?? "default"}</span>],
              ["Started", <span key="s" className="num">{when(run.created_at)} · {ago(run.created_at)}</span>],
              ...(run.status === "open" || run.status === "held" ? [["Expires", <span key="e" className="num">{when(run.expires_at)} · {ago(run.expires_at)}</span>] as [string, React.ReactNode]] : []),
              ...(run.decided_by ? [["Decided by", <span key="d" className="mono">{run.decided_by}</span>] as [string, React.ReactNode]] : []),
            ]}
          />
          {!changesFirst && run.status === "held" && (
            <Callout title={<>Held by policy <code>{run.policy ?? "default"}</code></>}>
              {why.length ? why.join(" ") : "A person must approve this merge."} Nothing has touched <code>main</code> yet.
            </Callout>
          )}
          {run.status === "merged" && (
            <Callout tone="ok" title={`Merged ${run.outcome?.merged ?? ""} ${run.outcome?.merged === 1 ? "row" : "rows"} into main`}>
              By {run.outcome?.by ?? run.decided_by ?? "policy"}. It can be undone: main gets back the rows as they were.
            </Callout>
          )}
          {run.status === "undone" && (
            <Callout tone="info" title="Merge undone">
              {run.outcome?.undo ? `${run.outcome.undo.undone ?? 0} rows restored${run.outcome.undo.skipped ? `, ${run.outcome.undo.skipped} left as they had changed` : ""}.` : "Main has the rows as they were before it."}
            </Callout>
          )}
          {run.status === "rejected" && (
            <Callout tone="bad" title="Rejected">
              {run.outcome?.rejected?.reason || "No reason given."} Main is unchanged.
            </Callout>
          )}
          {rejecting && (
            <label className="fl">
              <span>Why reject it? The agent and the run.rejected webhook get this.</span>
              <textarea className="in" autoFocus value={why2} onChange={(e) => setWhy2(e.target.value)} placeholder="Keep the older claim; don't delete it." />
            </label>
          )}
          {!changesFirst && <Changes run={run} />}
          {replay && (
            <div className="stack">
              <div className="sec-head">
                <span className="label">Replay</span>
                <span className="sp" />
                <Link className="link" href={`/jobs/?id=${encodeURIComponent(replay.job)}`}>Job {replay.job}</Link>
              </div>
              {replay.run && replay.status === "succeeded" ? (
                <CompareView a={run.id} b={replay.run} />
              ) : (
                <Callout tone={replay.status === "failed" ? "bad" : "info"} title={replay.status === "failed" ? "The replay failed" : `The replay is ${replay.status}`}>
                  {replay.status === "failed" ? "Its job's output says why." : "Open the job to follow it."}
                </Callout>
              )}
            </div>
          )}
          <SnapshotView run={run} />
          <MemoryChanged run={run} />
          <Ledger run={run} />
        </>
      )}
    </>
  );
  return { title, head, foot, body };
}

export function AgentsOff() {
  return (
    <Empty icon="bot" title="Agents are off">
      {onCloud() ? (
        "This project can't run agents yet. Contact support from the console's Help page."
      ) : (
        <>
          In postgres mode, agents need the chronos engine installed beside Forkbase (<code className="inline">FORKBASE_CHRONOS_BIN</code>). Install it and restart.
        </>
      )}
    </Empty>
  );
}

/** Dollars as the dashboard shows them: $0.02, $0.0031, $12.40. */
export function usd(n: number) {
  return n !== 0 && Math.abs(n) < 0.01 ? `$${n.toFixed(4)}` : `$${n.toFixed(2)}`;
}
