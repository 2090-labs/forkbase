"use client";

import "../../agents-core.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { agentColor, AgentName, AgentsOff } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Num, Pill, SearchField, Secret, Sheet, Tabs, useConfirm, useToast, Select } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { byStatus, cap, Find, mergeRate, perDay, RUN_COLOR, RUN_LIMIT, RUN_ORDER, useSlashFind } from "@/components/agents-core-kit";
import { Agent, api, apiBase, Run } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

export default function Agents() {
  const { project } = useProject();
  const agents = useApi<{ agents: Agent[] }>(project.agents ? "/agents/v1/agents" : null);
  const policies = useApi<{ policies: any[]; default: string }>(project.agents ? "/agents/v1/policies" : null);
  const runs = useApi<{ runs: Run[] }>(project.agents ? `/agents/v1/runs?limit=${RUN_LIMIT}` : null, 30000);
  const [making, setMaking] = useState(false);
  const [find, setFind] = useState("");
  const [show, setShow] = useState<"all" | "active" | "disabled">("all");
  useSlashFind();
  const toast = useToast();
  const confirm = useConfirm();
  const list = agents.data?.agents ?? [];
  const allRuns = runs.data?.runs ?? [];
  const capped = allRuns.length >= RUN_LIMIT;
  // each agent's runs, from the latest runs
  const per = useMemo(() => {
    const m = new Map<string, Run[]>();
    for (const r of allRuns) {
      const k = r.agent_id ?? "";
      m.set(k, [...(m.get(k) ?? []), r]);
    }
    return m;
  }, [allRuns]);
  const active = list.filter((a) => !a.disabled).length;
  const service = per.get("")?.length ?? 0;
  const totals = useMemo(() => byStatus(allRuns), [allRuns]);
  const rate = mergeRate(totals);
  const days = useMemo(() => perDay(allRuns.filter((r) => r.agent_id).map((r) => r.created_at)), [allRuns]);
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return list
      .filter((a) => show === "all" || (show === "active" ? !a.disabled : a.disabled))
      .filter((a) => !f || a.name.toLowerCase().includes(f) || a.id.includes(f) || (a.policy ?? "").toLowerCase().includes(f));
  }, [list, show, find]);
  const disable = async (a: Agent) => {
    if (!(await confirm({ title: `Disable ${a.name}?`, body: "Its token stops working. Its runs stay as they are.", ok: "Disable", danger: true }))) return;
    try {
      await api(`/agents/v1/agents/${encodeURIComponent(a.name)}`, { method: "DELETE" });
      toast.ok(`${a.name} disabled`);
      void agents.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const ranked = list.map((a) => [a.name, per.get(a.id)?.length ?? 0] as const).filter(([, n]) => n > 0).sort((x, y) => y[1] - x[1]);
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Agents"
        facts={
          project.agents && agents.data ? (
            <>
              <Fact label="Active">{num(active)}</Fact>
              {list.length > active && <Fact label="Disabled">{num(list.length - active)}</Fact>}
              <Fact label="Default policy"><span className="mono">{policies.data?.default ?? "default"}</span></Fact>
            </>
          ) : undefined
        }
      >
        {project.agents && <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New agent</Btn>}
      </ConsoleHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={agents.error} what="agents" />
          <Failed error={runs.error} what="runs" />
          <Kpis label="Agents">
            <Kpi label="Agents" value={agents.data ? <Num n={list.length} /> : "—"} sub={agents.data ? `${num(active)} active` : "…"} />
            <Kpi label="Runs by agents, 14 days" value={runs.data ? <Num n={days.reduce((a, b) => a + b, 0)} /> : "—"} sub={runs.data ? `${num(days[days.length - 1])} today` : "…"} spark={<Spark values={days} />} href="/agents/runs/" />
            <Kpi label="Merge rate" value={pct(rate)} sub={runs.data ? `${capped ? `latest ${num(RUN_LIMIT)} runs` : `${num(allRuns.length)} runs`}` : "…"} />
            <Kpi label="Held now" tone={totals.held ? "warn" : undefined} value={runs.data ? <Num n={totals.held ?? 0} /> : "—"} sub="waiting for a person" href="/agents/approvals/" />
            <Kpi label="Service key runs" value={runs.data ? <Num n={service} /> : "—"} sub="started without an agent" />
          </Kpis>

          <div className="ov-grid">
            <Card
              title="All agents"
              count={agents.data ? num(shown.length) : undefined}
              flush
              actions={
                <Find>
                  <SearchField value={find} onChange={setFind} placeholder="Search name, id, policy" label="Search agents" />
                </Find>
              }
            >
              <div className="ag-tabs">
                <Tabs
                  small
                  label="Show"
                  value={show}
                  onChange={setShow}
                  tabs={[
                    { id: "all", label: "All", n: agents.data ? list.length : null },
                    { id: "active", label: "Active", n: agents.data ? active : null },
                    { id: "disabled", label: "Disabled", n: agents.data ? list.length - active : null },
                  ]}
                />
              </div>
              <div className="scroll" tabIndex={0} role="region" aria-label="Agents">
                <table className="ag-table">
                  <thead>
                    <tr>
                      <th>Agent</th>
                      <th>Policy</th>
                      <th>Status</th>
                      <th className="right">Runs</th>
                      <th className="right">Live</th>
                      <th className="right">Merge rate</th>
                      <th className="right">Last run</th>
                      <th className="right"><span className="sr">Actions</span></th>
                    </tr>
                  </thead>
                  {!agents.data ? (
                    <LoadingRows cols={8} rows={2} />
                  ) : (
                    <tbody>
                      {shown.map((a) => {
                        const rs = per.get(a.id) ?? [];
                        const c = byStatus(rs);
                        const live = (c.open ?? 0) + (c.held ?? 0);
                        const last = rs.reduce((m, r) => Math.max(m, r.created_at), 0);
                        return (
                          <tr key={a.id}>
                            <td>
                              <div className="t"><AgentName name={a.name} /></div>
                              <div className="sub"><span className="mono">{a.id}</span><span className="muted">· made {ago(a.created_at)}</span></div>
                            </td>
                            <td className="mono muted">{a.policy ?? `${policies.data?.default ?? "default"} (default)`}</td>
                            <td>{a.disabled ? <Pill tone="bad-p">disabled</Pill> : <Pill tone="ok-p">active</Pill>}</td>
                            <td className="right num">{runs.data ? (rs.length ? <Link href={`/agents/runs/?agent=${encodeURIComponent(a.name)}`}>{num(rs.length)}</Link> : <span className="muted">0</span>) : "…"}</td>
                            <td className="right num">{runs.data ? (live ? <span className={c.held ? "ag-age warn" : undefined} title={`${num(c.open ?? 0)} open, ${num(c.held ?? 0)} held`}>{num(live)}</span> : <span className="muted">0</span>) : "…"}</td>
                            <td className="right num muted">{runs.data ? pct(mergeRate(c)) : "…"}</td>
                            <td className="right num muted" title={last ? when(last) : undefined}>{runs.data ? (last ? ago(last) : "never") : "…"}</td>
                            <td className="right">{!a.disabled && <Btn kind="danger" small onClick={() => void disable(a)}>Disable</Btn>}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  )}
                </table>
                {agents.data && !shown.length && (
                  list.length ? (
                    <Empty icon="bot" title="No agents match">Change the filter or the search.</Empty>
                  ) : (
                    <Empty icon="bot" title="No agents yet">
                      Make one to get its token. The service key can start runs too, but an agent&apos;s token keeps each agent to its own runs.
                    </Empty>
                  )
                )}
              </div>
              <div className="tfoot">
                <span>Run counts from the {capped ? `latest ${num(RUN_LIMIT)}` : "listed"} runs</span>
                <span className="sp" />
                <span className="hide-sm"><kbd>/</kbd> search</span>
              </div>
            </Card>

            <div className="ag-side">
              <Card title="Runs by agent" count={runs.data ? num(ranked.length) : undefined} flush>
                {runs.data ? (
                  ranked.length || service ? (
                    <BarList
                      labelWidth="14ch"
                      rows={[
                        ...ranked.slice(0, 8).map(([name, k]) => ({ key: name, label: <AgentName name={name} />, n: k, color: agentColor(name), href: `/agents/runs/?agent=${encodeURIComponent(name)}` })),
                        ...(service ? [{ key: "service", label: <AgentName name={null} />, n: service, color: "var(--fg-muted)", href: "/agents/runs/?agent=service" }] : []),
                      ]}
                    />
                  ) : (
                    <p className="muted ag-pad">No runs yet.</p>
                  )
                ) : (
                  <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
                )}
              </Card>
              <Card title="Outcomes" count={runs.data ? num(allRuns.length) : undefined}>
                {runs.data ? (
                  <SegBar parts={RUN_ORDER.filter((s) => (totals[s] ?? 0) > 0 || s === "merged" || s === "held").map((s) => ({ key: s, label: cap(s), n: totals[s] ?? 0, color: RUN_COLOR[s] }))} />
                ) : (
                  <div className="ov-skel" style={{ height: 140 }} />
                )}
              </Card>
            </div>
          </div>
          <NewAgent open={making} policies={policies.data?.policies ?? []} onClose={() => setMaking(false)} onDone={() => void agents.reload()} />
        </>
      )}
    </Frame>
  );
}

function NewAgent({ open, policies, onClose, onDone }: { open: boolean; policies: any[]; onClose: () => void; onDone: () => void }) {
  const [name, setName] = useState("");
  const [policy, setPolicy] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [made, setMade] = useState<{ name: string; token: string } | null>(null);
  const names = [...new Set(policies.map((p) => p.name ?? p.policy).filter(Boolean))] as string[];
  const close = () => {
    setMade(null);
    setName("");
    setErr(null);
    onClose();
  };
  const submit = async () => {
    setErr(null);
    try {
      const r = await api<{ name: string; token: string }>("/agents/v1/agents", { method: "POST", body: { name, policy: policy || undefined } });
      setMade(r);
      onDone();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  const run = `curl -X POST ${apiBase()}/agents/v1/runs \\
  -H "apikey: $FORKBASE_ANON_KEY" \\
  -H "authorization: Bearer ${made?.token ?? "fba_..."}" \\
  -H "content-type: application/json" \\
  -d '{"intent": "what this run will do"}'`;
  return (
    <Sheet
      open={open}
      onClose={close}
      title={made ? `${made.name} is ready` : "New agent"}
      foot={
        made ? (
          <>
            <span className="sp" />
            <Btn kind="primary" onClick={close}>Done</Btn>
          </>
        ) : (
          <>
            <Cli cmd={`POST /agents/v1/agents {"name": "${name || "claims_triage"}"}`} />
            <span className="sp" />
            <Btn onClick={close}>Cancel</Btn>
            <Btn kind="primary" disabled={!name} onClick={submit}>Create agent</Btn>
          </>
        )
      }
    >
      {made ? (
        <>
          <Callout tone="warn" title="Copy the token now">It is shown once. Forkbase keeps only its hash.</Callout>
          <Secret value={made.token} label="the agent token" />
          <span className="label">Start a run with it</span>
          <pre className="code" tabIndex={0}>{run}</pre>
        </>
      ) : (
        <>
          {err && <Callout tone="bad" title="Couldn't create the agent">{err}</Callout>}
          <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
            <label className="fl">
              <span>Name</span>
              <input className="in mono" value={name} onChange={(e) => setName(e.target.value.replace(/[^A-Za-z0-9_]/g, "_"))} placeholder="claims_triage" required data-autofocus />
              <small>Letters, digits and _.</small>
            </label>
            <label className="fl">
              <span>Merge policy</span>
              <Select mono value={policy} onChange={setPolicy} options={[{ value: "", label: "the default" }, ...names.map((n) => ({ value: n, label: n }))]} />
              <small>What its runs may merge on their own; anything more waits for a person.</small>
            </label>
            <button type="submit" hidden />
          </form>
        </>
      )}
    </Sheet>
  );
}
