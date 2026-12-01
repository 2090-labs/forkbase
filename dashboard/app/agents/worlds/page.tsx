"use client";

import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, RunSheet, useAgents } from "@/components/run";
import { Empty, Failed, Icon, LoadingRows, PageHead, Pill, StatusPill } from "@/components/ui";
import { Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago } from "@/lib/format";

export default function Worlds() {
  const { project, reload: reloadProject } = useProject();
  const agents = useAgents();
  const runs = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?limit=1000" : null, 15000);
  const [q, setQ] = useQuery();
  const all = runs.data?.runs ?? [];
  const live = all.filter((r) => r.status === "open" || r.status === "held").sort((a, b) => b.created_at - a.created_at);
  const merged = all.filter((r) => r.status === "merged").sort((a, b) => b.updated_at - a.updated_at);
  const open = q.get("id");
  const row = (r: Run, when: number, label: string) => (
    <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
      <td>
        <div className="t mono">{r.world}</div>
        <div className="sub"><span className="mono">{r.id}</span>{r.intent && <>· {r.intent}</>}</div>
      </td>
      <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
      <td><StatusPill status={r.status} /></td>
      <td className="right num muted" title={label}>{ago(when)}</td>
    </tr>
  );
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Worlds and undo" sub="Each run forks main into a world of its own, copy-on-write. Its changes reach main only by a merge, and a merge can be undone." />
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <div className="panel" style={{ flexDirection: "row", alignItems: "center", gap: 16 }}>
            <Icon name="branch" />
            <div style={{ flex: 1 }}>
              <div className="gap2"><span className="mono" style={{ color: "var(--fg)", fontWeight: 500 }}>main</span><span className="pill brand">Production</span></div>
              <p>The real data. {project.mode === "chronos" ? "The engine keeps it." : "Your Postgres; merges are written back to it in one checked transaction."}</p>
            </div>
            <span className="muted num">{live.length} {live.length === 1 ? "world" : "worlds"} forked from it now</span>
          </div>
          <Failed error={runs.error} what="worlds" />
          <div className="stack">
            <h2 className="sec">Open worlds</h2>
            <div className="card">
              <div className="scroll" tabIndex={0} role="region" aria-label="Open worlds">
                <table>
                  <thead><tr><th>World</th><th>Agent</th><th>Status</th><th className="right">Expires</th></tr></thead>
                  {!runs.data ? <LoadingRows cols={4} rows={2} /> : <tbody className="runs">{live.map((r) => row(r, r.expires_at, "expires"))}</tbody>}
                </table>
                {runs.data && !live.length && <Empty icon="branch" title="No open worlds">A run&apos;s world opens when it starts and ends when it merges, is rejected, discarded or expires.</Empty>}
              </div>
            </div>
          </div>
          <div className="stack">
            <div className="sec-head">
              <h2 className="sec">Merged, can be undone</h2>
              <Pill>undo</Pill>
            </div>
            <div className="card">
              <div className="scroll" tabIndex={0} role="region" aria-label="Merged runs">
                <table>
                  <thead><tr><th>World</th><th>Agent</th><th>Status</th><th className="right">Merged</th></tr></thead>
                  {!runs.data ? <LoadingRows cols={4} rows={2} /> : <tbody className="runs">{merged.map((r) => row(r, r.updated_at, "merged"))}</tbody>}
                </table>
                {runs.data && !merged.length && <Empty icon="undo" title="Nothing merged yet">Open a merged run to undo it: main gets back the rows as they were.</Empty>}
              </div>
              <div className="tfoot"><span className="sp" /><span className="hide-sm">From a server: <code>POST /agents/v1/runs/&lt;id&gt;/undo</code></span></div>
            </div>
          </div>
          <RunSheet id={open} agents={agents} onClose={() => setQ({ id: null })} onChanged={() => { void runs.reload(); void reloadProject(); }} />
        </>
      )}
    </Frame>
  );
}
