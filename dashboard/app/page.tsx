"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { ConnectAgent } from "@/components/connect";
import { Frame, useProject } from "@/components/shell";
import { Btn, Callout, Failed, Icon, LoadingRows, Num, StatusPill, Tabs, useToast } from "@/components/ui";
import { ms, TimeChart } from "@/components/chart";
import { useApi, useStored } from "@/lib/hooks";
import { apiBase, Job, Run } from "@/lib/api";
import { usd } from "@/components/run";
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

const uptime = (s: number) => (s < 3600 ? `${Math.floor(s / 60)}m` : s < 86400 ? `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m` : `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`);
const pct = (n: number | null) => (n === null ? "—" : n === 0 ? "0%" : n > 0 && n < 0.1 ? "<0.1%" : `${n.toFixed(n >= 10 ? 0 : 1)}%`);

export default function Home() {
  const { project } = useProject();
  const [range, setRange] = useStored<Range>("fb.overview.range", "24h");
  const st = useApi<Stats>(`/platform/v1/stats?range=${range}`, 30000);
  const agents = !!project.agents;
  const c = project.counts;
  const d = st.data;
  return (
    <Frame section="home">
      <header className="ov-head">
        <div className="ov-title">
          <h1>Overview</h1>
          <div className="ov-health" aria-label="Health">
            <Health ok={project.database.ok} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
            {project.mode === "postgres" && (
              <Health ok={project.engine ? project.engine.ok : null} label="Agent engine" detail={project.engine?.version ?? "not installed"} />
            )}
            <Health ok={agents ? true : null} label="Agents" detail={agents ? "on" : "off"} />
            <span className="ov-meta" title={`Instance ${project.instance}`}>
              <span className="mono">{project.instance}</span> · up {uptime(project.uptime_s)} · v{project.version}
            </span>
          </div>
        </div>
        <Tabs small label="Time range" value={range} onChange={setRange} tabs={RANGES} />
      </header>

      {!agents && (
        <Callout tone="info" title="Agents are off">
          Postgres mode needs the chronos engine installed to give agents worlds of their own. Install it and restart: <code>forkbase start</code>.
        </Callout>
      )}

      <Failed error={st.error} what="the activity" />
      <Kpis d={d} agents={agents} />

      <div className="ov-grid">
        <Traffic d={d} />
        <Attention held={c.held ?? 0} agents={agents} errors={d?.total.errors ?? 0} range={range} />
      </div>

      {agents && (
        <div className="ov-grid">
          <RecentRuns />
          <Outcomes d={d} />
        </div>
      )}

      <div className="ov-grid3">
        <Inventory d={d} />
        <Queue />
        <Endpoints />
      </div>

      <ConnectAgent />
    </Frame>
  );
}

/** A health line: a dot bound to what the server reported (green up, red down, grey not in use). */
function Health({ ok, label, detail }: { ok: boolean | null; label: string; detail: string }) {
  const state = ok === null ? "off" : ok ? "up" : "down";
  return (
    <span className={`hl ${state}`} title={`${label}: ${state === "off" ? "not in use" : state}`}>
      <i aria-hidden="true" />
      <span>{label}</span>
      <span className="mono hl-d">{detail}</span>
    </span>
  );
}

/** A tiny area chart of one measure over the range, drawn under a KPI. */
function Spark({ values, color }: { values: (number | null)[]; color: string }) {
  const vs = values.map((v) => v ?? 0);
  const max = Math.max(1e-9, ...vs);
  if (!vs.some((v) => v > 0)) return <svg className="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true"><line x1="0" x2="100" y1="27" y2="27" stroke="var(--border-control)" vectorEffect="non-scaling-stroke" /></svg>;
  const n = vs.length;
  const pts = vs.map((v, i) => [n === 1 ? 50 : (i / (n - 1)) * 100, 26 - (v / max) * 23] as const);
  const line = pts.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(2)},${y.toFixed(2)}`).join(" ");
  const id = `sp${color.replace(/[^a-z0-9]/gi, "")}`;
  return (
    <svg className="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true">
      <defs>
        <linearGradient id={id} x1="0" x2="0" y1="0" y2="1">
          <stop offset="0" stopColor={color} stopOpacity=".28" />
          <stop offset="1" stopColor={color} stopOpacity="0" />
        </linearGradient>
      </defs>
      <path d={`${line} L100,28 L0,28 Z`} fill={`url(#${id})`} />
      <path d={line} fill="none" stroke={color} strokeWidth="1.5" strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

function Kpis({ d, agents }: { d: Stats | undefined; agents: boolean }) {
  const t = d?.total;
  const s = d?.series ?? [];
  const rate = t && t.requests ? (t.errors / t.requests) * 100 : null;
  const out = (d?.runs ?? []).reduce((a, r) => ({ merged: a.merged + r.merged, held: a.held + r.held, rejected: a.rejected + r.rejected, undone: a.undone + r.undone }), { merged: 0, held: 0, rejected: 0, undone: 0 });
  const decided = out.merged + out.rejected + out.undone;
  const cost = d?.model_cost_usd;
  const spend = cost ? cost.merged + cost.held + cost.rejected + cost.undone + cost.other : null;
  return (
    <section className="kpis card" aria-label="Activity in range">
      <div className="kpi">
        <span className="kpi-l">Requests</span>
        <span className="kpi-v">{t ? <Num n={t.requests} /> : "—"}</span>
        <span className="kpi-s">{t ? `${num(t.refused)} refused (4xx)` : "…"}</span>
        <Spark values={s.map((x) => x.requests)} color="var(--violet)" />
      </div>
      <div className="kpi">
        <span className="kpi-l">Error rate</span>
        <span className={`kpi-v ${t?.errors ? "bad" : ""}`}>{pct(rate)}</span>
        <span className="kpi-s">{t ? `${num(t.errors)} server errors` : "…"}</span>
        <Spark values={s.map((x) => x.errors)} color="var(--destructive)" />
      </div>
      <div className="kpi">
        <span className="kpi-l">Latency p95</span>
        <span className="kpi-v">{t?.p95 != null ? ms(t.p95) : "—"}</span>
        <span className="kpi-s">{t?.p50 != null ? `median ${ms(t.p50)}` : "no requests"}</span>
        <Spark values={s.map((x) => x.p95)} color="var(--brand-fill)" />
      </div>
      {agents && (
        <div className="kpi">
          <span className="kpi-l">Runs merged</span>
          <span className="kpi-v">{d ? <Num n={out.merged} /> : "—"}</span>
          <span className="kpi-s">{decided ? `${pct((out.merged / decided) * 100)} of ${num(decided)} decided` : "none decided"}</span>
          <Spark values={(d?.runs ?? []).map((r) => r.merged)} color="var(--success)" />
        </div>
      )}
      {agents && (
        <div className="kpi">
          <span className="kpi-l">Model spend</span>
          <span className="kpi-v">{spend !== null ? usd(spend) : "—"}</span>
          <span className="kpi-s">{cost?.calls ? `${num(cost.calls)} calls${cost.per_merged != null ? `, ${usd(cost.per_merged)} a merge` : ""}` : "no model calls"}</span>
        </div>
      )}
      <div className="kpi">
        <span className="kpi-l">Database</span>
        <span className="kpi-v">{d ? bytes(d.db_bytes) : "—"}</span>
        <span className="kpi-s">{d ? `files ${bytes(d.storage.bytes)}` : "…"}</span>
      </div>
    </section>
  );
}

function Traffic({ d }: { d: Stats | undefined }) {
  const [view, setView] = useStored<"requests" | "latency">("fb.overview.traffic", "requests");
  return (
    <section className="card ov-card" aria-labelledby="traffic-h">
      <div className="ov-card-h">
        <h2 id="traffic-h">Traffic</h2>
        <span className="sp" />
        <Tabs small label="Traffic measure" value={view} onChange={setView} tabs={[{ id: "requests", label: "Requests" }, { id: "latency", label: "Latency" }]} />
      </div>
      <div className="ov-card-b">
        {!d ? (
          <div className="ov-skel" style={{ height: 210 }} />
        ) : view === "requests" ? (
          <TimeChart
            title="Requests by outcome"
            height={210}
            stepMs={d.step_ms}
            series={[
              { name: "OK", color: "var(--violet)" },
              { name: "Refused (4xx)", color: "var(--warning)" },
              { name: "Errors (5xx)", color: "var(--destructive)" },
            ]}
            points={d.series.map((x) => ({ at: x.at, values: [x.requests - x.errors - x.refused, x.refused, x.errors] }))}
            empty="No requests in this range. Counts start when the server does."
          />
        ) : (
          <TimeChart
            title="Response time"
            kind="lines"
            height={210}
            stepMs={d.step_ms}
            fmt={ms}
            series={[
              { name: "median", color: "var(--violet)" },
              { name: "p95", color: "var(--brand-fill)" },
            ]}
            points={d.series.map((x) => ({ at: x.at, values: [x.p50, x.p95] }))}
            empty="No requests in this range."
          />
        )}
      </div>
    </section>
  );
}

/** What waits on a person or went wrong: held runs, failed jobs, server errors. Empty when nothing does. */
function Attention({ held, agents, errors, range }: { held: number; agents: boolean; errors: number; range: Range }) {
  const heldRuns = useApi<{ runs: Run[] }>(agents && held ? "/agents/v1/runs?status=held&limit=3" : null, 15000);
  const failed = useApi<{ jobs: Job[]; counts: Record<string, number> }>("/jobs/v1/jobs?status=failed&limit=3", 15000);
  const nFailed = failed.data?.counts.failed ?? 0;
  const none = !held && !nFailed && !errors;
  return (
    <section className="card ov-card" aria-labelledby="attn-h">
      <div className="ov-card-h">
        <h2 id="attn-h">Needs attention</h2>
        <span className="sp" />
        {!none && <span className="ov-count">{(held ? 1 : 0) + (nFailed ? 1 : 0) + (errors ? 1 : 0)}</span>}
      </div>
      <div className="attn">
        {none && (
          <div className="attn-none">
            <Icon name="checkc" />
            <span>Nothing needs you.</span>
          </div>
        )}
        {held > 0 && (
          <div className="attn-g">
            <Link className="attn-row warn" href="/agents/approvals/">
              <span className="attn-n">{num(held)}</span>
              <span className="attn-t">{held === 1 ? "run held for review" : "runs held for review"}</span>
              <span className="attn-go">Review</span>
            </Link>
            {(heldRuns.data?.runs ?? []).map((r) => (
              <Link key={r.id} className="attn-sub" href={`/agents/approvals/?id=${r.id}`}>
                <span className="ellipsis">{r.intent || r.id}</span>
                <span className="muted num">{ago(r.updated_at)}</span>
              </Link>
            ))}
          </div>
        )}
        {nFailed > 0 && (
          <div className="attn-g">
            <Link className="attn-row bad" href="/jobs/?status=failed">
              <span className="attn-n">{num(nFailed)}</span>
              <span className="attn-t">{nFailed === 1 ? "job failed" : "jobs failed"}</span>
              <span className="attn-go">Open</span>
            </Link>
            {(failed.data?.jobs ?? []).map((j) => (
              <Link key={j.id} className="attn-sub" href={`/jobs/?status=failed&id=${j.id}`}>
                <span className="ellipsis"><span className="mono">{j.function}</span> {j.error ? <span className="muted">{j.error}</span> : null}</span>
                <span className="muted num">{ago(j.created_at)}</span>
              </Link>
            ))}
          </div>
        )}
        {errors > 0 && (
          <div className="attn-g">
            <Link className="attn-row bad" href="/logs/">
              <span className="attn-n">{num(errors)}</span>
              <span className="attn-t">server {errors === 1 ? "error" : "errors"} in the last {range}</span>
              <span className="attn-go">Logs</span>
            </Link>
          </div>
        )}
      </div>
    </section>
  );
}

function RecentRuns() {
  const router = useRouter();
  const runs = useApi<{ runs: Run[] }>("/agents/v1/runs?limit=7", 15000);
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
            <tr><th>Run</th><th>Status</th><th>World</th><th className="right">Cost</th><th className="right">Started</th></tr>
          </thead>
          <tbody className="rows">
            {(runs.data?.runs ?? []).map((r) => (
              <tr key={r.id} onClick={() => router.push(`/agents/runs/?id=${r.id}`)}>
                <td>
                  <div className="t ellipsis">{r.intent || <span className="muted">No intent given</span>}</div>
                  <div className="sub mono">{r.id}</div>
                </td>
                <td><StatusPill status={r.status} /></td>
                <td className="mono muted ellipsis">{r.world}</td>
                <td className="right num muted">{r.usage?.calls ? usd(r.usage.cost_usd) : "—"}</td>
                <td className="right num muted">{ago(r.created_at)}</td>
              </tr>
            ))}
            {runs.data && !runs.data.runs.length && (
              <tr><td colSpan={5} className="muted">No runs yet. An agent starts one with <code className="inline">POST /agents/v1/runs</code>.</td></tr>
            )}
          </tbody>
          {!runs.data && !runs.error && <LoadingRows cols={5} rows={4} />}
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

/** How runs decided in the range ended, as one bar, with what each outcome spent on models. */
function Outcomes({ d }: { d: Stats | undefined }) {
  const tot = { merged: 0, held: 0, rejected: 0, undone: 0 };
  for (const r of d?.runs ?? []) for (const o of OUTCOMES) tot[o.k] += r[o.k];
  const all = tot.merged + tot.held + tot.rejected + tot.undone;
  const cost = d?.model_cost_usd;
  return (
    <section className="card ov-card" aria-labelledby="out-h">
      <div className="ov-card-h">
        <h2 id="out-h">Run outcomes</h2>
        <span className="sp" />
        <span className="muted num">{num(all)} total</span>
      </div>
      <div className="ov-card-b">
        <div className="seg" role="img" aria-label={OUTCOMES.map((o) => `${tot[o.k]} ${o.label.toLowerCase()}`).join(", ")}>
          {all ? OUTCOMES.map((o) => (tot[o.k] ? <span key={o.k} style={{ flexGrow: tot[o.k], background: o.color }} title={`${o.label}: ${num(tot[o.k])}`} /> : null)) : <span className="seg-empty" />}
        </div>
        <dl className="seg-legend">
          {OUTCOMES.map((o) => (
            <div key={o.k}>
              <dt><i style={{ background: o.color }} />{o.label}</dt>
              <dd className="num">{num(tot[o.k])}</dd>
              <dd className="num muted">{all ? pct((tot[o.k] / all) * 100) : "—"}</dd>
              <dd className="num muted">{cost?.calls ? usd(cost[o.k]) : ""}</dd>
            </div>
          ))}
        </dl>
        {cost?.calls ? <p className="sub muted">Model spend by the outcome of the run that made the calls.</p> : null}
      </div>
    </section>
  );
}

function Inventory({ d }: { d: Stats | undefined }) {
  const { project } = useProject();
  const c = project.counts;
  const rows: { icon: string; label: string; n: number | null; href: string; sub?: string }[] = [
    { icon: "table", label: "Tables", n: c.tables, href: "/tables/", sub: project.schemas.join(", ") },
    { icon: "users", label: "Users", n: c.users, href: "/auth/" },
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
      </ul>
    </section>
  );
}

const QUEUE = [
  { k: "queued", color: "var(--fg-lighter)" },
  { k: "running", color: "var(--info)" },
  { k: "succeeded", color: "var(--success)" },
  { k: "failed", color: "var(--destructive)" },
  { k: "canceled", color: "var(--fg-muted)" },
] as const;

function Queue() {
  const jobs = useApi<{ jobs: Job[]; counts: Record<string, number> }>("/jobs/v1/jobs?limit=1", 5000);
  const counts = jobs.data?.counts ?? {};
  const max = Math.max(1, ...QUEUE.map((q) => counts[q.k] ?? 0));
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  return (
    <section className="card ov-card" aria-labelledby="q-h">
      <div className="ov-card-h">
        <h2 id="q-h">Jobs</h2>
        <span className="sp" />
        <span className="muted num">{num(total)} all time</span>
      </div>
      <ul className="qbars">
        {QUEUE.map((q) => {
          const n = counts[q.k] ?? 0;
          return (
            <li key={q.k}>
              <Link href={`/jobs/?status=${q.k}`}>
                <span className="q-l">{q.k[0].toUpperCase() + q.k.slice(1)}</span>
                <span className="q-bar"><i style={{ width: `${(n / max) * 100}%`, minWidth: n ? 3 : 0, background: q.color }} /></span>
                <b className="num">{num(n)}</b>
              </Link>
            </li>
          );
        })}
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
