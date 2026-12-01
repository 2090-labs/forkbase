"use client";

import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, RunSheet, useAgents } from "@/components/run";
import { Btn, Empty, Failed, LoadingRows, PageHead, SearchField, StatusPill, Tabs } from "@/components/ui";
import { Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago } from "@/lib/format";

const TABS = ["all", "open", "held", "merged", "rejected", "undone", "discarded", "expired"] as const;
type Tab = (typeof TABS)[number];

export default function Runs() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  const runs = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?limit=1000" : null, 15000);
  const [q, setQ] = useQuery();
  const tab = (q.get("status") as Tab) || "all";
  const [find, setFind] = useState("");
  const all = runs.data?.runs ?? [];
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((r) => tab === "all" || r.status === tab)
      .filter((r) => !f || r.id.includes(f) || r.world.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || (agents.get(r.agent_id ?? "")?.name ?? "").includes(f))
      .sort((a, b) => b.created_at - a.created_at);
  }, [all, tab, find, agents]);
  const open = q.get("id");
  const idx = list.findIndex((r) => r.id === open);
  const n = (s: Tab) => (s === "all" ? all.length : all.filter((r) => r.status === s).length);
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Runs" sub="Every run of every agent. A run works in a world of its own until it merges, is rejected, discarded, or expires." />
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Tabs label="Status" value={tab} onChange={(s) => setQ({ status: s === "all" ? null : s })} tabs={TABS.filter((s) => s === "all" || n(s) > 0 || s === "open" || s === "held").map((s) => ({ id: s, label: s[0].toUpperCase() + s.slice(1), n: runs.data ? n(s) : null }))} />
          <div className="toolbar">
            <SearchField value={find} onChange={setFind} placeholder="Search by run, world, intent or agent" label="Search runs" />
            <span className="sp" />
            <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void runs.reload()} />
          </div>
          <Failed error={runs.error} what="runs" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Runs">
              <table>
                <thead>
                  <tr><th>Run</th><th>Agent</th><th>Status</th><th>Policy</th><th>World</th><th className="right">Started</th></tr>
                </thead>
                {!runs.data ? (
                  <LoadingRows cols={6} />
                ) : (
                  <tbody className="runs">
                    {list.map((r) => (
                      <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
                        <td>
                          <div className="t">{r.intent || <span className="muted">No intent given</span>}</div>
                          <div className="sub"><span className="mono">{r.id}</span></div>
                        </td>
                        <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
                        <td><StatusPill status={r.status} /></td>
                        <td className="mono muted">{r.policy ?? "default"}</td>
                        <td className="mono muted">{r.world}</td>
                        <td className="right num muted">{ago(r.created_at)}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {runs.data && !list.length && (
                <Empty icon="bot" title={all.length ? "No runs match" : "No runs yet"}>
                  {all.length ? "Change the status or the search." : <>An agent starts a run with <code className="inline">POST /agents/v1/runs</code> and gets a <code className="inline">database_url</code> to its own world.</>}
                </Empty>
              )}
            </div>
            <div className="tfoot">
              <span>{list.length} {list.length === 1 ? "run" : "runs"}</span>
              <span className="sp" />
              <span className="hide-sm">J and K move between runs</span>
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
