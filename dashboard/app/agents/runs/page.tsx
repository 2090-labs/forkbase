"use client";

import "../../agents-core.css";
import "../../agents-platform.css";
import "../../agents-adv.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, RunSheet, usd, useAgents } from "@/components/run";
import { Btn, Empty, Failed, Icon, LoadingRows, Menu, Num, SearchField, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { SortTh } from "@/components/agents-platform-kit";
import { changedOf, ChangedCell, DayStack, downloadCsv, eachOf, Left, SelBar, SelBox, useSelection } from "@/components/agents-adv";
import { api } from "@/lib/api";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { byStatus, cap, countBy, Find, mergeRate, perDay, RUN_COLOR, RUN_LIMIT, RUN_ORDER, useSlashFind } from "@/components/agents-core-kit";
import { agentColor } from "@/components/run";
import { Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const TABS = ["all", "open", "held", "merged", "rejected", "undone", "discarded", "expired"] as const;
type Tab = (typeof TABS)[number];
type SortK = "created" | "updated" | "rows" | "agent" | "status";
const ALIVE = new Set(["open", "held"]);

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
  const policyQ = q.get("policy") ?? "";
  const [find, setFind] = useState("");
  const [sort, setSort] = useState<{ k: SortK; desc: boolean }>({ k: "created", desc: true });
  const confirm = useConfirm();
  const toast = useToast();
  useSlashFind();
  const all = runs.data?.runs ?? [];
  const name = (r: Run) => agents.get(r.agent_id ?? "")?.name ?? "";
  const scoped = useMemo(() => all.filter((r) => (!agentQ || (name(r) || "service") === agentQ) && (!policyQ || (r.policy ?? "default") === policyQ)), [all, agentQ, policyQ, agents]); // eslint-disable-line react-hooks/exhaustive-deps
  const chg = useMemo(() => new Map(all.map((r) => [r.id, changedOf(r)])), [all]);
  const rowsOf = (r: Run) => {
    const c = chg.get(r.id);
    return c ? c.ins + c.upd + c.del : 0;
  };
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    const val = (r: Run): number | string =>
      sort.k === "created" ? r.created_at : sort.k === "updated" ? r.updated_at : sort.k === "rows" ? rowsOf(r) : sort.k === "agent" ? name(r) || "~" : RUN_ORDER.indexOf(r.status as never);
    return scoped
      .filter((r) => tab === "all" || r.status === tab)
      .filter((r) => !f || r.id.includes(f) || r.world.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || name(r).includes(f))
      .sort((a, b) => {
        const x = val(a);
        const y = val(b);
        const d = typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y));
        return sort.desc ? -d : d;
      });
  }, [scoped, tab, find, agents, sort, chg]); // eslint-disable-line react-hooks/exhaustive-deps
  const agentOpts = useMemo(() => [...new Set(all.map((r) => name(r) || "service"))].sort(), [all, agents]); // eslint-disable-line react-hooks/exhaustive-deps
  const policyOpts = useMemo(() => [...new Set(all.map((r) => r.policy ?? "default"))].sort(), [all]);
  const ids = useMemo(() => list.map((r) => r.id), [list]);
  const pick = useSelection(ids);
  const picked = list.filter((r) => pick.has(r.id));
  const live = picked.filter((r) => ALIVE.has(r.status));
  const discard = async () => {
    const ok = await confirm({ title: `Discard ${num(live.length)} ${live.length === 1 ? "run" : "runs"}?`, body: <>Their worlds are dropped and nothing they changed reaches main. Runs already decided are left alone.</>, ok: "Discard", danger: true });
    if (!ok) return;
    const { ok: n, err } = await eachOf(live.map((r) => r.id), (id) => api(`/agents/v1/runs/${id}/discard`, { method: "POST", body: {} }));
    if (err) toast.bad(`${num(n)} discarded; ${err}`);
    else toast.ok(`${num(n)} ${n === 1 ? "run" : "runs"} discarded`);
    pick.clear();
    void runs.reload();
    void reloadProject();
  };
  const reasonText = (x: any) => (typeof x === "string" ? x : Array.isArray(x) ? x.join("; ") : "");
  const csv = (rs: Run[]) =>
    downloadCsv(
      `runs-${new Date().toISOString().slice(0, 10)}.csv`,
      ["id", "agent", "status", "policy", "world", "intent", "changes", "reasons", "created", "updated", "expires"],
      rs.map((r) => [r.id, name(r) || "service", r.status, r.policy ?? "default", r.world, r.intent ?? "", reasonText(r.outcome?.changes), reasonText(r.outcome?.reasons), new Date(r.created_at).toISOString(), new Date(r.updated_at).toISOString(), r.expires_at ? new Date(r.expires_at).toISOString() : ""]),
    );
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
              {policyQ && (
                <span className="hl ag-chip">
                  <span>Policy</span>
                  <span className="mono">{policyQ}</span>
                  <button type="button" className="ag-chip-x" aria-label="Show every policy's runs" onClick={() => setQ({ policy: null })}>×</button>
                </span>
              )}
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
                <>
                  <Find>
                    <SearchField value={find} onChange={setFind} placeholder="Search run, world, intent, agent" label="Search runs" />
                  </Find>
                  <Btn icon="download" disabled={!list.length} onClick={() => csv(list)}>CSV</Btn>
                </>
              }
            >
              <div className="av-filters">
                <Tabs small label="Status" value={tab} onChange={(s) => setQ({ status: s === "all" ? null : s })} tabs={TABS.filter((s) => s === "all" || n(s) > 0 || s === "open" || s === "held").map((s) => ({ id: s, label: cap(s), n: runs.data ? n(s) : null }))} />
                <span className="sp" />
                <Menu
                  label="Filter runs"
                  trigger={<button type="button" className={`btn btn-sm ${agentQ || policyQ ? "on" : ""}`}><Icon name="filter" />Filter{agentQ || policyQ ? ` (${(agentQ ? 1 : 0) + (policyQ ? 1 : 0)})` : ""}</button>}
                  items={[
                    { group: "Agent" },
                    ...agentOpts.map((a) => ({ label: a === "service" ? "Service key" : a, icon: agentQ === a ? "check" : "blank", onSelect: () => setQ({ agent: agentQ === a ? null : a }) })),
                    { group: "Policy" },
                    ...policyOpts.map((p) => ({ label: <span className="mono">{p}</span>, icon: policyQ === p ? "check" : "blank", onSelect: () => setQ({ policy: policyQ === p ? null : p }) })),
                    ...(agentQ || policyQ ? ["sep" as const, { label: "Clear filters", icon: "x", onSelect: () => setQ({ agent: null, policy: null }) }] : []),
                  ]}
                />
              </div>
              <SelBar n={pick.sel.size} noun="run" onClear={pick.clear}>
                <Btn icon="download" onClick={() => csv(picked)}>Export</Btn>
                <Btn kind="danger" disabled={!live.length} onClick={() => void discard()}>{live.length ? `Discard ${num(live.length)} open or held` : "Nothing to discard"}</Btn>
              </SelBar>
              <div className="scroll" tabIndex={0} role="region" aria-label="Runs">
                <table className="ag-table av-fixed">
                  <colgroup>
                    <col style={{ width: 40 }} />
                    <col />
                    <col style={{ width: "19%" }} />
                    <col style={{ width: 104 }} />
                    <col style={{ width: "16%" }} />
                    <col style={{ width: 96 }} />
                  </colgroup>
                  <thead>
                    <tr>
                      <th className="av-cbcell"><SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every run listed" /></th>
                      <th>Run</th>
                      <SortTh k="agent" sort={sort} onSort={setSort}>Agent</SortTh>
                      <SortTh k="status" sort={sort} onSort={setSort}>Status</SortTh>
                      <SortTh k="rows" sort={sort} onSort={setSort}>Changes</SortTh>
                      <th className="right" aria-sort={sort.k === "created" || sort.k === "updated" ? (sort.desc ? "descending" : "ascending") : "none"}>
                        <button type="button" className={`ap-sort ${sort.k === "created" || sort.k === "updated" ? "on" : ""}`} title="Sort by start, last change, or oldest first" onClick={() => setSort(sort.k === "created" ? (sort.desc ? { k: "created", desc: false } : { k: "updated", desc: true }) : sort.k === "updated" && sort.desc ? { k: "updated", desc: false } : { k: "created", desc: true })}>
                          {sort.k === "updated" ? "Changed" : "Started"}
                          <span aria-hidden="true" className="ap-sort-i">{sort.k === "created" || sort.k === "updated" ? (sort.desc ? "▾" : "▴") : ""}</span>
                        </button>
                      </th>
                    </tr>
                  </thead>
                  {!runs.data ? (
                    <LoadingRows cols={6} />
                  ) : (
                    <tbody className="runs">
                      {list.map((r) => {
                        const t = sort.k === "updated" ? r.updated_at : r.created_at;
                        const mode = (r as Run & { mode?: string }).mode;
                        return (
                          <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
                            <td className="av-cbcell"><SelBox checked={pick.has(r.id)} onChange={() => pick.toggle(r.id)} label={`Select run ${r.id}`} /></td>
                            <td>
                              <div className="t ellipsis">{r.intent || <span className="muted">No intent given</span>}</div>
                              <div className="sub ellipsis" title={`World ${r.world}`}>
                                <span className="mono">{r.id}</span>
                                <span className="mono">, {r.policy ?? "default"}</span>
                                {mode && mode !== "live" && <span className="ag-tag">{mode}</span>}
                              </div>
                            </td>
                            <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
                            <td><StatusPill status={r.status} /></td>
                            <td><ChangedCell c={chg.get(r.id) ?? null} /></td>
                            <td className="right">
                              <div className="num muted" title={when(t)}>{ago(t)}</div>
                              {ALIVE.has(r.status) && r.expires_at ? <div className="sub"><Left t={r.expires_at} /> left</div> : null}
                            </td>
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
                <span className="hide-sm"><kbd>/</kbd> search, <kbd>J</kbd> <kbd>K</kbd> move between runs</span>
              </div>
            </Card>

            <div className="ag-side">
              <Card title="Runs per day" info="Runs started each day for 14 days, split by where they stand now.">
                {runs.data ? <DayStack runs={scoped} /> : <div className="ov-skel" style={{ height: 150 }} />}
              </Card>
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
