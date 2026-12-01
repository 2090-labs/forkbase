"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { JobsMenu } from "@/components/menus";
import { JobSheet, JobStatus, SourceOf, took } from "@/components/jobs";
import { Btn, Empty, Failed, LoadingRows, PageHead, SearchField, Tabs } from "@/components/ui";
import { Job } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago } from "@/lib/format";

const TABS = ["all", "queued", "running", "succeeded", "failed", "canceled"] as const;
type Tab = (typeof TABS)[number];

export default function Jobs() {
  const [q, setQ] = useQuery();
  const tab = (q.get("status") as Tab) || "all";
  const fn = q.get("function");
  const path = `/jobs/v1/jobs?limit=500${tab === "all" ? "" : `&status=${tab}`}${fn ? `&function=${encodeURIComponent(fn)}` : ""}`;
  const jobs = useApi<{ jobs: Job[]; counts: Record<string, number> }>(path, 3000);
  const [find, setFind] = useState("");
  const all = jobs.data?.jobs ?? [];
  const counts = jobs.data?.counts ?? {};
  const list = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all.filter((j) => !f || j.id.includes(f) || j.function.toLowerCase().includes(f) || (j.error ?? "").toLowerCase().includes(f));
  }, [all, find]);
  const open = q.get("id");
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  return (
    <Frame section="jobs" menuTitle="Jobs" menu={<JobsMenu />}>
      <PageHead title="Jobs" sub="Every job of every function: started by a call, a schedule or a trigger, tried again with backoff when it fails, its steps kept between attempts.">
        <Link className="btn btn-primary" href="/jobs/functions/?new=1">Deploy a function</Link>
      </PageHead>
      <Tabs
        label="Status"
        value={tab}
        onChange={(s) => setQ({ status: s === "all" ? null : s })}
        tabs={TABS.map((s) => ({ id: s, label: s[0].toUpperCase() + s.slice(1), n: jobs.data ? (s === "all" ? total : counts[s] ?? 0) : null }))}
      />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Search by job, function or error" label="Search jobs" />
        {fn && <Btn small icon="x" onClick={() => setQ({ function: null })}>{fn}</Btn>}
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void jobs.reload()} />
      </div>
      <Failed error={jobs.error} what="jobs" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Jobs">
          <table>
            <thead>
              <tr><th>Job</th><th>Status</th><th>Started by</th><th className="right">Attempts</th><th className="right">Took</th><th className="right">Queued</th></tr>
            </thead>
            {!jobs.data ? (
              <LoadingRows cols={6} />
            ) : (
              <tbody className="runs">
                {list.map((j) => (
                  <tr key={j.id} tabIndex={0} aria-selected={open === j.id} onClick={() => setQ({ id: j.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: j.id })}>
                    <td>
                      <div className="t mono">{j.function}</div>
                      <div className="sub">
                        <span className="mono">{j.id}</span>
                        {j.error && j.status !== "succeeded" && <span className="ellip" style={{ maxWidth: 360, color: "var(--destructive)" }}> · {j.error}</span>}
                      </div>
                    </td>
                    <td><JobStatus job={j} /></td>
                    <td><SourceOf source={j.source} /></td>
                    <td className="right num muted">{j.attempts}/{j.max_attempts}</td>
                    <td className="right num muted">{j.finished_at ? took(j.created_at, j.finished_at) : "—"}</td>
                    <td className="right num muted">{ago(j.created_at)}</td>
                  </tr>
                ))}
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
          <span>{list.length} {list.length === 1 ? "job" : "jobs"}{list.length >= 500 ? " (the newest 500)" : ""}</span>
          <span className="sp" />
          <span className="hide-sm">Finished jobs are kept for jobs.keep_days</span>
        </div>
      </div>
      <JobSheet id={open} onClose={() => setQ({ id: null })} onChanged={() => void jobs.reload()} />
    </Frame>
  );
}
