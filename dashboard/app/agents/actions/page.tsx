"use client";

import "../../agents-core.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Empty, Failed, LoadingRows, Num, Pill, SearchField, Tabs, useToast } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { countBy, Find, perDay, useSlashFind } from "@/components/agents-core-kit";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Action = {
  id: string;
  run: string | null;
  channel: string;
  summary: string | null;
  status: string;
  attempts: number;
  next_at: number;
  error: string | null;
  created_at: number;
  updated_at: number;
};

const TONE: Record<string, string> = { done: "ok-p", failed: "bad-p", pending: "", running: "info-p", dismissed: "", cancelled: "" };

/** Every status the gateway gives an action, in the order they're shown. */
const STATUSES = [
  { id: "failed", label: "Failed", color: "var(--destructive)" },
  { id: "pending", label: "Waiting", color: "var(--fg-lighter)" },
  { id: "running", label: "Sending", color: "var(--info)" },
  { id: "done", label: "Sent", color: "var(--success)" },
  { id: "dismissed", label: "Dismissed", color: "var(--fg-muted)" },
  { id: "cancelled", label: "Cancelled", color: "var(--violet)" },
] as const;

/** The gateway lists at most this many, newest first. */
const LIMIT = 500;

export default function Actions() {
  const { project } = useProject();
  const { operate } = useCan();
  const [status, setStatus] = useState<string>("");
  const [find, setFind] = useState("");
  useSlashFind();
  // all of them (newest 500), filtered here, so every status can show its count
  const list = useApi<{ actions: Action[] }>(project.agents ? `/gateway/v1/actions?limit=${LIMIT}` : null, 5000);
  const [busy, setBusy] = useState<string | null>(null);
  const toast = useToast();
  const decide = async (a: Action, what: "retry" | "dismiss") => {
    setBusy(a.id);
    try {
      await api(`/gateway/v1/actions/${a.id}/${what}`, { method: "POST" });
      toast.ok(what === "retry" ? "Sending it again" : "Dismissed");
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(null);
    }
  };
  const all = list.data?.actions ?? [];
  const counts = useMemo(() => {
    const m: Record<string, number> = {};
    for (const a of all) m[a.status] = (m[a.status] ?? 0) + 1;
    return m;
  }, [all]);
  const rows = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((a) => !status || a.status === status)
      .filter((a) => !f || a.channel.toLowerCase().includes(f) || (a.summary ?? "").toLowerCase().includes(f) || (a.run ?? "").includes(f) || a.id.includes(f) || (a.error ?? "").toLowerCase().includes(f));
  }, [all, status, find]);
  const byChannel = useMemo(() => countBy(all, (a) => a.channel), [all]);
  const failedByChannel = useMemo(() => countBy(all.filter((a) => a.status === "failed"), (a) => a.channel), [all]);
  const days = useMemo(() => perDay(all.map((a) => a.created_at)), [all]);
  const sentDays = useMemo(() => perDay(all.filter((a) => a.status === "done").map((a) => a.updated_at)), [all]);
  const n = (s: string) => counts[s] ?? 0;
  const finished = n("done") + n("failed") + n("dismissed");
  const tries = all.reduce((t, a) => t + a.attempts, 0);
  const retried = all.filter((a) => a.attempts > 1).length;
  const capped = all.length >= LIMIT;
  const tabs = [
    { id: "", label: "All", n: list.data ? all.length : null },
    ...STATUSES.filter((s) => n(s.id) > 0 || s.id === "failed" || s.id === "pending" || s.id === "done").map((s) => ({ id: s.id, label: s.label, n: list.data ? n(s.id) : null })),
  ];
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Actions"
        facts={
          project.agents && list.data ? (
            <>
              <Fact label="Failed" tone={n("failed") ? "bad" : undefined}>{num(n("failed"))}</Fact>
              <Fact label="Waiting">{num(n("pending") + n("running"))}</Fact>
              <Fact label={capped ? `Latest ${num(LIMIT)}` : "Actions"}>{num(all.length)}</Fact>
              <span className="ov-meta">Sent after a run merges; an undo cancels what wasn&apos;t sent</span>
            </>
          ) : undefined
        }
      >
        {project.agents && n("failed") > 0 && status !== "failed" && <Btn onClick={() => setStatus("failed")}>Show {num(n("failed"))} failed</Btn>}
        {project.agents && <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void list.reload()} />}
      </ConsoleHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={list.error} what="actions" />
          <Kpis label="Actions">
            <Kpi label="Queued, 14 days" value={list.data ? <Num n={days.reduce((a, b) => a + b, 0)} /> : "—"} sub={list.data ? `${num(days[days.length - 1])} today` : "…"} spark={<Spark values={days} />} />
            <Kpi label="Sent" value={list.data ? <Num n={n("done")} /> : "—"} sub={finished ? `${pct((n("done") / finished) * 100)} of ${num(finished)} finished` : "none finished"} spark={<Spark values={sentDays} color="var(--success)" />} />
            <Kpi label="Failed" tone={n("failed") ? "bad" : undefined} value={list.data ? <Num n={n("failed")} /> : "—"} sub={failedByChannel.length ? `most on ${failedByChannel[0][0]}` : "none"} />
            <Kpi label="Waiting" value={list.data ? <Num n={n("pending") + n("running")} /> : "—"} sub={`${num(n("running"))} sending now`} />
            <Kpi label="Tries" value={list.data ? <Num n={tries} /> : "—"} sub={list.data ? `${num(retried)} needed more than one` : "…"} />
          </Kpis>

          <div className="ov-grid">
            <Card
              title="Actions"
              count={list.data ? num(rows.length) : undefined}
              flush
              actions={
                <Find>
                  <SearchField value={find} onChange={setFind} placeholder="Search channel, summary, run, error" label="Search actions" />
                </Find>
              }
            >
              <div className="ag-tabs">
                <Tabs tabs={tabs} value={status} onChange={setStatus} label="Show" small />
              </div>
              <div className="scroll" tabIndex={0} role="region" aria-label="Actions">
                <table className="ag-table">
                  <thead><tr><th>Action</th><th>Status</th><th>Run</th><th className="right">Updated</th><th className="right"><span className="sr">Retry or dismiss</span></th></tr></thead>
                  {!list.data ? (
                    <LoadingRows cols={5} rows={3} />
                  ) : (
                    <tbody>
                      {rows.map((a) => (
                        <tr key={a.id}>
                          <td>
                            <div className="t ellipsis ag-intent"><span className="mono ag-chan">{a.channel}</span> {a.summary ?? ""}</div>
                            {a.error ? <div className="sub bad ellipsis ag-intent" title={a.error}>{a.error}</div> : <div className="sub"><span className="mono">{a.id}</span></div>}
                          </td>
                          <td>
                            <Pill tone={TONE[a.status] ?? ""}>{a.status}</Pill>
                            <div className="sub num">{a.attempts} {a.attempts === 1 ? "try" : "tries"}{a.status === "pending" && a.attempts > 0 ? `, next ${ago(a.next_at)}` : ""}</div>
                          </td>
                          <td className="mono">{a.run ? <Link href={`/agents/runs/?id=${a.run}`}>{a.run}</Link> : <span className="muted">none</span>}</td>
                          <td className="right muted num" title={when(a.updated_at)}>{ago(a.updated_at)}</td>
                          <td className="right">
                            {a.status === "failed" && operate && (
                              <span className="ag-acts">
                                <Btn small disabled={busy === a.id} onClick={() => void decide(a, "retry")}>Retry</Btn>
                                <Btn small disabled={busy === a.id} onClick={() => void decide(a, "dismiss")}>Dismiss</Btn>
                              </span>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  )}
                </table>
                {list.data && !rows.length && (
                  <Empty icon="zap" title={all.length ? "None here" : "Nothing sent yet"}>
                    Queue one from a world, sent when its run merges: <code className="inline">NOTIFY ON MERGE &quot;slack.post&quot;, &apos;{"{"}&quot;channel&quot;: &quot;#claims&quot;, &quot;text&quot;: &quot;Claim 42 approved&quot;{"}"}&apos;</code>
                  </Empty>
                )}
              </div>
              <div className="tfoot">
                <span>{rows.length} {rows.length === 1 ? "action" : "actions"}{capped ? `, of the latest ${num(LIMIT)}` : ""}</span>
                <span className="sp" />
                <span className="hide-sm"><kbd>/</kbd> search · refreshes every 5s</span>
              </div>
            </Card>

            <div className="ag-side">
              <Card title="By status" count={list.data ? num(all.length) : undefined}>
                {list.data ? (
                  <SegBar parts={STATUSES.filter((s) => n(s.id) > 0 || s.id === "done" || s.id === "failed").map((s) => ({ key: s.id, label: s.label, n: n(s.id), color: s.color }))} />
                ) : (
                  <div className="ov-skel" style={{ height: 140 }} />
                )}
              </Card>
              <Card title="By channel" count={list.data ? num(byChannel.length) : undefined} flush>
                {list.data ? (
                  byChannel.length ? (
                    <BarList labelWidth="13ch" rows={byChannel.slice(0, 8).map(([ch, k]) => ({ key: ch, label: <span className="mono">{ch}</span>, n: k }))} />
                  ) : (
                    <p className="muted ag-pad">No actions yet.</p>
                  )
                ) : (
                  <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
                )}
              </Card>
              {failedByChannel.length > 0 && (
                <Card title="Failed by channel" count={num(n("failed"))} flush>
                  <BarList labelWidth="13ch" rows={failedByChannel.slice(0, 6).map(([ch, k]) => ({ key: ch, label: <span className="mono">{ch}</span>, n: k, color: "var(--destructive)" }))} />
                </Card>
              )}
            </div>
          </div>
        </>
      )}
    </Frame>
  );
}
