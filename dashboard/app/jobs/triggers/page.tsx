"use client";

import { useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, PageHead, Pill, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { api, Fn, Table, Trigger } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago } from "@/lib/format";

const EVENTS = ["run.held", "run.merged", "run.rejected", "run.undone", "job.failed", "job.succeeded", "effect.*"];

export default function Triggers() {
  const list = useApi<{ triggers: Trigger[] }>("/jobs/v1/triggers", 10000);
  const [making, setMaking] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const all = list.data?.triggers ?? [];
  const toggle = async (t: Trigger) => {
    try {
      await api(`/jobs/v1/triggers/${t.id}`, { method: "PATCH", body: { enabled: !t.enabled } });
      toast.ok(t.enabled ? "Paused" : "Resumed");
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (t: Trigger) => {
    if (!(await confirm({ title: "Delete this trigger?", body: <>No more jobs of <code className="inline">{t.function}</code> start on it.</>, ok: "Delete", danger: true }))) return;
    try {
      await api(`/jobs/v1/triggers/${t.id}`, { method: "DELETE" });
      toast.ok("Trigger deleted");
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />}>
      <PageHead title="Triggers" sub="A job for each change to a table (the row is its payload, as Supabase's database webhooks send it), or for each of Chronobase's events: a run held, a merge, a job that failed.">
        <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New trigger</Btn>
      </PageHead>
      <Failed error={list.error} what="triggers" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Triggers">
          <table>
            <thead>
              <tr><th>Function</th><th>On</th><th>Created</th><th className="right"><span className="sr">Actions</span></th></tr>
            </thead>
            {!list.data ? (
              <LoadingRows cols={4} rows={2} />
            ) : (
              <tbody>
                {all.map((t) => (
                  <tr key={t.id}>
                    <td>
                      <div className="t mono">{t.function} {!t.enabled && <Pill>paused</Pill>}</div>
                      <div className="sub"><span className="mono">{t.id}</span></div>
                    </td>
                    <td>
                      {t.kind === "table" ? (
                        <span className="gap2"><Pill>table</Pill><span className="mono">{t.table}</span><span className="muted">{t.ops?.join(", ")}</span></span>
                      ) : (
                        <span className="gap2"><Pill tone="info-p">event</Pill><span className="mono">{t.event}</span></span>
                      )}
                    </td>
                    <td className="num muted">{ago(t.created_at)}</td>
                    <td className="right">
                      <div className="gap2" style={{ justifyContent: "flex-end" }}>
                        <Btn small onClick={() => void toggle(t)}>{t.enabled ? "Pause" : "Resume"}</Btn>
                        <Btn small kind="danger" onClick={() => void remove(t)}>Delete</Btn>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {list.data && !all.length && <Empty icon="zap" title="No triggers yet">Start a job when an order is inserted, or when an agent's run is held for review.</Empty>}
        </div>
      </div>
      <NewTrigger open={making} onClose={() => setMaking(false)} onDone={() => { setMaking(false); void list.reload(); }} />
    </Frame>
  );
}

function NewTrigger({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: () => void }) {
  const { project } = useProject();
  const fns = useApi<{ functions: Fn[] }>(open ? "/jobs/v1/functions" : null);
  const tables = useApi<{ tables: Table[] }>(open ? "/platform/v1/tables" : null);
  const [kind, setKind] = useState<"table" | "event">("table");
  const [fn, setFn] = useState("");
  const [table, setTable] = useState("");
  const [ops, setOps] = useState<string[]>(["insert", "update", "delete"]);
  const [event, setEvent] = useState("run.held");
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const submit = async () => {
    setErr(null);
    try {
      await api("/jobs/v1/triggers", { method: "POST", body: kind === "table" ? { function: fn, table, ops } : { function: fn, event } });
      toast.ok("Trigger added");
      onDone();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  const flip = (o: string) => setOps(ops.includes(o) ? ops.filter((x) => x !== o) : [...ops, o]);
  const tlist = (tables.data?.tables ?? []).filter((t) => !t.view);
  return (
    <Sheet
      open={open}
      onClose={onClose}
      title="New trigger"
      foot={
        <>
          <Cli cmd="POST /jobs/v1/triggers" />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={!fn || (kind === "table" ? !table || !ops.length : !event)} onClick={() => void submit()}>Add trigger</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't add the trigger">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <Tabs small label="On" value={kind} onChange={setKind} tabs={[{ id: "table", label: "A table's changes" }, { id: "event", label: "An event" }]} />
        <label className="fl">
          <span>Function</span>
          <select className="in mono" value={fn} onChange={(e) => setFn(e.target.value)} required>
            <option value="">Choose one</option>
            {(fns.data?.functions ?? []).map((f) => <option key={f.id} value={f.name}>{f.name}</option>)}
          </select>
        </label>
        {kind === "table" ? (
          <>
            <label className="fl">
              <span>Table</span>
              <select className="in mono" value={table} onChange={(e) => setTable(e.target.value)} required>
                <option value="">Choose one</option>
                {tlist.map((t) => <option key={`${t.schema}.${t.name}`} value={`${t.schema}.${t.name}`}>{t.schema}.{t.name}</option>)}
              </select>
              <small>The table sends its changes from now on (realtime&apos;s trigger is added to it).</small>
            </label>
            <fieldset className="fl" style={{ border: 0, padding: 0, margin: 0 }}>
              <span>Changes</span>
              <div className="gap2">
                {["insert", "update", "delete"].map((o) => (
                  <label key={o} className="check"><input type="checkbox" checked={ops.includes(o)} onChange={() => flip(o)} /> {o}</label>
                ))}
              </div>
            </fieldset>
          </>
        ) : !project.agents ? (
          <Callout tone="info" title="Agents are off">Events come from agents, which need the chronos engine on this server.</Callout>
        ) : (
          <label className="fl">
            <span>Event</span>
            <input className="in mono" list="cb-events" value={event} onChange={(e) => setEvent(e.target.value)} required />
            <datalist id="cb-events">{EVENTS.map((e) => <option key={e} value={e} />)}</datalist>
            <small>A type, a prefix such as <code className="inline">effect.*</code>, or <code className="inline">*</code>. Jobs started by job events stop three deep.</small>
          </label>
        )}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
