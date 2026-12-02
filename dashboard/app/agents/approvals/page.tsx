"use client";

import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff, Delta, reasons, ruleOf, RunPanel, RunSheet, sumOf, Summary, useAgents } from "@/components/run";
import { Btn, Empty, Failed, Icon, LoadingRows, PageHead, Pill, SearchField, StatusPill, Tabs, Num } from "@/components/ui";
import { api, Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num } from "@/lib/format";

type Tab = "held" | "merged" | "rejected" | "undone";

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
  const heldRuns = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?status=held&limit=500" : null, 15000);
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
  const all = useMemo(
    () => [...(heldRuns.data?.runs ?? []), ...(recent.data?.runs ?? []).filter((r) => r.status !== "held")],
    [heldRuns.data, recent.data],
  );
  const count = (s: string) => all.filter((r) => r.status === s).length;
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((r) => r.status === tab)
      .filter((r) => !f || r.id.includes(f) || (r.intent ?? "").toLowerCase().includes(f) || (agents.get(r.agent_id ?? "")?.name ?? "").includes(f))
      .sort((a, b) => (tab === "held" ? a.updated_at - b.updated_at : b.updated_at - a.updated_at));
  }, [all, tab, find, agents]);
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
  const open = q.get("id") ?? (wide && !closed && tab === "held" && list.length ? list[0].id : null);
  const idx = list.findIndex((r) => r.id === open);
  const held = all.filter((r) => r.status === "held");
  const oldest = held.reduce((m, r) => Math.min(m, r.updated_at), Infinity);
  const merged = all.filter((r) => r.status === "merged" || r.status === "undone");
  const byPolicy = merged.filter((r) => (r.outcome?.by ?? r.decided_by) === "policy").length;

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <PageHead title="Approvals" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead
        title="Approvals"
        sub={
          <>
            Agent runs a policy held for a person. Nothing below has touched <span className="mono" style={{ color: "var(--fg-light)" }}>main</span> yet.
          </>
        }
      >
        <Link className="btn" href="/agents/policies/">
          <Icon name="shield" />
          Policies
        </Link>
      </PageHead>

      <section className="stats" aria-label="Runs">
        <div className="stat">
          <span className="label">Waiting</span>
          <span className="v">{runs.data ? <Num n={held.length} /> : "—"}</span>
          <span className={`s ${held.length ? "warn" : ""}`}>{held.length ? <><b>oldest {ago(oldest).replace(" ago", "")}</b></> : "all caught up"}</span>
        </div>
        <div className="stat">
          <span className="label">Merged</span>
          <span className="v">{runs.data ? <Num n={count("merged")} /> : "—"}</span>
          <span className="s">{merged.length ? <><b>{Math.round((byPolicy / merged.length) * 100)}%</b> by policy, no person</> : "none yet"}</span>
        </div>
        <div className="stat">
          <span className="label">Rejected</span>
          <span className="v">{runs.data ? <Num n={count("rejected")} /> : "—"}</span>
          <span className="s">main unchanged</span>
        </div>
        <div className="stat">
          <span className="label">Undone</span>
          <span className="v">{runs.data ? <Num n={count("undone")} /> : "—"}</span>
          <span className="s">rows restored on main</span>
        </div>
      </section>

      <Tabs
        label="Run status"
        value={tab}
        onChange={setTab}
        tabs={[
          { id: "held", label: "Held", n: count("held") },
          { id: "merged", label: "Merged", n: count("merged") },
          { id: "rejected", label: "Rejected", n: count("rejected") },
          { id: "undone", label: "Undone", n: count("undone") },
        ]}
      />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Search by run, intent or agent" label="Search runs" />
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void runs.reload()} />
      </div>
      <Failed error={runs.error} what="runs" />
      <div className={wide && open ? "split-review" : undefined}>
      <div className="card">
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
            <table>
              <thead>
                <tr>
                  <th>Run</th>
                  <th>Agent</th>
                  {tab === "held" && <th>Changes</th>}
                  <th>{tab === "held" ? "Held by" : "Status"}</th>
                  <th className="right">{tab === "held" ? "Waiting" : "When"}</th>
                </tr>
              </thead>
              {!runs.data ? (
                <LoadingRows cols={5} />
              ) : (
                <tbody className="runs">
                  {list.map((r) => {
                    const why = reasons(r);
                    return (
                      <tr key={r.id} tabIndex={0} aria-selected={open === r.id} onClick={() => setQ({ id: r.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: r.id })}>
                        <td>
                          <div className="t">{r.intent || <span className="muted">No intent given</span>}</div>
                          <div className="sub">
                            <span className="mono">{r.id}</span>· acting as {r.act_as ?? "the agent"}
                          </div>
                        </td>
                        <td><AgentName name={agents.get(r.agent_id ?? "")?.name} /></td>
                        {tab === "held" && <td><Delta s={sumOf(sums[r.id])} /></td>}
                        <td>{tab === "held" ? <Pill tone="held">{why.length ? ruleOf(why[0]) : r.policy ?? "policy"}</Pill> : <StatusPill status={r.status} />}</td>
                        <td className="right num muted">{ago(r.updated_at).replace(" ago", "")}</td>
                      </tr>
                    );
                  })}
                </tbody>
              )}
            </table>
          </div>
        )}
        <div className="tfoot">
          <span>{list.length} {list.length === 1 ? "run" : "runs"}</span>
          <span className="sp" />
          <span className="hide-sm">From a server: <code>POST /agents/v1/runs/&lt;id&gt;/approve</code></span>
        </div>
      </div>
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
