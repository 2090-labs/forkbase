"use client";

import "../../agents-core.css";
import "../../agents-adv.css";
import "../../inbox.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, CompareView, RunPanel, RunSheet, usd, useAgents } from "@/components/run";
import { Btn, Empty, Failed, Icon, Menu, SearchField, Sheet, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { ConsoleHead, Fact, pct } from "@/components/console";
import { byStatus, cap, mergeRate, perDay, RUN_COLOR, RUN_LIMIT, RUN_ORDER } from "@/components/agents-core-kit";
import { changedOf, ChangedCell, downloadCsv, eachOf, Left, SelBox, useSelection } from "@/components/agents-adv";
import { api, Run } from "@/lib/api";
import { useApi, useKey, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const TABS = ["all", "open", "held", "merged", "rejected", "undone", "discarded", "expired"] as const;
type Tab = (typeof TABS)[number];
type SortK = "created" | "updated" | "rows";
const ALIVE = new Set(["open", "held"]);

/** What runs spent on models in the last 7 days, from the project stats. */
type Stats = { model_cost_usd?: { merged: number; held: number; rejected: number; undone: number; other: number; calls: number; per_merged?: number } };

function useWide(px = 1100) {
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

/** Fourteen days of runs as a strip of small stacked bars, by where each run stands now. */
function DayStrip({ runs }: { runs: Run[] }) {
  const DAY = 86_400_000;
  const end = new Date();
  end.setHours(0, 0, 0, 0);
  const start = end.getTime() - 13 * DAY;
  const cols = Array.from({ length: 14 }, (_, i) => ({ t: start + i * DAY, by: {} as Record<string, number>, n: 0 }));
  for (const r of runs) {
    const i = Math.floor((r.created_at - start) / DAY);
    if (i < 0 || i > 13) continue;
    cols[i].by[r.status] = (cols[i].by[r.status] ?? 0) + 1;
    cols[i].n++;
  }
  const max = Math.max(1, ...cols.map((c) => c.n));
  const day = (t: number) => new Date(t).toLocaleDateString("en-US", { month: "short", day: "numeric" });
  return (
    <span className="rn-strip" role="img" aria-label="Runs started per day, last 14 days">
      {cols.map((c) => (
        <span key={c.t} className="rn-col" title={`${day(c.t)}: ${num(c.n)} ${c.n === 1 ? "run" : "runs"}${c.n ? ` (${RUN_ORDER.filter((s) => c.by[s]).map((s) => `${num(c.by[s])} ${s}`).join(", ")})` : ""}`}>
          <span className="rn-stack" style={{ height: `${Math.max(c.n ? 12 : 0, (c.n / max) * 100)}%` }}>
            {RUN_ORDER.map((s) => (c.by[s] ? <i key={s} style={{ flexGrow: c.by[s], background: RUN_COLOR[s] }} /> : null))}
          </span>
        </span>
      ))}
    </span>
  );
}

/**
 * Every run: the list on the left, newest first, with status tabs, filters and search; the run picked opens on the
 * right with its rows, SQL, ledger and whatever can still be done to it.
 */
export default function Runs() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  const runs = useApi<{ runs: Run[] }>(project.agents ? `/agents/v1/runs?limit=${RUN_LIMIT}` : null, 15000);
  const stats = useApi<Stats>(project.agents ? "/platform/v1/stats?range=7d" : null, 60000);
  const [q, setQ] = useQuery();
  const tab = (q.get("status") as Tab) || "all";
  const agentQ = q.get("agent");
  const policyQ = q.get("policy");
  const [find, setFind] = useState("");
  const [sort, setSort] = useState<{ k: SortK; desc: boolean }>({ k: "created", desc: true });
  const confirm = useConfirm();
  const toast = useToast();
  const wide = useWide();
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(".apv-find input");
    if (el) {
      e.preventDefault();
      el.focus();
    }
  });
  const reload = () => {
    void runs.reload();
    void reloadProject();
  };

  const all = useMemo(() => runs.data?.runs ?? [], [runs.data]);
  const name = (r: Run) => agents.get(r.agent_id ?? "")?.name ?? "service";
  const scoped = useMemo(() => all.filter((r) => (!agentQ || name(r) === agentQ) && (!policyQ || (r.policy ?? "default") === policyQ)), [all, agentQ, policyQ, agents]); // eslint-disable-line react-hooks/exhaustive-deps
  const chg = useMemo(() => new Map(all.map((r) => [r.id, changedOf(r)])), [all]);
  const rowsOf = (r: Run) => {
    const c = chg.get(r.id);
    return c ? c.ins + c.upd + c.del : 0;
  };
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    const val = (r: Run) => (sort.k === "created" ? r.created_at : sort.k === "updated" ? r.updated_at : rowsOf(r));
    return scoped
      .filter((r) => tab === "all" || r.status === tab)
      .filter((r) => !f || r.id.includes(f) || r.world.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || name(r).includes(f))
      .sort((a, b) => (sort.desc ? val(b) - val(a) : val(a) - val(b)));
  }, [scoped, tab, find, agents, sort, chg]); // eslint-disable-line react-hooks/exhaustive-deps
  const c = useMemo(() => byStatus(scoped), [scoped]);
  const n = (s: Tab) => (s === "all" ? scoped.length : c[s] ?? 0);
  const capped = all.length >= RUN_LIMIT;
  const rate = mergeRate(c);
  const days = useMemo(() => perDay(scoped.map((r) => r.created_at)), [scoped]);
  const cost = stats.data?.model_cost_usd;
  const spend = cost ? cost.merged + cost.held + cost.rejected + cost.undone + cost.other : null;
  const agentOpts = useMemo(() => [...new Set(all.map(name))].sort(), [all, agents]); // eslint-disable-line react-hooks/exhaustive-deps
  const policyOpts = useMemo(() => [...new Set(all.map((r) => r.policy ?? "default"))].sort(), [all]);

  const pick = useSelection(useMemo(() => list.map((r) => r.id), [list]));
  const picked = list.filter((r) => pick.has(r.id));
  const live = picked.filter((r) => ALIVE.has(r.status));
  // two runs picked: compare what they changed (both need a snapshot, kept when each was proposed)
  const pair = pick.sel.size === 2 ? ([...pick.sel] as [string, string]).sort((x, y) => (all.find((r) => r.id === x)?.created_at ?? 0) - (all.find((r) => r.id === y)?.created_at ?? 0)) : null;
  const [comparing, setComparing] = useState(false);
  const [closed, setClosed] = useState(false);
  const asked = q.get("id");
  const open = pick.sel.size ? null : asked ?? (wide && !closed ? list[0]?.id ?? null : null);
  const idx = list.findIndex((r) => r.id === open);
  const go = (id: string | undefined) => id && setQ({ id }, false);
  const choose = (id: string) => {
    setClosed(false);
    setQ({ id }, false);
  };

  const discard = async () => {
    const ok = await confirm({ title: `Discard ${num(live.length)} ${live.length === 1 ? "run" : "runs"}?`, body: <>Their worlds are dropped and nothing they changed reaches main. Runs already decided are left alone.</>, ok: "Discard", danger: true });
    if (!ok) return;
    const { ok: k, err } = await eachOf(live.map((r) => r.id), (id) => api(`/agents/v1/runs/${id}/discard`, { method: "POST", body: {} }));
    if (err) toast.bad(`${num(k)} discarded; ${err}`);
    else toast.ok(`${num(k)} ${k === 1 ? "run" : "runs"} discarded`);
    pick.clear();
    reload();
  };
  const text = (x: any) => (typeof x === "string" ? x : Array.isArray(x) ? x.join("; ") : "");
  const csv = (rs: Run[]) =>
    downloadCsv(
      `runs-${new Date().toISOString().slice(0, 10)}.csv`,
      ["id", "agent", "status", "policy", "world", "intent", "changes", "reasons", "created", "updated", "expires"],
      rs.map((r) => [r.id, name(r), r.status, r.policy ?? "default", r.world, r.intent ?? "", text(r.outcome?.changes), text(r.outcome?.reasons), new Date(r.created_at).toISOString(), new Date(r.updated_at).toISOString(), r.expires_at ? new Date(r.expires_at).toISOString() : ""]),
    );

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Runs" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );

  const filtered = !!(agentQ || policyQ);
  const sortLabel = sort.k === "rows" ? "Most rows changed" : sort.k === "updated" ? (sort.desc ? "Last changed" : "Least recently changed") : sort.desc ? "Newest" : "Oldest";

  const queue = (
    <section className="apv-q" aria-label="Runs">
      <div className="apv-qhead">
        <div className="rn-tabs">
          <Tabs
            small
            label="Status"
            value={tab}
            onChange={(s) => {
              pick.clear();
              setQ({ status: s === "all" ? null : s, id: null });
            }}
            tabs={TABS.filter((s) => s === "all" || n(s) > 0 || s === "open" || s === "held").map((s) => ({ id: s, label: cap(s), n: runs.data ? n(s) : null }))}
          />
        </div>
        <div className="apv-tools">
          {list.length > 0 && <SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every run listed" />}
          <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search intent, run, world, agent" label="Search runs" /></span>
          <Menu
            label="Filter and sort runs"
            trigger={
              <button type="button" className={`btn btn-sm ${filtered ? "on" : ""}`} aria-label="Filter and sort">
                <Icon name="filter" />
                {filtered ? num((agentQ ? 1 : 0) + (policyQ ? 1 : 0)) : null}
              </button>
            }
            items={[
              { group: "Sort" },
              ...([["created", true, "Newest"], ["created", false, "Oldest"], ["updated", true, "Last changed"], ["rows", true, "Most rows changed"]] as const).map(([k, desc, label]) => ({ label, icon: sort.k === k && sort.desc === desc ? "check" : "blank", onSelect: () => setSort({ k, desc }) })),
              { group: "Agent" },
              ...agentOpts.map((a) => ({ label: a === "service" ? "Service key" : a, icon: agentQ === a ? "check" : "blank", onSelect: () => setQ({ agent: agentQ === a ? null : a, id: null }) })),
              { group: "Policy" },
              ...policyOpts.map((p) => ({ label: <span className="mono">{p}</span>, icon: policyQ === p ? "check" : "blank", onSelect: () => setQ({ policy: policyQ === p ? null : p, id: null }) })),
              ...(filtered ? ["sep" as const, { label: "Clear filters", icon: "x", onSelect: () => setQ({ agent: null, policy: null }) }] : []),
            ]}
          />
          <Btn kind="ghost" iconOnly icon="download" aria-label="Export these runs as CSV" disabled={!list.length} onClick={() => csv(list)} />
        </div>
        {filtered && (
          <div className="apv-chips">
            {agentQ && (
              <button type="button" className="apv-chip on" onClick={() => setQ({ agent: null })} aria-label={`Remove the agent filter ${agentQ}`}>
                <AgentName name={agentQ === "service" ? null : agentQ} /><Icon name="x" />
              </button>
            )}
            {policyQ && (
              <button type="button" className="apv-chip on" onClick={() => setQ({ policy: null })} aria-label={`Remove the policy filter ${policyQ}`}>
                <span className="mono">{policyQ}</span><Icon name="x" />
              </button>
            )}
          </div>
        )}
      </div>
      {pick.sel.size > 0 && (
        <div className="apv-bulk">
          <div className="apv-bulk-top">
            <b className="num">{num(pick.sel.size)}</b> selected
            <span className="sp" />
            <button type="button" className="av-x" onClick={pick.clear}>Clear</button>
          </div>
          <div className="apv-bulk-acts">
            <Btn icon="download" onClick={() => csv(picked)}>Export</Btn>
            {!wide && <Btn icon="branch" disabled={!pair} onClick={() => setComparing(true)}>{pair ? "Compare" : "Pick 2 to compare"}</Btn>}
            <Btn kind="danger" disabled={!live.length} onClick={() => void discard()}>{live.length ? `Discard ${num(live.length)} open` : "None to discard"}</Btn>
          </div>
        </div>
      )}
      <div className="apv-list" role="listbox" aria-label="Runs" tabIndex={-1}>
        {!runs.data ? (
          <div className="ag-pad stack"><div className="skel" /><div className="skel" /><div className="skel" /></div>
        ) : !list.length ? (
          <Empty icon="bot" title={scoped.length || find ? "No runs match" : "No runs yet"}>
            {scoped.length || find ? "Change the status, the filter or the search." : <>An agent starts one with <code className="inline">POST /agents/v1/runs</code>.</>}
          </Empty>
        ) : (
          list.map((r) => {
            const on = open === r.id;
            const t = sort.k === "updated" ? r.updated_at : r.created_at;
            const mode = (r as Run & { mode?: string }).mode;
            return (
              <div
                key={r.id}
                role="option"
                aria-selected={on}
                tabIndex={0}
                className={`apv-item ${on ? "on" : ""} ${pick.has(r.id) ? "picked" : ""}`}
                onClick={() => choose(r.id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") choose(r.id);
                  if (e.key === " ") {
                    e.preventDefault();
                    pick.toggle(r.id);
                  }
                }}
              >
                <SelBox checked={pick.has(r.id)} onChange={() => pick.toggle(r.id)} label={`Select ${r.intent || r.id}`} />
                <div className="apv-main">
                  <div className="apv-intent">{r.intent || <span className="muted">No intent given</span>}</div>
                  <div className="apv-meta">
                    <StatusPill status={r.status} />
                    <AgentName name={agents.get(r.agent_id ?? "")?.name} />
                    <ChangedCell c={chg.get(r.id) ?? null} />
                    {mode && mode !== "live" && <span className="ag-tag">{mode}</span>}
                  </div>
                </div>
                <div className="apv-when">
                  <span className="num muted" title={when(t)}>{ago(t).replace(" ago", "")}</span>
                  {ALIVE.has(r.status) && r.expires_at ? <span className="apv-left"><Left t={r.expires_at} /> left</span> : null}
                </div>
              </div>
            );
          })
        )}
      </div>
      <div className="apv-foot">
        <span>{num(list.length)} {list.length === 1 ? "run" : "runs"}, {sortLabel.toLowerCase()}{capped ? `, of the latest ${num(RUN_LIMIT)}` : ""}</span>
        <span className="sp" />
        <span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span>
      </div>
    </section>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <div className="apv-page">
        <div className="apv-top">
          <ConsoleHead
            title="Runs"
            facts={
              runs.data ? (
                <>
                  <span className="rn-days" title="Runs started per day, last 14 days">
                    <DayStrip runs={scoped} />
                    <span><b className="num">{num(days.reduce((a, b) => a + b, 0))}</b> in 14 days</span>
                  </span>
                  <Fact label="Open">{num(c.open ?? 0)}</Fact>
                  {(c.held ?? 0) > 0 && <Fact label="Held" tone="warn">{num(c.held ?? 0)}</Fact>}
                  <Fact label="Merge rate" tone={rate !== null && rate < 50 ? "warn" : undefined}>{pct(rate)}</Fact>
                  {spend !== null && cost?.calls ? <Fact label="Model spend, 7 days">{usd(spend)}</Fact> : null}
                </>
              ) : undefined
            }
          >
            {(c.held ?? 0) > 0 && <Link className="btn" href="/agents/approvals/">Review {num(c.held ?? 0)} held</Link>}
            <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={reload} />
          </ConsoleHead>
          <Failed error={runs.error} what="runs" />
        </div>
        <div className={`apv ${wide ? "" : "narrow"}`}>
          {queue}
          {wide &&
            (open ? (
              <RunPanel
                id={open}
                agents={agents}
                onClose={() => {
                  setClosed(true);
                  setQ({ id: null }, false);
                }}
                onChanged={reload}
                prev={idx > 0 ? () => go(list[idx - 1].id) : undefined}
                next={idx >= 0 && idx < list.length - 1 ? () => go(list[idx + 1].id) : undefined}
              />
            ) : pair ? (
              <section className="review" aria-label="Compare two runs">
                <header className="review-head">
                  <h2>Compare runs</h2>
                  <span className="sp" />
                  <Btn kind="ghost" iconOnly icon="x" aria-label="Clear the selection" onClick={pick.clear} />
                </header>
                <div className="review-body"><CompareView a={pair[0]} b={pair[1]} /></div>
              </section>
            ) : (
              <section className="apv-idle">
                {pick.sel.size > 0 ? (
                  <Empty icon="check" title={`${num(pick.sel.size)} ${pick.sel.size === 1 ? "run" : "runs"} selected`}>Export them or discard the open ones. Pick two to compare them.</Empty>
                ) : (
                  <Empty icon="bot" title="Pick a run">Its rows, SQL and ledger open here.</Empty>
                )}
              </section>
            ))}
        </div>
      </div>
      <Sheet open={!wide && comparing && !!pair} onClose={() => setComparing(false)} wide title="Compare runs">
        {pair && <CompareView a={pair[0]} b={pair[1]} />}
      </Sheet>
      <RunSheet
        id={wide ? null : open}
        agents={agents}
        onClose={() => setQ({ id: null })}
        onChanged={reload}
        prev={idx > 0 ? () => go(list[idx - 1].id) : undefined}
        next={idx >= 0 && idx < list.length - 1 ? () => go(list[idx + 1].id) : undefined}
      />
    </Frame>
  );
}
