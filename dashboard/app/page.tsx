"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { ConnectAgent } from "@/components/connect";
import { Frame, useProject } from "@/components/shell";
import { Callout, Failed, Icon, PageHead, Pill, StatusPill, Num, Tabs } from "@/components/ui";
import { ms, TimeChart } from "@/components/chart";
import { useApi, useStored } from "@/lib/hooks";
import { Run } from "@/lib/api";
import { usd } from "@/components/run";
import { ago, bytes, num } from "@/lib/format";

export default function Home() {
  const { project } = useProject();
  const router = useRouter();
  const runs = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?limit=6" : null);
  const c = project.counts;
  const up = project.uptime_s;
  const upText = up < 3600 ? `${Math.floor(up / 60)}m` : up < 86400 ? `${Math.floor(up / 3600)}h` : `${Math.floor(up / 86400)}d`;
  return (
    <Frame section="home">
      <PageHead
        title="Project overview"
        sub={
          <>
            {project.mode === "chronos" ? "The Chronos engine is the database." : "Your Postgres is the database; a Chronos engine keeps agents' worlds."} Instance{" "}
            <span className="mono">{project.instance}</span>, up {upText}.
          </>
        }
      />
      <section className="stats" aria-label="Project">
        <div className="stat">
          <span className="tile t-info"><Icon name="table" /></span>
          <span className="label">Tables</span>
          <span className="v"><Num n={c.tables} /></span>
          <span className="s">in {project.schemas.join(", ")}</span>
        </div>
        <div className="stat">
          <span className="tile t-ok"><Icon name="users" /></span>
          <span className="label">Users</span>
          <span className="v"><Num n={c.users} /></span>
          <span className="s">auth.users</span>
        </div>
        <div className="stat">
          <span className="tile t-warn"><Icon name="folder" /></span>
          <span className="label">Buckets</span>
          <span className="v"><Num n={c.buckets} /></span>
          <span className="s">storage</span>
        </div>
        <div className="stat">
          <span className="tile t-brand"><Icon name="bot" /></span>
          <span className="label">Waiting</span>
          <span className="v">{project.agents ? <Num n={c.held} /> : "—"}</span>
          <span className={`s ${c.held ? "warn" : ""}`}>{project.agents ? c.held ? <b>held for review</b> : "no runs held" : "agents are off"}</span>
        </div>
      </section>

      {!project.agents && (
        <Callout tone="info" title="Agents are off">
          Postgres mode needs the chronos engine installed to give agents worlds of their own. Install it and restart: <code>forkbase start</code>.
        </Callout>
      )}
      {c.held ? (
        <Callout title={`${c.held} agent ${c.held === 1 ? "run waits" : "runs wait"} for a person`}>
          A merge policy held {c.held === 1 ? "it" : "them"}. Nothing has touched <code>main</code> yet. <Link href="/agents/approvals/" style={{ textDecoration: "underline" }}>Review</Link>
        </Callout>
      ) : null}

      <Metrics agents={!!project.agents} />

      <ConnectAgent />

      <div className="cols3">
        <Link className="panel" href="/tables/">
          <h2>Table editor</h2>
          <p>Browse and edit rows in {num(c.tables)} {c.tables === 1 ? "table" : "tables"}.</p>
        </Link>
        <Link className="panel" href="/sql/">
          <h2>SQL editor</h2>
          <p>Run SQL on <span className="mono">main</span> as the database&apos;s owner. <kbd>⌘</kbd> <kbd>↵</kbd> runs.</p>
        </Link>
        <Link className="panel" href="/agents/runs/">
          <h2>Agent runs</h2>
          <p>Every run works in a world of its own and merges by policy, or by you.</p>
        </Link>
      </div>

      {project.agents && (
        <div className="stack">
          <div className="sec-head">
            <h2 className="sec">Recent runs</h2>
            <span className="sp" />
            <Link className="btn" href="/agents/runs/">All runs</Link>
          </div>
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Recent runs">
              <table>
                <thead>
                  <tr><th>Run</th><th>Status</th><th>World</th><th className="right">Started</th></tr>
                </thead>
                <tbody className="rows">
                  {(runs.data?.runs ?? []).map((r) => (
                    <tr key={r.id} onClick={() => router.push(`/agents/runs/?id=${r.id}`)}>
                      <td>
                        <div className="t">{r.intent || <span className="muted">No intent given</span>}</div>
                        <div className="sub"><span className="mono">{r.id}</span></div>
                      </td>
                      <td><StatusPill status={r.status} /></td>
                      <td className="mono muted">{r.world}</td>
                      <td className="right num muted">{ago(r.created_at)}</td>
                    </tr>
                  ))}
                  {runs.data && !runs.data.runs.length && (
                    <tr><td colSpan={4} className="muted">No runs yet. An agent starts one with <code className="inline">POST /agents/v1/runs</code>.</td></tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      <div className="cols2">
        <div className="panel">
          <h2>Database</h2>
          <dl className="kv">
            <dt>Mode</dt><dd><Pill>{project.mode}</Pill></dd>
            <dt>Server</dt><dd><span className="mono">{project.database.version}</span></dd>
            <dt>Engine</dt><dd><span className="mono">{project.engine?.version ?? (project.agents ? "attached for agents" : "not installed")}</span></dd>
          </dl>
        </div>
        <div className="panel">
          <h2>APIs</h2>
          <dl className="kv">
            <dt>REST</dt><dd><span className="mono">/rest/v1</span></dd>
            <dt>Auth</dt><dd><span className="mono">/auth/v1</span></dd>
            <dt>Storage</dt><dd><span className="mono">/storage/v1</span></dd>
            <dt>Agents</dt><dd><span className="mono">{project.agents ? "/agents/v1" : "off"}</span></dd>
            <dt>Jobs</dt><dd><span className="mono">/jobs/v1</span> · <Link href="/jobs/functions/" style={{ textDecoration: "underline" }}>{num(c.functions ?? 0)} {c.functions === 1 ? "function" : "functions"}</Link></dd>
          </dl>
        </div>
      </div>
    </Frame>
  );
}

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

const RANGES = [
  { id: "1h", label: "Last hour" },
  { id: "24h", label: "24 hours" },
  { id: "7d", label: "7 days" },
] as const;

/** Requests, errors, latency and runs over time, from `/platform/v1/stats` (kept in memory since the server started). */
function Metrics({ agents }: { agents: boolean }) {
  const [range, setRange] = useStored<"1h" | "24h" | "7d">("fb.overview.range", "24h");
  const st = useApi<Stats>(`/platform/v1/stats?range=${range}`, 30000);
  const d = st.data;
  const t = d?.total;
  const rate = t && t.requests ? (t.errors / t.requests) * 100 : null;
  return (
    <div className="stack">
      <div className="sec-head">
        <h2 className="sec">Activity</h2>
        <span className="sp" />
        <Tabs small label="Time range" value={range} onChange={setRange} tabs={RANGES.map((r) => ({ id: r.id, label: r.label }))} />
      </div>
      <Failed error={st.error} what="the activity" />
      <section className="stats" aria-label="Activity">
        <div className="stat">
          <span className="label">Requests</span>
          <span className="v">{t ? <Num n={t.requests} /> : "—"}</span>
          <span className="s">{t ? `${t.refused.toLocaleString("en-US")} refused (4xx)` : "…"}</span>
        </div>
        <div className="stat">
          <span className="label">Server errors</span>
          <span className="v">{t ? <Num n={t.errors} /> : "—"}</span>
          <span className={`s ${t?.errors ? "warn" : ""}`}>{rate === null ? "no requests" : <b>{rate < 0.1 && rate > 0 ? "<0.1" : rate.toFixed(1)}% of requests</b>}</span>
        </div>
        <div className="stat">
          <span className="label">Latency p95</span>
          <span className="v num">{t?.p95 != null ? ms(t.p95) : "—"}</span>
          <span className="s">{t?.p50 != null ? `median ${ms(t.p50)}` : "no requests"}</span>
        </div>
        <div className="stat">
          <span className="label">Database</span>
          <span className="v num">{d ? bytes(d.db_bytes) : "—"}</span>
          <span className="s">{d ? `storage ${bytes(d.storage.bytes)} in ${(d.storage.objects ?? 0).toLocaleString("en-US")} files` : "…"}</span>
        </div>
      </section>
      {d && (
        <div className={agents ? "cols3 charts" : "cols2 charts"}>
          <div className="panel">
            <TimeChart
              title="Requests"
              stepMs={d.step_ms}
              series={[
                { name: "OK", color: "var(--violet)" },
                { name: "Refused (4xx)", color: "var(--warning)" },
                { name: "Errors (5xx)", color: "var(--destructive)" },
              ]}
              points={d.series.map((x) => ({ at: x.at, values: [x.requests - x.errors - x.refused, x.refused, x.errors] }))}
              empty="No requests in this range. Counts start when the server does."
            />
          </div>
          <div className="panel">
            <TimeChart
              title="Latency"
              kind="lines"
              stepMs={d.step_ms}
              fmt={ms}
              series={[
                { name: "median", color: "var(--violet)" },
                { name: "p95", color: "var(--brand-fill)" },
              ]}
              points={d.series.map((x) => ({ at: x.at, values: [x.p50, x.p95] }))}
              empty="No requests in this range."
            />
          </div>
          {agents && (
            <div className="panel">
              <TimeChart
                title="Agent runs"
                stepMs={d.step_ms}
                series={[
                  { name: "merged", color: "var(--success)" },
                  { name: "held", color: "var(--warning)" },
                  { name: "rejected", color: "var(--destructive)" },
                  { name: "undone", color: "var(--violet)" },
                ]}
                points={d.runs.map((r, i) => ({ at: d.series[i]?.at ?? 0, values: [r.merged, r.held, r.rejected, r.undone] }))}
                empty="No runs decided in this range."
              />
              <ModelCost c={d.model_cost_usd} />
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/** What runs spent on models, by outcome: a line under the runs chart, when any model was called. */
function ModelCost({ c }: { c: Stats["model_cost_usd"] }) {
  if (!c || !c.calls) return null;
  const parts = [
    `${usd(c.merged)} merged`,
    c.per_merged != null ? `${usd(c.per_merged)} a merged run` : null,
    c.rejected ? `${usd(c.rejected)} rejected` : null,
    c.undone ? `${usd(c.undone)} undone` : null,
    c.held ? `${usd(c.held)} held` : null,
  ].filter(Boolean);
  return (
    <p className="sub muted num" style={{ marginTop: 8 }}>
      Models: {c.calls.toLocaleString("en-US")} {c.calls === 1 ? "call" : "calls"}, {parts.join(" · ")}
    </p>
  );
}
