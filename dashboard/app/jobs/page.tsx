"use client";

import "../ops.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { JobSheet, JobStatus, SourceOf, took } from "@/components/jobs";
import { Btn, Empty, Failed, Icon, Num, SearchField, Tabs, useConfirm, useToast } from "@/components/ui";
import { Bulk, Inbox, Item, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { downloadCsv, eachOf, SelBox, useSelection } from "@/components/agents-adv";
import { ms, TimeChart } from "@/components/chart";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { bucket, countBy, quantile, useNow } from "@/components/ops-kit";
import { api, Job, Runtimes } from "@/lib/api";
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
    document.querySelector<HTMLInputElement>(".apv-find input")?.focus();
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
  const wideScr = useWide();
  const confirm = useConfirm();
  const toast = useToast();
  const go = (id: string) => setQ({ id }, false);
  const ids = useMemo(() => list.map((j) => j.id), [list]);
  const steps = useSteps(ids, open, go);
  const pick = useSelection(ids);
  const picked = list.filter((j) => pick.has(j.id));
  const live = picked.filter((j) => j.status === "queued" || j.status === "running");
  const dead = picked.filter((j) => j.status === "failed" || j.status === "canceled");
  const bulk = async (what: "cancel" | "retry", js: Job[]) => {
    const n = js.length;
    const ok = await confirm({ title: `${what === "cancel" ? "Cancel" : "Run again"} ${num(n)} ${n === 1 ? "job" : "jobs"}?`, body: what === "cancel" ? "Running ones stop within a second or two; queued ones won't start." : "Each starts again as a new job with the same input.", ok: what === "cancel" ? "Cancel jobs" : "Run again", danger: what === "cancel" });
    if (!ok) return;
    const { ok: k, err } = await eachOf(js.map((j) => j.id), (id) => api(`/jobs/v1/jobs/${id}/${what}`, { method: "POST" }));
    if (err) toast.bad(`${num(k)} done; ${err}`);
    else toast.ok(`${what === "cancel" ? "Canceled" : "Started again"}: ${num(k)}`);
    pick.clear();
    void jobs.reload();
  };
  const csv = (js: Job[]) =>
    downloadCsv(
      `jobs-${new Date().toISOString().slice(0, 10)}.csv`,
      ["id", "function", "status", "source", "attempts", "max_attempts", "created", "finished", "error"],
      js.map((j) => [j.id, j.function, j.status, j.source, j.attempts, j.max_attempts, new Date(j.created_at).toISOString(), j.finished_at ? new Date(j.finished_at).toISOString() : "", j.error ?? ""]),
    );

  const head = (
    <>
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
            {p50 !== null && <Fact label="Median">{ms(p50)}</Fact>}
          </>
        }
      >
        <Link className="btn" href="/jobs/schedules/">Schedules</Link>
        <Link className="btn btn-primary" href="/jobs/functions/?new=1">Deploy a function</Link>
      </ConsoleHead>
      <Failed error={jobs.error} what="jobs" />
    </>
  );

  const queue = (
    <Queue
      label="Jobs"
      head={
        <>
          <div className="rn-tabs">
            <Tabs
              small
              label="Status"
              value={tab}
              onChange={(st) => { pick.clear(); setQ({ status: st === "all" ? null : st, id: null }); }}
              tabs={TABS.map((st) => ({ id: st, label: st[0].toUpperCase() + st.slice(1), n: jobs.data ? num(st === "all" ? total : counts[st] ?? 0) : null }))}
            />
          </div>
          <QueueTools>
            {list.length > 0 && <SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every job listed" />}
            <span className="apv-find op-jobs"><SearchField value={find} onChange={setFind} placeholder="Search by job, function or error" label="Search jobs" /></span>
            <Btn kind="ghost" iconOnly icon="download" aria-label="Export these jobs as CSV" disabled={!list.length} onClick={() => csv(list)} />
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void jobs.reload()} />
          </QueueTools>
          {fn && (
            <div className="apv-chips">
              <button type="button" className="apv-chip on" onClick={() => setQ({ function: null })} aria-label={`Show every function, not only ${fn}`}>
                <span className="mono">{fn}</span><Icon name="x" />
              </button>
            </div>
          )}
        </>
      }
      bulk={
        <Bulk n={pick.sel.size} onClear={pick.clear}>
          <Btn icon="download" onClick={() => csv(picked)}>Export</Btn>
          {dead.length > 0 && <Btn icon="refresh" onClick={() => void bulk("retry", dead)}>Run {num(dead.length)} again</Btn>}
          {live.length > 0 && <Btn kind="danger" onClick={() => void bulk("cancel", live)}>Cancel {num(live.length)}</Btn>}
        </Bulk>
      }
      loading={!jobs.data && !jobs.error}
      empty={
        jobs.data && !list.length ? (
          <Empty icon="zap" title={total ? "No jobs match" : "No jobs yet"}>
            {total ? "Change the status or the search." : <>Deploy a function, then start a job: <code className="inline">POST /jobs/v1/functions/:name/invoke</code>, a schedule, or a trigger.</>}
          </Empty>
        ) : null
      }
      foot={
        <>
          <span>{num(list.length)} {list.length === 1 ? "job" : "jobs"}{all.length >= LIMIT ? `, the newest ${LIMIT}` : ""}</span>
          <span className="sp" />
          <span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span>
        </>
      }
    >
      {list.map((j) => {
        const d = j.finished_at ? j.finished_at - j.created_at : null;
        const slow = d !== null && p95 !== null && d > p95;
        return (
          <Item
            key={j.id}
            on={open === j.id}
            picked={pick.has(j.id)}
            onOpen={() => go(j.id)}
            onPick={() => pick.toggle(j.id)}
            pickLabel={`Select job ${j.id}`}
            title={<span className="mono">{j.function}</span>}
            meta={
              <>
                <JobStatus job={j} />
                <SourceOf source={j.source} />
                {j.attempts > 1 && <span className="op-warn num">{j.attempts}/{j.max_attempts} tries</span>}
                {j.mode && j.mode !== "live" && <span className="ag-tag">{j.mode}</span>}
                {j.error && j.status !== "succeeded" && <span className="ellipsis op-err" title={j.error}>{j.error.split("\n")[0]}</span>}
              </>
            }
            aside={
              <>
                <span className="num muted" title={new Date(j.created_at).toISOString()}>{ago(j.created_at).replace(" ago", "")}</span>
                {d !== null ? <span className={`apv-left num ${slow ? "op-warn" : ""}`} title={slow ? "Slower than the p95 of the jobs loaded" : undefined}>{took(j.created_at, j.finished_at)}</span> : j.status === "running" ? <span className="apv-left op-running">{took(j.created_at, now)}</span> : null}
              </>
            }
          />
        );
      })}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Queue">
        <Kpi label="Jobs" value={jobs.data ? <Num n={total} /> : "—"} sub="all kept, every function" spark={<Spark values={day.map((p) => p.values.reduce<number>((a, v) => a + (v ?? 0), 0))} />} />
        <Kpi label="Queued" value={jobs.data ? <Num n={counts.queued ?? 0} /> : "—"} sub={sample.length ? `${num(sample.filter((j) => j.status === "queued" && j.attempts > 0).length)} retrying` : "…"} href="/jobs/?status=queued" />
        <Kpi label="Succeeded" value={jobs.data ? <Num n={counts.succeeded ?? 0} /> : "—"} sub={`${pct(rate)} of ${num(finished)} finished`} spark={<Spark values={day.map((p) => p.values[IDX.succeeded])} color="var(--success)" />} href="/jobs/?status=succeeded" />
        <Kpi label="Failed" tone={counts.failed ? "bad" : undefined} value={jobs.data ? <Num n={counts.failed ?? 0} /> : "—"} sub={`${num(counts.canceled ?? 0)} canceled`} spark={<Spark values={day.map((p) => p.values[IDX.failed])} color="var(--destructive)" />} href="/jobs/?status=failed" />
        <Kpi label="Took, median" value={p50 !== null ? ms(p50) : "—"} sub={p95 !== null ? `p95 ${ms(p95)}, ${num(durs.length)} jobs` : "no finished jobs loaded"} />
      </Kpis>
      <Throughput sample={sample} now={now} truncated={sample.length >= LIMIT} />
      <div className="apv-sum-grid">
        <Card title="By status" count={num(total)}>
          <SegBar parts={STATUSES.map((st) => ({ key: st.k, label: st.label, n: counts[st.k] ?? 0, color: st.color }))} />
        </Card>
        <Failures sample={sample} onPick={(e) => { setQ({ status: "failed" }); setFind(e); }} loading={loading} />
        <Card title="By function" count={sample.length ? num(new Set(sample.map((j) => j.function)).size) : undefined} flush actions={<Link className="btn btn-sm" href="/jobs/functions/">Functions</Link>}>
          {sample.length ? (
            <BarList labelWidth="14ch" rows={countBy(sample, (j) => j.function).slice(0, 7).map(([f, n]) => ({ key: f, label: <span className="mono">{f}</span>, n, href: `/jobs/?function=${encodeURIComponent(f)}` }))} />
          ) : (
            <p className="op-none">{loading ? "Loading…" : "No jobs yet."}</p>
          )}
        </Card>
        <Card title="Started by" flush>
          {sample.length ? (
            <BarList labelWidth="10ch" rows={countBy(sample, (j) => j.source.split(":")[0]).slice(0, 7).map(([k, n]) => ({ key: k, label: <span className="mono">{k}</span>, n, color: "var(--info)" }))} />
          ) : (
            <p className="op-none">{loading ? "Loading…" : "No jobs yet."}</p>
          )}
        </Card>
      </div>
    </Summary>
  );

  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />} full>
      <Inbox head={head} queue={queue} wide={wideScr}>
        {open ? <JobSheet inline id={open} onClose={() => setQ({ id: null }, false)} onChanged={() => void jobs.reload()} {...steps} /> : summary}
      </Inbox>
      {!wideScr && <JobSheet id={open} onClose={() => setQ({ id: null })} onChanged={() => void jobs.reload()} {...steps} />}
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
