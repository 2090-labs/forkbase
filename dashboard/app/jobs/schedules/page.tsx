"use client";

import "../../ops.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { JobSheet } from "@/components/jobs";
import { Btn, Callout, Cli, Empty, Failed, Kv, Num, Pill, SearchField, Select, Sheet, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis } from "@/components/console";
import { countBy, CopyBtn, useNow } from "@/components/ops-kit";
import { api, Fn, Job, Schedule } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const EXAMPLES = [
  ["*/5 * * * *", "every 5 minutes"],
  ["0 * * * *", "every hour"],
  ["0 9 * * mon-fri", "09:00 UTC on weekdays"],
  ["@daily", "every day at 00:00 UTC"],
  ["@every 30m", "every 30 minutes"],
];

/** The words for a cron this page already knows (its examples); null for any other. */
const said = (cron: string) => EXAMPLES.find(([c]) => c === cron.trim())?.[1] ?? null;

type View = "all" | "active" | "paused";

export default function Schedules() {
  const list = useApi<{ schedules: Schedule[] }>("/jobs/v1/schedules", 10000);
  const [making, setMaking] = useState(false);
  const [job, setJob] = useState<string | null>(null);
  const [find, setFind] = useState("");
  const [view, setView] = useState<View>("all");
  const toast = useToast();
  const confirm = useConfirm();
  const now = useNow(15_000);
  const all = list.data?.schedules ?? [];
  const active = all.filter((s) => s.enabled);
  const paused = all.length - active.length;
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((s) => (view === "all" || (view === "active") === s.enabled) && (!f || s.function.toLowerCase().includes(f) || s.cron.includes(f) || s.id.includes(f)))
      .sort((a, b) => Number(b.enabled) - Number(a.enabled) || a.next_at - b.next_at);
  }, [all, find, view]);
  const upcoming = [...active].sort((a, b) => a.next_at - b.next_at);
  const next = upcoming[0];
  const lastRan = all.reduce<Schedule | null>((m, s) => (s.last_at && (!m || s.last_at > (m.last_at ?? 0)) ? s : m), null);
  const overdue = active.filter((s) => s.next_at < now - 60_000).length;
  const toggle = async (s: Schedule) => {
    try {
      await api(`/jobs/v1/schedules/${s.id}`, { method: "PATCH", body: { enabled: !s.enabled } });
      toast.ok(s.enabled ? "Paused" : "Resumed");
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const runNow = async (s: Schedule) => {
    try {
      const j = await api<Job>(`/jobs/v1/schedules/${s.id}/run`, { method: "POST" });
      toast.ok(`Started ${j.id}`);
      setJob(j.id);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (s: Schedule) => {
    if (!(await confirm({ title: "Delete this schedule?", body: <><code className="inline">{s.function}</code> stops running at <code className="inline">{s.cron}</code>.</>, ok: "Delete", danger: true }))) return;
    try {
      await api(`/jobs/v1/schedules/${s.id}`, { method: "DELETE" });
      toast.ok("Schedule deleted");
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const [q, setQ] = useQuery();
  const wide = useWide();
  const open = q.get("id");
  const sel = all.find((x) => x.id === open) ?? null;
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => shown.map((x) => x.id), [shown]), open, go);
  const head = (
    <>
      <ConsoleHead
        title="Schedules"
        info="Each time comes due once, however many servers share the database. A time missed while every server was down runs once when one is back."
        facts={
          list.data && (
            <>
              <Fact label="Active">{num(active.length)}</Fact>
              {paused > 0 && <Fact label="Paused" tone="warn">{num(paused)}</Fact>}
              {next && <Fact label="Next due">{ago(next.next_at)}</Fact>}
              {overdue > 0 && <Fact label="Overdue" tone="bad">{num(overdue)}</Fact>}
              <Fact label="Cron">UTC</Fact>
            </>
          )
        }
      >
        <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New schedule</Btn>
      </ConsoleHead>
      <Failed error={list.error} what="schedules" />
    </>
  );
  const queue = (
    <Queue
      label="Schedules"
      head={
        <>
          <div className="rn-tabs">
            <Tabs small label="State" value={view} onChange={setView} tabs={[
              { id: "all", label: "All", n: list.data ? num(all.length) : null },
              { id: "active", label: "Active", n: list.data ? num(active.length) : null },
              { id: "paused", label: "Paused", n: list.data ? num(paused) : null },
            ]} />
          </div>
          <QueueTools>
            <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search by function or cron" label="Search schedules" /></span>
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void list.reload()} />
          </QueueTools>
        </>
      }
      loading={!list.data && !list.error}
      empty={
        list.data && !all.length ? (
          <Empty icon="clock" title="No schedules yet">Run a function every few minutes, hourly, or at 09:00 on weekdays.</Empty>
        ) : list.data && !shown.length ? (
          <Empty icon="search" title="No schedules match">Change the state or the search.</Empty>
        ) : null
      }
      foot={<><span>{num(shown.length)} {shown.length === 1 ? "schedule" : "schedules"}, soonest first</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move</span></>}
    >
      {shown.map((x) => (
        <Item
          key={x.id}
          on={open === x.id}
          onOpen={() => go(x.id)}
          title={<span className="mono">{x.function}</span>}
          meta={
            <>
              <span className="mono">{x.cron}</span>
              {said(x.cron) && <span>{said(x.cron)}</span>}
              {!x.enabled && <Pill>paused</Pill>}
            </>
          }
          aside={
            x.enabled ? (
              <span className={`num ${x.next_at < now - 60_000 ? "op-bad" : "muted"}`} title={when(x.next_at)}>{ago(x.next_at)}</span>
            ) : (
              <span className="num muted">{x.last_at ? `ran ${ago(x.last_at)}` : "never ran"}</span>
            )
          }
        />
      ))}
    </Queue>
  );
  const summary = (
    <Summary>
      <Kpis label="Schedules">
        <Kpi label="Schedules" value={list.data ? <Num n={all.length} /> : "—"} sub={list.data ? `${num(new Set(all.map((x) => x.function)).size)} functions` : "…"} />
        <Kpi label="Active" value={list.data ? <Num n={active.length} /> : "—"} sub={list.data ? `${num(paused)} paused` : "…"} />
        <Kpi label="Next due" value={next ? ago(next.next_at) : "—"} sub={next ? <span className="mono">{next.function}</span> : list.data ? "nothing active" : "…"} />
        <Kpi label="Last ran" value={lastRan?.last_at ? ago(lastRan.last_at) : "—"} sub={lastRan ? <span className="mono">{lastRan.function}</span> : list.data ? "none has run yet" : "…"} href="/jobs/" />
      </Kpis>
      <div className="apv-sum-grid">
        <Card title="Coming up" count={upcoming.length ? num(upcoming.length) : undefined} flush>
          {upcoming.length ? (
            <ol className="op-upcoming">
              {upcoming.slice(0, 7).map((x) => (
                <li key={x.id}>
                  <span className="op-up-t num" title={when(x.next_at)}>{new Date(x.next_at).toLocaleTimeString("en-US", { hour: "2-digit", minute: "2-digit", hour12: false })}</span>
                  <span className="mono ellipsis">{x.function}</span>
                  <span className={`num ${x.next_at < now - 60_000 ? "op-bad" : "muted"}`}>{ago(x.next_at)}</span>
                </li>
              ))}
            </ol>
          ) : (
            <p className="op-none">{list.data ? "Nothing active is scheduled." : "Loading…"}</p>
          )}
        </Card>
        <Card title="By function" flush>
          {all.length ? (
            <BarList labelWidth="14ch" rows={countBy(all, (x) => x.function).slice(0, 7).map(([f, n]) => ({ key: f, label: <span className="mono">{f}</span>, n, href: `/jobs/?function=${encodeURIComponent(f)}` }))} />
          ) : (
            <p className="op-none">{list.data ? "No schedules yet." : "Loading…"}</p>
          )}
        </Card>
      </div>
    </Summary>
  );
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title={sel ? sel.function : "Schedule"}
      head={sel && <>{sel.enabled ? <Pill tone="ok-p">active</Pill> : <Pill>paused</Pill>}<CopyBtn text={sel.id} what={`schedule id ${sel.id}`} /></>}
      {...steps}
      foot={
        sel && (
          <>
            <Btn kind="danger" onClick={() => void remove(sel)}>Delete</Btn>
            <span className="sp" />
            <Btn onClick={() => void toggle(sel)}>{sel.enabled ? "Pause" : "Resume"}</Btn>
            <Btn kind="primary" icon="play" onClick={() => void runNow(sel)}>Run now</Btn>
          </>
        )
      }
    >
      {sel && <ScheduleView s={sel} now={now} onJob={setJob} />}
    </Pane>
  );
  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {sel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
      <NewSchedule open={making} onClose={() => setMaking(false)} onDone={() => { setMaking(false); void list.reload(); }} />
      <JobSheet id={job} onClose={() => setJob(null)} onChanged={() => void list.reload()} />
    </Frame>
  );
}

/** One schedule: when it runs, what it passes, and the jobs it started. */
function ScheduleView({ s, now, onJob }: { s: Schedule; now: number; onJob: (id: string) => void }) {
  const jobs = useApi<{ jobs: Job[] }>(`/jobs/v1/jobs?limit=50&function=${encodeURIComponent(s.function)}`, 5000);
  const mine = (jobs.data?.jobs ?? []).filter((j) => j.source.startsWith("schedule")).slice(0, 12);
  return (
    <>
      <Kv
        rows={[
          ["Function", <Link key="f" className="mono" href={`/jobs/functions/?name=${encodeURIComponent(s.function)}`}>{s.function}</Link>],
          ["When", <span key="w"><span className="mono">{s.cron}</span>{said(s.cron) && <span className="muted"> · {said(s.cron)}</span>} <span className="muted">UTC</span></span>],
          ["Next", s.enabled ? <span key="n" className={`num ${s.next_at < now - 60_000 ? "op-bad" : ""}`}>{when(s.next_at)} · {ago(s.next_at)}</span> : <span className="muted">paused</span>],
          ["Last", <span key="l" className="num">{s.last_at ? `${when(s.last_at)} · ${ago(s.last_at)}` : "never ran"}</span>],
          ["Id", <span key="i" className="mono">{s.id}</span>],
        ]}
      />
      <div className="stack">
        <span className="label">Payload</span>
        <pre className="code" tabIndex={0}>{JSON.stringify(s.payload ?? null, null, 2)}</pre>
      </div>
      <div className="stack">
        <span className="label">Jobs it started</span>
        {mine.length ? (
          <div className="card">
            <table>
              <tbody className="runs">
                {mine.map((j) => (
                  <tr key={j.id} tabIndex={0} onClick={() => onJob(j.id)} onKeyDown={(e) => e.key === "Enter" && onJob(j.id)}>
                    <td className="mono">{j.id}</td>
                    <td><StatusPill status={j.status} /></td>
                    <td className="right num muted">{ago(j.created_at)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="muted">{jobs.data ? "None among its function's latest jobs." : "Loading…"}</p>
        )}
      </div>
      <Cli cmd={`POST /jobs/v1/schedules/${s.id}/run`} />
    </>
  );
}

function NewSchedule({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: () => void }) {
  const fns = useApi<{ functions: Fn[] }>(open ? "/jobs/v1/functions" : null);
  const [fn, setFn] = useState("");
  const [cron, setCron] = useState("*/5 * * * *");
  const [payload, setPayload] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const submit = async () => {
    setErr(null);
    let p: any = null;
    try {
      p = payload.trim() ? JSON.parse(payload) : null;
    } catch {
      return setErr("The payload isn't JSON");
    }
    try {
      const s = await api<Schedule>("/jobs/v1/schedules", { method: "POST", body: { function: fn, cron, payload: p } });
      toast.ok(`Scheduled: next ${ago(s.next_at)}`);
      onDone();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  const list = fns.data?.functions ?? [];
  return (
    <Sheet
      open={open}
      onClose={onClose}
      title="New schedule"
      foot={
        <>
          <Cli cmd="POST /jobs/v1/schedules" />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={!fn || !cron} onClick={() => void submit()}>Add schedule</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't add the schedule">{err}</Callout>}
      {fns.data && !list.length && <Callout tone="info" title="Deploy a function first">A schedule starts jobs of a function.</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Function</span>
          <Select mono required autoFocus name="function" value={fn} onChange={setFn} options={list.map((f) => ({ value: f.name, label: f.name }))} />
        </label>
        <label className="fl">
          <span>When (cron, UTC)</span>
          <input className="in mono" value={cron} onChange={(e) => setCron(e.target.value)} required />
          <small>minute hour day-of-month month day-of-week</small>
        </label>
        <div className="gap2">
          {EXAMPLES.map(([c, what]) => <Btn key={c} small kind={c === cron ? "primary" : "default"} title={what} onClick={() => setCron(c)}>{c}</Btn>)}
        </div>
        <label className="fl">
          <span>Payload (JSON, optional)</span>
          <textarea className="in" value={payload} onChange={(e) => setPayload(e.target.value)} placeholder='{"report": "daily"}' spellCheck={false} />
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
