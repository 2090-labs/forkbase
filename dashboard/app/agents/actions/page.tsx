"use client";

import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Empty, Failed, LoadingRows, PageHead, Pill, Tabs, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago } from "@/lib/format";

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

const FILTERS = [
  { id: "", label: "All" },
  { id: "failed", label: "Failed" },
  { id: "pending", label: "Waiting" },
  { id: "done", label: "Sent" },
] as const;

export default function Actions() {
  const { project } = useProject();
  const { operate } = useCan();
  const [status, setStatus] = useState<string>("");
  const list = useApi<{ actions: Action[] }>(project.agents ? `/gateway/v1/actions${status ? `?status=${status}` : ""}` : null, 5000);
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
  const rows = list.data?.actions ?? [];
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Actions" sub="What Forkbase sent after a run merged: Slack posts, emails and HTTP requests queued with NOTIFY ON MERGE. A rejected run sends nothing; an undo cancels what wasn't sent yet." />
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Tabs tabs={FILTERS.map((f) => ({ id: f.id, label: f.label }))} value={status} onChange={setStatus} label="Show" small />
          <Failed error={list.error} what="actions" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Actions">
              <table>
                <thead><tr><th>Action</th><th>Status</th><th>Run</th><th>Updated</th><th className="right"><span className="sr">Retry or dismiss</span></th></tr></thead>
                {!list.data ? (
                  <LoadingRows cols={5} rows={3} />
                ) : (
                  <tbody>
                    {rows.map((a) => (
                      <tr key={a.id}>
                        <td>
                          <div className="t"><span className="mono">{a.channel}</span> {a.summary ?? ""}</div>
                          {a.error && <div className="sub bad">{a.error}</div>}
                        </td>
                        <td>
                          <Pill tone={TONE[a.status] ?? ""}>{a.status}</Pill>
                          <div className="sub num">{a.attempts} {a.attempts === 1 ? "try" : "tries"}{a.status === "pending" && a.attempts > 0 ? `, next ${ago(a.next_at)}` : ""}</div>
                        </td>
                        <td className="mono">{a.run ? <Link href={`/agents/runs/?id=${a.run}`}>{a.run}</Link> : <span className="muted">none</span>}</td>
                        <td className="muted num">{ago(a.updated_at)}</td>
                        <td className="right">
                          {a.status === "failed" && operate && (
                            <>
                              <Btn small disabled={busy === a.id} onClick={() => void decide(a, "retry")}>Retry</Btn>{" "}
                              <Btn small disabled={busy === a.id} onClick={() => void decide(a, "dismiss")}>Dismiss</Btn>
                            </>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {list.data && !rows.length && (
                <Empty icon="zap" title={status ? "None here" : "Nothing sent yet"}>
                  Queue one from a world, sent when its run merges: <code className="inline">NOTIFY ON MERGE &quot;slack.post&quot;, &apos;{"{"}&quot;channel&quot;: &quot;#claims&quot;, &quot;text&quot;: &quot;Claim 42 approved&quot;{"}"}&apos;</code>
                </Empty>
              )}
            </div>
          </div>
        </>
      )}
    </Frame>
  );
}
