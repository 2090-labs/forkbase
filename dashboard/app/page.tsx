"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { ReactNode, useEffect, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { Btn, Callout, Failed, Icon, LoadingRows, Num, StatusPill, Tabs, useToast } from "@/components/ui";
import { ms, TimeChart } from "@/components/chart";
import { useApi, useStored } from "@/lib/hooks";
import { Agent, apiBase, onCloud, Run } from "@/lib/api";
import { ChangedCell, changedOf } from "@/components/agents-adv";
import { FirstRun, runCount, useFirstRun } from "@/components/first-run";
import { usd } from "@/components/run";
import { ConsoleHead, Fact, pct } from "@/components/console";
import { ago, bytes, num } from "@/lib/format";

type Stats = {
  range: string;
  step_ms: number;
  series: { at: number; requests: number; errors: number; refused: number; p50: number | null; p95: number | null }[];
  runs: { merged: number; held: number; rejected: number; undone: number }[];
  /** What runs decided in the range spent on models, by their outcome. */
  model_cost_usd?: { merged: number; held: number; rejected: number; undone: number; other: number; calls: number; per_merged?: number };
  total: { requests: number; errors: number; refused: number; p50: number | null; p95: number | null };
  db_bytes: number | null;
  storage: { objects: number | null; bytes: number | null };
};

type Range = "1h" | "24h" | "7d";
const RANGES: { id: Range; label: string }[] = [
  { id: "1h", label: "1h" },
  { id: "24h", label: "24h" },
  { id: "7d", label: "7d" },
];


type Measure = "requests" | "errors" | "latency" | "runs";

export default function Home() {
  const { project } = useProject();
  const guide = useFirstRun();
  if (guide.show === null && !runCount(project))
    return (
      <Frame section="home">
        <ConsoleHead title="Overview" />
        <div className="ov-skel" style={{ height: 420 }} />
      </Frame>
    );
  return (
    <Frame section="home">
      {guide.show ? (
        <>
          <ConsoleHead title="Get started">
            <Btn kind="ghost" onClick={guide.hide}>Go to the overview</Btn>
          </ConsoleHead>
          <FirstRun guide={guide} />
        </>
      ) : (
        <Overview start={guide.open} />
      )}
    </Frame>
  );
}

function Overview({ start }: { start?: () => void }) {
  const { project } = useProject();
  const [range, setRange] = useStored<Range>("fb.overview.range", "24h");
  const st = useApi<Stats>(`/platform/v1/stats?range=${range}`, 30000);
  const agents = !!project.agents;
  const d = st.data;
  const cost = d?.model_cost_usd;
  const spend = cost ? cost.merged + cost.held + cost.rejected + cost.undone + cost.other : 0;
  return (
    <>
      <ConsoleHead
        title="Overview"
        facts={cost?.calls ? <Fact label={`Models, last ${range}`}>{usd(spend)}</Fact> : undefined}
      >
        {start && runCount(project) < 5 && <Btn kind="ghost" onClick={start}>Get started</Btn>}
        <Tabs small label="Time range" value={range} onChange={setRange} tabs={RANGES} />
      </ConsoleHead>

      {!agents && (
        <Callout tone="info" title="Agents are off">
          {onCloud() ? (
            "This project can't run agents yet. Contact support from the console's Help page."
          ) : (
            <>Postgres mode needs the chronos engine installed to give agents worlds of their own. Install it and restart: <code>forkbase start</code>.</>
          )}
        </Callout>
      )}

      <Waiting held={project.counts.held ?? 0} agents={agents} errors={d?.total.errors ?? 0} range={range} />
      <Failed error={st.error} what="the activity" />
      <Activity d={d} agents={agents} />

      <div className="ov-grid top">
        {agents ? <RecentRuns /> : <Endpoints />}
        <div className="stack">
          <Inventory d={d} />
          {agents && <Endpoints />}
        </div>
      </div>
    </>
  );
}

/** What waits for a person comes before everything else: held runs by name, then jobs and requests that failed. */
function Waiting({ held, agents, errors, range }: { held: number; agents: boolean; errors: number; range: Range }) {
  const runs = useApi<{ runs: Run[] }>(agents && held ? "/agents/v1/runs?status=held&limit=4" : null, 15000);
  const names = useApi<{ agents: Agent[] }>(agents && held ? "/agents/v1/agents" : null);
  const failed = useApi<{ counts: Record<string, number> }>("/jobs/v1/jobs?status=failed&limit=1", 15000);
  const nFailed = failed.data?.counts.failed ?? 0;
  if (!held && !nFailed && !errors) return null;
  return (
    <section className="wait" aria-label="Waiting for you">
      {held > 0 && (
        <>
          <div className="wait-h">
            <h2>{held === 1 ? "1 change is waiting for you" : `${num(held)} changes are waiting for you`}</h2>
            {held > 1 && <Link className="btn btn-sm" href="/agents/approvals/">Open approvals</Link>}
          </div>
          <ul>
            {(runs.data?.runs ?? []).map((r) => (
              <li key={r.id}>
                <div className="wait-t">
                  <Link href={`/agents/approvals/?id=${r.id}`}>{r.intent || r.id}</Link>
                  <span>{names.data?.agents.find((a) => a.id === r.agent_id)?.name ?? "An agent"}, {ago(r.held_at ?? r.updated_at)}</span>
                </div>
                <ChangedCell c={changedOf(r)} />
                <Link className="btn btn-sm btn-primary" href={`/agents/approvals/?id=${r.id}`}>Review</Link>
              </li>
            ))}
          </ul>
        </>
      )}
      {(nFailed > 0 || errors > 0) && (
        <p className="wait-bad">
          {nFailed > 0 && <Link className="ul" href="/jobs/?status=failed">{nFailed === 1 ? "1 job failed" : `${num(nFailed)} jobs failed`}</Link>}
          {errors > 0 && <Link className="ul" href="/logs/">{errors === 1 ? "1 server error" : `${num(errors)} server errors`} in the last {range}</Link>}
        </p>
      )}
    </section>
  );
}

/** The numbers are the chart's tabs: choosing one draws it over the range. */
function Activity({ d, agents }: { d: Stats | undefined; agents: boolean }) {
  const [stored, setView] = useStored<Measure>("fb.overview.measure", "requests");
  const view = stored === "runs" && !agents ? "requests" : stored;
  const t = d?.total;
  const out = (d?.runs ?? []).reduce((a, r) => ({ merged: a.merged + r.merged, held: a.held + r.held, rejected: a.rejected + r.rejected, undone: a.undone + r.undone }), { merged: 0, held: 0, rejected: 0, undone: 0 });
  const runs = out.merged + out.held + out.rejected + out.undone;
  const bad = t ? t.errors + t.refused : 0;
  const cells: { id: Measure; label: string; value: ReactNode; sub: string; tone?: string }[] = [
    { id: "requests", label: "Requests", value: t ? <Num n={t.requests} /> : "…", sub: t?.requests ? `${num(t.requests - bad)} OK` : "none yet" },
    { id: "errors", label: "Failed", value: t ? <Num n={bad} /> : "…", sub: t?.requests ? `${pct((bad / t.requests) * 100)} of requests` : "none", tone: t?.errors ? "bad" : undefined },
    { id: "latency", label: "Response time, p95", value: t?.p95 != null ? ms(t.p95) : "—", sub: t?.p50 != null ? `median ${ms(t.p50)}` : "no requests yet" },
    ...(agents ? [{ id: "runs" as const, label: "Agent runs", value: d ? <Num n={runs} /> : "…", sub: runs ? `${num(out.merged)} merged${out.rejected + out.undone ? `, ${num(out.rejected + out.undone)} turned back` : ""}` : "none yet" }] : []),
  ];
  const series = d?.series ?? [];
  return (
    <section className="card meas" aria-label="Activity">
      <div className="meas-tabs" role="tablist" aria-label="What to chart">
        {cells.map((c) => (
          <button key={c.id} type="button" role="tab" aria-selected={view === c.id} onClick={() => setView(c.id)}>
            <span className="kpi-l">{c.label}</span>
            <span className={`kpi-v ${c.tone ?? ""}`}>{c.value}</span>
            <span className="kpi-s">{c.sub}</span>
          </button>
        ))}
      </div>
      <div className="ov-card-b" role="tabpanel">
        {!d ? (
          <div className="ov-skel" style={{ height: 220 }} />
        ) : view === "latency" ? (
          <TimeChart
            title="Response time"
            kind="lines"
            height={220}
            stepMs={d.step_ms}
            fmt={ms}
            series={[
              { name: "median", color: "var(--violet)" },
              { name: "p95", color: "var(--brand-fill)" },
            ]}
            points={series.map((x) => ({ at: x.at, values: [x.p50, x.p95] }))}
            empty="No requests in this range."
          />
        ) : view === "runs" ? (
          <TimeChart
            title="Runs by outcome"
            height={220}
            stepMs={d.step_ms}
            series={OUTCOMES.map((o) => ({ name: o.label, color: o.color }))}
            points={series.map((x, i) => ({ at: x.at, values: OUTCOMES.map((o) => d.runs[i]?.[o.k] ?? 0) }))}
            empty="No runs were decided in this range."
          />
        ) : view === "errors" ? (
          <TimeChart
            title="Requests that failed"
            height={220}
            stepMs={d.step_ms}
            series={[
              { name: "Refused (4xx)", color: "var(--warning)" },
              { name: "Errors (5xx)", color: "var(--destructive)" },
            ]}
            points={series.map((x) => ({ at: x.at, values: [x.refused, x.errors] }))}
            empty="Nothing failed in this range."
          />
        ) : (
          <TimeChart
            title="Requests by outcome"
            height={220}
            stepMs={d.step_ms}
            series={[
              { name: "OK", color: "var(--violet)" },
              { name: "Refused (4xx)", color: "var(--warning)" },
              { name: "Errors (5xx)", color: "var(--destructive)" },
            ]}
            points={series.map((x) => ({ at: x.at, values: [x.requests - x.errors - x.refused, x.refused, x.errors] }))}
            empty="No requests in this range. Call the API and they show here."
          />
        )}
      </div>
    </section>
  );
}

function RecentRuns() {
  const router = useRouter();
  const runs = useApi<{ runs: Run[] }>("/agents/v1/runs?limit=7", 15000);
  const names = useApi<{ agents: Agent[] }>("/agents/v1/agents");
  return (
    <section className="card ov-card" aria-labelledby="runs-h">
      <div className="ov-card-h">
        <h2 id="runs-h">Recent runs</h2>
        <span className="sp" />
        <Link className="btn btn-sm" href="/agents/runs/">All runs</Link>
      </div>
      {runs.error && <div className="ov-card-b"><Failed error={runs.error} what="the runs" /></div>}
      <div className="scroll" tabIndex={0} role="region" aria-label="Recent runs">
        <table className="ov-table">
          <thead>
            <tr><th>Run</th><th>Outcome</th><th>Rows changed</th><th className="right">Started</th></tr>
          </thead>
          <tbody className="rows">
            {(runs.data?.runs ?? []).map((r) => (
              <tr key={r.id} onClick={() => router.push(`/agents/runs/?id=${r.id}`)}>
                <td>
                  <div className="t ellipsis">{r.intent || <span className="muted">No intent given</span>}</div>
                  <div className="sub">{names.data?.agents.find((a) => a.id === r.agent_id)?.name ?? "An agent"}</div>
                </td>
                <td><StatusPill status={r.status} /></td>
                <td><ChangedCell c={changedOf(r)} /></td>
                <td className="right num muted">{ago(r.created_at)}</td>
              </tr>
            ))}
            {runs.data && !runs.data.runs.length && (
              <tr><td colSpan={4} className="muted">No runs yet. An agent starts one with <code className="inline">POST /agents/v1/runs</code>.</td></tr>
            )}
          </tbody>
          {!runs.data && !runs.error && <LoadingRows cols={4} rows={4} />}
        </table>
      </div>
    </section>
  );
}

const OUTCOMES = [
  { k: "merged", label: "Merged", color: "var(--success)" },
  { k: "held", label: "Held", color: "var(--warning)" },
  { k: "rejected", label: "Rejected", color: "var(--destructive)" },
  { k: "undone", label: "Undone", color: "var(--violet)" },
] as const;

function Inventory({ d }: { d: Stats | undefined }) {
  const { project } = useProject();
  const c = project.counts;
  const rows: { icon: string; label: string; n: number | null; href: string; sub?: string }[] = [
    { icon: "table", label: "Tables", n: c.tables, href: "/tables/", sub: project.schemas.join(", ") },
    { icon: "users", label: "Users", n: c.users, href: "/auth/users/" },
    { icon: "folder", label: "Buckets", n: c.buckets, href: "/storage/", sub: d ? `${num(d.storage.objects ?? 0)} files` : undefined },
    { icon: "zap", label: "Functions", n: c.functions, href: "/jobs/functions/" },
    ...(project.agents ? [{ icon: "bot", label: "Agents", n: c.agents, href: "/agents/agents/" }] : []),
  ];
  return (
    <section className="card ov-card" aria-labelledby="inv-h">
      <div className="ov-card-h"><h2 id="inv-h">Resources</h2></div>
      <ul className="inv">
        {rows.map((r) => (
          <li key={r.label}>
            <Link href={r.href}>
              <Icon name={r.icon} />
              <span>{r.label}</span>
              {r.sub && <span className="muted ellipsis inv-sub">{r.sub}</span>}
              <b className="num">{r.n === null ? "—" : num(r.n)}</b>
            </Link>
          </li>
        ))}
        <li>
          <Link href="/database/">
            <Icon name="db" />
            <span>Database</span>
            <b className="num">{d ? bytes(d.db_bytes) : "…"}</b>
          </Link>
        </li>
      </ul>
    </section>
  );
}

function Endpoints() {
  const { project } = useProject();
  const toast = useToast();
  const [origin, setOrigin] = useState("");
  useEffect(() => setOrigin(apiBase()), []);
  const rows = [
    { k: "REST", p: "/rest/v1" },
    { k: "Auth", p: "/auth/v1" },
    { k: "Storage", p: "/storage/v1" },
    { k: "Realtime", p: "/realtime/v1" },
    { k: "Jobs", p: "/jobs/v1" },
    ...(project.agents ? [{ k: "Agents", p: "/agents/v1" }] : []),
  ];
  return (
    <section className="card ov-card" aria-labelledby="api-h">
      <div className="ov-card-h">
        <h2 id="api-h">Endpoints</h2>
        <span className="sp" />
        <Link className="btn btn-sm" href="/api/">API docs</Link>
      </div>
      <ul className="eps">
        {rows.map((r) => (
          <li key={r.k}>
            <span className="muted">{r.k}</span>
            <span className="mono ellipsis">{r.p}</span>
            <Btn
              kind="ghost"
              iconOnly
              small
              icon="copy"
              aria-label={`Copy the ${r.k} URL`}
              onClick={() => {
                void navigator.clipboard?.writeText(origin + r.p);
                toast.ok(`Copied ${origin + r.p}`);
              }}
            />
          </li>
        ))}
      </ul>
    </section>
  );
}
