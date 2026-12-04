"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff, usd } from "@/components/run";
import { Btn, Callout, Check, Empty, Failed, Kv, LoadingRows, PageHead, Pill, Sheet, useConfirm, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

type EvalRun = {
  id: string;
  suite: string;
  function: string;
  version: number | null;
  status: "running" | "stopping" | "passed" | "failed" | "stopped" | "error" | "interrupted";
  total: number;
  passed: number;
  failed: number;
  skipped: number;
  cost_usd: number;
  error: string | null;
  started_by: string | null;
  started_at: number;
  ended_at: number | null;
};
type Result = {
  idx: number;
  name: string;
  status: "pending" | "running" | "passed" | "failed" | "skipped";
  passed: number;
  repeats: number;
  failures: string[];
  jobs: string[];
  runs: string[];
  cost_usd: number;
  seconds: number;
};
type SuiteRow = { name: string; function: string; cases: number; updated_by: string | null; updated_at: number; runs: EvalRun[] };
type SuiteFull = SuiteRow & { body: string; max_cost_usd?: number | null; case_list?: { name: string; repeat: number; expect: object[] }[] };

const TONE: Record<string, string> = {
  running: "info-p",
  stopping: "info-p",
  pending: "",
  passed: "ok-p",
  failed: "bad-p",
  error: "bad-p",
  stopped: "held",
  skipped: "",
  interrupted: "held",
};
const live = (s: string) => s === "running" || s === "stopping";
const secs = (n: number) => (n < 60 ? `${n.toFixed(1)}s` : `${Math.floor(n / 60)}m ${Math.round(n % 60)}s`);
const signed = (n: number | null | undefined, f: (x: number) => string) => (n == null ? "" : n === 0 ? "same" : `${n > 0 ? "+" : "−"}${f(Math.abs(n))}`);

const EXAMPLE = `function = "triage"
ignore_columns = ["updated_at"]
max_cost_usd = 0.50

[[case]]
name = "approves a small claim"
payload = { claim = 1 }
setup.sql = ["insert into claims (id, amount, status) values (1, 40, 'new')"]

  [[case.expect]]
  changes = "claims"
  match = { status = "approved" }

  [[case.expect]]
  would = "merge"
`;

/** The last runs of a suite, oldest first, as small bars: green passed, red failed, grey otherwise. */
function History({ runs }: { runs: EvalRun[] }) {
  const list = [...runs].reverse();
  if (!list.length) return <span className="muted">Never run</span>;
  return (
    <span style={{ display: "inline-flex", alignItems: "flex-end", gap: 2, height: 18 }} aria-label={`${list.filter((r) => r.status === "passed").length} of the last ${list.length} runs passed`} role="img">
      {list.map((r) => {
        const rate = r.total ? r.passed / r.total : 0;
        const color = r.status === "passed" ? "var(--ok)" : r.status === "failed" || r.status === "error" ? "var(--bad)" : "var(--line-strong, #999)";
        return <span key={r.id} title={`${r.passed}/${r.total} · ${r.status} · ${ago(r.started_at)}`} style={{ width: 5, height: `${Math.max(3, Math.round(rate * 18))}px`, borderRadius: 1, background: color }} />;
      })}
    </span>
  );
}

function SuiteSheet({ open, name, onClose, onSaved }: { open: boolean; name: string | null; onClose: () => void; onSaved: (n: string) => void }) {
  const isNew = !name;
  const existing = useApi<SuiteFull>(open && name ? `/evals/v1/suites/${encodeURIComponent(name)}` : null);
  const [newName, setNewName] = useState("");
  const [text, setText] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const body = text ?? (isNew ? EXAMPLE : existing.data?.body ?? "");
  const finalName = isNew ? newName.trim() : name!;
  const nameOk = /^[A-Za-z0-9_-]{1,64}$/.test(finalName);
  const close = () => {
    setText(null);
    setNewName("");
    setErr(null);
    onClose();
  };
  const save = async () => {
    setBusy(true);
    setErr(null);
    try {
      await api(`/evals/v1/suites/${encodeURIComponent(finalName)}`, { method: "PUT", body: { body } });
      toast.ok(`Suite ${finalName} saved`);
      setText(null);
      setNewName("");
      onSaved(finalName);
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={open}
      onClose={close}
      wide
      title={isNew ? "New eval suite" : `Edit ${name}`}
      foot={
        <Btn kind="primary" disabled={busy || !nameOk || !body.trim()} onClick={() => void save()}>
          {busy ? "Saving…" : isNew ? "Make suite" : "Save"}
        </Btn>
      }
    >
      {isNew && (
        <label className="fl">
          <span>Name</span>
          <input className="in mono" autoFocus value={newName} onChange={(e) => setNewName(e.target.value)} placeholder="triage" aria-invalid={!!finalName && !nameOk} />
          {finalName && !nameOk && <small className="err">Letters, digits, _ and -, at most 64.</small>}
        </label>
      )}
      <label className="fl">
        <span>The suite, as for <span className="mono">forkbase eval</span></span>
        <textarea className="in mono code-in" rows={22} spellCheck={false} value={body} onChange={(e) => { setText(e.target.value); setErr(null); }} />
      </label>
      {err && <Callout tone="bad" title="Refused">{err}</Callout>}
      <p className="muted">From a repository: <code className="inline">forkbase eval --push evals/</code> saves every suite file here.</p>
    </Sheet>
  );
}

function Suites({ open }: { open: (name: string) => void }) {
  const { admin } = useCan();
  const suites = useApi<{ suites: SuiteRow[] }>("/evals/v1/suites", 15000);
  const [making, setMaking] = useState(false);
  const list = suites.data?.suites ?? [];
  return (
    <>
      <PageHead
        title="Evals"
        sub="Suites of cases an agent function must pass, each case a trial in a world of its own that never merges or sends anything. Run a suite against a version of the code, then compare two runs case by case."
      >
        {admin && <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New suite</Btn>}
      </PageHead>
      <Failed error={suites.error} what="eval suites" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Eval suites">
          <table>
            <thead><tr><th>Suite</th><th>Function</th><th className="right">Cases</th><th>Last runs</th><th>Last run</th><th className="right">Saved</th></tr></thead>
            {!suites.data ? <LoadingRows cols={6} /> : (
              <tbody>
                {list.map((s) => {
                  const last = s.runs[0];
                  return (
                    <tr key={s.name} className="click" tabIndex={0} onClick={() => open(s.name)} onKeyDown={(e) => e.key === "Enter" && open(s.name)}>
                      <td><div className="t mono">{s.name}</div></td>
                      <td className="mono">{s.function}</td>
                      <td className="right num">{s.cases}</td>
                      <td><History runs={s.runs} /></td>
                      <td>{last ? <><Pill tone={TONE[last.status]}>{last.status}</Pill> <span className="muted">{last.passed}/{last.total}</span></> : <span className="muted">none</span>}</td>
                      <td className="right muted" title={when(s.updated_at)}>{ago(s.updated_at)}</td>
                    </tr>
                  );
                })}
              </tbody>
            )}
          </table>
          {suites.data && !list.length && (
            <Empty icon="check" title="No suites">
              Make one here, or save your <code className="inline">evals/*.toml</code> files with <code className="inline">forkbase eval --push</code>.
            </Empty>
          )}
        </div>
      </div>
      <SuiteSheet open={making} name={null} onClose={() => setMaking(false)} onSaved={(n) => { setMaking(false); void suites.reload(); open(n); }} />
    </>
  );
}

function SuiteView({ name, back, openRun, compare }: { name: string; back: () => void; openRun: (id: string) => void; compare: (a: string, b: string) => void }) {
  const { admin, operate } = useCan();
  const s = useApi<SuiteFull>(`/evals/v1/suites/${encodeURIComponent(name)}`, 5000);
  const [editing, setEditing] = useState(false);
  const [version, setVersion] = useState("");
  const [picked, setPicked] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const runs = s.data?.runs ?? [];
  const run = async () => {
    setBusy(true);
    try {
      const v = version.trim();
      const r = await api<EvalRun>(`/evals/v1/suites/${encodeURIComponent(name)}/runs`, { method: "POST", body: v ? { version: Number(v) } : {} });
      openRun(r.id);
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    const ok = await confirm({ title: `Delete the suite ${name}?`, body: "Its runs and their results go with it. The trials they made stay in Runs.", ok: "Delete suite", danger: true });
    if (!ok) return;
    try {
      await api(`/evals/v1/suites/${encodeURIComponent(name)}`, { method: "DELETE" });
      toast.ok("Deleted");
      back();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const pick = (id: string, on: boolean) => setPicked((p) => (on ? [...p.filter((x) => x !== id), id].slice(-2) : p.filter((x) => x !== id)));
  const versionOk = !version.trim() || /^[1-9][0-9]*$/.test(version.trim());
  return (
    <>
      <PageHead
        title={name}
        sub={s.data ? <>Runs <span className="mono">{s.data.function}</span> · {s.data.cases} {s.data.cases === 1 ? "case" : "cases"}{s.data.max_cost_usd != null ? ` · stops at ${usd(s.data.max_cost_usd)}` : ""}</> : " "}
      >
        <Btn onClick={back}>Suites</Btn>
        {admin && <Btn onClick={() => setEditing(true)}>Edit</Btn>}
        {admin && <Btn kind="danger" onClick={() => void remove()}>Delete</Btn>}
      </PageHead>
      <Failed error={s.error} what="the suite" />
      {operate && (
        <section className="panel">
          <h2>Run it</h2>
          <p>Each case runs as trials of <span className="mono">{s.data?.function ?? "its function"}</span>, one case at a time, on this server. Leave the version empty for the deployed code.</p>
          <div className="gap2">
            <label className="fl" style={{ margin: 0 }}>
              <span className="sr">Version</span>
              <input className="in mono" style={{ width: 140 }} value={version} onChange={(e) => setVersion(e.target.value)} placeholder="deployed" aria-invalid={!versionOk} aria-label="Version" />
            </label>
            <Btn kind="primary" icon="play" disabled={busy || !versionOk || !s.data} onClick={() => void run()}>{busy ? "Starting…" : "Run suite"}</Btn>
          </div>
        </section>
      )}
      <div className="toolbar" style={{ marginTop: 16 }}>
        <h2 className="sec" style={{ margin: 0 }}>Runs</h2>
        <span className="sp" />
        <span className="muted">{picked.length === 2 ? "Two runs picked" : "Pick two runs to compare"}</span>
        <Btn disabled={picked.length !== 2} onClick={() => {
          const [x, y] = [...picked].sort((p, q) => (runs.find((r) => r.id === p)?.started_at ?? 0) - (runs.find((r) => r.id === q)?.started_at ?? 0));
          compare(x, y);
        }}>Compare</Btn>
      </div>
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Runs of the suite">
          <table>
            <thead><tr><th style={{ width: 32 }}><span className="sr">Pick</span></th><th>Run</th><th>Status</th><th className="right">Passed</th><th>Version</th><th className="right">Cost</th><th>By</th><th className="right">Started</th></tr></thead>
            {!s.data ? <LoadingRows cols={8} /> : (
              <tbody>
                {runs.map((r) => (
                  <tr key={r.id} className="click" onClick={() => openRun(r.id)}>
                    <td onClick={(e) => e.stopPropagation()}><Check label={`Pick ${r.id}`} checked={picked.includes(r.id)} onChange={(on) => pick(r.id, on)} /></td>
                    <td className="mono">{r.id}</td>
                    <td><Pill tone={TONE[r.status]}>{r.status}</Pill></td>
                    <td className="right num">{r.passed}/{r.total}{r.skipped ? <span className="muted"> · {r.skipped} skipped</span> : null}</td>
                    <td className="mono muted">{r.version ?? "deployed"}</td>
                    <td className="right num">{usd(r.cost_usd)}</td>
                    <td className="muted">{r.started_by ?? "service key"}</td>
                    <td className="right muted" title={when(r.started_at)}>{ago(r.started_at)}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {s.data && !runs.length && <Empty icon="play" title="Not run yet">{operate ? "Run it above." : "An operator or admin runs it."}</Empty>}
        </div>
      </div>
      {!!s.data?.case_list?.length && (
        <>
          <h2 className="sec" style={{ marginTop: 16 }}>Cases</h2>
          <div className="card">
            <table>
              <thead><tr><th>Case</th><th className="right">Repeats</th><th className="right">Expectations</th></tr></thead>
              <tbody>
                {s.data.case_list.map((c) => (
                  <tr key={c.name}><td>{c.name}</td><td className="right num">{c.repeat}</td><td className="right num">{c.expect.length}</td></tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      <SuiteSheet open={editing} name={name} onClose={() => setEditing(false)} onSaved={() => { setEditing(false); void s.reload(); }} />
    </>
  );
}

function RunView({ id, toSuite }: { id: string; toSuite: (name: string) => void }) {
  const { operate } = useCan();
  const r = useApi<EvalRun & { results: Result[] }>(`/evals/v1/runs/${encodeURIComponent(id)}`, 2000);
  const [open, setOpen] = useState<number | null>(null);
  const toast = useToast();
  const run = r.data;
  const done = run ? run.passed + run.failed + run.skipped : 0;
  const stop = async () => {
    try {
      await api(`/evals/v1/runs/${encodeURIComponent(id)}/stop`, { method: "POST" });
      toast.ok("Stopping after the case in progress");
      void r.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <>
      <PageHead
        title={run ? `${run.suite} · ${run.id}` : id}
        sub={run ? <>Started {ago(run.started_at)} by {run.started_by ?? "the service key"} · <span className="mono">{run.function}</span> at {run.version != null ? `version ${run.version}` : "the deployed code"}</> : " "}
      >
        {run && <Btn onClick={() => toSuite(run.suite)}>{run.suite}</Btn>}
        {run && run.status === "running" && operate && <Btn onClick={() => void stop()}>Stop</Btn>}
      </PageHead>
      <Failed error={r.error} what="the eval run" />
      {run && (
        <>
          {run.status === "stopped" && <Callout tone="warn" title="Stopped early">{run.error ?? "Someone stopped it."} {run.skipped} {run.skipped === 1 ? "case was" : "cases were"} skipped.</Callout>}
          {run.status === "interrupted" && <Callout tone="warn" title="Cut short">The server stopped while it ran. Cases not finished show as they were; run the suite again.</Callout>}
          {run.status === "error" && <Callout tone="bad" title="It couldn't run">{run.error}</Callout>}
          <div className="stats" style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(150px, 1fr))", gap: 12, marginBottom: 16 }}>
            <div className="panel"><div className="label">Status</div><Pill tone={TONE[run.status]}>{run.status}</Pill></div>
            <div className="panel"><div className="label">Passed</div><div className="num big">{run.passed}/{run.total}</div></div>
            <div className="panel"><div className="label">Cost</div><div className="num big">{usd(run.cost_usd)}</div></div>
            <div className="panel"><div className="label">Took</div><div className="num big">{secs(((run.ended_at ?? Date.now()) - run.started_at) / 1000)}</div></div>
          </div>
          {live(run.status) && (
            <div className="progress" role="progressbar" aria-valuemin={0} aria-valuemax={run.total} aria-valuenow={done} aria-label="Cases done" style={{ height: 4, background: "var(--bg-surface-300)", borderRadius: 4, marginBottom: 16 }}>
              <div style={{ width: `${run.total ? (done / run.total) * 100 : 0}%`, height: "100%", background: "var(--accent)", borderRadius: 2, transition: "width .3s" }} />
            </div>
          )}
        </>
      )}
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Cases">
          <table>
            <thead><tr><th>Case</th><th>Status</th><th className="right">Runs passed</th><th className="right">Cost</th><th className="right">Took</th></tr></thead>
            {!run ? <LoadingRows cols={5} /> : (
              <tbody>
                {run.results.map((c) => (
                  <tr key={c.idx} className={c.failures.length || c.runs.length ? "click" : ""} onClick={() => setOpen(c.idx)}>
                    <td>
                      <div className="t">{c.name}</div>
                      {c.failures[0] && <div className="sub bad">{c.failures[0]}{c.failures.length > 1 ? ` (+${c.failures.length - 1})` : ""}</div>}
                    </td>
                    <td><Pill tone={TONE[c.status]}>{c.status}</Pill></td>
                    <td className="right num">{c.status === "pending" || c.status === "skipped" ? "" : `${c.passed}/${c.repeats}`}</td>
                    <td className="right num">{c.status === "passed" || c.status === "failed" ? usd(c.cost_usd) : ""}</td>
                    <td className="right num muted">{c.seconds ? secs(c.seconds) : ""}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
      </div>
      <Sheet open={open !== null} onClose={() => setOpen(null)} title={run?.results.find((c) => c.idx === open)?.name ?? ""} wide>
        {(() => {
          const c = run?.results.find((x) => x.idx === open);
          if (!c) return null;
          return (
            <div className="stack">
              <Kv rows={[
                ["Status", <Pill key="s" tone={TONE[c.status]}>{c.status}</Pill>],
                ["Runs passed", `${c.passed}/${c.repeats}`],
                ["Cost", usd(c.cost_usd)],
                ["Took", secs(c.seconds)],
              ]} />
              {c.failures.length > 0 && (
                <div>
                  <h2 className="sec" style={{ marginBottom: 8 }}>What failed</h2>
                  <ul className="stack" style={{ paddingLeft: 18 }}>{c.failures.map((f, i) => <li key={i} className="mono" style={{ whiteSpace: "pre-wrap" }}>{f}</li>)}</ul>
                </div>
              )}
              {c.runs.length > 0 && (
                <div>
                  <h2 className="sec" style={{ marginBottom: 8 }}>Its trials</h2>
                  <ul style={{ paddingLeft: 18 }}>{c.runs.map((x) => <li key={x}><Link className="mono" href={`/agents/runs/?id=${x}`}>{x}</Link></li>)}</ul>
                </div>
              )}
            </div>
          );
        })()}
      </Sheet>
    </>
  );
}

type Side = { status: string; passed: number; repeats: number; failures: string[]; cost_usd: number; seconds: number; runs: string[] } | null;
type Outcome = {
  same?: boolean;
  error?: string;
  rows?: { key: string; columns: string[] }[];
  only_a?: string[];
  only_b?: string[];
  effects?: { same: boolean; a: { channel: string }[]; b: { channel: string }[] };
  would?: { a: { decision?: string }; b: { decision?: string } };
} | null;
type CompareCase = { name: string; a: Side; b: Side; same_status: boolean; same_outcome: boolean | null; outcome: Outcome; cost_delta_usd: number | null; seconds_delta: number | null };
type Compared = { a: EvalRun; b: EvalRun; ignore: string[]; summary: { cases: number; fixed: number; broken: number; changed_outcomes: number }; cases: CompareCase[] };

function Diff({ o }: { o: Outcome }) {
  if (!o) return <p className="muted">One of the two has no trial to compare.</p>;
  if (o.error) return <Callout tone="bad" title="Couldn't compare">{o.error}</Callout>;
  if (o.same) return <p>Both changed the same rows, queued the same effects and got the same verdict.</p>;
  return (
    <div className="stack">
      {!!o.rows?.length && (
        <div>
          <h2 className="sec">Rows changed differently</h2>
          <ul style={{ paddingLeft: 18 }}>{o.rows.map((r) => <li key={r.key}><span className="mono">{r.key}</span>: {r.columns.join(", ")}</li>)}</ul>
        </div>
      )}
      {!!o.only_a?.length && <div><h2 className="sec">Changed in A only</h2><p className="mono">{o.only_a.join(", ")}</p></div>}
      {!!o.only_b?.length && <div><h2 className="sec">Changed in B only</h2><p className="mono">{o.only_b.join(", ")}</p></div>}
      {o.effects && !o.effects.same && (
        <div>
          <h2 className="sec">Effects</h2>
          <p>A queued {o.effects.a.map((e) => e.channel).join(", ") || "none"}; B queued {o.effects.b.map((e) => e.channel).join(", ") || "none"}.</p>
        </div>
      )}
      {o.would && o.would.a?.decision !== o.would.b?.decision && (
        <div><h2 className="sec">Verdict</h2><p>Its policy would {o.would.a?.decision ?? "?"} A, {o.would.b?.decision ?? "?"} B.</p></div>
      )}
    </div>
  );
}

function CompareView({ a, b, toSuite }: { a: string; b: string; toSuite: (n: string) => void }) {
  const c = useApi<Compared>(`/evals/v1/compare?a=${encodeURIComponent(a)}&b=${encodeURIComponent(b)}`);
  const [onlyChanged, setOnlyChanged] = useState(true);
  const [open, setOpen] = useState<string | null>(null);
  const d = c.data;
  const rows = useMemo(() => (d?.cases ?? []).filter((x) => !onlyChanged || !x.same_status || x.same_outcome === false), [d, onlyChanged]);
  const label = (r: EvalRun) => `${r.id} · ${r.version != null ? `v${r.version}` : "deployed"} · ${ago(r.started_at)}`;
  const side = (s: Side) => (s ? <><Pill tone={TONE[s.status]}>{s.status}</Pill> <span className="muted num">{s.passed}/{s.repeats}</span></> : <span className="muted">not in it</span>);
  return (
    <>
      <PageHead
        title="Compare eval runs"
        sub={d ? <>A: <span className="mono">{label(d.a)}</span> · B: <span className="mono">{label(d.b)}</span>{d.ignore.length ? <> · ignoring {d.ignore.join(", ")}</> : null}</> : " "}
      >
        {d && <Btn onClick={() => toSuite(d.b.suite)}>{d.b.suite}</Btn>}
      </PageHead>
      <Failed error={c.error} what="the comparison" />
      {d && (
        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(150px, 1fr))", gap: 12, marginBottom: 16 }}>
          <div className="panel"><div className="label">Passed</div><div className="num big">{d.a.passed} → {d.b.passed} <span className="muted">of {d.summary.cases}</span></div></div>
          <div className="panel"><div className="label">Now failing</div><div className={`num big ${d.summary.broken ? "bad" : ""}`}>{d.summary.broken}</div></div>
          <div className="panel"><div className="label">Now passing</div><div className="num big">{d.summary.fixed}</div></div>
          <div className="panel"><div className="label">Different outcome</div><div className="num big">{d.summary.changed_outcomes}</div></div>
          <div className="panel"><div className="label">Cost</div><div className="num big">{usd(d.a.cost_usd)} → {usd(d.b.cost_usd)}</div></div>
        </div>
      )}
      <div className="toolbar">
        <Check checked={onlyChanged} onChange={setOnlyChanged}>Only cases that differ</Check>
      </div>
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Cases compared">
          <table>
            <thead><tr><th>Case</th><th>A</th><th>B</th><th>Outcome</th><th className="right">Cost</th><th className="right">Time</th></tr></thead>
            {!d ? <LoadingRows cols={6} /> : (
              <tbody>
                {rows.map((x) => (
                  <tr key={x.name} className="click" onClick={() => setOpen(x.name)}>
                    <td><div className="t">{x.name}</div></td>
                    <td>{side(x.a)}</td>
                    <td>{side(x.b)}</td>
                    <td>{x.same_outcome === null ? <span className="muted">no trial</span> : x.same_outcome ? <span className="muted">same</span> : <Pill tone="held">differs</Pill>}</td>
                    <td className="right num">{signed(x.cost_delta_usd, usd)}</td>
                    <td className="right num muted">{signed(x.seconds_delta, secs)}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {d && !rows.length && <Empty icon="check" title="No differences">Every case has the same status and the same outcome in both runs.</Empty>}
        </div>
      </div>
      <Sheet open={!!open} onClose={() => setOpen(null)} title={open ?? ""} wide>
        {(() => {
          const x = d?.cases.find((y) => y.name === open);
          if (!x) return null;
          return (
            <div className="stack">
              <Kv rows={[["A", side(x.a)], ["B", side(x.b)]]} />
              {(["a", "b"] as const).map((k) => x[k]?.failures.length ? (
                <div key={k}>
                  <h2 className="sec">What failed in {k.toUpperCase()}</h2>
                  <ul style={{ paddingLeft: 18 }}>{x[k]!.failures.map((f, i) => <li key={i} className="mono" style={{ whiteSpace: "pre-wrap" }}>{f}</li>)}</ul>
                </div>
              ) : null)}
              <h2 className="sec">First trial of each</h2>
              <Diff o={x.outcome} />
              <p className="muted">
                {x.a?.runs[0] && <>A: <Link className="mono" href={`/agents/runs/?id=${x.a.runs[0]}`}>{x.a.runs[0]}</Link> </>}
                {x.b?.runs[0] && <>B: <Link className="mono" href={`/agents/runs/?id=${x.b.runs[0]}`}>{x.b.runs[0]}</Link></>}
              </p>
            </div>
          );
        })()}
      </Sheet>
    </>
  );
}

export default function EvalsPage() {
  const { project } = useProject();
  const [q, setQ] = useQuery();
  const suite = q.get("suite");
  const run = q.get("run");
  const a = q.get("a");
  const b = q.get("b");
  const go = (next: Record<string, string | null>) => setQ({ suite: null, run: null, a: null, b: null, ...next });
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      {!project.agents ? (
        <>
          <PageHead title="Evals" sub="Suites of cases an agent function must pass." />
          <div className="card"><AgentsOff /></div>
        </>
      ) : a && b ? (
        <CompareView a={a} b={b} toSuite={(n) => go({ suite: n })} />
      ) : run ? (
        <RunView id={run} toSuite={(n) => go({ suite: n })} />
      ) : suite ? (
        <SuiteView name={suite} back={() => go({})} openRun={(id) => go({ run: id })} compare={(x, y) => go({ a: x, b: y })} />
      ) : (
        <Suites open={(n) => go({ suite: n })} />
      )}
    </Frame>
  );
}
