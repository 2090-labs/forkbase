"use client";

import "../../agents-platform.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff, usd } from "@/components/run";
import { Btn, Callout, Check, Empty, Failed, Kv, LoadingRows, PageHead, Pill, SearchField, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Queue, QueueTools, Summary, useWide } from "@/components/inbox";
import { Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { Bars, CopyBtn, median, PassBar, useSlashFocus } from "@/components/agents-platform-kit";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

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
const RUN_STATUS = [
  { k: "passed", label: "Passed", color: "var(--success)" },
  { k: "failed", label: "Failed", color: "var(--destructive)" },
  { k: "error", label: "Error", color: "var(--destructive-border)" },
  { k: "stopped", label: "Stopped", color: "var(--warning)" },
  { k: "interrupted", label: "Cut short", color: "var(--fg-muted)" },
  { k: "running", label: "Running", color: "var(--info)" },
] as const;
const CASE_STATUS = [
  { k: "passed", label: "Passed", color: "var(--success)" },
  { k: "failed", label: "Failed", color: "var(--destructive)" },
  { k: "skipped", label: "Skipped", color: "var(--fg-muted)" },
  { k: "running", label: "Running", color: "var(--info)" },
  { k: "pending", label: "Pending", color: "var(--bg-surface-300)" },
] as const;
const live = (s: string) => s === "running" || s === "stopping";
const secs = (n: number) => (n < 60 ? `${n.toFixed(1)}s` : `${Math.floor(n / 60)}m ${Math.round(n % 60)}s`);
const signed = (n: number | null | undefined, f: (x: number) => string) => (n == null ? "" : n === 0 ? "same" : `${n > 0 ? "+" : "−"}${f(Math.abs(n))}`);
const rate = (r: { passed: number; total: number }) => (r.total ? (r.passed / r.total) * 100 : null);
const took = (r: EvalRun) => (r.ended_at ? (r.ended_at - r.started_at) / 1000 : null);
const statusKey = (s: string) => (s === "stopping" ? "running" : s);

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

/** The last runs of a suite, oldest first, as small bars sized by pass rate: green passed, red failed, grey otherwise. */
function History({ runs }: { runs: EvalRun[] }) {
  const list = [...runs].reverse();
  if (!list.length) return <span className="muted">Never run</span>;
  return (
    <span className="ap-hist" aria-label={`${list.filter((r) => r.status === "passed").length} of the last ${list.length} runs passed`} role="img">
      {list.map((r) => {
        const p = r.total ? r.passed / r.total : 0;
        const c = r.status === "passed" ? "ok" : r.status === "failed" || r.status === "error" ? "bad" : live(r.status) ? "live" : "";
        return <i key={r.id} className={c} title={`${r.passed}/${r.total} · ${r.status} · ${ago(r.started_at)}`} style={{ height: `${Math.max(3, Math.round(p * 18))}px` }} />;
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

/** Pass rate, spend and time over a list of eval runs (newest first, as the server sends them). */
function useRunStats(runs: EvalRun[]) {
  return useMemo(() => {
    const done = runs.filter((r) => !live(r.status));
    const chrono = [...done].reverse();
    const cases = done.reduce((a, r) => a + r.total, 0);
    const passed = done.reduce((a, r) => a + r.passed, 0);
    const cost = runs.reduce((a, r) => a + r.cost_usd, 0);
    const times = done.map(took).filter((x): x is number => x !== null);
    return {
      done,
      chrono,
      running: runs.filter((r) => live(r.status)).length,
      rate: cases ? (passed / cases) * 100 : null,
      cost,
      medianTook: median(times),
      rates: chrono.map((r) => rate(r)),
      costs: chrono.map((r) => r.cost_usd),
      times: chrono.map((r) => took(r)),
    };
  }, [runs]);
}

function Suites({ open, openRun }: { open: (name: string) => void; openRun: (id: string) => void }) {
  const { admin } = useCan();
  const suites = useApi<{ suites: SuiteRow[] }>("/evals/v1/suites", 15000);
  const recent = useApi<{ runs: EvalRun[] }>("/evals/v1/runs?limit=100", 10000);
  const [making, setMaking] = useState(false);
  const [tab, setTab] = useState<"all" | "failing" | "passing" | "never">("all");
  const [find, setFind] = useState("");
  useSlashFocus(".ap-find-suites");
  const list = suites.data?.suites ?? [];
  const runs = recent.data?.runs ?? [];
  const st = useRunStats(runs);
  const lastOf = (s: SuiteRow) => s.runs.find((r) => !live(r.status));
  const failing = list.filter((s) => {
    const l = lastOf(s);
    return l && l.status !== "passed";
  });
  const passing = list.filter((s) => lastOf(s)?.status === "passed");
  const never = list.filter((s) => !s.runs.length);
  const f = find.trim().toLowerCase();
  const rows = (tab === "failing" ? failing : tab === "passing" ? passing : tab === "never" ? never : list).filter(
    (s) => !f || s.name.toLowerCase().includes(f) || s.function.toLowerCase().includes(f),
  );
  const cases = list.reduce((a, s) => a + s.cases, 0);
  const counts: Record<string, number> = {};
  for (const r of runs) counts[statusKey(r.status)] = (counts[statusKey(r.status)] ?? 0) + 1;
  const spendBySuite = new Map<string, number>();
  for (const r of runs) spendBySuite.set(r.suite, (spendBySuite.get(r.suite) ?? 0) + r.cost_usd);
  const wide = useWide();
  const head = (
    <>
      <ConsoleHead
        title="Evals"
        info={<>Suites of cases an agent function must pass. Save <code>evals/*.toml</code> from a repository with <code>forkbase eval --push</code>.</>}
        facts={
          suites.data ? (
            <>
              <Fact label="Suites">{num(list.length)}</Fact>
              <Fact label="Cases">{num(cases)}</Fact>
              <Fact label="Failing" tone={failing.length ? "bad" : undefined}>{num(failing.length)}</Fact>
              {st.running > 0 && <Fact label="Running" tone="warn">{num(st.running)}</Fact>}
            </>
          ) : null
        }
      >
        {admin && !suites.error && <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New suite</Btn>}
      </ConsoleHead>
      <Failed error={suites.error} what="eval suites" />
      {!suites.error && <Failed error={recent.error} what="eval runs" />}
    </>
  );

  const queue = (
    <Queue
      label="Eval suites"
      head={
        <>
          <div className="rn-tabs">
            <Tabs
              small
              label="Show suites"
              value={tab}
              onChange={setTab}
              tabs={[
                { id: "all", label: "All", n: suites.data ? list.length : null },
                { id: "failing", label: "Failing", n: suites.data ? failing.length : null },
                { id: "passing", label: "Passing", n: suites.data ? passing.length : null },
                { id: "never", label: "Never run", n: suites.data ? never.length : null },
              ]}
            />
          </div>
          <QueueTools>
            <span className="apv-find ap-find-suites"><SearchField value={find} onChange={setFind} placeholder="Search suites" label="Search suites" /></span>
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => { void suites.reload(); void recent.reload(); }} />
          </QueueTools>
        </>
      }
      loading={!suites.data && !suites.error}
      empty={
        suites.error ? (
          <Empty icon="check" title="No suites to show">This server can&apos;t list eval suites.</Empty>
        ) : suites.data && !list.length ? (
          <Empty icon="check" title="No suites">Make one here, or save your <code className="inline">evals/*.toml</code> files with <code className="inline">forkbase eval --push</code>.</Empty>
        ) : suites.data && !rows.length ? (
          <Empty icon="search" title="No suites match">Try another tab or search.</Empty>
        ) : null
      }
      foot={<><span>{num(rows.length)} {rows.length === 1 ? "suite" : "suites"}</span><span className="sp" /><span><kbd>/</kbd> search</span></>}
    >
      {rows.map((s) => {
        const last = s.runs[0];
        return (
          <Item
            key={s.name}
            on={false}
            onOpen={() => open(s.name)}
            title={<span className="mono">{s.name}</span>}
            meta={
              <>
                <span className="mono muted">{s.function}</span>
                <span className="muted num">{num(s.cases)} {s.cases === 1 ? "case" : "cases"}</span>
                {last ? (
                  <span className="ap-passn">
                    <Pill tone={TONE[last.status]}>{last.status}</Pill>
                    <PassBar passed={last.passed} failed={last.failed} skipped={last.skipped} total={last.total} />
                    <span className="muted num">{last.passed}/{last.total}</span>
                  </span>
                ) : (
                  <span className="muted">never run</span>
                )}
                <History runs={s.runs} />
              </>
            }
            aside={<span className="muted num" title={when(s.updated_at)}>{ago(s.updated_at)}</span>}
          />
        );
      })}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label={`The last ${runs.length} eval runs`}>
        <Kpi label="Case pass rate" tone={st.rate !== null && st.rate < 100 ? "warn" : undefined} value={pct(st.rate)} sub={recent.data ? `over ${num(st.done.length)} finished runs` : "…"} spark={<Spark values={st.rates} color="var(--success)" />} />
        <Kpi label="Eval runs" value={recent.data ? num(runs.length) : "—"} sub={recent.data ? `${num(counts.passed ?? 0)} passed, ${num((counts.failed ?? 0) + (counts.error ?? 0))} failed` : "…"} />
        <Kpi label="Suites passing" tone={failing.length ? "bad" : undefined} value={suites.data ? `${num(passing.length)}/${num(list.length - never.length)}` : "—"} sub={never.length ? `${num(never.length)} never run` : "by their last run"} />
        <Kpi label="Eval spend" value={recent.data ? usd(st.cost) : "—"} sub={st.done.length ? `${usd(st.cost / Math.max(1, runs.length))} a run` : "no runs yet"} spark={<Spark values={st.costs} color="var(--brand-fill)" />} />
        <Kpi label="Median run time" value={st.medianTook !== null ? secs(st.medianTook) : "—"} sub={st.running ? `${num(st.running)} running now` : "finished runs"} spark={<Spark values={st.times} color="var(--violet)" />} />
      </Kpis>
      <div className="apv-sum-grid">
        <Card title="Run outcomes" count={recent.data ? num(runs.length) : undefined}>
          <SegBar parts={RUN_STATUS.map((s) => ({ key: s.k, label: s.label, n: counts[s.k] ?? 0, color: s.color }))} />
        </Card>
        <Card title="Spend by suite" flush>
          <Bars
            labelWidth="14ch"
            empty="No eval runs yet."
            rows={[...spendBySuite.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6).map(([k, v]) => ({ key: k, label: <span className="mono">{k}</span>, n: v, shown: usd(v), color: "var(--brand-fill)", onClick: () => open(k) }))}
          />
        </Card>
      </div>
      <Card title="Recent runs" count={recent.data ? num(Math.min(8, runs.length)) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="Recent eval runs">
          <table className="ap-table">
            <thead><tr><th>Run</th><th>Passed</th><th className="right">Started</th></tr></thead>
            {!recent.data && !recent.error ? (
              <LoadingRows cols={3} rows={4} />
            ) : (
              <tbody className="rows">
                {runs.slice(0, 8).map((r) => (
                  <tr key={r.id} tabIndex={0} onClick={() => openRun(r.id)} onKeyDown={(e) => e.key === "Enter" && openRun(r.id)}>
                    <td><div className="t mono">{r.suite}</div><div className="sub mono">{r.id}</div></td>
                    <td><span className="ap-passn"><PassBar passed={r.passed} failed={r.failed} skipped={r.skipped} total={r.total} /><span className="muted num">{r.passed}/{r.total}</span></span></td>
                    <td className="right muted num" title={when(r.started_at)}>{ago(r.started_at)}</td>
                  </tr>
                ))}
                {!runs.length && <tr><td colSpan={3} className="muted">No eval runs yet.</td></tr>}
              </tbody>
            )}
          </table>
        </div>
      </Card>
    </Summary>
  );

  return (
    <>
      <Inbox head={head} queue={queue} wide={wide}>{summary}</Inbox>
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
  const st = useRunStats(runs);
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
  const lastDone = st.done[0];
  const prevDone = st.done[1];
  const best = st.rates.filter((x): x is number => x !== null);
  const lastRate = lastDone ? rate(lastDone) : null;
  const prevRate = prevDone ? rate(prevDone) : null;
  const deltaRate = lastRate !== null && prevRate !== null ? lastRate - prevRate : null;
  const versions = new Set(runs.map((r) => r.version ?? "deployed"));
  return (
    <>
      <ConsoleHead
        title={name}
        facts={
          s.data ? (
            <>
              <Fact label="Function"><span className="mono">{s.data.function}</span></Fact>
              <Fact label="Cases">{num(s.data.cases)}</Fact>
              {s.data.max_cost_usd != null && <Fact label="Stops at">{usd(s.data.max_cost_usd)}</Fact>}
              {lastDone && <Fact label="Last run" tone={lastDone.status === "passed" ? "ok" : "bad"}>{lastDone.status}</Fact>}
              {st.running > 0 && <Fact label="Running" tone="warn">{num(st.running)}</Fact>}
              <span className="ov-meta">saved {ago(s.data.updated_at)}{s.data.updated_by ? ` by ${s.data.updated_by}` : ""}</span>
            </>
          ) : null
        }
      >
        <Btn onClick={back}>Suites</Btn>
        {admin && <Btn onClick={() => setEditing(true)}>Edit</Btn>}
        {admin && <Btn kind="danger" onClick={() => void remove()}>Delete</Btn>}
        {operate && (
          <span className="ap-run">
            <label className="sr" htmlFor="ap-version">Version</label>
            <input id="ap-version" className="in mono" value={version} onChange={(e) => setVersion(e.target.value)} placeholder="deployed" aria-invalid={!versionOk} title="The function's version to run; empty: the deployed code" />
            <Btn kind="primary" icon="play" disabled={busy || !versionOk || !s.data} onClick={() => void run()}>{busy ? "Starting…" : "Run suite"}</Btn>
          </span>
        )}
      </ConsoleHead>
      <Failed error={s.error} what="the suite" />

      <Kpis label="This suite's runs">
        <Kpi
          label="Last pass rate"
          tone={lastRate !== null && lastRate < 100 ? "bad" : lastRate === 100 ? "ok" : undefined}
          value={pct(lastRate)}
          sub={lastDone ? <>{lastDone.passed}/{lastDone.total} cases{deltaRate !== null && deltaRate !== 0 ? <>, {deltaRate > 0 ? "+" : "−"}{Math.abs(deltaRate).toFixed(0)} pts on the one before</> : deltaRate === 0 ? ", same as the one before" : ""}</> : "not run yet"}
          spark={<Spark values={st.rates} color="var(--success)" />}
        />
        <Kpi label="Runs" value={s.data ? num(runs.length) : "—"} sub={s.data ? `${num(st.done.filter((r) => r.status === "passed").length)} passed, ${num(versions.size)} ${versions.size === 1 ? "version" : "versions"}` : "…"} />
        <Kpi label="Best and worst" value={best.length ? pct(Math.max(...best)) : "—"} sub={best.length ? `worst ${pct(Math.min(...best))}` : "no finished runs"} />
        <Kpi label="Spend" value={s.data ? usd(st.cost) : "—"} sub={runs.length ? `${usd(st.cost / runs.length)} a run` : "…"} spark={<Spark values={st.costs} color="var(--brand-fill)" />} />
        <Kpi label="Median run time" value={st.medianTook !== null ? secs(st.medianTook) : "—"} sub={lastDone && took(lastDone) !== null ? `last ${secs(took(lastDone)!)}` : "finished runs"} spark={<Spark values={st.times} color="var(--violet)" />} />
      </Kpis>

      <div className="ov-grid">
        <Card
          title="Runs"
          count={s.data ? num(runs.length) : undefined}
          flush
          actions={
            <>
              <span className="muted">{picked.length === 2 ? "Two runs picked" : "Pick two to compare"}</span>
              {prevDone && picked.length !== 2 && <Btn small onClick={() => compare(prevDone.id, lastDone.id)}>Compare last two</Btn>}
              <Btn
                small
                kind={picked.length === 2 ? "primary" : "default"}
                disabled={picked.length !== 2}
                onClick={() => {
                  const [x, y] = [...picked].sort((p, q) => (runs.find((r) => r.id === p)?.started_at ?? 0) - (runs.find((r) => r.id === q)?.started_at ?? 0));
                  compare(x, y);
                }}
              >
                Compare
              </Btn>
            </>
          }
        >
          <div className="scroll" tabIndex={0} role="region" aria-label="Runs of the suite">
            <table className="ap-table">
              <thead>
                <tr><th className="ap-pick"><span className="sr">Pick</span></th><th>Run</th><th>Status</th><th>Passed</th><th>Version</th><th className="right">Cost</th><th className="right">Took</th><th>By</th><th className="right">Started</th></tr>
              </thead>
              {!s.data ? (
                <LoadingRows cols={9} />
              ) : (
                <tbody className="rows">
                  {runs.map((r) => (
                    <tr key={r.id} aria-selected={picked.includes(r.id)} onClick={() => openRun(r.id)}>
                      <td className="ap-pick" onClick={(e) => e.stopPropagation()}><Check label={`Pick ${r.id}`} checked={picked.includes(r.id)} onChange={(on) => pick(r.id, on)} /></td>
                      <td><span className="ap-id"><span className="mono">{r.id}</span><CopyBtn text={r.id} what={`the run id ${r.id}`} /></span></td>
                      <td><Pill tone={TONE[r.status]}>{r.status}</Pill></td>
                      <td>
                        <span className="ap-passn">
                          <PassBar passed={r.passed} failed={r.failed} skipped={r.skipped} total={r.total} />
                          <span className="num">{r.passed}/{r.total}</span>
                          {r.skipped ? <span className="muted num">{r.skipped} skipped</span> : null}
                        </span>
                      </td>
                      <td className="mono muted">{r.version ?? "deployed"}</td>
                      <td className="right num">{usd(r.cost_usd)}</td>
                      <td className="right num muted">{took(r) !== null ? secs(took(r)!) : live(r.status) ? "running" : "—"}</td>
                      <td className="muted ellipsis">{r.started_by ?? "service key"}</td>
                      <td className="right muted num" title={when(r.started_at)}>{ago(r.started_at)}</td>
                    </tr>
                  ))}
                </tbody>
              )}
            </table>
            {s.data && !runs.length && <Empty icon="play" title="Not run yet">{operate ? "Run it with the button at the top." : "An operator or admin runs it."}</Empty>}
          </div>
        </Card>

        <div className="ap-stack">
          <Card title="Cases" count={s.data?.case_list ? num(s.data.case_list.length) : undefined} flush>
            {!s.data ? (
              <div className="ov-card-b"><div className="ov-skel" style={{ height: 120 }} /></div>
            ) : !s.data.case_list?.length ? (
              <p className="ap-none muted">The suite lists no cases.</p>
            ) : (
              <div className="scroll" tabIndex={0} role="region" aria-label="Cases of the suite">
                <table className="ap-table">
                  <thead><tr><th>Case</th><th className="right">Repeats</th><th className="right">Checks</th></tr></thead>
                  <tbody>
                    {s.data.case_list.map((c) => (
                      <tr key={c.name}><td><div className="t ellipsis">{c.name}</div></td><td className="right num">{c.repeat}</td><td className="right num">{c.expect.length}</td></tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </Card>
          <Card title="Run outcomes" count={s.data ? num(runs.length) : undefined}>
            <SegBar
              parts={RUN_STATUS.map((x) => ({ key: x.k, label: x.label, n: runs.filter((r) => statusKey(r.status) === x.k).length, color: x.color }))}
            />
          </Card>
        </div>
      </div>
      <SuiteSheet open={editing} name={name} onClose={() => setEditing(false)} onSaved={() => { setEditing(false); void s.reload(); }} />
    </>
  );
}

function RunView({ id, toSuite, compare }: { id: string; toSuite: (name: string) => void; compare: (a: string, b: string) => void }) {
  const { operate } = useCan();
  const r = useApi<EvalRun & { results: Result[] }>(`/evals/v1/runs/${encodeURIComponent(id)}`, 2000);
  const run = r.data;
  const suite = useApi<SuiteFull>(run ? `/evals/v1/suites/${encodeURIComponent(run.suite)}` : null);
  const [open, setOpen] = useState<number | null>(null);
  const [tab, setTab] = useState<"all" | "failed" | "passed" | "other">("all");
  const [find, setFind] = useState("");
  useSlashFocus(".ap-find-cases");
  const toast = useToast();
  const done = run ? run.passed + run.failed + run.skipped : 0;
  const results = run?.results ?? [];
  const prev = run ? (suite.data?.runs ?? []).find((x) => x.id !== run.id && x.started_at < run.started_at && !live(x.status)) : undefined;
  const stop = async () => {
    try {
      await api(`/evals/v1/runs/${encodeURIComponent(id)}/stop`, { method: "POST" });
      toast.ok("Stopping after the case in progress");
      void r.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const failed = results.filter((c) => c.status === "failed");
  const passed = results.filter((c) => c.status === "passed");
  const other = results.filter((c) => c.status !== "failed" && c.status !== "passed");
  const f = find.trim().toLowerCase();
  const rows = (tab === "failed" ? failed : tab === "passed" ? passed : tab === "other" ? other : results).filter(
    (c) => !f || c.name.toLowerCase().includes(f) || c.failures.some((x) => x.toLowerCase().includes(f)),
  );
  const trials = results.reduce((a, c) => a + c.runs.length, 0);
  const caseTime = results.filter((c) => c.seconds).map((c) => c.seconds);
  const tookS = run ? ((run.ended_at ?? Date.now()) - run.started_at) / 1000 : null;
  const slow = [...results].filter((c) => c.seconds > 0).sort((a, b) => b.seconds - a.seconds).slice(0, 6);
  const costly = [...results].filter((c) => c.cost_usd > 0).sort((a, b) => b.cost_usd - a.cost_usd).slice(0, 6);
  return (
    <>
      <ConsoleHead
        title={run ? `${run.suite} · ${run.id}` : id}
        facts={
          run ? (
            <>
              <Fact label="Status" tone={run.status === "passed" ? "ok" : run.status === "failed" || run.status === "error" ? "bad" : "warn"}>{run.status}</Fact>
              <Fact label="Function"><span className="mono">{run.function}</span></Fact>
              <Fact label="Code">{run.version != null ? `version ${run.version}` : "deployed"}</Fact>
              <span className="ov-meta" title={when(run.started_at)}>started {ago(run.started_at)} by {run.started_by ?? "the service key"}</span>
            </>
          ) : null
        }
      >
        {run && <Btn onClick={() => toSuite(run.suite)}>{run.suite}</Btn>}
        {prev && run && <Btn onClick={() => compare(prev.id, run.id)}>Compare with the run before</Btn>}
        {run && run.status === "running" && operate && <Btn onClick={() => void stop()}>Stop</Btn>}
      </ConsoleHead>
      <Failed error={r.error} what="the eval run" />
      {run && (
        <>
          {run.status === "stopped" && <Callout tone="warn" title="Stopped early">{run.error ?? "Someone stopped it."} {run.skipped} {run.skipped === 1 ? "case was" : "cases were"} skipped.</Callout>}
          {run.status === "interrupted" && <Callout tone="warn" title="Cut short">The server stopped while it ran. Cases not finished show as they were; run the suite again.</Callout>}
          {run.status === "error" && <Callout tone="bad" title="It couldn't run">{run.error}</Callout>}
        </>
      )}

      <Kpis label="This eval run">
        <Kpi label="Pass rate" tone={run && run.failed ? "bad" : run && !live(run.status) && run.passed === run.total ? "ok" : undefined} value={run ? pct(rate(run)) : "—"} sub={run ? `${run.passed}/${run.total} cases` : "…"} />
        <Kpi label="Failed" tone={run?.failed ? "bad" : undefined} value={run ? num(run.failed) : "—"} sub={run ? `${num(run.skipped)} skipped` : "…"} />
        <Kpi label="Cost" value={run ? usd(run.cost_usd) : "—"} sub={run && done ? `${usd(run.cost_usd / done)} a case` : "…"} />
        <Kpi label="Took" value={tookS !== null ? secs(tookS) : "—"} sub={run && live(run.status) ? `${done} of ${run.total} done` : caseTime.length ? `median case ${secs(median(caseTime)!)}` : "…"} />
        <Kpi label="Trials" value={run ? num(trials) : "—"} sub={run ? `${num(results.reduce((a, c) => a + c.repeats, 0))} repeats asked` : "…"} />
      </Kpis>
      {run && live(run.status) && (
        <div className="ap-prog" role="progressbar" aria-valuemin={0} aria-valuemax={run.total} aria-valuenow={done} aria-label="Cases done">
          <i style={{ width: `${run.total ? (done / run.total) * 100 : 0}%` }} />
        </div>
      )}

      <div className="ov-grid">
        <Card title="Cases" count={run ? num(results.length) : undefined} flush>
          <div className="ap-tools">
            <Tabs
              small
              label="Show cases"
              value={tab}
              onChange={setTab}
              tabs={[
                { id: "all", label: "All", n: results.length },
                { id: "failed", label: "Failed", n: failed.length },
                { id: "passed", label: "Passed", n: passed.length },
                { id: "other", label: "Other", n: other.length },
              ]}
            />
            <span className="sp" />
            <span className="ap-find-cases"><SearchField value={find} onChange={setFind} placeholder="Search cases  /" label="Search cases and failures" /></span>
          </div>
          <div className="scroll" tabIndex={0} role="region" aria-label="Cases">
            <table className="ap-table">
              <thead><tr><th>Case</th><th>Status</th><th className="right">Trials passed</th><th className="right">Cost</th><th className="right">Took</th></tr></thead>
              {!run ? (
                <LoadingRows cols={5} />
              ) : (
                <tbody className="rows">
                  {rows.map((c) => (
                    <tr key={c.idx} tabIndex={0} onClick={() => setOpen(c.idx)} onKeyDown={(e) => e.key === "Enter" && setOpen(c.idx)}>
                      <td>
                        <div className="t">{c.name}</div>
                        {c.failures[0] && <div className="sub bad" title={c.failures[0]}>{c.failures[0]}{c.failures.length > 1 ? ` (+${c.failures.length - 1})` : ""}</div>}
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
            {run && !rows.length && <Empty icon="check" title={tab === "failed" && !f ? "No case failed" : "No cases match"}>{tab === "failed" && !f ? "Every finished case passed." : "Try another tab or search."}</Empty>}
          </div>
        </Card>
        <div className="ap-stack">
          <Card title="Case outcomes" count={run ? num(results.length) : undefined}>
            <SegBar parts={CASE_STATUS.map((x) => ({ key: x.k, label: x.label, n: results.filter((c) => c.status === x.k).length, color: x.color }))} />
          </Card>
          <Card title="Slowest cases" flush>
            <Bars labelWidth="16ch" empty="No case has finished yet." rows={slow.map((c) => ({ key: String(c.idx), label: c.name, title: c.name, n: c.seconds, shown: secs(c.seconds), color: "var(--violet)", onClick: () => setOpen(c.idx) }))} />
          </Card>
          {costly.length > 0 && (
            <Card title="Costliest cases" flush>
              <Bars labelWidth="16ch" rows={costly.map((c) => ({ key: String(c.idx), label: c.name, title: c.name, n: c.cost_usd, shown: usd(c.cost_usd), color: "var(--brand-fill)", onClick: () => setOpen(c.idx) }))} />
            </Card>
          )}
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
                  <ul className="ap-fails">{c.failures.map((x, i) => <li key={i}>{x}</li>)}</ul>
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

type Group = "broken" | "fixed" | "status" | "outcome" | "same";
const GROUPS: { k: Group; label: string; tone: string }[] = [
  { k: "broken", label: "Now failing", tone: "bad" },
  { k: "fixed", label: "Now passing", tone: "ok" },
  { k: "status", label: "Other status change", tone: "warn" },
  { k: "outcome", label: "Same status, different outcome", tone: "warn" },
  { k: "same", label: "Unchanged", tone: "" },
];
const groupOf = (x: CompareCase): Group => {
  const a = x.a?.status;
  const b = x.b?.status;
  if (a === "passed" && b === "failed") return "broken";
  if (a === "failed" && b === "passed") return "fixed";
  if (!x.same_status) return "status";
  if (x.same_outcome === false) return "outcome";
  return "same";
};

function CompareView({ a, b, toSuite, openRun, swap }: { a: string; b: string; toSuite: (n: string) => void; openRun: (id: string) => void; swap: () => void }) {
  const c = useApi<Compared>(`/evals/v1/compare?a=${encodeURIComponent(a)}&b=${encodeURIComponent(b)}`);
  const [onlyChanged, setOnlyChanged] = useState(true);
  const [open, setOpen] = useState<string | null>(null);
  const d = c.data;
  const grouped = useMemo(() => {
    const m: Record<Group, CompareCase[]> = { broken: [], fixed: [], status: [], outcome: [], same: [] };
    for (const x of d?.cases ?? []) m[groupOf(x)].push(x);
    return m;
  }, [d]);
  const shown = GROUPS.filter((g) => grouped[g.k].length && (!onlyChanged || g.k !== "same"));
  const label = (r: EvalRun) => `${r.id} · ${r.version != null ? `v${r.version}` : "deployed"} · ${ago(r.started_at)}`;
  const side = (s: Side) => (s ? <span className="ap-vs"><Pill tone={TONE[s.status]}>{s.status}</Pill> <span className="muted num">{s.passed}/{s.repeats}</span></span> : <span className="muted">not in it</span>);
  const ta = d ? took(d.a) : null;
  const tb = d ? took(d.b) : null;
  return (
    <>
      <ConsoleHead
        title="Compare eval runs"
        facts={
          d ? (
            <>
              <Fact label="A"><span className="mono">{label(d.a)}</span></Fact>
              <Fact label="B"><span className="mono">{label(d.b)}</span></Fact>
              {d.ignore.length > 0 && <span className="ov-meta">ignoring <span className="mono">{d.ignore.join(", ")}</span></span>}
            </>
          ) : null
        }
      >
        {d && <Btn onClick={() => toSuite(d.b.suite)}>{d.b.suite}</Btn>}
        <Btn onClick={swap}>Swap A and B</Btn>
        {d && <Btn onClick={() => openRun(d.a.id)}>Run A</Btn>}
        {d && <Btn onClick={() => openRun(d.b.id)}>Run B</Btn>}
      </ConsoleHead>
      <Failed error={c.error} what="the comparison" />

      <Kpis label="A against B">
        <Kpi
          label="Passed in B"
          tone={d && d.b.passed < d.a.passed ? "bad" : undefined}
          value={d ? <>{d.b.passed}<span className="muted">/{d.summary.cases}</span></> : "—"}
          sub={d ? <>{d.a.passed} in A{d.b.passed !== d.a.passed ? `, ${signed(d.b.passed - d.a.passed, String)}` : ""}</> : "…"}
        />
        <Kpi label="Now failing" tone={d?.summary.broken ? "bad" : undefined} value={d ? num(d.summary.broken) : "—"} sub="passed in A, failed in B" />
        <Kpi label="Now passing" tone={d?.summary.fixed ? "ok" : undefined} value={d ? num(d.summary.fixed) : "—"} sub="failed in A, passed in B" />
        <Kpi label="Different outcome" tone={d?.summary.changed_outcomes ? "warn" : undefined} value={d ? num(d.summary.changed_outcomes) : "—"} sub="rows, effects or verdict" />
        <Kpi label="Cost of B" value={d ? usd(d.b.cost_usd) : "—"} sub={d ? <>{usd(d.a.cost_usd)} in A{d.b.cost_usd !== d.a.cost_usd ? `, ${signed(d.b.cost_usd - d.a.cost_usd, usd)}` : ""}</> : "…"} />
        <Kpi label="B took" value={tb !== null ? secs(tb) : "—"} sub={ta !== null ? <>{secs(ta)} in A{tb !== null ? `, ${signed(tb - ta, secs)}` : ""}</> : "…"} />
      </Kpis>

      <Card
        title="Cases"
        count={d ? num(d.cases.length) : undefined}
        flush
        actions={<Check checked={onlyChanged} onChange={setOnlyChanged}>Only cases that differ{d ? ` (${num(d.cases.length - grouped.same.length)})` : ""}</Check>}
      >
        <div className="scroll" tabIndex={0} role="region" aria-label="Cases compared">
          <table className="ap-table">
            <thead><tr><th>Case</th><th>A</th><th>B</th><th>Outcome</th><th className="right">B cost</th><th className="right">Cost change</th><th className="right">Time change</th></tr></thead>
            {!d ? (
              <LoadingRows cols={7} />
            ) : (
              shown.map((g) => (
                <tbody key={g.k} className="rows">
                  <tr className={`ap-group ${g.tone}`}><td colSpan={7}><b className="num">{grouped[g.k].length}</b>{g.label}</td></tr>
                  {grouped[g.k].map((x) => (
                    <tr key={x.name} tabIndex={0} onClick={() => setOpen(x.name)} onKeyDown={(e) => e.key === "Enter" && setOpen(x.name)}>
                      <td>
                        <div className="t">{x.name}</div>
                        {g.k === "broken" && x.b?.failures[0] && <div className="sub bad" title={x.b.failures[0]}>{x.b.failures[0]}</div>}
                      </td>
                      <td>{side(x.a)}</td>
                      <td>{side(x.b)}</td>
                      <td>{x.same_outcome === null ? <span className="muted">no trial</span> : x.same_outcome ? <span className="muted">same</span> : <Pill tone="held">differs</Pill>}</td>
                      <td className="right num muted">{x.b ? usd(x.b.cost_usd) : ""}</td>
                      <td className="right num">{signed(x.cost_delta_usd, usd)}</td>
                      <td className="right num muted">{signed(x.seconds_delta, secs)}</td>
                    </tr>
                  ))}
                </tbody>
              ))
            )}
          </table>
          {d && !shown.length && <Empty icon="check" title="No differences">Every case has the same status and the same outcome in both runs.</Empty>}
        </div>
      </Card>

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
                  <ul className="ap-fails">{x[k]!.failures.map((f, i) => <li key={i}>{f}</li>)}</ul>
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
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full={!!project.agents && !suite && !run && !(a && b)}>
      {!project.agents ? (
        <>
          <PageHead title="Evals" sub="Suites of cases an agent function must pass." />
          <div className="card"><AgentsOff /></div>
        </>
      ) : a && b ? (
        <CompareView a={a} b={b} toSuite={(n) => go({ suite: n })} openRun={(id) => go({ run: id })} swap={() => go({ a: b, b: a })} />
      ) : run ? (
        <RunView id={run} toSuite={(n) => go({ suite: n })} compare={(x, y) => go({ a: x, b: y })} />
      ) : suite ? (
        <SuiteView name={suite} back={() => go({})} openRun={(id) => go({ run: id })} compare={(x, y) => go({ a: x, b: y })} />
      ) : (
        <Suites open={(n) => go({ suite: n })} openRun={(id) => go({ run: id })} />
      )}
    </Frame>
  );
}
