"use client";

import "../../agents-core.css";
import "../../agents-adv.css";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { agentColor, AgentName, AgentsOff, RunPanel, RunSheet, useAgents } from "@/components/run";
import { Btn, Empty, Failed, Num, SearchField, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { Bulk, Idle, Inbox, Item, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { changedOf, ChangedCell, eachOf, Left, SelBox, useSelection } from "@/components/agents-adv";
import { api } from "@/lib/api";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, Spark } from "@/components/console";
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
  const confirm = useConfirm();
  const toast = useToast();
  const pickLive = useSelection(useMemo(() => live.map((r) => r.id), [live]));
  const pickMerged = useSelection(useMemo(() => merged.map((r) => r.id), [merged]));
  const pending = useMemo(() => {
    let n = 0;
    for (const r of liveAll) {
      const c = changedOf(r);
      if (c) n += c.ins + c.upd + c.del;
    }
    return n;
  }, [liveAll]);
  const expiry = useMemo(() => {
    const b: [string, number, number][] = [["Under 1h", 0, HOUR], ["1 to 6h", HOUR, 6 * HOUR], ["6 to 24h", 6 * HOUR, 24 * HOUR], ["1 to 3 days", 24 * HOUR, 72 * HOUR], ["Later", 72 * HOUR, Infinity]];
    return b.map(([label, lo, hi], i) => ({ key: label, label, n: liveAll.filter((r) => r.expires_at - now >= lo && r.expires_at - now < hi).length, color: i === 0 ? "var(--destructive)" : i < 3 ? "var(--warning)" : "var(--fg-muted)" }));
  }, [liveAll, now]);
  const reload = () => {
    void runs.reload();
    void reloadProject();
  };
  const bulk = async (verb: "discard" | "undo", ids: string[], clear: () => void) => {
    const what = `${num(ids.length)} ${ids.length === 1 ? (verb === "discard" ? "world" : "merge") : verb === "discard" ? "worlds" : "merges"}`;
    const ok = await confirm(
      verb === "discard"
        ? { title: `Discard ${what}?`, body: "Each world is dropped with what it changed. Nothing reaches main.", ok: "Discard", danger: true }
        : { title: `Undo ${what}?`, body: "Main gets back the rows each merge changed, newest merge first. A merge whose rows changed again since is skipped and stays merged.", ok: "Undo", danger: true },
    );
    if (!ok) return;
    const { ok: n, err } = await eachOf(ids, (id) => api(`/agents/v1/runs/${id}/${verb}`, { method: "POST", body: {} }));
    const done = verb === "discard" ? "discarded" : "undone";
    if (err) toast.bad(`${num(n)} ${done}; ${err}`);
    else toast.ok(`${num(n)} ${done}`);
    clear();
    reload();
  };
  const tab = q.get("tab") === "merged" ? "merged" : "open";
  const list = tab === "open" ? live : merged;
  const pick = tab === "open" ? pickLive : pickMerged;
  const wide = useWide();
  const asked = q.get("id");
  const open = pick.sel.size ? null : asked ?? null;
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => list.map((r) => r.id), [list]), open, go);

  const headEl = (
    <>
      <ConsoleHead
        title="Worlds and undo"
        info={<>main is the real data{project.mode === "chronos" ? ", kept by the engine" : " in your Postgres; merges are written back to it in one checked transaction"}. Each run forks it into a world of its own, copy-on-write. Its changes reach main only by a merge, which can be undone.</>}
        facts={
          project.agents && runs.data ? (
            <>
              <Fact label="Forked now">{num(liveAll.length)}</Fact>
              {soon > 0 && <Fact label="Expire within 24h" tone="warn">{num(soon)}</Fact>}
              <Fact label="Rows waiting">{num(pending)}</Fact>
              <Fact label="Can be undone">{num(mergedAll.length)}</Fact>
            </>
          ) : undefined
        }
      >
        {project.agents && <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void runs.reload()} />}
      </ConsoleHead>
      <Failed error={runs.error} what="worlds" />
    </>
  );

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Worlds and undo" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );

  const queue = (
    <Queue
      label="Worlds"
      head={
        <>
          <div className="rn-tabs">
            <Tabs
              small
              label="Worlds"
              value={tab}
              onChange={(t) => { pickLive.clear(); pickMerged.clear(); setQ({ tab: t === "open" ? null : t, id: null }); }}
              tabs={[{ id: "open", label: "Open", n: runs.data ? liveAll.length : null }, { id: "merged", label: "Merged, undoable", n: runs.data ? mergedAll.length : null }]}
            />
          </div>
          <QueueTools>
            {list.length > 0 && <SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label={tab === "open" ? "Select every open world listed" : "Select every merge listed"} />}
            <span className="apv-find"><Find><SearchField value={find} onChange={setFind} placeholder="Search world, run, intent, agent" label="Search worlds" /></Find></span>
          </QueueTools>
        </>
      }
      bulk={
        <Bulk n={pick.sel.size} onClear={pick.clear}>
          {tab === "open" ? (
            <Btn kind="danger" onClick={() => void bulk("discard", [...pickLive.sel], pickLive.clear)}>Discard {num(pick.sel.size)}</Btn>
          ) : (
            <Btn kind="danger" icon="undo" onClick={() => void bulk("undo", merged.filter((r) => pickMerged.has(r.id)).map((r) => r.id), pickMerged.clear)}>Undo {num(pick.sel.size)}</Btn>
          )}
        </Bulk>
      }
      loading={!runs.data && !runs.error}
      empty={
        runs.data && !list.length ? (
          tab === "open" ? (
            <Empty icon="branch" title={f && liveAll.length ? "No open worlds match" : "No open worlds"}>A run&apos;s world opens when it starts and ends when it merges, is rejected, discarded or expires.</Empty>
          ) : (
            <Empty icon="undo" title={f && mergedAll.length ? "No merges match" : "Nothing merged yet"}>Open a merged run to undo it: main gets back the rows as they were.</Empty>
          )
        ) : null
      }
      foot={<><span>{num(list.length)} {tab === "open" ? "worlds, soonest to expire first" : "merges, newest first"}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span></>}
    >
      {list.map((r) => {
        const life = Math.max(1, r.expires_at - r.created_at);
        const used = Math.min(100, Math.max(0, ((now - r.created_at) / life) * 100));
        return (
          <Item
            key={r.id}
            on={open === r.id}
            picked={pick.has(r.id)}
            onOpen={() => go(r.id)}
            onPick={() => pick.toggle(r.id)}
            pickLabel={`Select ${r.world}`}
            title={<span className="mono">{r.world}</span>}
            meta={
              <>
                <StatusPill status={r.status} />
                <AgentName name={agents.get(r.agent_id ?? "")?.name} />
                <ChangedCell c={changedOf(r)} />
              </>
            }
            aside={
              tab === "open" ? (
                <>
                  <Left t={r.expires_at} />
                  <span className="av-life" title={`Forked ${when(r.created_at)}, expires ${when(r.expires_at)}`}><i style={{ width: `${used}%`, background: r.expires_at - now < HOUR ? "var(--destructive)" : r.expires_at - now < 24 * HOUR ? "var(--warning)" : "var(--fg-muted)" }} /></span>
                </>
              ) : (
                <span className="num muted" title={`Merged ${when(r.updated_at)}, forked ${when(r.created_at)}`}>{ago(r.updated_at).replace(" ago", "")}</span>
              )
            }
          />
        );
      })}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Worlds">
        <Kpi label="Open worlds" value={runs.data ? <Num n={liveAll.length} /> : "—"} sub={runs.data ? `${num(liveAll.filter((r) => r.status === "held").length)} held for review` : "…"} spark={<Spark values={forks} />} />
        <Kpi label="Expire within 24h" tone={soon ? "warn" : undefined} value={runs.data ? <Num n={soon} /> : "—"} sub="dropped unless merged" />
        <Kpi label="Merged, undoable" value={runs.data ? <Num n={mergedAll.length} /> : "—"} sub={runs.data ? `${num(merges[merges.length - 1])} of them from today` : "…"} spark={<Spark values={merges} color="var(--success)" />} />
        <Kpi label="Rows waiting in worlds" value={runs.data ? <Num n={pending} /> : "—"} sub="changed, not yet on main" />
        <Kpi label="Undone" value={runs.data ? <Num n={undone} /> : "—"} sub="rows restored on main" />
      </Kpis>
      <div className="apv-sum-grid">
        <Card title="Expiry" count={runs.data ? num(liveAll.length) : undefined} info="Open worlds by time left. A world that expires is dropped with its changes." flush>
          {runs.data ? <BarList labelWidth="11ch" rows={expiry} /> : <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>}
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
    </Summary>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <Inbox head={headEl} queue={queue} wide={wide}>
        {open ? (
          <RunPanel id={open} agents={agents} onClose={() => setQ({ id: null }, false)} onChanged={reload} {...steps} />
        ) : pick.sel.size ? (
          <Idle icon="check" title={`${num(pick.sel.size)} selected`}>{tab === "open" ? "Discard them from the list." : "Undo them from the list."}</Idle>
        ) : (
          summary
        )}
      </Inbox>
      <RunSheet id={wide ? null : open} agents={agents} onClose={() => setQ({ id: null })} onChanged={reload} {...steps} />
    </Frame>
  );
}
