"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { Btn, Callout, Cli, Copy, Failed, Kv, Pill, StatusPill, Tabs, useConfirm, useToast } from "./ui";
import { Pane } from "./inbox";
import { api, Job } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

/** How long something took, in s / ms. */
export function took(a: number | null | undefined, b: number | null | undefined): string {
  if (!a || !b) return "—";
  const ms = b - a;
  return ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60_000)}m ${Math.round((ms % 60_000) / 1000)}s`;
}

/** Where a job came from, as words. */
export function SourceOf({ source }: { source: string }) {
  const [kind, id] = source.split(/:(.*)/s);
  if (kind === "schedule") return <Link href="/jobs/schedules/" className="mono muted">schedule</Link>;
  if (kind === "trigger") return <Link href="/jobs/triggers/" className="mono muted">trigger</Link>;
  if (kind === "retry") return <span className="mono muted" title={id}>retry</span>;
  return <span className="mono muted">{kind}</span>;
}

export function JobStatus({ job }: { job: Pick<Job, "status" | "attempts" | "max_attempts" | "run_at" | "cancel"> }) {
  if (job.status === "queued" && job.attempts > 0) return <Pill tone="held">retrying</Pill>;
  if (job.status === "queued" && job.run_at > Date.now() + 1000) return <Pill>{`waits ${ago(job.run_at).replace("in ", "")}`}</Pill>;
  if (job.status === "running" && job.cancel) return <Pill>canceling</Pill>;
  return <StatusPill status={job.status} />;
}

const pretty = (v: any) => (v === null || v === undefined ? "null" : JSON.stringify(v, null, 2));

/** A job: what it was given, what it returned, each attempt with its output, its steps; cancel and retry. */
export function JobSheet({ id, onClose, onChanged, inline = false, prev, next }: { id: string | null; onClose: () => void; onChanged: () => void; inline?: boolean; prev?: () => void; next?: () => void }) {
  const job = useApi<Job>(id ? `/jobs/v1/jobs/${id}` : null, 2000);
  const [tab, setTab] = useState<"overview" | "logs" | "steps">("overview");
  const toast = useToast();
  const confirm = useConfirm();
  const j = job.data;
  const live = j && (j.status === "queued" || j.status === "running");
  const act = async (what: "cancel" | "retry") => {
    if (!j) return;
    if (what === "cancel" && !(await confirm({ title: "Cancel this job?", body: j.status === "running" ? "Its process is stopped within a second or two; steps it finished stay recorded." : "It won't start.", ok: "Cancel job", danger: true }))) return;
    try {
      const r = await api<Job>(`/jobs/v1/jobs/${j.id}/${what}`, { method: "POST" });
      toast.ok(what === "cancel" ? "Job canceled" : `Started ${r.id}`);
      onChanged();
      void job.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const attempts = j?.attempt_log ?? [];
  return (
    <Pane
      open={!!id}
      wide={inline}
      sheetWide
      prev={prev}
      next={next}
      onClose={onClose}
      title={j ? j.function : "Job"}
      head={j && <><Copy text={j.id} label="job id" /><JobStatus job={j} /></>}
      foot={
        j && (
          <>
            <Cli cmd={`GET /jobs/v1/jobs/${j.id}`} />
            <span className="sp" />
            {live && <Btn kind="danger" onClick={() => void act("cancel")}>Cancel job</Btn>}
            {(j.status === "failed" || j.status === "canceled") && <Btn kind="primary" icon="refresh" onClick={() => void act("retry")}>Run again</Btn>}
          </>
        )
      }
    >
      <Failed error={job.error} what="the job" />
      {j && (
        <>
          {j.status === "failed" && j.error && <Callout tone="bad" title="It failed">{j.error}</Callout>}
          {j.status === "queued" && j.attempts > 0 && j.error && (
            <Callout title={`Attempt ${j.attempts} failed; trying again ${ago(j.run_at)}`}>{j.error}</Callout>
          )}
          {j.merge && (
            <Callout tone={j.merge.status === "merged" ? "ok" : j.merge.status === "held" ? "warn" : "bad"} title={`Its world's changes: ${j.merge.status}`}>
              {j.merge.status === "held" ? <>A merge policy holds them for a person. <Link href={`/agents/approvals/`} style={{ textDecoration: "underline" }}>Review</Link></> : j.merge.message ?? null}
              {j.run && <> Run <Link className="mono" href={`/agents/runs/?id=${j.run}`} style={{ textDecoration: "underline" }}>{j.run}</Link>.</>}
            </Callout>
          )}
          <Tabs small label="Job" value={tab} onChange={setTab} tabs={[
            { id: "overview", label: "Overview" },
            { id: "logs", label: "Attempts", n: attempts.length },
            { id: "steps", label: "Steps", n: j.steps?.length ?? 0 },
          ]} />
          {tab === "overview" && (
            <>
              <Kv rows={[
                ["Function", <Link key="f" href={`/jobs/functions/?name=${j.function}`} className="mono">{j.function} <span className="muted">v{j.version}</span></Link>],
                ["Started by", <SourceOf key="s" source={j.source} />],
                ["Attempts", `${j.attempts} of ${j.max_attempts}`],
                ["Queued", <span key="q" title={when(j.created_at)}>{ago(j.created_at)}</span>],
                [j.finished_at ? "Took" : "Due", j.finished_at ? took(j.created_at, j.finished_at) : <span key="d" title={when(j.run_at)}>{ago(j.run_at)}</span>],
                ...(j.run ? [["World", <Link key="w" className="mono" href={`/agents/runs/?id=${j.run}`}>{j.run}</Link>] as [string, React.ReactNode]] : []),
              ]} />
              <div className="stack">
                <h3 className="sec">Payload</h3>
                <pre className="code" tabIndex={0}>{pretty(j.payload)}</pre>
              </div>
              {j.status === "succeeded" && (
                <div className="stack">
                  <h3 className="sec">Result</h3>
                  <pre className="code" tabIndex={0}>{pretty(j.result)}</pre>
                </div>
              )}
            </>
          )}
          {tab === "logs" && (
            <div className="stack">
              {!attempts.length && <p className="muted">It hasn&apos;t started yet.</p>}
              {[...attempts].reverse().map((a) => (
                <div key={a.n} className="stack">
                  <div className="sec-head">
                    <h3 className="sec">Attempt {a.n}</h3>
                    <StatusPill status={a.status} />
                    <span className="sp" />
                    <span className="muted num" title={when(a.started_at)}>{ago(a.started_at)} · {took(a.started_at, a.ended_at ?? (a.status === "running" ? Date.now() : null))}</span>
                  </div>
                  {a.error && <p className="mono" style={{ color: "var(--destructive)" }}>{a.error}</p>}
                  <LogTail text={a.logs} live={a.status === "running"} />
                </div>
              ))}
            </div>
          )}
          {tab === "steps" && (
            <div className="stack">
              {!j.steps?.length && <p className="muted">No steps. A function&apos;s <code className="inline">step(name, fn)</code> keeps what <code className="inline">fn</code> returned, so a retry doesn&apos;t run it again.</p>}
              {!!j.steps?.length && <StepTimeline steps={j.steps} attempts={attempts} />}
            </div>
          )}
        </>
      )}
    </Pane>
  );
}

/** An attempt's output, following the end while it runs (the server writes it every couple of seconds). */
function LogTail({ text, live }: { text: string | null | undefined; live: boolean }) {
  const ref = useRef<HTMLPreElement>(null);
  const stuck = useRef(true);
  useEffect(() => {
    const el = ref.current;
    if (el && live && stuck.current) el.scrollTop = el.scrollHeight;
  }, [text, live]);
  return (
    <div className="log-tail">
      {live && <span className="log-live"><span className="dot" />live</span>}
      <pre
        ref={ref}
        className="code"
        tabIndex={0}
        style={{ maxHeight: 360 }}
        onScroll={(e) => { const el = e.currentTarget; stuck.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24; }}
      >{text || (live ? "Waiting for output…" : "No output.")}</pre>
    </div>
  );
}

type Step = NonNullable<Job["steps"]>[number];
type Attempt = NonNullable<Job["attempt_log"]>[number];

/** The step journal in time order, under the attempt that wrote each step. A retry skips the steps already kept. */
function StepTimeline({ steps, attempts }: { steps: Step[]; attempts: Attempt[] }) {
  const sorted = [...steps].sort((a, b) => a.created_at - b.created_at);
  const groups = new Map<number, Step[]>();
  for (const s of sorted) groups.set(s.attempt, [...(groups.get(s.attempt) ?? []), s]);
  return (
    <ol className="timeline">
      {[...groups.entries()].map(([n, list]) => {
        const a = attempts.find((x) => x.n === n);
        return (
          <li key={n} className="tl-group">
            <div className="tl-head">
              <b>Attempt {n}</b>
              {a && <StatusPill status={a.status} />}
              {a && <span className="muted num" title={when(a.started_at)}>{ago(a.started_at)}</span>}
            </div>
            <ol>
              {list.map((s, i) => {
                const prev = i ? list[i - 1].created_at : a?.started_at;
                return (
                  <li key={s.name} className="tl-step">
                    <span className="tl-dot" aria-hidden />
                    <details>
                      <summary>
                        <span className="mono">{s.name}</span>
                        <span className="sp" />
                        <span className="muted num" title={when(s.created_at)}>{prev ? `+${took(prev, s.created_at)}` : ago(s.created_at)}</span>
                      </summary>
                      <pre className="code" tabIndex={0}>{pretty(s.result)}</pre>
                    </details>
                  </li>
                );
              })}
            </ol>
          </li>
        );
      })}
    </ol>
  );
}
