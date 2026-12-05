"use client";

import "../../ops.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { RowsView, useAgents } from "@/components/run";
import { JobSheet } from "@/components/jobs";
import { Btn, Callout, Cli, Empty, Failed, Icon, Kv, Menu, Num, Pill, SearchField, Select, Sheet, StatusPill, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, Health, KeyList, Kpi, Kpis, pct } from "@/components/console";
import { took } from "@/components/jobs";
import { api, Fn, Job, Runtimes } from "@/lib/api";
import { useApi, useKey, useQuery, useStored } from "@/lib/hooks";
import { ago, num } from "@/lib/format";

const TEMPLATES: Record<"node" | "python", { entry: string; code: string }> = {
  node: {
    entry: "index.ts",
    code: `import { step } from "@chronosdb/forkbase";

// A job's payload, and its context: ctx.job, ctx.run (its world, for an agent's function), ctx.sql, ctx.sleep.
export default async function (payload: { name?: string }, ctx: any) {
  // a step that finished is not run again when the job is tried again
  const greeting = await step("greet", () => \`hello \${payload?.name ?? "world"}\`);
  console.log(greeting, "on attempt", ctx.job.attempt);
  return { greeting };
}
`,
  },
  python: {
    entry: "main.py",
    code: `import forkbase

# A job's payload, and its context: ctx.job, ctx.run (its world, for an agent's function), forkbase.sql, forkbase.sleep.
def main(payload, ctx):
    # a step that finished is not run again when the job is tried again
    greeting = forkbase.step("greet", lambda: f"hello {(payload or {}).get('name', 'world')}")
    print(greeting, "on attempt", ctx.job["attempt"])
    return {"greeting": greeting}
`,
  },
};

type Sort = "name" | "jobs" | "failed" | "last" | "deployed";
const SORTS: { id: Sort; label: string }[] = [
  { id: "name", label: "Name" },
  { id: "jobs", label: "Jobs, 24 h" },
  { id: "failed", label: "Failed, 24 h" },
  { id: "last", label: "Last job" },
  { id: "deployed", label: "Deployed" },
];
type RtTab = "all" | Fn["runtime"];

/** A function's jobs in the last 24 hours, by status, as the server counts them. */
const day = (f: Fn) => {
  const c = f.last_24h ?? {};
  const all = Object.values(c).reduce((a, b) => a + b, 0);
  return { all, ok: c.succeeded ?? 0, failed: c.failed ?? 0, other: all - (c.succeeded ?? 0) - (c.failed ?? 0) };
};

export default function Functions() {
  const fns = useApi<{ functions: Fn[] }>("/jobs/v1/functions", 10000);
  const rt = useApi<Runtimes>("/jobs/v1/runtimes");
  const { project, reload: reloadProject } = useProject();
  const [q, setQ] = useQuery();
  const [find, setFind] = useState("");
  const [rtab, setRtab] = useState<RtTab>("all");
  const [sort, setSort] = useStored<Sort>("fb.functions.sort", "name");
  const list = fns.data?.functions ?? [];
  const open = q.get("name");
  const making = q.get("new") === "1";
  const changed = () => {
    void fns.reload();
    void reloadProject();
  };
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    const xs = list.filter((x) => (rtab === "all" || x.runtime === rtab) && (!f || x.name.toLowerCase().includes(f) || x.entry.toLowerCase().includes(f) || (x.agent ?? "").toLowerCase().includes(f)));
    const by: Record<Sort, (a: Fn, b: Fn) => number> = {
      name: (a, b) => a.name.localeCompare(b.name),
      jobs: (a, b) => day(b).all - day(a).all,
      failed: (a, b) => day(b).failed - day(a).failed,
      last: (a, b) => (b.last_job_at ?? 0) - (a.last_job_at ?? 0),
      deployed: (a, b) => b.updated_at - a.updated_at,
    };
    return [...xs].sort((a, b) => by[sort](a, b) || a.name.localeCompare(b.name));
  }, [list, find, rtab, sort]);
  const tot = list.reduce((a, f) => { const d = day(f); return { all: a.all + d.all, ok: a.ok + d.ok, failed: a.failed + d.failed }; }, { all: 0, ok: 0, failed: 0 });
  const done = tot.ok + tot.failed;
  const disabled = list.filter((f) => f.disabled).length;
  const withWorld = list.filter((f) => f.agent).length;
  const rtCount = (r: RtTab) => (r === "all" ? list.length : list.filter((f) => f.runtime === r).length);
  const rtabs: { id: RtTab; label: string; n: number | null }[] = [
    { id: "all", label: "All", n: fns.data ? rtCount("all") : null },
    { id: "node", label: "Node.js", n: fns.data ? rtCount("node") : null },
    { id: "python", label: "Python", n: fns.data ? rtCount("python") : null },
    ...(list.some((f) => f.runtime === "agent") ? [{ id: "agent" as const, label: "Declared agents", n: rtCount("agent") }] : []),
  ];
  const wide = useWide();
  const go = (n: string) => setQ({ name: n }, false);
  const steps = useSteps(useMemo(() => shown.map((f) => f.name), [shown]), open, go);
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(".apv-find input");
    if (el) {
      e.preventDefault();
      el.focus();
    }
  });
  const head = (
    <>
      <ConsoleHead
        title="Functions"
        facts={
          <>
            <Health ok={rt.data ? rt.data.worker : null} label="Worker" detail={rt.data ? (rt.data.worker ? `${rt.data.workers} at once` : "off here") : undefined} />
            {rt.data && <Health ok={rt.data.node ? true : null} label="Node.js" detail={rt.data.node?.version ?? "not installed"} />}
            {rt.data && <Health ok={rt.data.python ? true : null} label="Python" detail={rt.data.python?.version ?? "not installed"} />}
            {fns.data && <Fact label="Deployed">{num(list.length)}</Fact>}
            {fns.data && disabled > 0 && <Fact label="Disabled" tone="warn">{num(disabled)}</Fact>}
            {fns.data && <Fact label="Jobs, 24 h">{num(tot.all)}</Fact>}
            {fns.data && tot.failed > 0 && <Fact label="Failed, 24 h" tone="bad">{num(tot.failed)}</Fact>}
          </>
        }
      >
        <Btn kind="primary" icon="plus" onClick={() => setQ({ new: "1" })}>Deploy a function</Btn>
      </ConsoleHead>
      <Failed error={fns.error} what="functions" />
    </>
  );
  const sortLabel = SORTS.find((x) => x.id === sort)?.label ?? "Name";
  const queue = (
    <Queue
      label="Functions"
      head={
        <>
          <div className="rn-tabs"><Tabs small label="Runtime" value={rtab} onChange={setRtab} tabs={rtabs} /></div>
          <QueueTools>
            <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search functions" label="Search functions" /></span>
            <Menu
              label="Sort functions"
              trigger={<button type="button" className="btn btn-sm" aria-label={`Sort: ${sortLabel}`}><Icon name="filter" /></button>}
              items={[{ group: "Sort" }, ...SORTS.map((x) => ({ label: x.label, icon: sort === x.id ? "check" : "blank", onSelect: () => setSort(x.id) }))]}
            />
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void fns.reload()} />
          </QueueTools>
        </>
      }
      loading={!fns.data && !fns.error}
      empty={
        fns.data && !list.length ? (
          <Empty icon="code" title="No functions yet">Deploy one here, or from a terminal: <code className="inline">forkbase deploy ./worker.ts</code></Empty>
        ) : fns.data && !shown.length ? (
          <Empty icon="search" title="No functions match">Change the runtime or the search.</Empty>
        ) : null
      }
      foot={
        <>
          <span>{num(shown.length)} {shown.length === 1 ? "function" : "functions"}, by {sortLabel.toLowerCase()}</span>
          <span className="sp" />
          <span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span>
        </>
      }
    >
      {shown.map((f) => {
        const d = day(f);
        return (
          <Item
            key={f.id}
            on={open === f.name}
            onOpen={() => go(f.name)}
            title={<span className="mono">{f.name}</span>}
            meta={
              <>
                <Pill>{runtimeLabel(f.runtime)}</Pill>
                <span className="mono">v{f.version}</span>
                {f.disabled && <Pill tone="held">disabled</Pill>}
                {f.agent && <span className="ag-tag">world of {f.agent}</span>}
                {f.http && <Pill>http {f.http}</Pill>}
                <span className="op-day" title={`${d.ok} succeeded, ${d.failed} failed, ${d.other} queued, running or canceled in 24 h`}>
                  <span className="seg op-day-bar" aria-hidden="true">
                    {d.all ? (
                      <>
                        {d.ok > 0 && <span style={{ flexGrow: d.ok, background: "var(--success)" }} />}
                        {d.failed > 0 && <span style={{ flexGrow: d.failed, background: "var(--destructive)" }} />}
                        {d.other > 0 && <span style={{ flexGrow: d.other, background: "var(--fg-muted)" }} />}
                      </>
                    ) : <span className="seg-empty" />}
                  </span>
                  <span className="num">{num(d.ok)} ok</span>
                  {d.failed > 0 && <span className="num op-bad">{num(d.failed)} failed</span>}
                </span>
              </>
            }
            aside={<span className="num muted" title="Last job">{f.last_job_at ? ago(f.last_job_at).replace(" ago", "") : "no jobs"}</span>}
          />
        );
      })}
    </Queue>
  );
  const summary = (
    <Summary>
      {rt.data && (!rt.data.node || !rt.data.python || !rt.data.worker) && (
        <Callout tone="info" title={!rt.data.worker ? "This server doesn't run jobs (jobs.enabled is off)" : `${!rt.data.node ? "Node.js" : "Python"} isn't installed on this server`}>
          {!rt.data.worker ? "Functions deploy and jobs queue here; another Forkbase on this database runs them." : `Its functions deploy, and their jobs wait for a server that has it. Set ${!rt.data.node ? "jobs.node_bin" : "jobs.python_bin"} if it is installed somewhere else.`}
        </Callout>
      )}
      <Kpis label="Functions">
        <Kpi label="Functions" value={fns.data ? <Num n={list.length} /> : "—"} sub={fns.data ? `${num(list.length - disabled)} enabled` : "…"} />
        <Kpi label="Jobs, 24 h" value={fns.data ? <Num n={tot.all} /> : "—"} sub={fns.data ? `${num(tot.all - done)} not finished` : "…"} href="/jobs/" />
        <Kpi label="Success rate, 24 h" value={fns.data ? pct(done ? (tot.ok / done) * 100 : null) : "—"} sub={`${num(tot.ok)} of ${num(done)} finished`} href="/jobs/?status=succeeded" />
        <Kpi label="Failed, 24 h" tone={tot.failed ? "bad" : undefined} value={fns.data ? <Num n={tot.failed} /> : "—"} sub={tot.failed ? `in ${num(list.filter((f) => day(f).failed).length)} functions` : "none"} href="/jobs/?status=failed" />
        {project.agents && <Kpi label="With a world" value={fns.data ? <Num n={withWorld} /> : "—"} sub="each job forks the data" />}
      </Kpis>
      <div className="apv-sum-grid">
        <Card title="Jobs in 24 h" count={num(tot.all)} flush>
          {tot.all ? (
            <BarList
              labelWidth="14ch"
              rows={[...list].filter((f) => day(f).all).sort((a, b) => day(b).all - day(a).all).slice(0, 7).map((f) => ({ key: f.id, label: <span className="mono">{f.name}</span>, n: day(f).all, color: day(f).failed ? "var(--destructive)" : "var(--violet)", href: `/jobs/?function=${encodeURIComponent(f.name)}` }))}
            />
          ) : (
            <p className="op-none">{fns.data ? "No jobs in the last 24 hours." : "Loading…"}</p>
          )}
        </Card>
        <Card title="Runtimes" flush>
          <KeyList
            rows={[
              { k: "Node.js", v: rt.data ? rt.data.node ? `${rt.data.node.version} · ${rt.data.node.bin}` : "not installed" : "…" },
              { k: "Python", v: rt.data ? rt.data.python ? `${rt.data.python.version} · ${rt.data.python.bin}` : "not installed" : "…" },
              { k: "Worker", v: rt.data ? (rt.data.worker ? `${rt.data.workers} jobs at once` : "off on this server") : "…", plain: true },
            ]}
          />
        </Card>
      </div>
    </Summary>
  );
  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {open ? <FunctionSheet inline name={open} onClose={() => setQ({ name: null }, false)} onChanged={changed} {...steps} /> : summary}
      </Inbox>
      {!wide && <FunctionSheet name={open} onClose={() => setQ({ name: null })} onChanged={changed} {...steps} />}
      <Deploy open={making} onClose={() => setQ({ new: null })} onDone={(name) => { changed(); setQ({ new: null, name }); }} runtimes={rt.data} />
    </Frame>
  );
}

function Deploy({ open, onClose, onDone, runtimes, from }: { open: boolean; onClose: () => void; onDone: (name: string) => void; runtimes?: Runtimes; from?: Fn }) {
  const agents = useAgents();
  const { project } = useProject();
  const [runtime, setRuntime] = useState<"node" | "python">("node");
  const [name, setName] = useState("");
  const [entry, setEntry] = useState(TEMPLATES.node.entry);
  const [code, setCode] = useState(TEMPLATES.node.code);
  const [agent, setAgent] = useState("");
  const [timeout, setTimeoutS] = useState("300");
  const [memory, setMemory] = useState("512");
  const [attempts, setAttempts] = useState("3");
  const [http, setHttp] = useState<"" | "public" | "user">("");
  const [vars, setVars] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!open) return;
    setErr(null);
    if (from) {
      if (from.runtime !== "agent") setRuntime(from.runtime);
      setName(from.name);
      setEntry(from.entry);
      setCode(from.files?.[from.entry] ?? "");
      setAgent(from.agent ?? "");
      setTimeoutS(String(from.timeout_s));
      setMemory(String(from.memory_mb));
      setAttempts(String(from.max_attempts));
      setHttp(from.http ?? "");
      setVars("");
    }
  }, [open, from]);
  const pick = (r: "node" | "python") => {
    setRuntime(r);
    if (!from) {
      setEntry(TEMPLATES[r].entry);
      setCode(TEMPLATES[r].code);
    }
  };
  const close = () => {
    if (!from) {
      setName("");
      pick("node");
    }
    onClose();
  };
  const submit = async () => {
    setErr(null);
    const env: Record<string, string> = {};
    for (const line of vars.split("\n").map((l) => l.trim()).filter(Boolean)) {
      const i = line.indexOf("=");
      if (i < 1) return setErr(`Variables: NAME=value, one a line (${line})`);
      env[line.slice(0, i).trim()] = line.slice(i + 1);
    }
    const files = from?.files ? { ...from.files, [entry]: code } : { [entry]: code };
    setBusy(true);
    try {
      const f = await api<Fn>("/jobs/v1/functions", {
        method: "POST",
        body: { name, entry, files, agent: agent || "", timeout_s: Number(timeout), memory_mb: Number(memory), max_attempts: Number(attempts), http: http || "off", ...(Object.keys(env).length ? { env } : {}) },
      });
      onDone(f.name);
      if (!from) setName("");
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const missing = runtimes && !runtimes[runtime];
  return (
    <Sheet
      open={open}
      onClose={close}
      wide
      title={from ? `Deploy ${from.name} again` : "Deploy a function"}
      foot={
        <>
          <Cli cmd={`forkbase deploy ./${entry}${name ? ` --name ${name}` : ""}${agent ? ` --agent ${agent}` : ""}`} />
          <span className="sp" />
          <Btn onClick={close}>Cancel</Btn>
          <Btn kind="primary" disabled={busy || !name || !code.trim()} onClick={() => void submit()}>{busy ? "Deploying…" : from ? `Deploy version ${from.version + 1}` : "Deploy"}</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't deploy">{err}</Callout>}
      {missing && <Callout tone="info" title={`${runtime === "node" ? "Node.js" : "Python"} isn't installed on this server`}>It deploys; its jobs wait for a server that has it.</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        {!from && (
          <Tabs small label="Runtime" value={runtime} onChange={pick} tabs={[
            { id: "node", label: `TypeScript / JavaScript${runtimes?.node ? ` · Node ${runtimes.node.version}` : ""}` },
            { id: "python", label: `Python${runtimes?.python ? ` · ${runtimes.python.version}` : ""}` },
          ]} />
        )}
        <div className="cols2">
          <label className="fl">
            <span>Name</span>
            <input className="in mono" value={name} onChange={(e) => setName(e.target.value)} placeholder="send-digest" required disabled={!!from} pattern="[A-Za-z0-9_\-]{1,63}" data-autofocus />
            <small>Letters, digits, _ and -. Called at <code className="inline">/jobs/v1/functions/{name || ":name"}/invoke</code></small>
          </label>
          <label className="fl">
            <span>Entry file</span>
            <input className="in mono" value={entry} onChange={(e) => setEntry(e.target.value)} required />
            <small>{runtime === "node" ? "Its default export (or handler) gets (payload, ctx)." : "Its main (or handler) gets (payload, ctx)."}</small>
          </label>
        </div>
        <label className="fl">
          <span>Code</span>
          <textarea className="in" value={code} onChange={(e) => setCode(e.target.value)} spellCheck={false} style={{ minHeight: 300, whiteSpace: "pre", tabSize: 2 }} />
          {from?.files && Object.keys(from.files).length > 1 && <small>The other {Object.keys(from.files).length - 1} files of version {from.version} are kept as they are.</small>}
        </label>
        <div className="cols3">
          <label className="fl">
            <span>Time limit (s)</span>
            <input className="in mono" type="number" min={1} value={timeout} onChange={(e) => setTimeoutS(e.target.value)} />
          </label>
          <label className="fl">
            <span>Memory (MB)</span>
            <input className="in mono" type="number" min={64} value={memory} onChange={(e) => setMemory(e.target.value)} />
          </label>
          <label className="fl">
            <span>Attempts</span>
            <input className="in mono" type="number" min={1} max={100} value={attempts} onChange={(e) => setAttempts(e.target.value)} />
          </label>
        </div>
        <label className="fl">
          <span>Works in a world of</span>
          <Select
            mono
            value={agent}
            onChange={setAgent}
            disabled={!project.agents}
            options={[{ value: "", label: "no agent: no world" }, ...[...agents.values()].filter((a) => !a.disabled).map((a) => ({ value: a.name, label: a.name }))]}
          />
          <small>{project.agents ? "Each job of an agent's function gets a world of its own (DATABASE_URL, sql()); when it ends well its changes are proposed, merged by the agent's policy or held for you." : "Agents are off on this server."}</small>
        </label>
        <div className="fl">
          <span>Called over HTTP</span>
          <Select
            label="Called over HTTP"
            value={http}
            onChange={(v) => setHttp(v as "" | "public" | "user")}
            options={[
              { value: "", label: "off: the service key only" },
              { value: "public", label: "public: any API key" },
              { value: "user", label: "user: a signed-in person" },
            ]}
          />
          <small>{http ? <>Apps call it at <span className="mono">/functions/v1/{name || "<name>"}</span>, and it runs once per call.</> : "Apps can't call it; schedules, triggers and the service key still can."}</small>
        </div>
        <label className="fl">
          <span>Variables</span>
          <textarea className="in" value={vars} onChange={(e) => setVars(e.target.value)} placeholder={"OPENAI_API_KEY=sk-...\nSLACK_CHANNEL=#ops"} style={{ minHeight: 64 }} />
          <small>{from?.env.length ? <>Kept: {from.env.join(", ")}. Lines here add or replace; they are sealed and never shown again.</> : "NAME=value, one a line. Sealed, and never shown again."}</small>
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}

function FunctionSheet({ name, onClose, onChanged, inline = false, prev, next }: { name: string | null; onClose: () => void; onChanged: () => void; inline?: boolean; prev?: () => void; next?: () => void }) {
  const fn = useApi<Fn>(name ? `/jobs/v1/functions/${encodeURIComponent(name)}` : null);
  const jobs = useApi<{ jobs: Job[] }>(name ? `/jobs/v1/jobs?limit=10&function=${encodeURIComponent(name)}` : null, 3000);
  const rt = useApi<Runtimes>("/jobs/v1/runtimes");
  const [tab, setTab] = useState<"code" | "run" | "try" | "settings">("code");
  const [file, setFile] = useState<string | null>(null);
  const [payload, setPayload] = useState("{}");
  const [busy, setBusy] = useState(false);
  const [job, setJob] = useState<string | null>(null);
  const [redeploy, setRedeploy] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const f = fn.data;
  useEffect(() => {
    setFile(null);
    setTab("code");
  }, [name]);
  const invoke = async () => {
    if (!f) return;
    let body: any;
    try {
      body = JSON.parse(payload || "null");
    } catch {
      toast.bad("The payload isn't JSON");
      return;
    }
    setBusy(true);
    try {
      const j = await api<Job>(`/jobs/v1/functions/${f.name}/invoke`, { method: "POST", body: { payload: body } });
      toast.ok(`Started ${j.id}`);
      void jobs.reload();
      setJob(j.id);
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  const toggle = async () => {
    if (!f) return;
    try {
      await api(`/jobs/v1/functions/${f.name}`, { method: "PATCH", body: { disabled: !f.disabled } });
      toast.ok(f.disabled ? "Enabled" : "Disabled: its jobs wait");
      void fn.reload();
      onChanged();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async () => {
    if (!f) return;
    if (!(await confirm({ title: `Delete ${f.name}?`, body: "Its versions, schedules and triggers go; its queued jobs are canceled. Jobs that ran are kept.", ok: "Delete function", danger: true }))) return;
    try {
      await api(`/jobs/v1/functions/${f.name}`, { method: "DELETE" });
      toast.ok(`Deleted ${f.name}`);
      onChanged();
      onClose();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const files = f?.files ? Object.keys(f.files).sort() : [];
  const shown = file ?? f?.entry ?? null;
  return (
    <>
      <Pane
        open={!!name && (inline || !redeploy)}
        wide={inline}
        sheetWide
        prev={prev}
        next={next}
        onClose={onClose}
        title={f ? f.name : name ?? "Function"}
        head={f && <><Pill>{runtimeLabel(f.runtime)}</Pill><Pill>v{f.version}</Pill>{f.disabled && <Pill tone="held">disabled</Pill>}</>}
        foot={
          f && (
            <>
              <Cli cmd={`POST /jobs/v1/functions/${f.name}/invoke`} />
              <span className="sp" />
              <Btn kind="danger" onClick={() => void remove()}>Delete</Btn>
              <Btn onClick={() => void toggle()}>{f.disabled ? "Enable" : "Disable"}</Btn>
              {f.runtime === "agent" ? (
                <Link className="btn" href="/agents/declared/">Edit the agent</Link>
              ) : (
                <Btn icon="upload" onClick={() => setRedeploy(true)}>Deploy again</Btn>
              )}
            </>
          )
        }
      >
        <Failed error={fn.error} what="the function" />
        {f && (
          <>
            {rt.data && f.runtime !== "agent" && !rt.data[f.runtime] && <Callout tone="info" title={`${f.runtime === "node" ? "Node.js" : "Python"} isn't installed on this server`}>Its jobs wait for a server that has it.</Callout>}
            <Tabs small label="Function" value={tab} onChange={setTab} tabs={[{ id: "code", label: "Code" }, { id: "run", label: "Run" }, ...(f.agent ? [{ id: "try" as const, label: "Try" }] : []), { id: "settings", label: "Settings" }]} />
            {tab === "code" && (
              <div className="stack">
                {files.length > 1 && (
                  <div className="gap2">
                    {files.map((n) => <Btn key={n} small kind={n === shown ? "primary" : "default"} onClick={() => setFile(n)}>{n}</Btn>)}
                  </div>
                )}
                <pre className="code" tabIndex={0} aria-label={shown ?? "code"} style={{ maxHeight: 480 }}>{shown ? f.files?.[shown] : ""}</pre>
              </div>
            )}
            {tab === "run" && (
              <div className="stack">
                <label className="fl">
                  <span>Payload (JSON)</span>
                  <textarea className="in" value={payload} onChange={(e) => setPayload(e.target.value)} spellCheck={false} />
                </label>
                <div className="gap2">
                  <Btn kind="primary" icon="play" disabled={busy || f.disabled} onClick={() => void invoke()}>{busy ? "Starting…" : "Run now"}</Btn>
                  <Link className="btn" href={`/jobs/?function=${f.name}`}>All its jobs</Link>
                </div>
                <h3 className="sec">Recent jobs</h3>
                <div className="card">
                  <div className="scroll" tabIndex={0} role="region" aria-label="Recent jobs">
                    <table>
                      <tbody className="runs">
                        {(jobs.data?.jobs ?? []).map((j) => (
                          <tr key={j.id} tabIndex={0} onClick={() => setJob(j.id)} onKeyDown={(e) => e.key === "Enter" && setJob(j.id)}>
                            <td className="mono">{j.id}</td>
                            <td><StatusPill status={j.status} />{j.mode && j.mode !== "live" && <> <Pill>{j.mode}</Pill></>}</td>
                            <td className="right num muted">{j.finished_at ? took(j.created_at, j.finished_at) : "—"}</td>
                            <td className="right num muted">{ago(j.created_at)}</td>
                          </tr>
                        ))}
                        {jobs.data && !jobs.data.jobs.length && <tr><td colSpan={4} className="muted">No jobs yet.</td></tr>}
                      </tbody>
                    </table>
                  </div>
                </div>
              </div>
            )}
            {tab === "try" && f.agent && <TryPanel fn={f} onJob={setJob} />}
            {tab === "settings" && (
              <Kv rows={[
                ["Entry", <span key="e" className="mono">{f.entry}</span>],
                ["Version", `${f.version} · deployed ${ago(f.updated_at)}`],
                ["Time limit", `${f.timeout_s} s`],
                ["Memory", `${f.memory_mb} MB`],
                ["Attempts", `${f.max_attempts}, backoff from 10 s`],
                ["At once", f.concurrency ? `${f.concurrency} jobs` : "no limit but jobs.workers"],
                ["HTTP", f.http ? <span key="h"><span className="mono">/functions/v1/{f.name}</span>, {f.http === "user" ? "a signed-in person" : "any API key"}</span> : "off"],
                ["World", f.agent ? <span key="a"><span className="mono">{f.agent}</span>{f.propose ? ", proposes when it ends well" : ", never proposes"}</span> : "none"],
                ["Variables", f.env.length ? <span key="v" className="mono">{f.env.join(", ")}</span> : "none"],
                ["Created", ago(f.created_at)],
              ]} />
            )}
          </>
        )}
      </Pane>
      <Deploy
        open={redeploy}
        from={f}
        runtimes={rt.data}
        onClose={() => setRedeploy(false)}
        onDone={() => {
          setRedeploy(false);
          toast.ok("Deployed");
          void fn.reload();
          onChanged();
        }}
      />
      <JobSheet id={job} onClose={() => setJob(null)} onChanged={() => void jobs.reload()} />
    </>
  );
}

type Snapshot = {
  changes: any[];
  total: number;
  truncated: boolean;
  effects: { id: string; channel: string; payload: any }[] | null;
  would?: { decision: "merge" | "hold" | "refuse" | "conflict" | "error"; reasons: any };
  checks?: { name: string; ok: boolean; rows?: any[]; error?: string }[];
};

const VERDICT: Record<string, string> = {
  merge: "would merge on its own",
  hold: "would be held for a person",
  refuse: "would be refused",
  conflict: "would conflict with the data",
  error: "couldn't be asked",
};

/** A dry run: the function runs in a world that never merges and sends nothing; its changes, effects and verdict are shown. */
function TryPanel({ fn, onJob }: { fn: Fn; onJob: (id: string) => void }) {
  const [payload, setPayload] = useState("{}");
  const [setup, setSetup] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [job, setJobData] = useState<Job | null>(null);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  useEffect(() => {
    setJobData(null);
    setSnap(null);
    setErr(null);
  }, [fn.name]);
  const go = async () => {
    let body: any;
    try {
      body = JSON.parse(payload || "null");
    } catch {
      return setErr("The payload isn't JSON");
    }
    setErr(null);
    setSnap(null);
    setJobData(null);
    setBusy(true);
    try {
      const sql = setup.trim();
      let j = await api<Job>(`/jobs/v1/functions/${fn.name}/invoke?wait=60`, {
        method: "POST",
        body: { mode: "dry", payload: body, ...(sql ? { setup: { sql } } : {}) },
      });
      const until = Date.now() + fn.timeout_s * 1000 + 30000;
      while (!["succeeded", "failed", "canceled"].includes(j.status) && Date.now() < until) {
        await new Promise((r) => setTimeout(r, 1000));
        j = await api<Job>(`/jobs/v1/jobs/${j.id}`);
      }
      setJobData(j);
      if (j.run) {
        try {
          setSnap(await api<Snapshot>(`/agents/v1/runs/${j.run}/snapshot`));
        } catch {
          setSnap(null);
        }
      }
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const effects = snap?.effects ?? [];
  return (
    <div className="stack">
      <p className="muted">
        A dry run works in its own world, forked from the data as it is now. It can&apos;t merge, its effects are never sent, and no webhook or trigger hears of it.
      </p>
      <label className="fl">
        <span>Payload (JSON)</span>
        <textarea className="in" value={payload} onChange={(e) => setPayload(e.target.value)} spellCheck={false} />
      </label>
      <label className="fl">
        <span>Setup SQL (optional)</span>
        <textarea className="in mono" value={setup} onChange={(e) => setSetup(e.target.value)} spellCheck={false} placeholder={"insert into claims (id, amount, status) values (900, 40, 'new');"} style={{ minHeight: 64 }} />
        <small>Run first, in a world the dry run's world is forked from: only the function's own changes are shown.</small>
      </label>
      <div className="gap2">
        <Btn kind="primary" icon="play" disabled={busy || fn.disabled} onClick={() => void go()}>{busy ? "Trying…" : "Try it"}</Btn>
        <Cli cmd={`forkbase try ${fn.name} --payload '${payload.replace(/\s+/g, " ")}'`} />
      </div>
      {err && <Callout tone="bad" title="Couldn't try it">{err}</Callout>}
      {job && (
        <>
          <div className="gap2">
            <StatusPill status={job.status} />
            <Pill>dry run</Pill>
            <Btn small onClick={() => onJob(job.id)}>Job {job.id}</Btn>
          </div>
          {job.error && <Callout tone="bad" title="The function failed">{job.error}</Callout>}
          {snap && (
            <>
              <Callout tone={snap.would?.decision === "merge" ? "ok" : snap.would?.decision === "hold" ? "info" : "warn"} title={`Its policy ${VERDICT[snap.would?.decision ?? "error"] ?? snap.would?.decision}`}>
                {typeof snap.would?.reasons === "string" ? snap.would.reasons : "Nothing was merged or sent."}
              </Callout>
              <h3 className="sec">{num(snap.total)} {snap.total === 1 ? "row" : "rows"} changed{snap.truncated ? " (the first shown)" : ""}</h3>
              {snap.changes.length ? <RowsView changes={snap.changes} /> : <p className="muted">It changed nothing.</p>}
              <h3 className="sec">Effects it would send</h3>
              {effects.length ? (
                <div className="card">
                  <div className="scroll" tabIndex={0} role="region" aria-label="Effects">
                    <table>
                      <tbody>
                        {effects.map((e) => (
                          <tr key={e.id}>
                            <td className="mono">{e.channel}</td>
                            <td className="mono muted">{typeof e.payload === "string" ? e.payload : JSON.stringify(e.payload)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              ) : (
                <p className="muted">None.</p>
              )}
            </>
          )}
        </>
      )}
    </div>
  );
}

/** How a runtime is shown: a declared agent's is Forkbase's own loop. */
function runtimeLabel(r: Fn["runtime"]) {
  return r === "node" ? "Node.js" : r === "python" ? "Python" : "Declared agent";
}
