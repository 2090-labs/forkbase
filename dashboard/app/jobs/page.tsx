"use client";

import "../ops.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { JobSheet, JobStatus, SourceOf, took } from "@/components/jobs";
import { Btn, Empty, Failed, LoadingRows, Num, SearchField, Tabs } from "@/components/ui";
import { ms, TimeChart } from "@/components/chart";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { bucket, countBy, CopyBtn, Kbd, quantile, useNow } from "@/components/ops-kit";
import { Job, Runtimes } from "@/lib/api";
import { useApi, useKey, useQuery, useStored } from "@/lib/hooks";
import { ago, num } from "@/lib/format";

const TABS = ["all", "queued", "running", "succeeded", "failed", "canceled"] as const;
type Tab = (typeof TABS)[number];
type Status = Job["status"];

const STATUSES: { k: Status; label: string; color: string }[] = [
  { k: "queued", label: "Queued", color: "var(--fg-lighter)" },
  { k: "running", label: "Running", color: "var(--info)" },
  { k: "succeeded", label: "Succeeded", color: "var(--success)" },
  { k: "failed", label: "Failed", color: "var(--destructive)" },
  { k: "canceled", label: "Canceled", color: "var(--fg-muted)" },
];
const IDX: Record<string, number> = Object.fromEntries(STATUSES.map((s, i) => [s.k, i]));

/** The throughput chart's windows: how far back and the bucket. */
const WINDOWS = [
  { id: "1h", label: "1h", back: 3600_000, step: 2 * 60_000 },
  { id: "24h", label: "24h", back: 86400_000, step: 3600_000 },
  { id: "7d", label: "7d", back: 7 * 86400_000, step: 6 * 3600_000 },
] as const;
type Win = (typeof WINDOWS)[number]["id"];

type List = { jobs: Job[]; counts: Record<string, number> };
const LIMIT = 500;

export default function Jobs() {
  const [q, setQ] = useQuery();
  const tab = (q.get("status") as Tab) || "all";
  const fn = q.get("function");
  const filtered = tab !== "all" || !!fn;
  const path = `/jobs/v1/jobs?limit=${LIMIT}${tab === "all" ? "" : `&status=${tab}`}${fn ? `&function=${encodeURIComponent(fn)}` : ""}`;
  const jobs = useApi<List>(path, 3000);
  // the newest jobs of every status and function, for the measures; the same request as the list when it isn't narrowed
  const wide = useApi<List>(filtered ? `/jobs/v1/jobs?limit=${LIMIT}` : null, 5000);
  const rt = useApi<Runtimes>("/jobs/v1/runtimes");
  const sample = (filtered ? wide.data : jobs.data)?.jobs ?? [];
  const counts = jobs.data?.counts ?? wide.data?.counts ?? {};
  const [find, setFind] = useState("");
  const all = jobs.data?.jobs ?? [];
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all.filter((j) => !f || j.id.includes(f) || j.function.toLowerCase().includes(f) || (j.error ?? "").toLowerCase().includes(f));
  }, [all, find]);
  const open = q.get("id");
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  const now = useNow(30_000);
  useKey("/", (e) => {
    e.preventDefault();
    document.querySelector<HTMLInputElement>('.op-jobs input[placeholder^="Search"]')?.focus();
  });

  const finished = (counts.succeeded ?? 0) + (counts.failed ?? 0);
  const rate = finished ? ((counts.succeeded ?? 0) / finished) * 100 : null;
  // a day of jobs an hour at a time, from the newest jobs loaded
  const day = useMemo(() => bucket(sample, (j) => j.created_at, (j) => IDX[j.status] ?? -1, STATUSES.length, 3600_000, 24, now), [sample, now]);
  const durs = useMemo(
    () => sample.filter((j) => j.status === "succeeded" && j.finished_at).map((j) => (j.finished_at as number) - j.created_at).sort((a, b) => a - b),
    [sample],
  );
  const p50 = quantile(durs, 0.5);
  const p95 = quantile(durs, 0.95);
  const loading = !jobs.data && !jobs.error;

  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />}>
      <ConsoleHead
        title="Jobs"
        facts={
          <>
            <Health ok={rt.data ? rt.data.worker : null} label="Worker" detail={rt.data ? (rt.data.worker ? `${rt.data.workers} at once` : "off here") : undefined} />
            {rt.data && <Health ok={rt.data.node ? true : null} label="Node.js" detail={rt.data.node?.version ?? "not installed"} />}
            {rt.data && <Health ok={rt.data.python ? true : null} label="Python" detail={rt.data.python?.version ?? "not installed"} />}
            {jobs.data && <Fact label="Running">{num(counts.running ?? 0)}</Fact>}
            {jobs.data && <Fact label="Queued">{num(counts.queued ?? 0)}</Fact>}
            {jobs.data && !!counts.failed && <Fact label="Failed" tone="bad">{num(counts.failed)}</Fact>}
          </>
        }
      >
        <Link className="btn" href="/jobs/schedules/">Schedules</Link>
        <Link className="btn btn-primary" href="/jobs/functions/?new=1">Deploy a function</Link>
      </ConsoleHead>

      <Failed error={jobs.error} what="jobs" />

      <Kpis label="Queue">
        <Kpi label="Jobs" value={jobs.data ? <Num n={total} /> : "—"} sub="all kept, every function" spark={<Spark values={day.map((p) => p.values.reduce<number>((a, v) => a + (v ?? 0), 0))} />} href="/jobs/" />
        <Kpi label="Queued" value={jobs.data ? <Num n={counts.queued ?? 0} /> : "—"} sub={sample.length ? `${num(sample.filter((j) => j.status === "queued" && j.attempts > 0).length)} retrying` : "…"} href="/jobs/?status=queued" />
        <Kpi label="Running" value={jobs.data ? <Num n={counts.running ?? 0} /> : "—"} sub={rt.data?.worker ? `${rt.data.workers} workers here` : rt.data ? "no worker here" : "…"} href="/jobs/?status=running" />
        <Kpi label="Succeeded" value={jobs.data ? <Num n={counts.succeeded ?? 0} /> : "—"} sub={`${pct(rate)} of ${num(finished)} finished`} spark={<Spark values={day.map((p) => p.values[IDX.succeeded])} color="var(--success)" />} href="/jobs/?status=succeeded" />
        <Kpi label="Failed" tone={counts.failed ? "bad" : undefined} value={jobs.data ? <Num n={counts.failed ?? 0} /> : "—"} sub={`${num(counts.canceled ?? 0)} canceled`} spark={<Spark values={day.map((p) => p.values[IDX.failed])} color="var(--destructive)" />} href="/jobs/?status=failed" />
        <Kpi label="Took, median" value={p50 !== null ? ms(p50) : "—"} sub={p95 !== null ? `p95 ${ms(p95)}, ${num(durs.length)} jobs` : "no finished jobs loaded"} />
      </Kpis>

      <div className="ov-grid">
        <Throughput sample={sample} now={now} truncated={sample.length >= LIMIT} />
        <Card title="By status" count={num(total)}>
          <SegBar parts={STATUSES.map((s) => ({ key: s.k, label: s.label, n: counts[s.k] ?? 0, color: s.color }))} />
        </Card>
      </div>

      <div className="ov-grid3">
        <Card title="By function" count={sample.length ? num(new Set(sample.map((j) => j.function)).size) : undefined} flush actions={<Link className="btn btn-sm" href="/jobs/functions/">Functions</Link>}>
          {sample.length ? (
            <BarList labelWidth="14ch" rows={countBy(sample, (j) => j.function).slice(0, 7).map(([f, n]) => ({ key: f, label: <span className="mono">{f}</span>, n, href: `/jobs/?function=${encodeURIComponent(f)}` }))} />
          ) : (
            <p className="op-none">{loading ? "Loading…" : "No jobs yet."}</p>
          )}
        </Card>
        <Failures sample={sample} onPick={(e) => { setQ({ status: "failed" }); setFind(e); }} loading={loading} />
        <Card title="Started by" flush>
          {sample.length ? (
            <BarList labelWidth="10ch" rows={countBy(sample, (j) => j.source.split(":")[0]).slice(0, 7).map(([k, n]) => ({ key: k, label: <span className="mono">{k}</span>, n, color: "var(--info)" }))} />
          ) : (
            <p className="op-none">{loading ? "Loading…" : "No jobs yet."}</p>
          )}
        </Card>
      </div>

      <section className="card ov-card op-list op-jobs" aria-labelledby="jobs-list-h">
        <div className="ov-card-h">
          <h2 id="jobs-list-h">{fn ? <>Jobs of <span className="mono">{fn}</span></> : "All jobs"}</h2>
          <span className="ov-n num">{num(list.length)}</span>
          <span className="sp" />
          <span className="op-hint hide-sm"><Kbd>/</Kbd> search</span>
          <SearchField value={find} onChange={setFind} placeholder="Search by job, function or error" label="Search jobs" />
          {fn && <Btn small icon="x" onClick={() => setQ({ function: null })} aria-label={`Show every function, not only ${fn}`}>{fn}</Btn>}
          <Btn kind="ghost" iconOnly small icon="refresh" aria-label="Refresh" onClick={() => void jobs.reload()} />
        </div>
        <div className="op-tabs">
          <Tabs
            small
            label="Status"
            value={tab}
            onChange={(s) => setQ({ status: s === "all" ? null : s })}
            tabs={TABS.map((s) => ({ id: s, label: s[0].toUpperCase() + s.slice(1), n: jobs.data ? num(s === "all" ? total : counts[s] ?? 0) : null }))}
          />
        </div>
        <div className="scroll" tabIndex={0} role="region" aria-label="Jobs">
          <table className="ov-table op-table">
            <thead>
              <tr><th>Job</th><th>Status</th><th>Started by</th><th className="right">Attempts</th><th className="right">Took</th><th className="right">Queued</th></tr>
            </thead>
            {!jobs.data ? (
              <LoadingRows cols={6} />
            ) : (
              <tbody className="runs">
                {list.map((j) => {
                  const d = j.finished_at ? j.finished_at - j.created_at : null;
                  return (
                    <tr key={j.id} tabIndex={0} aria-selected={open === j.id} onClick={() => setQ({ id: j.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: j.id })}>
                      <td>
                        <div className="t mono">{j.function}</div>
                        <div className="sub op-sub">
                          <span className="mono">{j.id}</span>
                          <CopyBtn text={j.id} what={`job id ${j.id}`} />
                          {j.mode && j.mode !== "live" && <span className="op-tag">{j.mode}</span>}
                          {j.error && j.status !== "succeeded" && <span className="ellipsis op-err">{j.error}</span>}
                        </div>
                      </td>
                      <td><JobStatus job={j} /></td>
                      <td><SourceOf source={j.source} /></td>
                      <td className={`right num ${j.attempts > 1 ? "op-warn" : "muted"}`}>{j.attempts}/{j.max_attempts}</td>
                      <td className="right num muted">
                        {d !== null ? (
                          <span className="op-dur" title={p95 !== null && d > p95 ? "Slower than the p95 of the jobs loaded" : undefined}>
                            <span className="op-dur-bar" aria-hidden="true"><i className={p95 !== null && d > p95 ? "slow" : ""} style={{ width: `${Math.min(100, (d / Math.max(1, p95 ?? d)) * 100)}%` }} /></span>
                            {took(j.created_at, j.finished_at)}
                          </span>
                        ) : j.status === "running" ? (
                          <span className="op-running">{took(j.created_at, now)}</span>
                        ) : "—"}
                      </td>
                      <td className="right num muted" title={new Date(j.created_at).toISOString()}>{ago(j.created_at)}</td>
                    </tr>
                  );
                })}
              </tbody>
            )}
          </table>
          {jobs.data && !list.length && (
            <Empty icon="zap" title={total ? "No jobs match" : "No jobs yet"}>
              {total ? "Change the status or the search." : <>Deploy a function, then start a job: <code className="inline">POST /jobs/v1/functions/:name/invoke</code>, a schedule, or a trigger.</>}
            </Empty>
          )}
        </div>
        <div className="tfoot">
          <span>{num(list.length)} {list.length === 1 ? "job" : "jobs"}{all.length >= LIMIT ? ` (the newest ${LIMIT})` : ""}</span>
          <span className="sp" />
          <span className="hide-sm">Refreshes every 3 s. Finished jobs are kept for jobs.keep_days</span>
        </div>
      </section>
      <JobSheet id={open} onClose={() => setQ({ id: null })} onChanged={() => void jobs.reload()} />
    </Frame>
  );
}

/** Jobs created over time, stacked by status, from the newest jobs loaded. */
function Throughput({ sample, now, truncated }: { sample: Job[]; now: number; truncated: boolean }) {
  const [win, setWin] = useStored<Win>("fb.jobs.window", "24h");
  const w = WINDOWS.find((x) => x.id === win) ?? WINDOWS[1];
  const n = Math.ceil(w.back / w.step);
  const points = useMemo(() => bucket(sample, (j) => j.created_at, (j) => IDX[j.status] ?? -1, STATUSES.length, w.step, n, now), [sample, w, n, now]);
  const oldest = sample.length ? Math.min(...sample.map((j) => j.created_at)) : now;
  const short = truncated && oldest > now - w.back;
  return (
    <Card
      title="Throughput"
      actions={<Tabs small label="Window" value={win} onChange={setWin} tabs={WINDOWS.map((x) => ({ id: x.id, label: x.label }))} />}
    >
      <TimeChart
        title={`Jobs created, by ${w.step >= 3600_000 ? `${w.step / 3600_000} h` : `${w.step / 60_000} min`}, by status now`}
        height={196}
        stepMs={w.step}
        series={STATUSES.map((s) => ({ name: s.label, color: s.color }))}
        points={points}
        empty="No jobs in this window."
      />
      {short && <p className="op-note">From the newest {LIMIT} jobs: older than {ago(oldest)} isn&apos;t counted.</p>}
    </Card>
  );
}

/** Failed jobs grouped by the first line of their error. */
function Failures({ sample, onPick, loading }: { sample: Job[]; onPick: (e: string) => void; loading: boolean }) {
  const failed = sample.filter((j) => j.status === "failed" || (j.status === "queued" && j.attempts > 0 && j.error));
  const groups = countBy(failed, (j) => (j.error ?? "no error given").split("\n")[0].slice(0, 160));
  return (
    <Card title="Failure reasons" count={groups.length ? num(failed.length) : undefined} flush>
      {groups.length ? (
        <ul className="op-reasons">
          {groups.slice(0, 6).map(([e, n]) => (
            <li key={e}>
              <button type="button" onClick={() => onPick(e.slice(0, 60))} title={e}>
                <span className="mono ellipsis">{e}</span>
                <b className="num">{num(n)}</b>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="op-none">{loading ? "Loading…" : "No failures among the jobs loaded."}</p>
      )}
    </Card>
  );
}
