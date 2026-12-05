"use client";

import "../../guardrails.css";
import "../../agents-core.css";
import "../../agents-platform.css";
import "../../agents-adv.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { useRouter } from "next/navigation";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentGuardrails } from "@/components/guardrails";
import { agentColor, AgentName, AgentsOff, usd } from "@/components/run";
import { Btn, Callout, Cli, Copy, Empty, Failed, Icon, Kv, Menu, Num, Pill, SearchField, Secret, Select, Sheet, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { byStatus, cap, Find, mergeRate, perDay, RUN_COLOR, RUN_LIMIT, RUN_ORDER, useSlashFind } from "@/components/agents-core-kit";
import { Agent, api, apiBase, Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { changedOf, ChangedCell, DayStack, downloadCsv } from "@/components/agents-adv";
import { ago, num, when } from "@/lib/format";

/** `GET /agents/v1/spend`: each agent's model spend a UTC day at a time, beside its policy's budgets. */
type Spend = {
  days: string[];
  agents: { id: string; name: string; policy: string; calls: number; tokens: number; cost_usd: number; today_usd: number; per_day: number[]; budget: { daily_usd: number | null; run_usd: number | null; run_tokens: number | null; over_budget: string } }[];
  unattributed: { calls: number; cost_usd: number; per_day: number[] };
};
type AgentSpend = Spend["agents"][number];

/** Today's spend against the daily budget, as a bar that turns amber past 80% and red at the cap. */
function Budget({ s }: { s: AgentSpend }) {
  const cap = s.budget.daily_usd;
  if (cap == null) return <span className="muted">no daily cap</span>;
  const f = cap > 0 ? s.today_usd / cap : 1;
  const tone = f >= 1 ? "bad" : f >= 0.8 ? "warn" : "";
  return (
    <span className={`bud ${tone}`} title={`${usd(s.today_usd)} of ${usd(cap)} today (UTC)`}>
      <span className="bud-bar" role="meter" aria-valuemin={0} aria-valuemax={cap} aria-valuenow={s.today_usd} aria-label="Spent today of the daily cap">
        <i style={{ width: `${Math.min(100, f * 100)}%` }} />
      </span>
      <span className="num">{usd(s.today_usd)} <span className="muted">of {usd(cap)}</span></span>
    </span>
  );
}

export default function Agents() {
  const { project } = useProject();
  const agents = useApi<{ agents: Agent[] }>(project.agents ? "/agents/v1/agents" : null);
  const policies = useApi<{ policies: any[]; default: string }>(project.agents ? "/agents/v1/policies" : null);
  const runs = useApi<{ runs: Run[] }>(project.agents ? `/agents/v1/runs?limit=${RUN_LIMIT}` : null, 30000);
  const spend = useApi<Spend>(project.agents ? "/agents/v1/spend?days=14" : null, 60000);
  const spendOf = useMemo(() => new Map((spend.data?.agents ?? []).map((s) => [s.id, s])), [spend.data]);
  const spendDays = useMemo(() => {
    const d = spend.data;
    if (!d) return [];
    return d.days.map((_, i) => d.agents.reduce((t, a) => t + (a.per_day[i] ?? 0), 0) + (d.unattributed.per_day[i] ?? 0));
  }, [spend.data]);
  const spendTotal = spendDays.reduce((x, y) => x + y, 0);
  const spenders = (spend.data?.agents ?? []).filter((a) => a.cost_usd > 0).sort((x, y) => y.cost_usd - x.cost_usd);
  const nearCap = (spend.data?.agents ?? []).filter((a) => a.budget.daily_usd != null && a.today_usd >= 0.8 * a.budget.daily_usd);
  const [making, setMaking] = useState(false);
  const [find, setFind] = useState("");
  const [show, setShow] = useState<"all" | "active" | "disabled">("all");
  const [sort, setSort] = useState<{ k: "name" | "runs" | "live" | "rate" | "rows" | "last"; desc: boolean }>({ k: "last", desc: true });
  useSlashFind();
  const toast = useToast();
  const router = useRouter();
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
  // per agent: counts by status, live runs, merge rate, rows merged into main, last run, runs per day
  const stat = useMemo(() => {
    const m = new Map<string, { c: Record<string, number>; live: number; rate: number | null; rows: number; last: number; days: number[]; n: number }>();
    for (const a of list) {
      const rs = per.get(a.id) ?? [];
      const c = byStatus(rs);
      let rows = 0;
      for (const r of rs) {
        if (r.status !== "merged") continue;
        const x = changedOf(r);
        if (x) rows += x.ins + x.upd + x.del;
      }
      m.set(a.id, { c, live: (c.open ?? 0) + (c.held ?? 0), rate: mergeRate(c), rows, last: rs.reduce((t, r) => Math.max(t, r.created_at), 0), days: perDay(rs.map((r) => r.created_at)), n: rs.length });
    }
    return m;
  }, [list, per]);
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    const val = (a: Agent): number | string => {
      const s = stat.get(a.id)!;
      return sort.k === "name" ? a.name : sort.k === "runs" ? s.n : sort.k === "live" ? s.live : sort.k === "rate" ? s.rate ?? -1 : sort.k === "rows" ? s.rows : s.last;
    };
    return list
      .filter((a) => show === "all" || (show === "active" ? !a.disabled : a.disabled))
      .filter((a) => !f || a.name.toLowerCase().includes(f) || a.id.includes(f) || (a.policy ?? "").toLowerCase().includes(f))
      .sort((a, b) => {
        const x = val(a);
        const y = val(b);
        const d = typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y));
        return sort.desc ? -d : d;
      });
  }, [list, show, find, sort, stat]);
  const csv = () =>
    downloadCsv(
      `agents-${new Date().toISOString().slice(0, 10)}.csv`,
      ["name", "id", "policy", "disabled", "runs", "open", "held", "merged", "rejected", "merge_rate", "rows_merged", "last_run", "created"],
      shown.map((a) => {
        const s = stat.get(a.id)!;
        return [a.name, a.id, a.policy ?? "", a.disabled ? "yes" : "no", s.n, s.c.open ?? 0, s.c.held ?? 0, s.c.merged ?? 0, s.c.rejected ?? 0, s.rate == null ? "" : Math.round(s.rate), s.rows, s.last ? new Date(s.last).toISOString() : "", new Date(a.created_at).toISOString()];
      }),
    );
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
  const [q, setQ] = useQuery();
  const wide = useWide();
  const open = q.get("id");
  const sel = list.find((a) => a.id === open) ?? null;
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => shown.map((a) => a.id), [shown]), open, go);
  const SORTS: [typeof sort.k, boolean, string][] = [["last", true, "Last run"], ["runs", true, "Most runs"], ["rate", true, "Merge rate"], ["rows", true, "Rows merged"], ["live", true, "Live runs"], ["name", false, "Name"]];
  const sortLabel = SORTS.find(([k, d]) => k === sort.k && d === sort.desc)?.[2] ?? "Last run";

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Agents" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );

  const head = (
    <>
      <ConsoleHead
        title="Agents"
        facts={
          agents.data ? (
            <>
              <Fact label="Active">{num(active)}</Fact>
              {list.length > active && <Fact label="Disabled">{num(list.length - active)}</Fact>}
              <Fact label="Merge rate">{pct(rate)}</Fact>
              {(totals.held ?? 0) > 0 && <Fact label="Held now" tone="warn">{num(totals.held ?? 0)}</Fact>}
              <Fact label="Default policy"><span className="mono">{policies.data?.default ?? "default"}</span></Fact>
            </>
          ) : undefined
        }
      >
        <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New agent</Btn>
      </ConsoleHead>
      <Failed error={agents.error} what="agents" />
      <Failed error={runs.error} what="runs" />
    </>
  );

  const queue = (
    <Queue
      label="Agents"
      head={
        <>
          <div className="rn-tabs">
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
          <QueueTools>
            <span className="apv-find"><Find><SearchField value={find} onChange={setFind} placeholder="Search name, id, policy" label="Search agents" /></Find></span>
            <Menu
              label="Sort agents"
              trigger={<button type="button" className="btn btn-sm" aria-label={`Sort: ${sortLabel}`}><Icon name="filter" /></button>}
              items={[{ group: "Sort" }, ...SORTS.map(([k, desc, label]) => ({ label, icon: sort.k === k && sort.desc === desc ? "check" : "blank", onSelect: () => setSort({ k, desc }) }))]}
            />
            <Btn kind="ghost" iconOnly icon="download" aria-label="Export these agents as CSV" disabled={!shown.length} onClick={csv} />
          </QueueTools>
        </>
      }
      loading={!agents.data && !agents.error}
      empty={
        agents.data && !shown.length ? (
          list.length ? (
            <Empty icon="bot" title="No agents match">Change the filter or the search.</Empty>
          ) : (
            <Empty icon="bot" title="No agents yet">Make one to get its token. The service key can start runs too, but an agent&apos;s token keeps each agent to its own runs.</Empty>
          )
        ) : null
      }
      foot={<><span>{num(shown.length)} agents, by {sortLabel.toLowerCase()}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span></>}
    >
      {shown.map((a) => {
        const st = stat.get(a.id)!;
        const d14 = st.days.reduce((x, y) => x + y, 0);
        return (
          <Item
            key={a.id}
            on={open === a.id}
            onOpen={() => go(a.id)}
            title={<span className="gap2"><AgentName name={a.name} />{a.disabled && <Pill tone="bad-p">disabled</Pill>}</span>}
            meta={
              <>
                <span className="mono" title={a.policy ? "Its policy" : "The project's default policy"}>{a.policy ?? `${policies.data?.default ?? "default"}*`}</span>
                {runs.data && (
                  <span className="av-act" title={`${num(d14)} runs in 14 days`}>
                    <span className="av-spark"><Spark values={st.days} color={agentColor(a.name)} /></span>
                    <span className="num">{num(d14)}</span>
                  </span>
                )}
                {runs.data && st.rate != null && (
                  <span className="av-rate" title={`${num((st.c.merged ?? 0) + (st.c.undone ?? 0))} merged, ${num(st.c.rejected ?? 0)} rejected`}>
                    <span className="av-meter"><i style={{ width: `${st.rate}%`, background: st.rate < 50 ? "var(--warning)" : "var(--success)" }} /></span>
                    <span className="num">{pct(st.rate)}</span>
                  </span>
                )}
                {runs.data && st.live > 0 && <span className={st.c.held ? "av-warn" : undefined}>{num(st.live)} live</span>}
              </>
            }
            aside={<span className="num muted" title={st.last ? when(st.last) : undefined}>{runs.data ? (st.last ? ago(st.last).replace(" ago", "") : "never") : "…"}</span>}
          />
        );
      })}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Agents">
        <Kpi label="Agents" value={agents.data ? <Num n={list.length} /> : "—"} sub={agents.data ? `${num(active)} active` : "…"} />
        <Kpi label="Runs by agents, 14 days" value={runs.data ? <Num n={days.reduce((x, y) => x + y, 0)} /> : "—"} sub={runs.data ? `${num(days[days.length - 1])} today` : "…"} spark={<Spark values={days} />} href="/agents/runs/" />
        <Kpi label="Merge rate" value={pct(rate)} sub={runs.data ? `${capped ? `latest ${num(RUN_LIMIT)} runs` : `${num(allRuns.length)} runs`}` : "…"} />
        <Kpi label="Held now" tone={totals.held ? "warn" : undefined} value={runs.data ? <Num n={totals.held ?? 0} /> : "—"} sub="waiting for a person" href="/agents/approvals/" />
        {!spend.data && <Kpi label="Service key runs" value={runs.data ? <Num n={service} /> : "—"} sub="started without an agent" />}
        {spend.data && (
          <Kpi
            label="Model spend, 14 days"
            value={usd(spendTotal)}
            sub={nearCap.length ? `${num(nearCap.length)} near the daily cap` : `${usd(spendDays[spendDays.length - 1] ?? 0)} today`}
            tone={nearCap.some((a) => a.today_usd >= (a.budget.daily_usd ?? Infinity)) ? "bad" : nearCap.length ? "warn" : undefined}
            spark={<Spark values={spendDays} />}
          />
        )}
      </Kpis>
      <div className="apv-sum-grid">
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
            <SegBar parts={RUN_ORDER.filter((x) => (totals[x] ?? 0) > 0 || x === "merged" || x === "held").map((x) => ({ key: x, label: cap(x), n: totals[x] ?? 0, color: RUN_COLOR[x] }))} />
          ) : (
            <div className="ov-skel" style={{ height: 140 }} />
          )}
        </Card>
        {spend.data && (
          <Card title="Spend by agent" count={num(spenders.length)} info="Model calls through the model gateway or reported by runs, in UTC days. Daily caps come from each agent's policy (agent_daily_cost_usd)." flush>
            {spenders.length || spend.data.unattributed.cost_usd > 0 ? (
              <BarList
                labelWidth="14ch"
                fmt={usd}
                rows={[
                  ...spenders.slice(0, 8).map((a) => ({ key: a.id, label: <AgentName name={a.name} />, n: a.cost_usd, color: agentColor(a.name), href: `/agents/agents/?id=${encodeURIComponent(a.id)}` })),
                  ...(spend.data.unattributed.cost_usd > 0 ? [{ key: "service", label: <AgentName name={null} />, n: spend.data.unattributed.cost_usd, color: "var(--fg-muted)" }] : []),
                ]}
              />
            ) : (
              <p className="muted ag-pad">No model calls in 14 days.</p>
            )}
          </Card>
        )}
      </div>
    </Summary>
  );

  const pane = (w: boolean) => {
    const a = sel;
    const st = a ? stat.get(a.id) : undefined;
    const rs = a ? (per.get(a.id) ?? []).slice().sort((x, y) => y.created_at - x.created_at) : [];
    return (
      <Pane
        open={!!a}
        wide={w}
        onClose={() => setQ({ id: null }, false)}
        title={a?.name ?? "Agent"}
        head={a && <>{a.disabled ? <Pill tone="bad-p">disabled</Pill> : <Pill tone="ok-p">active</Pill>}<Copy text={a.id} label="agent id" /></>}
        {...steps}
        foot={
          a && (
            <>
              {!a.disabled && <Btn kind="danger" onClick={() => void disable(a)}>Disable</Btn>}
              <span className="sp" />
              <Link className="btn" href={`/agents/runs/?agent=${encodeURIComponent(a.name)}`}>All its runs</Link>
              {(st?.c.held ?? 0) > 0 && <Link className="btn btn-primary" href={`/agents/approvals/?agent=${encodeURIComponent(a.name)}`}>Review {num(st?.c.held ?? 0)} held</Link>}
            </>
          )
        }
      >
        {a && st && (
          <>
            <div className="av-kpis">
              <div><span className="label">Runs listed</span><b className="num">{num(st.n)}</b></div>
              <div><span className="label">Live</span><b className={`num ${st.c.held ? "av-warn" : ""}`}>{num(st.live)}</b></div>
              <div><span className="label">Merge rate</span><b className="num">{pct(st.rate)}</b></div>
              <div><span className="label">Rows merged</span><b className="num">{num(st.rows)}</b></div>
            </div>
            <Card title="Runs, 14 days" flush>
              <div className="ag-pad"><DayStack runs={per.get(a.id) ?? []} height={96} /></div>
            </Card>
            {spendOf.get(a.id) && <SpendCard s={spendOf.get(a.id)!} />}
            <AgentGuardrails agent={a.name} policy={a.policy ?? policies.data?.default ?? "default"} />
            <Kv
              rows={[
                ["Policy", <span key="p" className="mono">{a.policy ?? `${policies.data?.default ?? "default"} (the default)`}</span>],
                ["Last run", st.last ? `${when(st.last)} · ${ago(st.last)}` : "never"],
                ["Created", when(a.created_at)],
                ["Id", <span key="i" className="mono">{a.id}</span>],
              ]}
            />
            <div className="stack">
              <span className="label">Latest runs</span>
              {rs.length ? (
                <div className="card">
                  <table>
                    <tbody className="runs">
                      {rs.slice(0, 10).map((r) => (
                        <tr key={r.id} tabIndex={0} onClick={() => router.push(`/agents/runs/?id=${r.id}`)} onKeyDown={(e) => e.key === "Enter" && router.push(`/agents/runs/?id=${r.id}`)}>
                          <td className="ellipsis" style={{ maxWidth: 280 }}>{r.intent || <span className="mono muted">{r.id}</span>}</td>
                          <td><StatusPill status={r.status} /></td>
                          <td><ChangedCell c={changedOf(r)} /></td>
                          <td className="right num muted">{ago(r.created_at)}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : (
                <p className="muted">No runs among the latest {num(RUN_LIMIT)}.</p>
              )}
            </div>
            <Cli cmd={`GET /agents/v1/runs?agent=${a.name}`} />
          </>
        )}
      </Pane>
    );
  };

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {sel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
      <NewAgent open={making} policies={policies.data?.policies ?? []} onClose={() => setMaking(false)} onDone={() => void agents.reload()} />
    </Frame>
  );
}

function SpendCard({ s }: { s: AgentSpend }) {
  const b = s.budget;
  return (
    <Card title="Model spend" info={<>From policy <code>{s.policy}</code>. Change the caps in its <code>[forkbase]</code> rules.</>} actions={<Link className="btn btn-sm" href={`/agents/policies/?edit=${encodeURIComponent(s.policy)}`}>Policy</Link>} flush>
      <div className="ag-pad stack">
        <Budget s={s} />
        <div className="av-spark"><Spark values={s.per_day} /></div>
      </div>
      <Kv
        rows={[
          ["14 days", <span key="t" className="num">{usd(s.cost_usd)}, {num(s.calls)} {s.calls === 1 ? "call" : "calls"}, {num(s.tokens)} tokens</span>],
          ["Per run", b.run_usd == null && b.run_tokens == null ? <span key="r" className="muted">no cap</span> : <span key="r" className="num">{[b.run_usd != null ? usd(b.run_usd) : null, b.run_tokens != null ? `${num(b.run_tokens)} tokens` : null].filter(Boolean).join(", ")}</span>],
          ...(b.run_usd != null || b.run_tokens != null ? [["Past the cap", b.over_budget === "reject" ? "rejected" : b.over_budget === "allow" ? "allowed" : "held for a person"] as [string, React.ReactNode]] : []),
        ]}
      />
    </Card>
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
