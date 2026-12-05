"use client";

import { ReactNode } from "react";
import { Frame } from "@/components/shell";
import { MenuLink, MenuSec } from "@/components/shell";
import { Callout, Empty, Failed, LoadingRows, Num, Tabs } from "@/components/ui";
import { ms, Series, TimeChart } from "@/components/chart";
import { BarList, Card, ConsoleHead, Kpi, Kpis, pct, Spark } from "@/components/console";
import { useApi, useStored } from "@/lib/hooks";
import { bytes, num } from "@/lib/format";

// The dashboard's reports: one page per kind, each from `GET /platform/v1/reports/{kind}?range=`.

export type Kind = "api" | "auth" | "storage" | "realtime" | "database" | "jobs";
type Range = "1h" | "24h" | "7d";
const RANGES: { id: Range; label: string }[] = [
  { id: "1h", label: "1h" },
  { id: "24h", label: "24h" },
  { id: "7d", label: "7d" },
];

const PAGES: { kind: Kind; href: string; label: string }[] = [
  { kind: "api", href: "/reports/", label: "API" },
  { kind: "auth", href: "/reports/auth/", label: "Auth" },
  { kind: "storage", href: "/reports/storage/", label: "Storage" },
  { kind: "realtime", href: "/reports/realtime/", label: "Realtime" },
  { kind: "database", href: "/reports/database/", label: "Database" },
  { kind: "jobs", href: "/reports/jobs/", label: "Jobs and agents" },
];

const TITLES: Record<Kind, string> = {
  api: "API report",
  auth: "Auth report",
  storage: "Storage report",
  realtime: "Realtime report",
  database: "Database report",
  jobs: "Jobs and agents report",
};

const INFO: Record<Kind, string> = {
  api: "Requests this server answered, by route group and status. Counted in memory since the server started, kept a week.",
  auth: "Sign-ups, sign-ins and failed sign-ins, from the auth event log (kept 90 days).",
  storage: "What is stored, read from the database; uploads, downloads and bytes sent, counted by this server since it started.",
  realtime: "Sockets and messages on this server, counted since it started.",
  database: "The database as it is now: size, largest tables, connections, cache, and the slowest statements when pg_stat_statements is installed.",
  jobs: "Job attempts and agent runs started in the range, by outcome, with how long they took.",
};

function ReportsMenu({ kind }: { kind: Kind }) {
  return (
    <MenuSec label="Reports">
      {PAGES.map((p) => (
        <MenuLink key={p.kind} href={p.href} on={p.kind === kind}>
          {p.label}
        </MenuLink>
      ))}
    </MenuSec>
  );
}

type Base = { kind: Kind; range: Range; step_ms: number; from: number; notes: string[] };

/** A report's page: its menu, title, range, and what it holds. */
export function ReportPage({ kind }: { kind: Kind }) {
  const [range, setRange] = useStored<Range>("fb.reports.range", "24h");
  const r = useApi<Base & Record<string, any>>(`/platform/v1/reports/${kind}?range=${range}`, 30000);
  const d = r.data && r.data.kind === kind ? r.data : undefined;
  return (
    <Frame section="reports" menuTitle="Reports" menu={<ReportsMenu kind={kind} />}>
      <ConsoleHead title={TITLES[kind]} info={INFO[kind]}>
        {kind !== "database" && <Tabs small label="Time range" value={range} onChange={setRange} tabs={RANGES} />}
      </ConsoleHead>
      <Failed error={r.error} what="the report" />
      {!d && !r.error && <LoadingRows cols={4} rows={4} />}
      {d && (
        <>
          {kind === "api" && <Api d={d} />}
          {kind === "auth" && <Auth d={d} />}
          {kind === "storage" && <Storage d={d} />}
          {kind === "realtime" && <Realtime d={d} />}
          {kind === "database" && <Database d={d} />}
          {kind === "jobs" && <Jobs d={d} />}
          {d.notes.length > 0 && (
            <Callout tone="info" title="Notes">
              <ul>
                {d.notes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            </Callout>
          )}
        </>
      )}
    </Frame>
  );
}

const lat = (n: number | null | undefined) => (n == null ? "—" : ms(n));

function Chart({ title, d, series, values, kind = "bars", fmt, empty }: { title: string; d: { series: { at: number }[]; step_ms: number }; series: Series[]; values: (x: any) => (number | null)[]; kind?: "bars" | "lines"; fmt?: (n: number) => string; empty?: string }) {
  return (
    <Card title={title}>
      <TimeChart title={title} stepMs={d.step_ms} kind={kind} fmt={fmt} series={series} points={d.series.map((x) => ({ at: x.at, values: values(x) }))} empty={empty} />
    </Card>
  );
}

function Table({ head, rows, empty }: { head: ReactNode[]; rows: ReactNode[][]; empty: string }) {
  if (!rows.length) return <Empty icon="info" title={empty} />;
  return (
    <div className="scroll" tabIndex={0} role="region">
      <table className="ov-table">
        <thead>
          <tr>{head.map((h, i) => <th key={i} className={i ? "right" : undefined}>{h}</th>)}</tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i}>{r.map((c, j) => <td key={j} className={j ? "right num" : "ellipsis"}>{c}</td>)}</tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

// ---- API ----

function Api({ d }: { d: any }) {
  const t = d.total;
  const s = d.series as any[];
  const colors = ["var(--violet)", "var(--brand-fill)", "var(--warning)", "var(--success)", "var(--fg-lighter)", "var(--destructive)"];
  return (
    <>
      <Kpis label="API in range">
        <Kpi label="Requests" value={<Num n={t.requests} />} sub={`${num(t.refused)} refused (4xx)`} spark={<Spark values={s.map((x) => x.requests)} />} href="/logs/" />
        <Kpi label="Error rate" tone={t.errors ? "bad" : undefined} value={pct(t.requests ? (t.errors / t.requests) * 100 : null)} sub={`${num(t.errors)} server errors`} spark={<Spark values={s.map((x) => x.errors)} color="var(--destructive)" />} />
        <Kpi label="p50" value={lat(t.p50)} />
        <Kpi label="p95" value={lat(t.p95)} spark={<Spark values={s.map((x) => x.p95)} color="var(--brand-fill)" />} />
        <Kpi label="p99" value={lat(t.p99)} />
      </Kpis>
      <div className="ov-grid">
        <Chart
          title="Requests by route group"
          d={{ ...d, series: s }}
          series={(d.group_series as any[]).map((g, i) => ({ name: g.group, color: colors[i % colors.length] }))}
          values={(x) => (d.group_series as any[]).map((g) => g.requests[s.indexOf(x)] ?? 0)}
          empty="No requests in this range."
        />
        <Card title="By status">
          <BarList rows={(d.statuses as any[]).map((x) => ({ key: String(x.status), label: <span className="mono">{x.status}</span>, n: x.n, color: x.status >= 500 ? "var(--destructive)" : x.status >= 400 ? "var(--warning)" : "var(--violet)" }))} labelWidth="5ch" />
          {!d.statuses.length && <span className="muted">No requests in this range.</span>}
        </Card>
      </div>
      <Chart
        title="Latency"
        d={{ ...d, series: s }}
        kind="lines"
        fmt={ms}
        series={[
          { name: "p50", color: "var(--violet)" },
          { name: "p95", color: "var(--brand-fill)" },
          { name: "p99", color: "var(--destructive)" },
        ]}
        values={(x) => [x.p50, x.p95, x.p99]}
      />
      <Card title="Route groups" count={d.groups.length} flush>
        <Table
          head={["Group", "Requests", "4xx", "5xx", "Error rate", "p50", "p95", "p99"]}
          rows={(d.groups as any[]).map((g) => [<span className="mono" key="g">{g.group}</span>, num(g.requests), num(g.refused), num(g.errors), pct(g.error_rate * 100), lat(g.latency.p50), lat(g.latency.p95), lat(g.latency.p99)])}
          empty="No requests in this range."
        />
      </Card>
    </>
  );
}

// ---- auth ----

function Auth({ d }: { d: any }) {
  const t = d.total;
  const s = d.series as any[];
  return (
    <>
      <Kpis label="Auth in range">
        <Kpi label="Sign-ups" value={<Num n={t.signups} />} spark={<Spark values={s.map((x) => x.signups)} color="var(--success)" />} href="/auth/users/" />
        <Kpi label="Sign-ins" value={<Num n={t.signins} />} sub={`${num(t.active_users)} people`} spark={<Spark values={s.map((x) => x.signins)} />} />
        <Kpi label="Failed sign-ins" tone={t.failures ? "warn" : undefined} value={<Num n={t.failures} />} spark={<Spark values={s.map((x) => x.failures)} color="var(--warning)" />} href="/logs/?src=auth" />
        <Kpi label="Users" value={<Num n={t.users} />} />
      </Kpis>
      <Chart
        title="Sign-ins over time"
        d={d}
        series={[
          { name: "Sign-ups", color: "var(--success)" },
          { name: "Sign-ins", color: "var(--violet)" },
          { name: "Failures", color: "var(--warning)" },
        ]}
        values={(x) => [x.signups, x.signins, x.failures]}
        empty="No sign-ins in this range."
      />
      <div className="ov-grid">
        <Card title="By provider" flush>
          <Table head={["Provider", "Sign-ups", "Sign-ins", "Failures"]} rows={(d.providers as any[]).map((p) => [<span className="mono" key="p">{p.provider}</span>, num(p.signups), num(p.signins), num(p.failures)])} empty="No sign-ins in this range." />
        </Card>
        <Card title="Why sign-ins failed">
          <BarList rows={(d.failure_reasons as any[]).map((x) => ({ key: x.reason, label: x.reason, n: x.n, color: "var(--warning)" }))} labelWidth="16ch" />
          {!d.failure_reasons.length && <span className="muted">No failed sign-ins in this range.</span>}
        </Card>
      </div>
    </>
  );
}

// ---- storage ----

function Storage({ d }: { d: any }) {
  const t = d.total;
  const s = d.series as any[];
  return (
    <>
      <Kpis label="Storage">
        <Kpi label="Stored" value={bytes(d.stored?.bytes)} sub={d.stored ? `${num(d.stored.objects)} files` : "—"} href="/storage/" />
        <Kpi label="Added in range" value={bytes(d.added?.bytes)} sub={d.added ? `${num(d.added.objects)} files` : "—"} />
        <Kpi label="Uploads" value={<Num n={t.uploads} />} sub={bytes(t.upload_bytes)} spark={<Spark values={s.map((x) => x.uploads)} />} />
        <Kpi label="Downloads" value={<Num n={t.downloads} />} spark={<Spark values={s.map((x) => x.downloads)} color="var(--brand-fill)" />} />
        <Kpi label="Egress" value={bytes(t.egress_bytes)} spark={<Spark values={s.map((x) => x.egress_bytes)} color="var(--brand-fill)" />} />
      </Kpis>
      <div className="ov-grid">
        <Chart title="Uploads and downloads" d={d} series={[{ name: "Uploads", color: "var(--violet)" }, { name: "Downloads", color: "var(--brand-fill)" }]} values={(x) => [x.uploads, x.downloads]} empty="No files moved in this range." />
        <Chart title="Bytes" d={d} kind="lines" fmt={(n) => bytes(n)} series={[{ name: "Uploaded", color: "var(--violet)" }, { name: "Sent", color: "var(--brand-fill)" }]} values={(x) => [x.upload_bytes, x.egress_bytes]} empty="No files moved in this range." />
      </div>
      <Card title="Buckets" count={d.buckets?.length ?? null} flush>
        <Table head={["Bucket", "Access", "Files", "Size"]} rows={((d.buckets ?? []) as any[]).map((b) => [<span className="mono" key="b">{b.bucket}</span>, b.public ? "public" : "private", num(b.objects), bytes(b.bytes)])} empty="No buckets yet." />
      </Card>
    </>
  );
}

// ---- realtime ----

function Realtime({ d }: { d: any }) {
  const t = d.total;
  const s = d.series as any[];
  return (
    <>
      <Kpis label="Realtime">
        <Kpi label="Open now" value={<Num n={d.now.open} />} sub={d.now.channels != null ? `${num(d.now.channels)} channels` : undefined} href="/realtime/" />
        <Kpi label="Most at once" value={<Num n={t.peak} />} spark={<Spark values={s.map((x) => x.peak)} />} />
        <Kpi label="Connections" value={<Num n={t.opened} />} spark={<Spark values={s.map((x) => x.opened)} />} />
        <Kpi label="Messages sent" value={<Num n={t.sent} />} spark={<Spark values={s.map((x) => x.sent)} color="var(--brand-fill)" />} />
        <Kpi label="Messages received" value={<Num n={t.received} />} spark={<Spark values={s.map((x) => x.received)} color="var(--success)" />} />
      </Kpis>
      <div className="ov-grid">
        <Chart title="Messages" d={d} series={[{ name: "Sent", color: "var(--brand-fill)" }, { name: "Received", color: "var(--success)" }]} values={(x) => [x.sent, x.received]} empty="No messages in this range." />
        <Chart title="Sockets" d={d} kind="lines" series={[{ name: "Opened", color: "var(--violet)" }, { name: "Most open", color: "var(--warning)" }]} values={(x) => [x.opened, x.peak]} empty="No sockets in this range." />
      </div>
    </>
  );
}

// ---- database ----

function Database({ d }: { d: any }) {
  const c = d.connections;
  return (
    <>
      <Kpis label="Database">
        <Kpi label="Size" value={bytes(d.size_bytes)} sub={`${d.kind} ${d.version ?? ""}`} href="/database/" />
        <Kpi label="Connections" value={c ? <Num n={c.total} /> : "—"} sub={c?.max ? `of ${num(c.max)}` : undefined} />
        <Kpi label="Pool" value={`${num(d.pool.size - d.pool.available)} in use`} sub={`${num(d.pool.size)} open`} />
        <Kpi label="Cache hit ratio" tone={d.cache_hit_ratio != null && d.cache_hit_ratio < 0.9 ? "warn" : undefined} value={d.cache_hit_ratio == null ? "—" : pct(d.cache_hit_ratio * 100)} />
      </Kpis>
      <div className="ov-grid">
        <Card title="Largest tables" flush>
          <Table head={["Table", "Size", "Rows (estimate)"]} rows={((d.tables ?? []) as any[]).map((x) => [<span className="mono" key="t">{x.schema}.{x.name}</span>, bytes(x.bytes), num(x.rows_estimate)])} empty={d.tables ? "No tables yet." : "Not available on this database."} />
        </Card>
        <Card title="Connections by state">
          {c ? <BarList rows={Object.entries(c.by_state as Record<string, number>).map(([k, n]) => ({ key: k, label: k, n }))} labelWidth="14ch" /> : <span className="muted">Not available on this database.</span>}
        </Card>
      </div>
      <Card title="Slowest statements" flush>
        {d.slow_queries ? (
          <Table head={["Statement", "Calls", "Mean", "Total", "Rows"]} rows={(d.slow_queries as any[]).map((q) => [<code key="q" title={q.query}>{q.query.replace(/\s+/g, " ").slice(0, 140)}</code>, num(q.calls), ms(q.mean_ms), ms(q.total_ms), num(q.rows)])} empty="No statements recorded yet." />
        ) : (
          <div className="ov-card-b muted">Shown when pg_stat_statements is installed in this database. See the notes.</div>
        )}
      </Card>
    </>
  );
}

// ---- jobs and agents ----

const dur = (q: any) => (q?.p50 == null ? "—" : `${ms(q.p50)} / ${ms(q.p95)}`);

function Jobs({ d }: { d: any }) {
  const j = d.jobs;
  const a = d.agents;
  const s = j.series as any[];
  return (
    <>
      <Kpis label="Jobs and agents in range">
        <Kpi label="Job attempts" value={<Num n={j.total.attempts} />} sub={`${num(j.now.queued)} queued, ${num(j.now.running)} running`} spark={<Spark values={s.map((x) => x.succeeded + x.failed + x.canceled + x.other)} />} href="/jobs/" />
        <Kpi label="Failed" tone={j.total.failed ? "bad" : undefined} value={<Num n={j.total.failed} />} spark={<Spark values={s.map((x) => x.failed)} color="var(--destructive)" />} />
        <Kpi label="Duration p50 / p95" value={dur(j.total.duration_ms)} />
        {a && <Kpi label="Agent runs" value={<Num n={a.total.runs} />} sub={`${num(a.total.merged)} merged`} spark={<Spark values={(a.series as any[]).map((x) => x.runs)} color="var(--success)" />} href="/agents/runs/" />}
        {a && <Kpi label="Runs failed" tone={a.total.failed ? "warn" : undefined} value={<Num n={a.total.failed} />} sub="rejected or expired" />}
      </Kpis>
      <Chart
        title="Job attempts"
        d={{ ...d, step_ms: d.step_ms, series: s }}
        series={[
          { name: "Succeeded", color: "var(--success)" },
          { name: "Failed", color: "var(--destructive)" },
          { name: "Canceled", color: "var(--fg-lighter)" },
          { name: "Other", color: "var(--violet)" },
        ]}
        values={(x) => [x.succeeded, x.failed, x.canceled, x.other]}
        empty="No jobs ran in this range."
      />
      <Card title="Functions" count={j.functions.length} flush>
        <Table head={["Function", "Runs", "Succeeded", "Failed", "p50 / p95"]} rows={(j.functions as any[]).map((f) => [<span className="mono" key="f">{f.function}</span>, num(f.runs), num(f.succeeded), num(f.failed), dur(f.duration_ms)])} empty="No jobs ran in this range." />
      </Card>
      {a && (
        <>
          <Chart
            title="Agent runs"
            d={{ ...d, series: a.series }}
            series={[
              { name: "Merged", color: "var(--success)" },
              { name: "Held", color: "var(--warning)" },
              { name: "Rejected", color: "var(--destructive)" },
              { name: "Other", color: "var(--fg-lighter)" },
            ]}
            values={(x) => [x.merged, x.held, x.rejected, x.discarded + x.expired + x.undone + x.open]}
            empty="No agent runs in this range."
          />
          <Card title="Agents" count={a.agents.length} flush>
            <Table head={["Agent", "Runs", "Merged", "Held", "Failed", "p50 / p95"]} rows={(a.agents as any[]).map((x) => [<span className="mono" key="a">{x.agent}</span>, num(x.runs), num(x.merged), num(x.held), num(x.failed), dur(x.duration_ms)])} empty="No agent runs in this range." />
          </Card>
        </>
      )}
    </>
  );
}
