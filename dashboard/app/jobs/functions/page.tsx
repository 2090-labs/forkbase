"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { RowsView, useAgents } from "@/components/run";
import { JobSheet } from "@/components/jobs";
import { Btn, Callout, Cli, Empty, Failed, Kv, LoadingRows, PageHead, Pill, Sheet, StatusPill, Tabs, useConfirm, useToast, Select } from "@/components/ui";
import { api, Fn, Job, Runtimes } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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

export default function Functions() {
  const fns = useApi<{ functions: Fn[] }>("/jobs/v1/functions", 10000);
  const rt = useApi<Runtimes>("/jobs/v1/runtimes");
  const { reload: reloadProject } = useProject();
  const [q, setQ] = useQuery();
  const list = fns.data?.functions ?? [];
  const open = q.get("name");
  const making = q.get("new") === "1";
  const changed = () => {
    void fns.reload();
    void reloadProject();
  };
  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />}>
      <PageHead title="Functions" sub="TypeScript, JavaScript and Python, deployed here and run as jobs: each attempt a process of its own, with a time and memory limit.">
        <Btn kind="primary" icon="plus" onClick={() => setQ({ new: "1" })}>Deploy a function</Btn>
      </PageHead>
      {rt.data && (!rt.data.node || !rt.data.python || !rt.data.worker) && (
        <Callout tone="info" title={!rt.data.worker ? "This server doesn't run jobs (jobs.enabled is off)" : `${!rt.data.node ? "Node.js" : "Python"} isn't installed on this server`}>
          {!rt.data.worker ? "Functions deploy and jobs queue here; another Forkbase on this database runs them." : `Its functions deploy, and their jobs wait for a server that has it. Set ${!rt.data.node ? "jobs.node_bin" : "jobs.python_bin"} if it is installed somewhere else.`}
        </Callout>
      )}
      <Failed error={fns.error} what="functions" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Functions">
          <table>
            <thead>
              <tr><th>Function</th><th>Runtime</th><th>World</th><th className="right">Last 24 h</th><th className="right">Last job</th></tr>
            </thead>
            {!fns.data ? (
              <LoadingRows cols={5} />
            ) : (
              <tbody className="runs">
                {list.map((f) => {
                  const c = f.last_24h ?? {};
                  return (
                    <tr key={f.id} tabIndex={0} aria-selected={open === f.name} onClick={() => setQ({ name: f.name })} onKeyDown={(e) => e.key === "Enter" && setQ({ name: f.name })}>
                      <td>
                        <div className="t mono">{f.name} {f.disabled && <Pill>disabled</Pill>}</div>
                        <div className="sub"><span className="mono">{f.entry}</span> · v{f.version} · {f.timeout_s} s · {f.memory_mb} MB · {f.max_attempts} {f.max_attempts === 1 ? "attempt" : "attempts"}</div>
                      </td>
                      <td><Pill>{runtimeLabel(f.runtime)}</Pill></td>
                      <td className="mono muted">{f.agent ?? "—"}</td>
                      <td className="right num">
                        <span className="muted">{num(c.succeeded ?? 0)} ok</span>
                        {!!c.failed && <span style={{ color: "var(--destructive)" }}> · {num(c.failed)} failed</span>}
                      </td>
                      <td className="right num muted">{ago(f.last_job_at)}</td>
                    </tr>
                  );
                })}
              </tbody>
            )}
          </table>
          {fns.data && !list.length && (
            <Empty icon="code" title="No functions yet">
              Deploy one here, or from a terminal: <code className="inline">forkbase deploy ./worker.ts</code>
            </Empty>
          )}
        </div>
      </div>
      <Deploy open={making} onClose={() => setQ({ new: null })} onDone={(name) => { changed(); setQ({ new: null, name }); }} runtimes={rt.data} />
      <FunctionSheet name={open} onClose={() => setQ({ name: null })} onChanged={changed} />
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
        body: { name, entry, files, agent: agent || "", timeout_s: Number(timeout), memory_mb: Number(memory), max_attempts: Number(attempts), ...(Object.keys(env).length ? { env } : {}) },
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

function FunctionSheet({ name, onClose, onChanged }: { name: string | null; onClose: () => void; onChanged: () => void }) {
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
      <Sheet
        open={!!name && !redeploy}
        onClose={onClose}
        wide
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
                            <td className="right num muted">{ago(j.created_at)}</td>
                          </tr>
                        ))}
                        {jobs.data && !jobs.data.jobs.length && <tr><td className="muted">No jobs yet.</td></tr>}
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
                ["World", f.agent ? <span key="a"><span className="mono">{f.agent}</span>{f.propose ? ", proposes when it ends well" : ", never proposes"}</span> : "none"],
                ["Variables", f.env.length ? <span key="v" className="mono">{f.env.join(", ")}</span> : "none"],
                ["Created", ago(f.created_at)],
              ]} />
            )}
          </>
        )}
      </Sheet>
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
        A dry run works in a world of its own, forked from the data as it is now. Its agent may read and write there and nothing else: it can't merge, its effects are never sent, and no webhook or trigger hears of it.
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
