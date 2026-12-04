"use client";

import "../../agents-core.css";
import "../../agents-adv.css";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { agentColor, AgentName, AgentsOff, RunSheet, useAgents } from "@/components/run";
import { Btn, Empty, Failed, LoadingRows, Num, SearchField, StatusPill, useConfirm, useToast } from "@/components/ui";
import { changedOf, ChangedCell, eachOf, Left, SelBar, SelBox, useSelection } from "@/components/agents-adv";
import { api } from "@/lib/api";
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
  const open = q.get("id");
  const list = [...live, ...merged];
  const idx = list.findIndex((r) => r.id === open);

  const row = (r: Run, kind: "expires" | "merged", pick: ReturnType<typeof useSelection>) => {
    const life = Math.max(1, r.expires_at - r.created_at);
    const used = Math.min(100, Math.max(0, ((now - r.created_at) / life) * 100));
    return (
      <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
        <td className="av-cbcell"><SelBox checked={pick.has(r.id)} onChange={() => pick.toggle(r.id)} label={`Select ${r.world}`} /></td>
        <td>
          <div className="t mono ellipsis">{r.world}</div>
          <div className="sub ellipsis"><span className="mono">{r.id}</span>{r.intent && <span>, {r.intent}</span>}</div>
        </td>
        <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
        <td><ChangedCell c={changedOf(r)} /></td>
        <td><StatusPill status={r.status} /></td>
        {kind === "expires" ? (
          <td className="right">
            <Left t={r.expires_at} />
            <span className="av-life" title={`Forked ${when(r.created_at)}, expires ${when(r.expires_at)}`}><i style={{ width: `${used}%`, background: r.expires_at - now < HOUR ? "var(--destructive)" : r.expires_at - now < 24 * HOUR ? "var(--warning)" : "var(--fg-muted)" }} /></span>
          </td>
        ) : (
          <td className="right num muted" title={`Merged ${when(r.updated_at)}, forked ${when(r.created_at)}`}>{ago(r.updated_at)}</td>
        )}
      </tr>
    );
  };
  const head = (last: string, pick: ReturnType<typeof useSelection>, label: string) => (
    <>
      <colgroup>
        <col style={{ width: 40 }} />
        <col />
        <col style={{ width: "16%" }} />
        <col style={{ width: "18%" }} />
        <col style={{ width: 96 }} />
        <col style={{ width: 104 }} />
      </colgroup>
      <thead>
        <tr>
          <th className="av-cbcell"><SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label={label} /></th>
          <th>World</th>
          <th>Agent</th>
          <th>Changes</th>
          <th>Status</th>
          <th className="right">{last}</th>
        </tr>
      </thead>
    </>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Worlds and undo"
        info={<>main is the real data{project.mode === "chronos" ? ", kept by the engine" : " in your Postgres; merges are written back to it in one checked transaction"}. Each run forks it into a world of its own, copy-on-write. Its changes reach main only by a merge, which can be undone.</>}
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
            <Kpi label="Rows waiting in worlds" value={runs.data ? <Num n={pending} /> : "—"} sub="changed, not yet on main" />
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
                  <SelBar n={pickLive.sel.size} noun="world" onClear={pickLive.clear}>
                    <Btn kind="danger" onClick={() => void bulk("discard", [...pickLive.sel], pickLive.clear)}>Discard</Btn>
                  </SelBar>
                  <table className="ag-table av-fixed">
                    {head("Expires in", pickLive, "Select every open world listed")}
                    {!runs.data ? <LoadingRows cols={6} rows={2} /> : <tbody className="runs">{live.map((r) => row(r, "expires", pickLive))}</tbody>}
                  </table>
                  {runs.data && !live.length && <Empty icon="branch" title={f && liveAll.length ? "No open worlds match" : "No open worlds"}>A run&apos;s world opens when it starts and ends when it merges, is rejected, discarded or expires.</Empty>}
                </div>
                <div className="tfoot"><span>Soonest to expire first</span><span className="sp" /><span className="hide-sm"><kbd>/</kbd> search, <kbd>J</kbd> <kbd>K</kbd> move between worlds</span></div>
              </Card>
              <Card title="Merged, can be undone" count={runs.data ? num(merged.length) : undefined} flush>
                <div className="scroll" tabIndex={0} role="region" aria-label="Merged runs">
                  <SelBar n={pickMerged.sel.size} noun="merge" onClear={pickMerged.clear}>
                    <Btn kind="danger" icon="undo" onClick={() => void bulk("undo", merged.filter((r) => pickMerged.has(r.id)).map((r) => r.id), pickMerged.clear)}>Undo</Btn>
                  </SelBar>
                  <table className="ag-table av-fixed">
                    {head("Merged", pickMerged, "Select every merge listed")}
                    {!runs.data ? <LoadingRows cols={6} rows={2} /> : <tbody className="runs">{merged.map((r) => row(r, "merged", pickMerged))}</tbody>}
                  </table>
                  {runs.data && !merged.length && <Empty icon="undo" title="Nothing merged yet">Open a merged run to undo it: main gets back the rows as they were.</Empty>}
                </div>
                <div className="tfoot"><span>Newest first</span></div>
              </Card>
            </div>

            <div className="ag-side">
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
