"use client";

import "../../agents-core.css";
import "../../agents-adv.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { agentColor, AgentName, AgentsOff, Delta, reasons, ruleOf, RunPanel, RunSheet, sumOf, Summary, useAgents } from "@/components/run";
import { Btn, Empty, Failed, Icon, LoadingRows, Pill, SearchField, StatusPill, Tabs, Num, useConfirm, useToast } from "@/components/ui";
import { downloadCsv, eachOf, Left, SelBar, SelBox, useSelection } from "@/components/agents-adv";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, Spark } from "@/components/console";
import { Age, countBy, Find, median, perDay, span, useSlashFind, waitBuckets } from "@/components/agents-core-kit";
import { api, Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Tab = "held" | "merged" | "rejected" | "undone";

/** The rule that held a run: the first reason's rule, else its policy. */
function ruleKey(r: Run) {
  const why = reasons(r);
  return why.length ? ruleOf(why[0]) : r.policy ?? "policy";
}

/** Wide enough to review a run beside the list, not in a sheet over it. */
function useWide(px = 1180) {
  const [wide, setWide] = useState(false);
  useEffect(() => {
    const m = window.matchMedia(`(min-width: ${px}px)`);
    const on = () => setWide(m.matches);
    on();
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, [px]);
  return wide;
}

export default function Approvals() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  // held runs on their own (the server filters), so newer runs can never push one out of the inbox
  const heldRuns = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?status=held&limit=500" : null, 10000);
  const recent = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?limit=500" : null, 15000);
  const runs = {
    data: heldRuns.data && recent.data ? true : undefined,
    error: heldRuns.error ?? recent.error,
    reload: () => Promise.all([heldRuns.reload(), recent.reload()]),
  };
  const [q, setQ] = useQuery();
  const [tab, setTab] = useState<Tab>("held");
  const [find, setFind] = useState("");
  const [sums, setSums] = useState<Record<string, Summary>>({});
  const ruleQ = q.get("rule");
  const agentQ = q.get("agent");
  const confirm = useConfirm();
  const toast = useToast();
  const [why, setWhy] = useState("");
  useSlashFind();
  const all = useMemo(
    () => [...(heldRuns.data?.runs ?? []), ...(recent.data?.runs ?? []).filter((r) => r.status !== "held")],
    [heldRuns.data, recent.data],
  );
  const count = (s: string) => all.filter((r) => r.status === s).length;
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((r) => r.status === tab)
      .filter((r) => !ruleQ || ruleKey(r) === ruleQ)
      .filter((r) => !agentQ || (agents.get(r.agent_id ?? "")?.name ?? "service") === agentQ)
      .filter((r) => !f || r.id.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || (agents.get(r.agent_id ?? "")?.name ?? "").includes(f))
      .sort((a, b) => (tab === "held" ? a.updated_at - b.updated_at : b.updated_at - a.updated_at));
  }, [all, tab, find, agents, ruleQ, agentQ]);
  // counts of what each held run changes, for the list
  useEffect(() => {
    for (const r of all.filter((x) => x.status === "held" && !sums[x.id]).slice(0, 25)) {
      api<Summary>(`/agents/v1/runs/${r.id}/changes?view=summary`).then((s) => setSums((m) => ({ ...m, [r.id]: s })), () => {});
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [all]);
  const wide = useWide();
  // wide: the oldest held run opens beside the list, until the reviewer closes it
  const [closed, setClosed] = useState(false);
  const ids = useMemo(() => (tab === "held" ? list.map((r) => r.id) : []), [list, tab]);
  const pick = useSelection(ids);
  // while rows are picked for a bulk decision, the single-run review steps aside
  const open = pick.sel.size ? null : q.get("id") ?? (wide && !closed && tab === "held" && list.length ? list[0].id : null);
  const idx = list.findIndex((r) => r.id === open);
  const held = useMemo(() => all.filter((r) => r.status === "held"), [all]);
  const oldest = held.reduce((m, r) => Math.min(m, r.updated_at), Infinity);
  const merged = all.filter((r) => r.status === "merged" || r.status === "undone");
  const byPolicy = merged.filter((r) => (r.outcome?.by ?? r.decided_by) === "policy").length;
  const decided = all.filter((r) => r.status === "merged" || r.status === "undone" || r.status === "rejected");
  const byPerson = decided.filter((r) => {
    const by = r.outcome?.by ?? r.decided_by;
    return by && by !== "policy" && by !== "forkbase";
  });
  const medWait = median(held.map((r) => Date.now() - r.updated_at));
  const mergeDays = useMemo(() => perDay(merged.map((r) => r.updated_at)), [all]); // eslint-disable-line react-hooks/exhaustive-deps
  const rules = useMemo(() => countBy(held, ruleKey), [held]);
  const bulk = async (verb: "approve" | "reject") => {
    const n0 = pick.sel.size;
    const what = `${num(n0)} held ${n0 === 1 ? "run" : "runs"}`;
    const ok = await confirm(
      verb === "approve"
        ? { title: `Merge ${what} into main?`, body: <>Each merges on its own, in the order listed. A run whose rows changed on main since it started fails and stays held.</>, ok: "Merge" }
        : { title: `Reject ${what}?`, body: <>Nothing they changed reaches main.{why.trim() ? <> The reason sent: {why.trim()}</> : null}</>, ok: "Reject", danger: true },
    );
    if (!ok) return;
    const order = list.filter((r) => pick.has(r.id)).map((r) => r.id);
    const { ok: n, err } = await eachOf(order, (id) => api(`/agents/v1/runs/${id}/${verb}`, { method: "POST", body: verb === "reject" && why.trim() ? { reason: why.trim() } : {} }));
    const done = verb === "approve" ? "merged" : "rejected";
    if (err) toast.bad(`${num(n)} ${done}; ${err}`);
    else toast.ok(`${num(n)} ${n === 1 ? "run" : "runs"} ${done}`);
    pick.clear();
    setWhy("");
    void runs.reload();
    void reloadProject();
  };
  const csv = () =>
    downloadCsv(
      `approvals-${tab}-${new Date().toISOString().slice(0, 10)}.csv`,
      ["id", "agent", "status", "rule", "intent", "changes", "decided_by", "updated"],
      list.map((r) => [r.id, agents.get(r.agent_id ?? "")?.name ?? "service", r.status, ruleKey(r), r.intent ?? "", typeof r.outcome?.changes === "string" ? r.outcome.changes : "", r.outcome?.by ?? r.decided_by ?? "", new Date(r.updated_at).toISOString()]),
    );
  const heldBy = useMemo(() => countBy(held, (r) => agents.get(r.agent_id ?? "")?.name ?? "service"), [held, agents]);

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Approvals" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Approvals"
        info={<>Nothing held has touched <code>main</code> yet.</>}
        facts={
          runs.data ? (
            <>
              <Fact label="Waiting" tone={held.length ? "warn" : "ok"}>{num(held.length)}</Fact>
              {held.length > 0 && <Fact label="Oldest" tone={Date.now() - oldest > 86_400_000 ? "warn" : undefined}>{ago(oldest).replace(" ago", "")}</Fact>}
            </>
          ) : undefined
        }
      >
        <Link className="btn" href="/agents/policies/">
          <Icon name="shield" />
          Policies
        </Link>
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void runs.reload()} />
      </ConsoleHead>

      <Failed error={runs.error} what="runs" />
      <Kpis label="Review queue">
        <Kpi label="Waiting" tone={held.length ? "warn" : undefined} value={runs.data ? <Num n={held.length} /> : "—"} sub={held.length ? `oldest ${ago(oldest)}` : "all caught up"} />
        <Kpi label="Median wait" value={held.length ? span(medWait) : "—"} sub={held.length ? `across ${num(held.length)} held` : "none waiting"} />
        <Kpi label="Merged" value={runs.data ? <Num n={count("merged")} /> : "—"} sub={merged.length ? `${pct((byPolicy / merged.length) * 100)} by policy, no person` : "none yet"} spark={<Spark values={mergeDays} color="var(--success)" />} />
        <Kpi label="Decided by a person" value={runs.data ? <Num n={byPerson.length} /> : "—"} sub={decided.length ? `of ${num(decided.length)} decided` : "none decided"} />
        <Kpi label="Rejected" value={runs.data ? <Num n={count("rejected")} /> : "—"} sub="main unchanged" />
        <Kpi label="Undone" value={runs.data ? <Num n={count("undone")} /> : "—"} sub="rows restored on main" />
      </Kpis>

      {held.length > 0 && (
        <div className="ov-grid3">
          <Card title="Wait time" count={num(held.length)} flush>
            <BarList labelWidth="10ch" rows={waitBuckets(held.map((r) => r.updated_at))} />
          </Card>
          <Card title="Held by rule" count={num(rules.length)} flush>
            <BarList labelWidth="14ch" rows={rules.slice(0, 5).map(([k, n]) => ({ key: k, label: <span className="mono">{k}</span>, n, color: "var(--warning)", href: `/agents/approvals/?rule=${encodeURIComponent(k)}` }))} />
          </Card>
          <Card title="Held by agent" count={num(heldBy.length)} flush>
            <BarList labelWidth="14ch" rows={heldBy.slice(0, 5).map(([k, n]) => ({ key: k, label: <AgentName name={k === "service" ? null : k} />, n, color: k === "service" ? "var(--fg-muted)" : agentColor(k), href: `/agents/approvals/?agent=${encodeURIComponent(k)}` }))} />
          </Card>
        </div>
      )}

      <div className={wide && open ? "split-review" : undefined}>
        <Card
          title={tab === "held" ? "Queue" : "Decided"}
          count={runs.data ? num(list.length) : undefined}
          flush
          actions={
            <>
              <Find>
                <SearchField value={find} onChange={setFind} placeholder="Search run, intent, agent" label="Search runs" />
              </Find>
              {!(wide && open) && <Btn icon="download" disabled={!list.length} onClick={csv}>CSV</Btn>}
            </>
          }
        >
          <div className="ag-tabs">
            <Tabs
              small
              label="Run status"
              value={tab}
              onChange={(t) => {
                setTab(t);
                pick.clear();
              }}
              tabs={[
                { id: "held", label: "Held", n: count("held") },
                { id: "merged", label: "Merged", n: count("merged") },
                { id: "rejected", label: "Rejected", n: count("rejected") },
                { id: "undone", label: "Undone", n: count("undone") },
              ]}
            />
            {(ruleQ || agentQ) && (
              <span className="av-chips">
                {ruleQ && (
                  <span className="hl ag-chip">
                    <span>Rule</span>
                    <span className="mono">{ruleQ}</span>
                    <button type="button" className="ag-chip-x" aria-label="Show every rule" onClick={() => setQ({ rule: null })}>×</button>
                  </span>
                )}
                {agentQ && (
                  <span className="hl ag-chip">
                    <span>Agent</span>
                    <AgentName name={agentQ === "service" ? null : agentQ} />
                    <button type="button" className="ag-chip-x" aria-label="Show every agent" onClick={() => setQ({ agent: null })}>×</button>
                  </span>
                )}
              </span>
            )}
          </div>
          <SelBar n={pick.sel.size} noun="held run" onClear={pick.clear}>
            <input className="in av-why" value={why} onChange={(e) => setWhy(e.target.value)} placeholder="Reason, sent with a reject" aria-label="Reason for rejecting" />
            <Btn kind="danger" onClick={() => void bulk("reject")}>Reject</Btn>
            <Btn kind="primary" onClick={() => void bulk("approve")}>Merge</Btn>
          </SelBar>
          {runs.data && !list.length ? (
            tab === "held" ? (
              <Empty icon="check" title="No held runs">
                When a policy holds an agent&apos;s merge it lands here, and in the <code className="mono">run.held</code> webhook.
              </Empty>
            ) : (
              <Empty icon="bot" title={`No ${tab} runs`} />
            )
          ) : (
            <div className="scroll" tabIndex={0} role="region" aria-label={`${tab} runs`}>
              <table className="ag-table">
                <thead>
                  <tr>
                    {tab === "held" && <th className="av-cbcell"><SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every held run listed" /></th>}
                    <th>Run</th>
                    <th>Agent</th>
                    {tab === "held" && <th>Changes</th>}
                    <th>{tab === "held" ? "Held by" : "Status"}</th>
                    <th className="right">{tab === "held" ? "Waiting" : "When"}</th>
                  </tr>
                </thead>
                {!runs.data ? (
                  <LoadingRows cols={tab === "held" ? 6 : 5} />
                ) : (
                  <tbody className="runs">
                    {list.map((r) => {
                      const why = reasons(r);
                      return (
                        <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
                          {tab === "held" && <td className="av-cbcell"><SelBox checked={pick.has(r.id)} onChange={() => pick.toggle(r.id)} label={`Select run ${r.id}`} /></td>}
                          <td>
                            <div className="t ellipsis ag-intent">{r.intent || <span className="muted">No intent given</span>}</div>
                            <div className="sub">
                              <span className="mono">{r.id}</span>, acting as {r.act_as ?? "the agent"}
                            </div>
                          </td>
                          <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
                          {tab === "held" && <td><Delta s={sumOf(sums[r.id])} /></td>}
                          <td>{tab === "held" ? <Pill tone="held">{why.length ? ruleOf(why[0]) : r.policy ?? "policy"}</Pill> : <StatusPill status={r.status} />}</td>
                          <td className="right muted" title={when(r.updated_at)}>
                            {tab === "held" ? <Age t={r.updated_at} bare /> : <span className="num">{ago(r.updated_at).replace(" ago", "")}</span>}
                            {tab === "held" && r.expires_at ? <div className="sub"><Left t={r.expires_at} /> left</div> : null}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                )}
              </table>
            </div>
          )}
          <div className="tfoot">
            <span>{list.length} {list.length === 1 ? "run" : "runs"}{tab === "held" ? ", oldest first" : ""}</span>
            <span className="sp" />
            <span className="hide-sm"><kbd>/</kbd> search, <kbd>J</kbd> <kbd>K</kbd> next and previous</span>
          </div>
        </Card>
        {wide && open && (
          <RunPanel
            id={open}
            agents={agents}
            onClose={() => {
              setClosed(true);
              setQ({ id: null });
            }}
            onChanged={() => {
              void runs.reload();
              void reloadProject();
            }}
            prev={idx > 0 ? () => setQ({ id: list[idx - 1].id }, false) : undefined}
            next={idx >= 0 && idx < list.length - 1 ? () => setQ({ id: list[idx + 1].id }, false) : undefined}
          />
        )}
      </div>
      <RunSheet
        id={wide ? null : open}
        agents={agents}
        onClose={() => setQ({ id: null })}
        onChanged={() => {
          void runs.reload();
          void reloadProject();
        }}
        prev={idx > 0 ? () => setQ({ id: list[idx - 1].id }, false) : undefined}
        next={idx >= 0 && idx < list.length - 1 ? () => setQ({ id: list[idx + 1].id }, false) : undefined}
      />
    </Frame>
  );
}
