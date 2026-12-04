"use client";

import "../../ops.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Pill, SearchField, Sheet, Tabs, useConfirm, useToast, Select, Check } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact } from "@/components/console";
import { countBy, CopyBtn } from "@/components/ops-kit";
import { api, Fn, Table, Trigger } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num } from "@/lib/format";

const EVENTS = ["run.held", "run.merged", "run.rejected", "run.undone", "job.failed", "job.succeeded", "effect.*"];

const OPS = ["insert", "update", "delete"] as const;
type View = "all" | "table" | "event";

export default function Triggers() {
  const list = useApi<{ triggers: Trigger[] }>("/jobs/v1/triggers", 10000);
  const [making, setMaking] = useState(false);
  const [find, setFind] = useState("");
  const [view, setView] = useState<View>("all");
  const toast = useToast();
  const confirm = useConfirm();
  const all = list.data?.triggers ?? [];
  const nTable = all.filter((t) => t.kind === "table").length;
  const nEvent = all.length - nTable;
  const paused = all.filter((t) => !t.enabled).length;
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all.filter((t) => (view === "all" || t.kind === view) && (!f || `${t.function} ${t.table ?? ""} ${t.event ?? ""} ${t.id}`.toLowerCase().includes(f)));
  }, [all, find, view]);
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
      <ConsoleHead
        title="Triggers"
        facts={
          list.data && (
            <>
              <Fact label="On tables">{num(nTable)}</Fact>
              <Fact label="On events">{num(nEvent)}</Fact>
              {paused > 0 && <Fact label="Paused" tone="warn">{num(paused)}</Fact>}
              <span className="ov-meta" title="A table trigger's job gets the changed row as its payload, as Supabase's database webhooks send it.">A job for each change or event</span>
            </>
          )
        }
      >
        <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New trigger</Btn>
      </ConsoleHead>
      <Failed error={list.error} what="triggers" />

      <div className="ov-grid">
        <Matrix all={all} loaded={!!list.data} />
        <div className="op-side">
          <Card title="By function" flush>
            {all.length ? (
              <BarList labelWidth="14ch" rows={countBy(all, (t) => t.function).slice(0, 7).map(([f, n]) => ({ key: f, label: <span className="mono">{f}</span>, n, href: `/jobs/?function=${encodeURIComponent(f)}` }))} />
            ) : (
              <p className="op-none">{list.data ? "No triggers yet." : "Loading…"}</p>
            )}
          </Card>
          <Card title="Events" flush>
            {nEvent ? (
              <BarList labelWidth="14ch" rows={countBy(all.filter((t) => t.kind === "event"), (t) => t.event).slice(0, 7).map(([e, n]) => ({ key: e, label: <span className="mono">{e}</span>, n, color: "var(--info)" }))} />
            ) : (
              <p className="op-none">{list.data ? "No event triggers." : "Loading…"}</p>
            )}
          </Card>
        </div>
      </div>

      <section className="card ov-card op-list" aria-labelledby="tr-list-h">
        <div className="ov-card-h">
          <h2 id="tr-list-h">All triggers</h2>
          <span className="ov-n num">{num(shown.length)}</span>
          <span className="sp" />
          <SearchField value={find} onChange={setFind} placeholder="Search by function, table or event" label="Search triggers" />
        </div>
        <div className="op-tabs">
          <Tabs small label="Kind" value={view} onChange={setView} tabs={[
            { id: "all", label: "All", n: list.data ? num(all.length) : null },
            { id: "table", label: "Tables", n: list.data ? num(nTable) : null },
            { id: "event", label: "Events", n: list.data ? num(nEvent) : null },
          ]} />
        </div>
        <div className="scroll" tabIndex={0} role="region" aria-label="Triggers">
          <table className="ov-table op-table">
            <thead>
              <tr><th>Function</th><th>On</th><th className="right">Created</th><th className="right"><span className="sr">Actions</span></th></tr>
            </thead>
            {!list.data ? (
              <LoadingRows cols={4} rows={2} />
            ) : (
              <tbody>
                {shown.map((t) => (
                  <tr key={t.id}>
                    <td>
                      <div className="t mono"><Link href={`/jobs/functions/?name=${encodeURIComponent(t.function)}`}>{t.function}</Link> {!t.enabled && <Pill>paused</Pill>}</div>
                      <div className="sub op-sub"><span className="mono">{t.id}</span><CopyBtn text={t.id} what={`trigger id ${t.id}`} /></div>
                    </td>
                    <td>
                      {t.kind === "table" ? (
                        <span className="gap2"><Pill>table</Pill><span className="mono">{t.table}</span><span className="muted">{t.ops?.join(", ")}</span></span>
                      ) : (
                        <span className="gap2"><Pill tone="info-p">event</Pill><span className="mono">{t.event}</span></span>
                      )}
                    </td>
                    <td className="right num muted">{ago(t.created_at)}</td>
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
          {list.data && !all.length && <Empty icon="zap" title="No triggers yet">Start a job when an order is inserted, or when an agent&apos;s run is held for review.</Empty>}
          {list.data && !!all.length && !shown.length && <Empty icon="search" title="No triggers match">Change the kind or the search.</Empty>}
        </div>
      </section>
      <NewTrigger open={making} onClose={() => setMaking(false)} onDone={() => { setMaking(false); void list.reload(); }} />
    </Frame>
  );
}

/** Tables down, changes across: which functions start on each. */
function Matrix({ all, loaded }: { all: Trigger[]; loaded: boolean }) {
  const tables = [...new Set(all.filter((t) => t.kind === "table" && t.table).map((t) => t.table as string))].sort();
  const cell = (table: string, op: string) => all.filter((t) => t.kind === "table" && t.table === table && (t.ops ?? []).includes(op));
  return (
    <Card title="Tables and changes" count={tables.length ? num(tables.length) : undefined} flush>
      {tables.length ? (
        <div className="scroll" tabIndex={0} role="region" aria-label="Table triggers by change">
          <table className="op-matrix">
            <thead>
              <tr><th>Table</th>{OPS.map((o) => <th key={o}>{o}</th>)}</tr>
            </thead>
            <tbody>
              {tables.map((tb) => (
                <tr key={tb}>
                  <th scope="row" className="mono">{tb}</th>
                  {OPS.map((o) => {
                    const ts = cell(tb, o);
                    return (
                      <td key={o}>
                        {ts.length ? (
                          <span className="op-cell">
                            {ts.map((t) => (
                              <Link key={t.id} href={`/jobs/functions/?name=${encodeURIComponent(t.function)}`} className={`mono op-fn ${t.enabled ? "" : "off"}`} title={t.enabled ? t.function : `${t.function} (paused)`}>{t.function}</Link>
                            ))}
                          </span>
                        ) : (
                          <span className="op-dash" aria-label="none">·</span>
                        )}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <p className="op-none">{loaded ? "No table triggers. Add one to start a job on each insert, update or delete." : "Loading…"}</p>
      )}
    </Card>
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
          <Select mono required name="function" value={fn} onChange={setFn} options={(fns.data?.functions ?? []).map((f) => ({ value: f.name, label: f.name }))} />
        </label>
        {kind === "table" ? (
          <>
            <label className="fl">
              <span>Table</span>
              <Select mono required name="table" value={table} onChange={setTable} options={tlist.map((t) => ({ value: `${t.schema}.${t.name}`, label: `${t.schema}.${t.name}` }))} />
              <small>The table sends its changes from now on (realtime&apos;s trigger is added to it).</small>
            </label>
            <fieldset className="fl" style={{ border: 0, padding: 0, margin: 0 }}>
              <span>Changes</span>
              <div className="gap2">
                {["insert", "update", "delete"].map((o) => (
                  <Check key={o} checked={ops.includes(o)} onChange={() => flip(o)}>{o}</Check>
                ))}
              </div>
            </fieldset>
          </>
        ) : !project.agents ? (
          <Callout tone="info" title="Agents are off">Events come from agents, which need the chronos engine on this server.</Callout>
        ) : (
          <label className="fl">
            <span>Event</span>
            <input className="in mono" list="fb-events" value={event} onChange={(e) => setEvent(e.target.value)} required />
            <datalist id="fb-events">{EVENTS.map((e) => <option key={e} value={e} />)}</datalist>
            <small>A type, a prefix such as <code className="inline">effect.*</code>, or <code className="inline">*</code>. Jobs started by job events stop three deep.</small>
          </label>
        )}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
