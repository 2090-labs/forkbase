"use client";

import "../../agents-core.css";
import { useEffect, useMemo, useState } from "react";
import Link from "next/link";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Num, Pill, SearchField, Sheet, Tabs, useToast } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar } from "@/components/console";
import { cap, Find, useSlashFind } from "@/components/agents-core-kit";
import { Fn, api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

/** What the form holds; the file is written from it. */
type Form = {
  name: string;
  description: string;
  model: string;
  agent: string;
  policy: string;
  read: string;
  write: string;
  actions: string;
  table: string;
  ops: string;
  cron: string;
  maxSteps: string;
  maxCost: string;
  prompt: string;
};

const blank: Form = {
  name: "",
  description: "",
  model: "claude-haiku-5-5",
  agent: "",
  policy: "",
  read: "",
  write: "",
  actions: "",
  table: "",
  ops: "insert",
  cron: "",
  maxSteps: "20",
  maxCost: "",
  prompt: "",
};

const list = (s: string) => s.split(/[\s,]+/).map((x) => x.trim()).filter(Boolean);
const flow = (xs: string[]) => `[${xs.join(", ")}]`;
const quote = (s: string) => (/^[A-Za-z0-9_./-]*$/.test(s) && s !== "" ? s : JSON.stringify(s));

/** The agent's file (frontmatter and prompt) from the form. */
function fileOf(f: Form): string {
  const out = ["---", `name: ${f.name}`];
  if (f.description) out.push(`description: ${quote(f.description)}`);
  out.push(`model: ${quote(f.model)}`);
  if (f.agent && f.agent !== f.name) out.push(`agent: ${f.agent}`);
  if (f.policy) out.push(`policy: ${f.policy}`);
  const tools: string[] = [];
  const read = list(f.read);
  const write = list(f.write);
  if (read.length || write.length) {
    const parts = [read.length && `read: ${flow(read)}`, write.length && `write: ${flow(write)}`].filter(Boolean);
    tools.push(`  - sql: { ${parts.join(", ")} }`);
  }
  if (list(f.actions).length) tools.push(`  - action: ${flow(list(f.actions))}`);
  if (tools.length) out.push("tools:", ...tools);
  const triggers: string[] = [];
  if (f.table) triggers.push(`  - table: ${f.table}`, `    on: ${flow(list(f.ops))}`);
  if (f.cron) triggers.push(`  - cron: ${JSON.stringify(f.cron)}`);
  if (triggers.length) out.push("triggers:", ...triggers);
  const limits = [f.maxSteps && `max_steps: ${f.maxSteps}`, f.maxCost && `max_cost_usd: ${f.maxCost}`].filter(Boolean);
  if (limits.length) out.push(`limits: { ${limits.join(", ")} }`);
  out.push("---", f.prompt.trim(), "");
  return out.join("\n");
}

const JOB = [
  { k: "succeeded", label: "Succeeded", color: "var(--success)" },
  { k: "failed", label: "Failed", color: "var(--destructive)" },
  { k: "running", label: "Running", color: "var(--info)" },
  { k: "queued", label: "Queued", color: "var(--fg-lighter)" },
  { k: "canceled", label: "Canceled", color: "var(--fg-muted)" },
] as const;

export default function Declared() {
  const { project } = useProject();
  const fns = useApi<{ functions: Fn[] }>(project.agents ? "/jobs/v1/functions" : null, 30000);
  const [editing, setEditing] = useState<string | null>(null);
  const [find, setFind] = useState("");
  useSlashFind();
  const agents = useMemo(() => (fns.data?.functions ?? []).filter((f) => f.runtime === "agent"), [fns.data]);
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return agents.filter((a) => !f || a.name.toLowerCase().includes(f) || (a.agent ?? "").toLowerCase().includes(f));
  }, [agents, find]);
  // jobs in the last 24 hours, by status, over every declared agent
  const day = useMemo(() => {
    const m: Record<string, number> = {};
    for (const a of agents) for (const [s, n] of Object.entries(a.last_24h ?? {})) m[s] = (m[s] ?? 0) + n;
    return m;
  }, [agents]);
  const jobs = Object.values(day).reduce((a, b) => a + b, 0);
  const disabled = agents.filter((a) => a.disabled).length;
  const lastJob = agents.reduce((m, a) => Math.max(m, a.last_job_at ?? 0), 0);
  const busiest = agents
    .map((a) => [a.name, Object.values(a.last_24h ?? {}).reduce((x, y) => x + y, 0)] as const)
    .filter(([, n]) => n > 0)
    .sort((x, y) => y[1] - x[1]);
  const extra = Object.keys(day).filter((k) => !JOB.some((j) => j.k === k));
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Declared agents"
        facts={
          project.agents && fns.data ? (
            <>
              <Fact label="Declared">{num(agents.length)}</Fact>
              {disabled > 0 && <Fact label="Disabled" tone="warn">{num(disabled)}</Fact>}
              <Fact label="Jobs in 24h">{num(jobs)}</Fact>
              {(day.failed ?? 0) > 0 && <Fact label="Failed" tone="bad">{num(day.failed)}</Fact>}
            </>
          ) : undefined
        }
      >
        {project.agents && <Btn kind="primary" icon="plus" onClick={() => setEditing("")}>New agent</Btn>}
      </ConsoleHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={fns.error} what="declared agents" />
          <Kpis label="Declared agents">
            <Kpi label="Declared" value={fns.data ? <Num n={agents.length} /> : "—"} sub={fns.data ? `${num(agents.length - disabled)} enabled` : "…"} />
            <Kpi label="Jobs, 24 hours" value={fns.data ? <Num n={jobs} /> : "—"} sub={fns.data ? `${num(day.running ?? 0)} running, ${num(day.queued ?? 0)} queued` : "…"} href="/jobs/" />
            <Kpi label="Failed, 24 hours" tone={day.failed ? "bad" : undefined} value={fns.data ? <Num n={day.failed ?? 0} /> : "—"} sub={jobs ? `${pct(((day.failed ?? 0) / jobs) * 100)} of jobs` : "no jobs"} href="/jobs/?status=failed" />
            <Kpi label="Last job" value={lastJob ? ago(lastJob).replace(" ago", "") : "—"} sub={lastJob ? when(lastJob) : "none yet"} />
          </Kpis>
          <div className="ov-grid">
            <Card
              title="Agents"
              count={fns.data ? num(shown.length) : undefined}
              flush
              actions={
                <Find>
                  <SearchField value={find} onChange={setFind} placeholder="Search name or agent" label="Search declared agents" />
                </Find>
              }
            >
              <div className="scroll" tabIndex={0} role="region" aria-label="Declared agents">
                <table className="ag-table">
                  <thead><tr><th>Agent</th><th>Runs as</th><th className="right">Version</th><th>Last 24 h</th><th className="right">Last job</th><th className="right">Changed</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                  {!fns.data ? (
                    <LoadingRows cols={7} rows={2} />
                  ) : (
                    <tbody>
                      {shown.map((f) => (
                        <tr key={f.id}>
                          <td>
                            <div className="t mono">{f.name}</div>
                            <div className="sub"><Link href={`/jobs/functions/?name=${encodeURIComponent(f.name)}`}>jobs and versions</Link></div>
                          </td>
                          <td>{f.agent ? <AgentName name={f.agent} /> : <span className="muted">none</span>}</td>
                          <td className="right num">v{f.version}</td>
                          <td>
                            <span className="gap2">
                              {Object.entries(f.last_24h ?? {}).map(([s, n]) => (
                                <Pill key={s} tone={s === "failed" ? "bad-p" : s === "succeeded" ? "ok-p" : undefined}>{n} {s}</Pill>
                              ))}
                              {!Object.keys(f.last_24h ?? {}).length && <span className="muted">none</span>}
                            </span>
                          </td>
                          <td className="right muted num" title={f.last_job_at ? when(f.last_job_at) : undefined}>{f.last_job_at ? ago(f.last_job_at) : "never"}</td>
                          <td className="right muted num" title={when(f.updated_at)}>{ago(f.updated_at)}</td>
                          <td className="right">
                            <span className="ag-acts">
                              {f.disabled && <Pill tone="bad-p">disabled</Pill>}
                              <Btn small onClick={() => setEditing(f.name)}>Edit</Btn>
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  )}
                </table>
                {fns.data && !shown.length && (
                  agents.length ? (
                    <Empty icon="bot" title="No agents match">Change the search.</Empty>
                  ) : (
                    <Empty icon="bot" title="No declared agents yet">
                      Write one here, or as a file beside your code: <span className="mono">forkbase deploy agents/triage.md</span>.
                    </Empty>
                  )
                )}
              </div>
              <div className="tfoot">
                <span>{shown.length} {shown.length === 1 ? "agent" : "agents"}</span>
                <span className="sp" />
                <span className="hide-sm"><kbd>/</kbd> search · <code>forkbase deploy agents/&lt;name&gt;.md</code></span>
              </div>
            </Card>
            <div className="ag-side">
              <Card title="Jobs, 24 hours" count={fns.data ? num(jobs) : undefined}>
                {fns.data ? (
                  <SegBar parts={[...JOB.map((j) => ({ key: j.k, label: j.label, n: day[j.k] ?? 0, color: j.color })), ...extra.map((k) => ({ key: k, label: cap(k), n: day[k], color: "var(--fg-muted)" }))]} />
                ) : (
                  <div className="ov-skel" style={{ height: 160 }} />
                )}
              </Card>
              <Card title="Busiest, 24 hours" count={fns.data ? num(busiest.length) : undefined} flush>
                {fns.data ? (
                  busiest.length ? (
                    <BarList labelWidth="14ch" rows={busiest.slice(0, 8).map(([n, k]) => ({ key: n, label: <span className="mono">{n}</span>, n: k, href: `/jobs/functions/?name=${encodeURIComponent(n)}` }))} />
                  ) : (
                    <p className="muted ag-pad">No jobs in the last 24 hours.</p>
                  )
                ) : (
                  <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
                )}
              </Card>
            </div>
          </div>
          <Editor name={editing} onClose={() => setEditing(null)} onDone={() => void fns.reload()} />
        </>
      )}
    </Frame>
  );
}

function Editor({ name, onClose, onDone }: { name: string | null; onClose: () => void; onDone: () => void }) {
  const open = name !== null;
  const isNew = name === "";
  const [tab, setTab] = useState<"form" | "file">("form");
  const [form, setForm] = useState<Form>(blank);
  const [file, setFile] = useState("");
  const [others, setOthers] = useState<Record<string, string>>({});
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const toast = useToast();

  useEffect(() => {
    setErr(null);
    if (!open) return;
    if (isNew) {
      setForm(blank);
      setFile(fileOf(blank));
      setOthers({});
      setTab("form");
      return;
    }
    // an agent there already: its file, as it was deployed
    api<Fn>(`/jobs/v1/functions/${encodeURIComponent(name!)}`)
      .then((f) => {
        const files = f.files ?? {};
        setFile(files["agent.md"] ?? "");
        const rest = { ...files };
        delete rest["agent.md"];
        setOthers(rest);
        setTab("file");
      })
      .catch((e) => setErr(e.message));
  }, [open, isNew, name]);

  const set = (k: keyof Form) => (e: { target: { value: string } }) => {
    const next = { ...form, [k]: e.target.value };
    setForm(next);
    setFile(fileOf(next));
  };
  const deployName = isNew ? form.name || (file.match(/^name:\s*(\S+)/m)?.[1] ?? "") : name!;
  const deploy = async () => {
    setErr(null);
    setBusy(true);
    try {
      await api("/jobs/v1/functions", { method: "POST", body: { name: deployName, files: { ...others, "agent.md": file } } });
      toast.ok(`${deployName} deployed`);
      onDone();
      onClose();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={open}
      onClose={onClose}
      wide
      title={isNew ? "New declared agent" : `Edit ${name}`}
      foot={
        <>
          <Cli cmd={`forkbase deploy agents/${deployName || "triage"}.md`} />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={!deployName || busy} onClick={deploy}>{isNew ? "Deploy agent" : "Deploy new version"}</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Not deployed">{err}</Callout>}
      {isNew && <Tabs label="How to write it" value={tab} onChange={setTab} tabs={[{ id: "form", label: "Form" }, { id: "file", label: "File" }]} small />}
      {tab === "form" && isNew ? (
        <form className="form" onSubmit={(e) => { e.preventDefault(); void deploy(); }}>
          <label className="fl">
            <span>Name</span>
            <input className="in mono" value={form.name} onChange={(e) => set("name")({ target: { value: e.target.value.replace(/[^A-Za-z0-9_]/g, "_") } })} placeholder="triage" required data-autofocus />
            <small>Its function&apos;s name, and the agent it runs as unless you name another.</small>
          </label>
          <label className="fl">
            <span>What it does</span>
            <input className="in" value={form.description} onChange={set("description")} placeholder="Triage new claims" />
          </label>
          <label className="fl">
            <span>Model</span>
            <input className="in mono" value={form.model} onChange={set("model")} placeholder="claude-haiku-5-5, or connection/model" />
            <small>Called through the model gateway, with the run&apos;s budget. <Link href="/agents/models/">Models</Link></small>
          </label>
          <label className="fl">
            <span>Merge policy</span>
            <input className="in mono" value={form.policy} onChange={set("policy")} placeholder="the default" />
          </label>
          <label className="fl">
            <span>Tables it reads</span>
            <input className="in mono" value={form.read} onChange={set("read")} placeholder="policies, customers" />
          </label>
          <label className="fl">
            <span>Tables it changes</span>
            <input className="in mono" value={form.write} onChange={set("write")} placeholder="claims" />
            <small>Only these. Its changes are proposed when it ends; nothing is final before the merge.</small>
          </label>
          <label className="fl">
            <span>Actions</span>
            <input className="in mono" value={form.actions} onChange={set("actions")} placeholder="email.send, slack.post" />
            <small>Sent only after its changes merge.</small>
          </label>
          <label className="fl">
            <span>Runs when a row changes in</span>
            <input className="in mono" value={form.table} onChange={set("table")} placeholder="claims (none: it runs when invoked)" />
          </label>
          {form.table && (
            <label className="fl">
              <span>On</span>
              <input className="in mono" value={form.ops} onChange={set("ops")} placeholder="insert, update" />
            </label>
          )}
          <label className="fl">
            <span>Schedule</span>
            <input className="in mono" value={form.cron} onChange={set("cron")} placeholder="@daily (UTC; none: not on a schedule)" />
          </label>
          <label className="fl">
            <span>Most model calls in a run</span>
            <input className="in mono" value={form.maxSteps} onChange={set("maxSteps")} inputMode="numeric" />
          </label>
          <label className="fl">
            <span>Most a run may spend (USD)</span>
            <input className="in mono" value={form.maxCost} onChange={set("maxCost")} placeholder="no limit of its own" inputMode="decimal" />
          </label>
          <label className="fl">
            <span>Prompt</span>
            <textarea className="in" value={form.prompt} onChange={set("prompt")} placeholder={"You triage new insurance claims. Read the claim and its policy..."} style={{ minHeight: 160 }} />
          </label>
          <button type="submit" hidden />
        </form>
      ) : (
        <label className="fl">
          <span>agent.md</span>
          <textarea className="in mono" value={file} onChange={(e) => setFile(e.target.value)} spellCheck={false} style={{ minHeight: 420, whiteSpace: "pre", tabSize: 2 }} aria-label="The agent's file" />
          <small>
            Frontmatter between the <span className="mono">---</span> lines, then the prompt. {isNew && "Editing the file here leaves the form as it was."}
            {Object.keys(others).length > 0 && <> Deployed with it: <span className="mono">{Object.keys(others).join(", ")}</span>.</>}
          </small>
        </label>
      )}
    </Sheet>
  );
}
