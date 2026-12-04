"use client";

import "../../agents-core.css";
import Link from "next/link";
import React, { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Copy, Empty, Failed, Kv, Num, Pill, SearchField, Tabs, useToast } from "@/components/ui";
import { Bulk, Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { eachOf, SelBox, useSelection } from "@/components/agents-adv";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { countBy, Find, perDay, useSlashFind } from "@/components/agents-core-kit";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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
  const [q, setQ] = useQuery();
  const status = q.get("status") ?? "";
  const open = q.get("id");
  const [find, setFind] = useState("");
  useSlashFind();
  const wide = useWide();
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
  const pick = useSelection(useMemo(() => rows.filter((a) => a.status === "failed").map((a) => a.id), [rows]));
  const picked = rows.filter((a) => pick.has(a.id));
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
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => rows.map((a) => a.id), [rows]), open, go);
  const bulk = async (what: "retry" | "dismiss") => {
    const { ok, err } = await eachOf(picked.map((a) => a.id), (id) => api(`/gateway/v1/actions/${id}/${what}`, { method: "POST" }));
    if (err) toast.bad(`${num(ok)} done; ${err}`);
    else toast.ok(`${what === "retry" ? "Sending again" : "Dismissed"}: ${num(ok)}`);
    pick.clear();
    void list.reload();
  };

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Actions" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );

  const head = (
    <>
      <ConsoleHead
        title="Actions"
        info={<>Sent after a run merges. An undo cancels what wasn&apos;t sent. Queue one from a world: <code>NOTIFY ON MERGE &quot;slack.post&quot;, &apos;{"{"}...{"}"}&apos;</code>.</>}
        facts={
          list.data ? (
            <>
              <Fact label="Failed" tone={n("failed") ? "bad" : undefined}>{num(n("failed"))}</Fact>
              <Fact label="Waiting">{num(n("pending") + n("running"))}</Fact>
              <Fact label={capped ? `Latest ${num(LIMIT)}` : "Actions"}>{num(all.length)}</Fact>
            </>
          ) : undefined
        }
      />
      <Failed error={list.error} what="actions" />
    </>
  );

  const queue = (
    <Queue
      label="Actions"
      head={
        <>
          <div className="rn-tabs">
            <Tabs tabs={tabs} value={status} onChange={(t) => { pick.clear(); setQ({ status: t || null }, false); }} label="Show" small />
          </div>
          <QueueTools>
            {operate && n("failed") > 0 && (!status || status === "failed") && <SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every failed action listed" />}
            <span className="apv-find"><Find><SearchField value={find} onChange={setFind} placeholder="Search channel, summary, run, error" label="Search actions" /></Find></span>
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void list.reload()} />
          </QueueTools>
        </>
      }
      bulk={
        <Bulk n={pick.sel.size} onClear={pick.clear}>
          <Btn onClick={() => void bulk("retry")}>Retry</Btn>
          <Btn onClick={() => void bulk("dismiss")}>Dismiss</Btn>
        </Bulk>
      }
      loading={!list.data && !list.error}
      empty={
        list.data && !rows.length ? (
          <Empty icon="zap" title={all.length ? "None here" : "Nothing sent yet"}>{all.length ? "Try another tab or search." : "Actions queued in a world show here once its run merges."}</Empty>
        ) : null
      }
      foot={<><span>{num(rows.length)} {rows.length === 1 ? "action" : "actions"}{capped ? `, of the latest ${num(LIMIT)}` : ""}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span></>}
    >
      {rows.map((a) => (
        <Item
          key={a.id}
          on={open === a.id}
          picked={pick.has(a.id)}
          onPick={operate && a.status === "failed" ? () => pick.toggle(a.id) : undefined}
          pickLabel={`Select ${a.channel} action`}
          onOpen={() => go(a.id)}
          title={<span className="ellipsis"><span className="mono ag-chan">{a.channel}</span> {a.summary ?? ""}</span>}
          meta={
            <>
              <Pill tone={TONE[a.status] ?? ""}>{a.status}</Pill>
              <span className="muted num">{a.attempts} {a.attempts === 1 ? "try" : "tries"}</span>
              {a.error && <span className="bad ellipsis" title={a.error}>{a.error}</span>}
            </>
          }
          aside={<span className="muted num" title={when(a.updated_at)}>{ago(a.updated_at)}</span>}
        />
      ))}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Actions">
        <Kpi label="Queued, 14 days" value={list.data ? <Num n={days.reduce((x, y) => x + y, 0)} /> : "—"} sub={list.data ? `${num(days[days.length - 1])} today` : "…"} spark={<Spark values={days} />} />
        <Kpi label="Sent" value={list.data ? <Num n={n("done")} /> : "—"} sub={finished ? `${pct((n("done") / finished) * 100)} of ${num(finished)} finished` : "none finished"} spark={<Spark values={sentDays} color="var(--success)" />} />
        <Kpi label="Failed" tone={n("failed") ? "bad" : undefined} value={list.data ? <Num n={n("failed")} /> : "—"} sub={failedByChannel.length ? `most on ${failedByChannel[0][0]}` : "none"} />
        <Kpi label="Waiting" value={list.data ? <Num n={n("pending") + n("running")} /> : "—"} sub={`${num(n("running"))} sending now`} />
        <Kpi label="Tries" value={list.data ? <Num n={tries} /> : "—"} sub={list.data ? `${num(retried)} needed more than one` : "…"} />
      </Kpis>
      <div className="apv-sum-grid">
        <Card title="By status" count={list.data ? num(all.length) : undefined}>
          {list.data ? (
            <SegBar parts={STATUSES.filter((x) => n(x.id) > 0 || x.id === "done" || x.id === "failed").map((x) => ({ key: x.id, label: x.label, n: n(x.id), color: x.color }))} />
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
      </div>
      {failedByChannel.length > 0 && (
        <Card title="Failed by channel" count={num(n("failed"))} flush>
          <BarList labelWidth="13ch" rows={failedByChannel.slice(0, 6).map(([ch, k]) => ({ key: ch, label: <span className="mono">{ch}</span>, n: k, color: "var(--destructive)" }))} />
        </Card>
      )}
    </Summary>
  );

  const sel = all.find((a) => a.id === open) ?? null;
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title={sel?.channel ?? ""}
      head={sel && <><Pill tone={TONE[sel.status] ?? ""}>{sel.status}</Pill><Copy text={sel.id} label="action id" /></>}
      foot={
        sel && sel.status === "failed" && operate ? (
          <>
            <span className="sp" />
            <Btn disabled={busy === sel.id} onClick={() => void decide(sel, "dismiss")}>Dismiss</Btn>
            <Btn kind="primary" disabled={busy === sel.id} onClick={() => void decide(sel, "retry")}>Retry</Btn>
          </>
        ) : undefined
      }
      {...steps}
    >
      {sel && (
        <>
          {sel.error && <Callout tone="bad" title="Last try failed">{sel.error}</Callout>}
          {sel.summary && <p>{sel.summary}</p>}
          <Kv
            rows={[
              ["Run", sel.run ? <Link className="mono" href={`/agents/runs/?id=${sel.run}`}>{sel.run}</Link> : <span className="muted">none</span>],
              ["Tries", num(sel.attempts)],
              ...(sel.status === "pending" && sel.attempts > 0 ? [["Next try", <span key="n" title={when(sel.next_at)}>{ago(sel.next_at)}</span>] as [string, React.ReactNode]] : []),
              ["Queued", <span key="c" title={when(sel.created_at)}>{ago(sel.created_at)}</span>],
              ["Updated", <span key="u" title={when(sel.updated_at)}>{ago(sel.updated_at)}</span>],
            ]}
          />
        </>
      )}
    </Pane>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {sel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
    </Frame>
  );
}
