"use client";

import "../../agents-core.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, RunSheet, usd, useAgents } from "@/components/run";
import { Btn, Empty, Failed, LoadingRows, Num, SearchField, StatusPill, Tabs } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { byStatus, cap, countBy, Find, mergeRate, perDay, RUN_COLOR, RUN_LIMIT, RUN_ORDER, useSlashFind } from "@/components/agents-core-kit";
import { agentColor } from "@/components/run";
import { Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const TABS = ["all", "open", "held", "merged", "rejected", "undone", "discarded", "expired"] as const;
type Tab = (typeof TABS)[number];
type Sort = "created" | "updated";

/** What runs spent on models in the last 7 days, from the project stats. */
type Stats = { model_cost_usd?: { merged: number; held: number; rejected: number; undone: number; other: number; calls: number; per_merged?: number } };

export default function Runs() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  const runs = useApi<{ runs: Run[] }>(project.agents ? `/agents/v1/runs?limit=${RUN_LIMIT}` : null, 15000);
  const stats = useApi<Stats>(project.agents ? "/platform/v1/stats?range=7d" : null, 60000);
  const [q, setQ] = useQuery();
  const tab = (q.get("status") as Tab) || "all";
  const agentQ = q.get("agent");
  const [find, setFind] = useState("");
  const [sort, setSort] = useState<Sort>("created");
  useSlashFind();
  const all = runs.data?.runs ?? [];
  const name = (r: Run) => agents.get(r.agent_id ?? "")?.name ?? "";
  const scoped = useMemo(() => (agentQ ? all.filter((r) => (name(r) || "service") === agentQ) : all), [all, agentQ, agents]); // eslint-disable-line react-hooks/exhaustive-deps
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    const key = sort === "created" ? "created_at" : "updated_at";
    return scoped
      .filter((r) => tab === "all" || r.status === tab)
      .filter((r) => !f || r.id.includes(f) || r.world.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || name(r).includes(f))
      .sort((a, b) => b[key] - a[key]);
  }, [scoped, tab, find, agents, sort]); // eslint-disable-line react-hooks/exhaustive-deps
  const open = q.get("id");
  const idx = list.findIndex((r) => r.id === open);
  const c = useMemo(() => byStatus(scoped), [scoped]);
  const n = (s: Tab) => (s === "all" ? scoped.length : c[s] ?? 0);
  const capped = all.length >= RUN_LIMIT;
  const days = useMemo(() => perDay(scoped.map((r) => r.created_at)), [scoped]);
  const merges = useMemo(() => perDay(scoped.filter((r) => r.status === "merged" || r.status === "undone").map((r) => r.updated_at)), [scoped]);
  const rate = mergeRate(c);
  const held = scoped.filter((r) => r.status === "held");
  const oldestHeld = held.reduce((m, r) => Math.min(m, r.updated_at), Infinity);
  const cost = stats.data?.model_cost_usd;
  const spend = cost ? cost.merged + cost.held + cost.rejected + cost.undone + cost.other : null;
  const byAgent = useMemo(() => countBy(scoped, (r) => name(r) || "service"), [scoped, agents]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Runs"
        facts={
          project.agents && runs.data ? (
            <>
              <Fact label="Open">{num(c.open ?? 0)}</Fact>
              <Fact label="Held" tone={held.length ? "warn" : undefined}>{num(held.length)}</Fact>
              <Fact label={capped ? `Latest ${num(RUN_LIMIT)}` : "Runs"}>{num(all.length)}</Fact>
              {agentQ && (
                <span className="hl ag-chip">
                  <span>Agent</span>
                  <AgentName name={agentQ === "service" ? null : agentQ} />
                  <button type="button" className="ag-chip-x" aria-label="Show every agent's runs" onClick={() => setQ({ agent: null })}>×</button>
                </span>
              )}
            </>
          ) : undefined
        }
      >
        {project.agents && held.length > 0 && <Link className="btn" href="/agents/approvals/">Review {num(held.length)} held</Link>}
        {project.agents && <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void runs.reload()} />}
      </ConsoleHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={runs.error} what="runs" />
          <Kpis label="Runs">
            <Kpi label="Started, 14 days" value={runs.data ? <Num n={days.reduce((a, b) => a + b, 0)} /> : "—"} sub={runs.data ? `${num(days[days.length - 1])} today` : "…"} spark={<Spark values={days} />} />
            <Kpi label="Merge rate" tone={rate !== null && rate < 50 ? "warn" : undefined} value={pct(rate)} sub={runs.data ? `${num((c.merged ?? 0) + (c.undone ?? 0))} merged of ${num((c.merged ?? 0) + (c.undone ?? 0) + (c.rejected ?? 0))} decided` : "…"} spark={<Spark values={merges} color="var(--success)" />} />
            <Kpi label="Held" tone={held.length ? "warn" : undefined} value={runs.data ? <Num n={held.length} /> : "—"} sub={held.length ? `oldest ${ago(oldestHeld)}` : "none waiting"} href="/agents/approvals/" />
            <Kpi label="Rejected" value={runs.data ? <Num n={c.rejected ?? 0} /> : "—"} sub={`${num(c.discarded ?? 0)} discarded, ${num(c.expired ?? 0)} expired`} />
            <Kpi label="Model spend, 7 days" value={spend !== null ? usd(spend) : "—"} sub={cost?.calls ? `${num(cost.calls)} calls${cost.per_merged != null ? `, ${usd(cost.per_merged)} a merge` : ""}` : stats.data ? "no model calls" : "…"} href="/agents/models/" />
          </Kpis>

          <div className="ov-grid">
            <Card
              title="All runs"
              count={runs.data ? num(list.length) : undefined}
              flush
              actions={
                <Find>
                  <SearchField value={find} onChange={setFind} placeholder="Search run, world, intent, agent" label="Search runs" />
                </Find>
              }
            >
              <div className="ag-tabs">
                <Tabs small label="Status" value={tab} onChange={(s) => setQ({ status: s === "all" ? null : s })} tabs={TABS.filter((s) => s === "all" || n(s) > 0 || s === "open" || s === "held").map((s) => ({ id: s, label: cap(s), n: runs.data ? n(s) : null }))} />
              </div>
              <div className="scroll" tabIndex={0} role="region" aria-label="Runs">
                <table className="ag-table">
                  <thead>
                    <tr>
                      <th>Run</th>
                      <th>Agent</th>
                      <th>Status</th>
                      <th>Policy</th>
                      <th>World</th>
                      <th className="right">
                        <button type="button" className="ag-sort" aria-label={`Sorted by ${sort === "created" ? "start" : "last change"}; sort by ${sort === "created" ? "last change" : "start"}`} onClick={() => setSort(sort === "created" ? "updated" : "created")}>
                          {sort === "created" ? "Started" : "Changed"}
                        </button>
                      </th>
                    </tr>
                  </thead>
                  {!runs.data ? (
                    <LoadingRows cols={6} />
                  ) : (
                    <tbody className="runs">
                      {list.map((r) => {
                        const t = sort === "created" ? r.created_at : r.updated_at;
                        const mode = (r as Run & { mode?: string }).mode;
                        return (
                          <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
                            <td>
                              <div className="t ellipsis ag-intent">{r.intent || <span className="muted">No intent given</span>}</div>
                              <div className="sub"><span className="mono">{r.id}</span>{mode && mode !== "live" && <span className="ag-tag">{mode}</span>}</div>
                            </td>
                            <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
                            <td><StatusPill status={r.status} /></td>
                            <td className="mono muted">{r.policy ?? "default"}</td>
                            <td className="mono muted ellipsis ag-world">{r.world}</td>
                            <td className="right num muted" title={when(t)}>{ago(t)}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  )}
                </table>
                {runs.data && !list.length && (
                  <Empty icon="bot" title={scoped.length ? "No runs match" : "No runs yet"}>
                    {scoped.length ? "Change the status or the search." : <>An agent starts a run with <code className="inline">POST /agents/v1/runs</code> and gets a <code className="inline">database_url</code> to its own world.</>}
                  </Empty>
                )}
              </div>
              <div className="tfoot">
                <span>{list.length} {list.length === 1 ? "run" : "runs"}{capped ? `, of the latest ${num(RUN_LIMIT)}` : ""}</span>
                <span className="sp" />
                <span className="hide-sm"><kbd>/</kbd> search · <kbd>J</kbd> <kbd>K</kbd> move between runs</span>
              </div>
            </Card>

            <div className="ag-side">
              <Card title="By status" count={runs.data ? num(scoped.length) : undefined}>
                {runs.data ? (
                  <SegBar parts={RUN_ORDER.filter((s) => (c[s] ?? 0) > 0 || s === "open" || s === "held" || s === "merged").map((s) => ({ key: s, label: cap(s), n: c[s] ?? 0, color: RUN_COLOR[s] }))} />
                ) : (
                  <div className="ov-skel" style={{ height: 160 }} />
                )}
              </Card>
              <Card title="By agent" count={runs.data ? num(byAgent.length) : undefined} flush>
                {runs.data ? (
                  byAgent.length ? (
                    <BarList
                      labelWidth="14ch"
                      rows={byAgent.slice(0, 8).map(([a, k]) => ({ key: a, label: <AgentName name={a === "service" ? null : a} />, n: k, color: a === "service" ? "var(--fg-muted)" : agentColor(a), href: `/agents/runs/?agent=${encodeURIComponent(a)}` }))}
                    />
                  ) : (
                    <p className="muted ag-pad">No runs yet.</p>
                  )
                ) : (
                  <LoadingList />
                )}
              </Card>
            </div>
          </div>

          <RunSheet
            id={open}
            agents={agents}
            onClose={() => setQ({ id: null })}
            onChanged={() => {
              void runs.reload();
              void reloadProject();
            }}
            prev={idx > 0 ? () => setQ({ id: list[idx - 1].id }, false) : undefined}
            next={idx >= 0 && idx < list.length - 1 ? () => setQ({ id: list[idx + 1].id }, false) : undefined}
          />
        </>
      )}
    </Frame>
  );
}

function LoadingList() {
  return (
    <div className="ag-pad stack">
      <div className="skel" />
      <div className="skel" />
      <div className="skel" />
    </div>
  );
}
