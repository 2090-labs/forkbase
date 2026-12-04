"use client";

import "../../agents-core.css";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { agentColor, AgentName, AgentsOff, RunSheet, useAgents } from "@/components/run";
import { Btn, Empty, Failed, LoadingRows, Num, SearchField, StatusPill } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, Spark } from "@/components/console";
import { countBy, Find, perDay, RUN_LIMIT, useSlashFind } from "@/components/agents-core-kit";
import { Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const HOUR = 3_600_000;

export default function Worlds() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  const runs = useApi<{ runs: Run[] }>(project.agents ? `/agents/v1/runs?limit=${RUN_LIMIT}` : null, 15000);
  const [q, setQ] = useQuery();
  const [find, setFind] = useState("");
  useSlashFind();
  const all = runs.data?.runs ?? [];
  const f = find.trim().toLowerCase();
  const match = (r: Run) => !f || r.world.includes(f) || r.id.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || (agents.get(r.agent_id ?? "")?.name ?? "").includes(f);
  const liveAll = useMemo(() => all.filter((r) => r.status === "open" || r.status === "held"), [all]);
  const mergedAll = useMemo(() => all.filter((r) => r.status === "merged"), [all]);
  const live = liveAll.filter(match).sort((a, b) => a.expires_at - b.expires_at);
  const merged = mergedAll.filter(match).sort((a, b) => b.updated_at - a.updated_at);
  const now = Date.now();
  const soon = liveAll.filter((r) => r.expires_at - now < 24 * HOUR).length;
  const undone = all.filter((r) => r.status === "undone").length;
  const forks = useMemo(() => perDay(all.map((r) => r.created_at)), [all]);
  const merges = useMemo(() => perDay(mergedAll.map((r) => r.updated_at)), [mergedAll]);
  const byAgent = useMemo(() => countBy(liveAll, (r) => agents.get(r.agent_id ?? "")?.name ?? "service"), [liveAll, agents]);
  const open = q.get("id");
  const list = [...live, ...merged];
  const idx = list.findIndex((r) => r.id === open);

  const row = (r: Run, t: number, kind: "expires" | "merged") => {
    const left = r.expires_at - now;
    const tone = kind === "expires" ? (left < HOUR ? "bad" : left < 24 * HOUR ? "warn" : "") : "";
    return (
      <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
        <td>
          <div className="t mono ellipsis ag-intent">{r.world}</div>
          <div className="sub"><span className="mono">{r.id}</span>{r.intent && <span className="ellipsis ag-sub-intent">· {r.intent}</span>}</div>
        </td>
        <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
        <td><StatusPill status={r.status} /></td>
        <td className="right num muted" title={`forked ${when(r.created_at)}`}>{ago(r.created_at)}</td>
        <td className="right" title={`${kind} ${when(t)}`}><span className={`num ag-age ${tone}`}>{ago(t)}</span></td>
      </tr>
    );
  };

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Worlds and undo"
        facts={
          <>
            <Health ok={project.database.ok} label="main" detail={project.mode === "chronos" ? "Chronos engine" : "Postgres"} />
            {project.agents && runs.data && (
              <>
                <Fact label="Forked now">{num(liveAll.length)}</Fact>
                <Fact label="Can be undone">{num(mergedAll.length)}</Fact>
              </>
            )}
          </>
        }
      >
        {project.agents && <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void runs.reload()} />}
      </ConsoleHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={runs.error} what="worlds" />
          <Kpis label="Worlds">
            <Kpi label="Open worlds" value={runs.data ? <Num n={liveAll.length} /> : "—"} sub={runs.data ? `${num(liveAll.filter((r) => r.status === "held").length)} held for review` : "…"} spark={<Spark values={forks} />} />
            <Kpi label="Expire within 24h" tone={soon ? "warn" : undefined} value={runs.data ? <Num n={soon} /> : "—"} sub="dropped unless merged" />
            <Kpi label="Merged, undoable" value={runs.data ? <Num n={mergedAll.length} /> : "—"} sub={runs.data ? `${num(merges[merges.length - 1])} of them from today` : "…"} spark={<Spark values={merges} color="var(--success)" />} />
            <Kpi label="Undone" value={runs.data ? <Num n={undone} /> : "—"} sub="rows restored on main" />
          </Kpis>

          <div className="ov-grid">
            <div className="ag-side">
              <Card
                title="Open worlds"
                count={runs.data ? num(live.length) : undefined}
                flush
                actions={
                  <Find>
                    <SearchField value={find} onChange={setFind} placeholder="Search world, run, intent, agent" label="Search worlds" />
                  </Find>
                }
              >
                <div className="scroll" tabIndex={0} role="region" aria-label="Open worlds">
                  <table className="ag-table">
                    <thead><tr><th>World</th><th>Agent</th><th>Status</th><th className="right">Forked</th><th className="right">Expires</th></tr></thead>
                    {!runs.data ? <LoadingRows cols={5} rows={2} /> : <tbody className="runs">{live.map((r) => row(r, r.expires_at, "expires"))}</tbody>}
                  </table>
                  {runs.data && !live.length && <Empty icon="branch" title={f && liveAll.length ? "No open worlds match" : "No open worlds"}>A run&apos;s world opens when it starts and ends when it merges, is rejected, discarded or expires.</Empty>}
                </div>
                <div className="tfoot"><span>Soonest to expire first</span><span className="sp" /><span className="hide-sm"><kbd>/</kbd> search · <kbd>J</kbd> <kbd>K</kbd> move between worlds</span></div>
              </Card>
              <Card title="Merged, can be undone" count={runs.data ? num(merged.length) : undefined} flush>
                <div className="scroll" tabIndex={0} role="region" aria-label="Merged runs">
                  <table className="ag-table">
                    <thead><tr><th>World</th><th>Agent</th><th>Status</th><th className="right">Forked</th><th className="right">Merged</th></tr></thead>
                    {!runs.data ? <LoadingRows cols={5} rows={2} /> : <tbody className="runs">{merged.map((r) => row(r, r.updated_at, "merged"))}</tbody>}
                  </table>
                  {runs.data && !merged.length && <Empty icon="undo" title="Nothing merged yet">Open a merged run to undo it: main gets back the rows as they were.</Empty>}
                </div>
                <div className="tfoot"><span>Newest first</span><span className="sp" /><span className="hide-sm">From a server: <code>POST /agents/v1/runs/&lt;id&gt;/undo</code></span></div>
              </Card>
            </div>

            <div className="ag-side">
              <Card title="main">
                <p className="ag-note">
                  The real data. {project.mode === "chronos" ? "The engine keeps it." : "Your Postgres; merges are written back to it in one checked transaction."} Each run forks it into a world of its own, copy-on-write, and its changes reach main only by a merge, which can be undone.
                </p>
              </Card>
              <Card title="Open worlds by agent" count={runs.data ? num(byAgent.length) : undefined} flush>
                {runs.data ? (
                  byAgent.length ? (
                    <BarList labelWidth="14ch" rows={byAgent.slice(0, 8).map(([a, k]) => ({ key: a, label: <AgentName name={a === "service" ? null : a} />, n: k, color: a === "service" ? "var(--fg-muted)" : agentColor(a) }))} />
                  ) : (
                    <p className="muted ag-pad">No world is open.</p>
                  )
                ) : (
                  <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
                )}
              </Card>
            </div>
          </div>
          <RunSheet
            id={open}
            agents={agents}
            onClose={() => setQ({ id: null })}
            onChanged={() => { void runs.reload(); void reloadProject(); }}
            prev={idx > 0 ? () => setQ({ id: list[idx - 1].id }, false) : undefined}
            next={idx >= 0 && idx < list.length - 1 ? () => setQ({ id: list[idx + 1].id }, false) : undefined}
          />
        </>
      )}
    </Frame>
  );
}
