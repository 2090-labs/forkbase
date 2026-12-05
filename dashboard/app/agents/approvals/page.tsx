"use client";

import "../../agents-core.css";
import "../../agents-adv.css";
import "../../inbox.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, Delta, reasons, ruleOf, RunPanel, RunSheet, sumOf, Summary, useAgents } from "@/components/run";
import { Btn, Empty, Failed, Icon, Pill, SearchField, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { ConsoleHead, Fact, pct } from "@/components/console";
import { Age, median, span } from "@/components/agents-core-kit";
import { downloadCsv, eachOf, Left, SelBar, SelBox, useSelection } from "@/components/agents-adv";
import { api, Project, Run } from "@/lib/api";
import { useApi, useKey, usePaged, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Tab = "held" | "merged" | "rejected" | "undone";

/** The rule that held a run: the first reason's rule, else its policy. */
function ruleKey(r: Run) {
  const why = reasons(r);
  return why.length ? ruleOf(why[0]) : r.policy ?? "policy";
}

/** Wide enough to review a run beside the list, not in a sheet over it. */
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

/**
 * An inbox: held runs on the left, oldest first; the one picked opens on the right with its rows, SQL and ledger, and
 * Approve or Reject pinned under it. Deciding moves on to the next held run.
 */
export default function Approvals() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  const [q, setQ] = useQuery();
  const tab = ((q.get("tab") as Tab) || "held") as Tab;
  // held runs on their own (the server filters), every page of them, so newer runs can never push one out of the
  // inbox; the open tab's runs a page of 500 at a time ("Load more")
  const heldRuns = usePaged<Run>(project.agents ? "/agents/v1/runs?status=held" : null, "runs", { every: 10000, all: true });
  const recent = usePaged<Run>(project.agents && tab !== "held" ? `/agents/v1/runs?status=${tab}` : null, "runs", { every: 15000 });
  // the counts, over every run: no page of runs can give them
  const stats = useApi<Project>(project.agents ? "/platform/v1/project" : null, 15000);
  const totals = stats.data?.counts.runs ?? null;
  const loaded = !!heldRuns.data && (tab === "held" || !!recent.data);
  const reload = () => {
    void heldRuns.reload();
    void recent.reload();
    void stats.reload();
    void reloadProject();
  };
  const ruleQ = q.get("rule");
  const agentQ = q.get("agent");
  const [find, setFind] = useState("");
  const [sums, setSums] = useState<Record<string, Summary>>({});
  const [why, setWhy] = useState("");
  const [closed, setClosed] = useState(false);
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

  const all = useMemo(() => [...(heldRuns.data ?? []), ...(tab === "held" ? [] : recent.data ?? []).filter((r) => r.status !== "held")], [heldRuns.data, recent.data, tab]);
  const agentOf = (r: Run) => agents.get(r.agent_id ?? "")?.name ?? "service";
  // a status's count: the server's, over every run; held runs are all loaded, so the list is the truth for them
  const count = (s: string) => (s === "held" ? all.filter((r) => r.status === s).length : totals ? totals[s] ?? 0 : null);
  const held = useMemo(() => all.filter((r) => r.status === "held"), [all]);
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((r) => r.status === tab)
      .filter((r) => !ruleQ || ruleKey(r) === ruleQ)
      .filter((r) => !agentQ || agentOf(r) === agentQ)
      .filter((r) => !f || r.id.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || agentOf(r).includes(f))
      .sort((a, b) => (tab === "held" ? a.updated_at - b.updated_at : b.updated_at - a.updated_at));
  }, [all, tab, find, agents, ruleQ, agentQ]); // eslint-disable-line react-hooks/exhaustive-deps

  // what each held run changes, for its row
  useEffect(() => {
    for (const r of held.filter((x) => !sums[x.id]).slice(0, 40)) {
      api<Summary>(`/agents/v1/runs/${r.id}/changes?view=summary`).then((s) => setSums((m) => ({ ...m, [r.id]: s })), () => {});
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [held]);

  const pick = useSelection(useMemo(() => (tab === "held" ? list.map((r) => r.id) : []), [list, tab]));
  // the run under review: the one asked for, else (wide, held tab) the oldest held; none while rows are picked in bulk
  const asked = q.get("id");
  const open = pick.sel.size ? null : asked && all.some((r) => r.id === asked) ? asked : wide && tab === "held" && !closed ? list[0]?.id ?? null : asked;
  const idx = list.findIndex((r) => r.id === open);
  const go = (id: string | undefined) => id && setQ({ id }, false);

  const oldest = held.reduce((m, r) => Math.min(m, r.updated_at), Infinity);
  const medWait = median(held.map((r) => Date.now() - r.updated_at));
  const merges = totals ? (totals.merged ?? 0) + (totals.undone ?? 0) : 0;
  const byPolicy = totals?.by_policy ?? 0;
  const rules = useMemo(() => {
    const m = new Map<string, number>();
    for (const r of held) m.set(ruleKey(r), (m.get(ruleKey(r)) ?? 0) + 1);
    return [...m].sort((a, b) => b[1] - a[1]);
  }, [held]);
  const heldBy = useMemo(() => {
    const m = new Map<string, number>();
    for (const r of held) m.set(agentOf(r), (m.get(agentOf(r)) ?? 0) + 1);
    return [...m].sort((a, b) => b[1] - a[1]);
  }, [held, agents]); // eslint-disable-line react-hooks/exhaustive-deps

  const bulk = async (verb: "approve" | "reject") => {
    const n0 = pick.sel.size;
    const what = `${num(n0)} held ${n0 === 1 ? "run" : "runs"}`;
    const ok = await confirm(
      verb === "approve"
        ? { title: `Merge ${what} into main?`, body: <>Each merges on its own, oldest first. A run whose rows changed on main since it started fails and stays held.</>, ok: "Merge" }
        : { title: `Reject ${what}?`, body: <>Nothing they changed reaches main.{why.trim() ? <> Reason sent: {why.trim()}</> : null}</>, ok: "Reject", danger: true },
    );
    if (!ok) return;
    const order = list.filter((r) => pick.has(r.id)).map((r) => r.id);
    const { ok: n, err } = await eachOf(order, (id) => api(`/agents/v1/runs/${id}/${verb}`, { method: "POST", body: verb === "reject" && why.trim() ? { reason: why.trim() } : {} }));
    const done = verb === "approve" ? "merged" : "rejected";
    if (err) toast.bad(`${num(n)} ${done}; ${err}`);
    else toast.ok(`${num(n)} ${n === 1 ? "run" : "runs"} ${done}`);
    pick.clear();
    setWhy("");
    reload();
  };
  const csv = () =>
    downloadCsv(
      `approvals-${tab}-${new Date().toISOString().slice(0, 10)}.csv`,
      ["id", "agent", "status", "rule", "intent", "changes", "decided_by", "updated"],
      list.map((r) => [r.id, agentOf(r), r.status, ruleKey(r), r.intent ?? "", typeof r.outcome?.changes === "string" ? r.outcome.changes : "", r.outcome?.by ?? r.decided_by ?? "", new Date(r.updated_at).toISOString()]),
    );

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Approvals" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );

  const filters = (tab === "held" && (rules.length > 1 || heldBy.length > 1 || ruleQ || agentQ)) ? (
    <div className="apv-chips" role="group" aria-label="Filter held runs">
      {rules.map(([k, n]) => (
        <button key={`r${k}`} type="button" className={`apv-chip ${ruleQ === k ? "on" : ""}`} aria-pressed={ruleQ === k} onClick={() => setQ({ rule: ruleQ === k ? null : k, id: null })}>
          <span className="mono">{k}</span><b className="num">{num(n)}</b>
        </button>
      ))}
      {heldBy.map(([k, n]) => (
        <button key={`a${k}`} type="button" className={`apv-chip ${agentQ === k ? "on" : ""}`} aria-pressed={agentQ === k} onClick={() => setQ({ agent: agentQ === k ? null : k, id: null })}>
          <AgentName name={k === "service" ? null : k} /><b className="num">{num(n)}</b>
        </button>
      ))}
    </div>
  ) : null;

  const queue = (
    <section className="apv-q" aria-label="Runs">
      <div className="apv-qhead">
        <Tabs
          small
          label="Run status"
          value={tab}
          onChange={(t) => {
            pick.clear();
            setQ({ tab: t === "held" ? null : t, id: null, rule: null, agent: null });
          }}
          tabs={[
            { id: "held", label: "Held", n: heldRuns.data ? count("held") : null },
            { id: "merged", label: "Merged", n: count("merged") },
            { id: "rejected", label: "Rejected", n: count("rejected") },
            { id: "undone", label: "Undone", n: count("undone") },
          ]}
        />
        <div className="apv-tools">
          {tab === "held" && list.length > 0 && <SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every held run listed" />}
          <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search intent, run, agent" label="Search runs" /></span>
          <Btn kind="ghost" iconOnly icon="download" aria-label="Export these runs as CSV" disabled={!list.length} onClick={csv} />
        </div>
        {filters}
      </div>
      {pick.sel.size > 0 && (
        <div className="apv-bulk">
          <div className="apv-bulk-top">
            <b className="num">{num(pick.sel.size)}</b> selected
            <span className="sp" />
            <button type="button" className="av-x" onClick={pick.clear}>Clear</button>
          </div>
          <input className="in" value={why} onChange={(e) => setWhy(e.target.value)} placeholder="Reason, sent with a reject" aria-label="Reason for rejecting" />
          <div className="apv-bulk-acts">
            <Btn kind="danger" onClick={() => void bulk("reject")}>Reject {num(pick.sel.size)}</Btn>
            <Btn kind="primary" icon="check" onClick={() => void bulk("approve")}>Merge {num(pick.sel.size)}</Btn>
          </div>
        </div>
      )}
      <div className="apv-list" role="listbox" aria-label={`${tab} runs`} tabIndex={-1}>
        {!loaded ? (
          <div className="ag-pad stack"><div className="skel" /><div className="skel" /><div className="skel" /></div>
        ) : !list.length ? (
          tab === "held" ? (
            <Empty icon="check" title={ruleQ || agentQ || find ? "No held runs match" : "All caught up"}>
              {ruleQ || agentQ || find ? "Clear the filter or the search." : "Runs a policy holds land here."}
            </Empty>
          ) : (
            <Empty icon="bot" title={`No ${tab} runs`} />
          )
        ) : (
          list.map((r) => {
            const s = sumOf(sums[r.id]);
            const on = open === r.id;
            return (
              <div
                key={r.id}
                role="option"
                aria-selected={on}
                tabIndex={0}
                className={`apv-item ${on ? "on" : ""} ${pick.has(r.id) ? "picked" : ""}`}
                onClick={() => {
                  setClosed(false);
                  setQ({ id: r.id }, false);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    setClosed(false);
                    setQ({ id: r.id }, false);
                  }
                  if (e.key === " " && tab === "held") {
                    e.preventDefault();
                    pick.toggle(r.id);
                  }
                }}
              >
                {tab === "held" && <SelBox checked={pick.has(r.id)} onChange={() => pick.toggle(r.id)} label={`Select ${r.intent || r.id}`} />}
                <div className="apv-main">
                  <div className="apv-intent">{r.intent || <span className="muted">No intent given</span>}</div>
                  <div className="apv-meta">
                    <AgentName name={agents.get(r.agent_id ?? "")?.name} />
                    {tab === "held" ? <Pill tone="held">{ruleKey(r)}</Pill> : <StatusPill status={r.status} />}
                    {tab === "held" && s && <Delta s={s} />}
                  </div>
                </div>
                <div className="apv-when" title={when(r.updated_at)}>
                  {tab === "held" ? <Age t={r.updated_at} bare /> : <span className="num muted">{ago(r.updated_at).replace(" ago", "")}</span>}
                  {tab === "held" && r.expires_at ? <span className="apv-left"><Left t={r.expires_at} /> left</span> : null}
                </div>
              </div>
            );
          })
        )}
      </div>
      <div className="apv-foot">
        <span>
          {num(list.length)} {list.length === 1 ? "run" : "runs"}
          {tab === "held" ? ", oldest first" : count(tab) !== null && (count(tab) ?? 0) > list.length && !find && !ruleQ && !agentQ ? ` of ${num(count(tab) ?? 0)}` : ""}
        </span>
        {tab !== "held" && recent.more && (
          <Btn small disabled={recent.loading} onClick={() => void recent.more?.()}>{recent.loading ? "Loading…" : "Load more"}</Btn>
        )}
        <span className="sp" />
        <span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>Space</kbd> select, <kbd>/</kbd> search</span>
      </div>
    </section>
  );

  const idle = (
    <section className="apv-idle">
      {pick.sel.size > 0 ? (
        <Empty icon="check" title={`${num(pick.sel.size)} ${pick.sel.size === 1 ? "run" : "runs"} selected`}>Merge or reject them together from the list, or clear the selection to review one at a time.</Empty>
      ) : held.length === 0 && tab === "held" ? (
        <Empty icon="check" title="Nothing waits for you">
          {merges ? <>{pct((byPolicy / merges) * 100)} of merges went through on policy alone.</> : "When a policy holds a run, it opens here."}{" "}
          <Link href="/agents/policies/" className="ul">Policies</Link>
        </Empty>
      ) : (
        <Empty icon="bot" title="Pick a run">Its rows, SQL and ledger open here.</Empty>
      )}
    </section>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <div className="apv-page">
        <div className="apv-top">
          <ConsoleHead
            title="Approvals"
            info={<>A run a merge policy holds waits here. Nothing it changed has touched <code>main</code> until someone approves it.</>}
            facts={
              loaded ? (
                <>
                  <Fact label="Waiting" tone={held.length ? "warn" : "ok"}>{num(held.length)}</Fact>
                  {held.length > 0 && <Fact label="Oldest" tone={Date.now() - oldest > 86_400_000 ? "warn" : undefined}>{ago(oldest).replace(" ago", "")}</Fact>}
                  {held.length > 1 && <Fact label="Median wait">{span(medWait)}</Fact>}
                  {merges > 0 && <Fact label="Merged on policy alone">{pct((byPolicy / merges) * 100)}</Fact>}
                </>
              ) : undefined
            }
          >
            <Link className="btn" href="/agents/policies/"><Icon name="shield" />Policies</Link>
            <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={reload} />
          </ConsoleHead>
          <Failed error={heldRuns.error ?? recent.error} what="runs" />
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
                onChanged={() => {
                  // decided: drop the pick so the next oldest held run opens
                  if (tab === "held") setQ({ id: null }, false);
                  reload();
                }}
                prev={idx > 0 ? () => go(list[idx - 1].id) : undefined}
                next={idx >= 0 && idx < list.length - 1 ? () => go(list[idx + 1].id) : undefined}
              />
            ) : (
              idle
            ))}
        </div>
      </div>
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
