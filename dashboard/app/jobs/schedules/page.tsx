"use client";

import { useState } from "react";
import { Frame } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { JobSheet } from "@/components/jobs";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, PageHead, Pill, Sheet, useConfirm, useToast } from "@/components/ui";
import { api, Fn, Job, Schedule } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

const EXAMPLES = [
  ["*/5 * * * *", "every 5 minutes"],
  ["0 * * * *", "every hour"],
  ["0 9 * * mon-fri", "09:00 UTC on weekdays"],
  ["@daily", "every day at 00:00 UTC"],
  ["@every 30m", "every 30 minutes"],
];

export default function Schedules() {
  const list = useApi<{ schedules: Schedule[] }>("/jobs/v1/schedules", 10000);
  const [making, setMaking] = useState(false);
  const [job, setJob] = useState<string | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const all = list.data?.schedules ?? [];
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
  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />}>
      <PageHead title="Schedules" sub="Cron, in UTC. Each time comes due once, however many Chronobase servers share the database; a time missed while every server was down runs once when one is back.">
        <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New schedule</Btn>
      </PageHead>
      <Failed error={list.error} what="schedules" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Schedules">
          <table>
            <thead>
              <tr><th>Function</th><th>When</th><th>Next</th><th>Last</th><th className="right"><span className="sr">Actions</span></th></tr>
            </thead>
            {!list.data ? (
              <LoadingRows cols={5} rows={2} />
            ) : (
              <tbody>
                {all.map((s) => (
                  <tr key={s.id}>
                    <td>
                      <div className="t mono">{s.function}</div>
                      <div className="sub"><span className="mono">{s.id}</span>{s.payload !== null && <> · <span className="mono">{JSON.stringify(s.payload).slice(0, 60)}</span></>}</div>
                    </td>
                    <td className="mono">{s.cron}</td>
                    <td className="num">{s.enabled ? <span title={when(s.next_at)}>{ago(s.next_at)}</span> : <Pill>paused</Pill>}</td>
                    <td className="num muted">{ago(s.last_at)}</td>
                    <td className="right">
                      <div className="gap2" style={{ justifyContent: "flex-end" }}>
                        <Btn small icon="play" onClick={() => void runNow(s)}>Run now</Btn>
                        <Btn small onClick={() => void toggle(s)}>{s.enabled ? "Pause" : "Resume"}</Btn>
                        <Btn small kind="danger" onClick={() => void remove(s)}>Delete</Btn>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {list.data && !all.length && <Empty icon="clock" title="No schedules yet">Run a function every few minutes, hourly, or at 09:00 on weekdays.</Empty>}
        </div>
      </div>
      <NewSchedule open={making} onClose={() => setMaking(false)} onDone={() => { setMaking(false); void list.reload(); }} />
      <JobSheet id={job} onClose={() => setJob(null)} onChanged={() => void list.reload()} />
    </Frame>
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
          <select className="in mono" value={fn} onChange={(e) => setFn(e.target.value)} required data-autofocus>
            <option value="">Choose one</option>
            {list.map((f) => <option key={f.id} value={f.name}>{f.name}</option>)}
          </select>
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
