"use client";

import "../ops.css";
import Link from "next/link";
import { Fragment, ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { LogsMenu } from "@/components/menus";
import { Btn, Callout, Copy, Empty, Failed, Icon, Kv, LoadingRows, Num, SearchField, Tabs } from "@/components/ui";
import { ms, Point, TimeChart } from "@/components/chart";
import { Card, ConsoleHead, Fact, Kpi, Kpis, pct, Spark } from "@/components/console";
import { bucket, countBy, CopyBtn, Density, DensityPick, Facet, flip, Kbd, quantile, useNow } from "@/components/ops-kit";
import { AgentEvent, api, AuthEvent, Req } from "@/lib/api";
import { useKey, useQuery, useStored, useApi } from "@/lib/hooks";
import { drainEvents } from "@/lib/paging";
import { ago, bytes, num, when } from "@/lib/format";

export default function Logs() {
  const [q] = useQuery();
  const src = q.get("src") || "api";
  return (
    <Frame section="logs" menuTitle="Logs" menu={<LogsMenu />}>
      {src === "auth" ? <AuthLog /> : src === "agents" ? <AgentLog /> : <ApiLog />}
    </Frame>
  );
}

// ---- shared parts ----

function Live({ on, set }: { on: boolean; set: (v: boolean) => void }) {
  return (
    <Btn onClick={() => set(!on)} aria-pressed={on} title={on ? "Pause (L)" : "Follow new entries (L)"}>
      <span className={`live ${on ? "" : "off"}`}>{on ? "Live" : "Paused"}</span>
    </Btn>
  );
}

/** The log's time ranges: how far back, and the histogram's bucket. */
const RANGES = [
  { id: "15m", label: "15m", back: 15 * 60_000, step: 30_000 },
  { id: "1h", label: "1h", back: 3600_000, step: 60_000 },
  { id: "24h", label: "24h", back: 86400_000, step: 30 * 60_000 },
  { id: "all", label: "All kept", back: Infinity, step: 0 },
] as const;
type RangeId = (typeof RANGES)[number]["id"];

/** The window a range covers over these rows: its length, bucket and bucket count. */
function windowOf(range: RangeId, oldest: number, now: number) {
  const r = RANGES.find((x) => x.id === range) ?? RANGES[1];
  const back = r.back === Infinity ? Math.max(60_000, now - oldest) : r.back;
  const step = r.step || Math.max(10_000, Math.ceil(back / 60 / 10_000) * 10_000);
  return { back, step, n: Math.max(1, Math.ceil(back / step)) };
}

const stepLabel = (step: number) => (step >= 3600_000 ? `${+(step / 3600_000).toFixed(1)} h` : step >= 60_000 ? `${step / 60_000} min` : `${step / 1000} s`);

function RangePick({ value, onChange }: { value: RangeId; onChange: (v: RangeId) => void }) {
  return <Tabs small label="Time range" value={value} onChange={onChange} tabs={RANGES.map((r) => ({ id: r.id, label: r.label }))} />;
}

/** "/" focuses the log's search; Escape leaves it. */
function useSearchKey(on = true) {
  useKey(
    "/",
    (e) => {
      e.preventDefault();
      document.querySelector<HTMLInputElement>(".op-logs .ov-card-h .field input")?.focus();
    },
    on,
  );
}

type Col<T> = { h: string; cell: (r: T) => ReactNode; className?: string | ((r: T) => string | undefined) };

/** The entries: mono rows, newest first; Enter or a click opens a row's detail under it. */
function LogTable<T>({
  rows,
  cols,
  keyOf,
  detail,
  density,
  loaded,
  label,
  empty,
  cap = 1000,
}: {
  rows: T[];
  cols: Col<T>[];
  keyOf: (r: T) => string | number;
  detail: (r: T) => ReactNode;
  density: Density;
  loaded: boolean;
  label: string;
  empty: ReactNode;
  cap?: number;
}) {
  const [open, setOpen] = useState<string | number | null>(null);
  useKey("Escape", () => setOpen(null), open !== null);
  return (
    <div className="scroll op-logscroll" tabIndex={0} role="region" aria-label={label}>
      <table className={`loglist op-log ${density}`}>
        <thead>
          <tr>
            <th className="op-caret-h"><span className="sr">Open</span></th>
            {cols.map((c) => <th key={c.h} className={typeof c.className === "string" ? c.className : undefined}>{c.h}</th>)}
          </tr>
        </thead>
        {!loaded ? (
          <LoadingRows cols={cols.length + 1} />
        ) : (
          <tbody className="rows">
            {rows.slice(0, cap).map((r) => {
              const k = keyOf(r);
              const on = open === k;
              const toggle = () => setOpen(on ? null : k);
              return (
                <Fragment key={k}>
                  <tr tabIndex={0} aria-expanded={on} aria-selected={on} onClick={toggle} onKeyDown={(e) => e.key === "Enter" && toggle()}>
                    <td className="op-caret" aria-hidden="true"><Icon name="right" size={12} /></td>
                    {cols.map((c) => (
                      <td key={c.h} className={typeof c.className === "function" ? c.className(r) : c.className}>{c.cell(r)}</td>
                    ))}
                  </tr>
                  {on && (
                    <tr className="op-detail">
                      <td colSpan={cols.length + 1}>
                        <div className="op-detail-b">{detail(r)}</div>
                      </td>
                    </tr>
                  )}
                </Fragment>
              );
            })}
          </tbody>
        )}
      </table>
      {loaded && !rows.length && empty}
    </div>
  );
}

/** The explorer's frame: facets on the left; the histogram and the entries on the right. */
function Explorer({ facets, chart, list }: { facets: ReactNode; chart: ReactNode; list: ReactNode }) {
  return (
    <div className="op-explorer">
      <aside className="card op-rail" aria-label="Facets">{facets}</aside>
      <div className="op-main">
        {chart}
        {list}
      </div>
    </div>
  );
}

const sum = (p: Point) => p.values.reduce<number>((a, v) => a + (v ?? 0), 0);

// ---- API requests ----

const CLASSES = ["2xx", "3xx", "4xx", "5xx"] as const;
const classOf = (status: number) => Math.min(3, Math.max(0, Math.floor(status / 100) - 2));
const serviceOf = (path: string) => path.split("/")[1] || "/";

type ReqFilter = { statuses: Set<string>; methods: Set<string>; services: Set<string>; paths: Set<string> };

function ApiLog() {
  const [rows, setRows] = useState<Req[]>([]);
  const [live, setLive] = useState(true);
  const [find, setFind] = useState("");
  const [range, setRange] = useStored<RangeId>("fb.logs.range", "1h");
  const [density, setDensity] = useStored<Density>("fb.logs.density", "comfortable");
  const [f, setF] = useState<ReqFilter>({ statuses: new Set(), methods: new Set(), services: new Set(), paths: new Set() });
  const [err, setErr] = useState<Error | null>(null);
  const [loaded, setLoaded] = useState(false);
  const last = useRef(0);
  const now = useNow(live ? 2000 : 60_000);
  useSearchKey();
  useKey("l", () => setLive((v) => !v));
  useEffect(() => {
    let stop = false;
    const tick = async () => {
      try {
        const r = await api<{ requests: Req[] }>(`/platform/v1/logs?after=${last.current}&limit=5000`);
        if (stop) return;
        if (r.requests.length) {
          last.current = r.requests[0].seq;
          setRows((x) => [...r.requests, ...x].slice(0, 5000));
        }
        setErr(null);
      } catch (e) {
        setErr(e as Error);
      }
      setLoaded(true);
    };
    void tick();
    if (!live) return () => void (stop = true);
    const t = setInterval(() => document.visibilityState === "visible" && void tick(), 2000);
    return () => {
      stop = true;
      clearInterval(t);
    };
  }, [live]);

  const oldest = rows.length ? rows[rows.length - 1].at : now;
  const w = windowOf(range, oldest, now);
  // in the range and matching the search: what every facet counts from
  const base = useMemo(() => {
    const s = find.trim().toLowerCase();
    return rows.filter((r) => r.at >= now - w.back && (!s || r.path.toLowerCase().includes(s) || String(r.status) === s || r.method.toLowerCase() === s));
  }, [rows, find, now, w.back]);
  // each facet counts with the others applied, so its own options stay whole
  const pass = (r: Req, except?: keyof ReqFilter) =>
    (except === "statuses" || !f.statuses.size || f.statuses.has(CLASSES[classOf(r.status)])) &&
    (except === "methods" || !f.methods.size || f.methods.has(r.method)) &&
    (except === "services" || !f.services.size || f.services.has(serviceOf(r.path))) &&
    (except === "paths" || !f.paths.size || f.paths.has(r.path));
  const facetRows = (k: keyof ReqFilter) => base.filter((r) => pass(r, k));
  const statusCounts = countBy(facetRows("statuses"), (r) => CLASSES[classOf(r.status)]);
  const byMethod = countBy(facetRows("methods"), (r) => r.method);
  const byService = countBy(facetRows("services"), (r) => serviceOf(r.path));
  const byPath = countBy(facetRows("paths"), (r) => r.path);
  // the chart keeps every status, coloured by class; the list has every facet applied
  const charted = facetRows("statuses");
  const shown = useMemo(() => base.filter((r) => pass(r)), [base, f]); // eslint-disable-line react-hooks/exhaustive-deps
  const points = useMemo(() => bucket(charted, (r) => r.at, (r) => classOf(r.status), 4, w.step, w.n, now), [charted, w.step, w.n, now]);
  const lat = useMemo(() => shown.map((r) => r.ms).sort((a, b) => a - b), [shown]);
  const p50 = quantile(lat, 0.5);
  const p95 = quantile(lat, 0.95);
  const n5 = shown.filter((r) => r.status >= 500).length;
  const n4 = shown.filter((r) => r.status >= 400 && r.status < 500).length;
  const sent = shown.reduce((a, r) => a + (r.bytes ?? 0), 0);
  const any = f.statuses.size + f.methods.size + f.services.size + f.paths.size > 0;
  const set = (k: keyof ReqFilter, v: Set<string>) => setF({ ...f, [k]: v });
  const perMin = shown.length / Math.max(1, w.back / 60_000);

  return (
    <div className="op-logs">
      <ConsoleHead
        title="API requests"
        info="Kept in memory, so they start over when the project restarts. Paths only: query strings and bodies aren't kept, since they can hold tokens and personal data."
        facts={
          <>
            <Fact label="Kept">{num(rows.length)} / 5,000</Fact>
            {rows.length > 0 && <Fact label="Oldest">{ago(oldest)}</Fact>}
          </>
        }
      >
        <RangePick value={range} onChange={setRange} />
        <Live on={live} set={setLive} />
        <Btn kind="ghost" onClick={() => setRows([])}>Clear view</Btn>
      </ConsoleHead>
      <Failed error={err} what="the request log" />

      <Kpis label="Requests in range">
        <Kpi label="Requests" value={loaded ? <Num n={shown.length} /> : "—"} sub={`${perMin < 10 ? perMin.toFixed(1) : num(Math.round(perMin))} a minute`} spark={<Spark values={points.map(sum)} />} />
        <Kpi label="Server errors" tone={n5 ? "bad" : undefined} value={loaded ? pct(shown.length ? (n5 / shown.length) * 100 : null) : "—"} sub={`${num(n5)} 5xx`} spark={<Spark values={points.map((p) => p.values[3])} color="var(--destructive)" />} />
        <Kpi label="Refused" tone={n4 ? "warn" : undefined} value={loaded ? <Num n={n4} /> : "—"} sub={shown.length ? `${pct((n4 / shown.length) * 100)} were 4xx` : "none"} spark={<Spark values={points.map((p) => p.values[2])} color="var(--warning)" />} />
        <Kpi label="Latency p95" value={p95 !== null ? ms(p95) : "—"} sub={p50 !== null ? `median ${ms(p50)}` : "no requests"} />
        <Kpi label="Sent" value={loaded ? bytes(sent) : "—"} sub={shown.length ? `${bytes(sent / shown.length)} a request` : "…"} />
      </Kpis>

      <Explorer
        facets={
          <>
            <Facet
              title="Status"
              options={CLASSES.map((c) => ({ key: c, n: statusCounts.find(([k]) => k === c)?.[1] ?? 0, tone: `status-${c[0]}` }))}
              on={f.statuses}
              onToggle={(k) => set("statuses", flip(f.statuses, k))}
              onClear={() => set("statuses", new Set())}
              mono
            />
            <Facet title="Service" options={byService.map(([k, n]) => ({ key: k, label: `/${k}`, n }))} on={f.services} onToggle={(k) => set("services", flip(f.services, k))} onClear={() => set("services", new Set())} mono />
            <Facet title="Method" options={byMethod.map(([k, n]) => ({ key: k, n }))} on={f.methods} onToggle={(k) => set("methods", flip(f.methods, k))} onClear={() => set("methods", new Set())} mono />
            <Facet title="Path" options={byPath.map(([k, n]) => ({ key: k, n }))} on={f.paths} onToggle={(k) => set("paths", flip(f.paths, k))} onClear={() => set("paths", new Set())} mono limit={8} />
            {any && <Btn small kind="ghost" className="op-rail-clear" onClick={() => setF({ statuses: new Set(), methods: new Set(), services: new Set(), paths: new Set() })}>Clear every facet</Btn>}
          </>
        }
        chart={
          <Card title="Histogram" count={`by ${stepLabel(w.step)}`}>
            <TimeChart
              title="Requests by status class"
              height={150}
              stepMs={w.step}
              series={[
                { name: "2xx", color: "var(--violet)" },
                { name: "3xx", color: "var(--success)" },
                { name: "4xx", color: "var(--warning)" },
                { name: "5xx", color: "var(--destructive)" },
              ]}
              points={points}
              empty={rows.length ? "No requests in this range." : "No requests yet."}
            />
          </Card>
        }
        list={
          <section className="card ov-card op-list" aria-labelledby="req-h">
            <div className="ov-card-h">
              <h2 id="req-h">Requests</h2>
              <span className="ov-n num">{num(shown.length)}</span>
              <span className="sp" />
              <span className="op-hint hide-sm"><Kbd>/</Kbd> search <Kbd>L</Kbd> live <Kbd>Esc</Kbd> close</span>
              <SearchField value={find} onChange={setFind} placeholder="Path, status or method" label="Filter requests" />
              <DensityPick value={density} onChange={setDensity} />
            </div>
            <LogTable
              rows={shown}
              keyOf={(r) => r.seq}
              density={density}
              loaded={loaded}
              label="Requests"
              cols={[
                { h: "Time", cell: (r) => when(r.at), className: "muted num" },
                { h: "Status", cell: (r) => r.status, className: (r) => `status-${String(r.status)[0]}` },
                { h: "Method", cell: (r) => r.method },
                { h: "Path", cell: (r) => <span className="ellip op-path">{r.path}</span> },
                { h: "Size", cell: (r) => (r.bytes == null ? "—" : bytes(r.bytes)), className: "right muted num" },
                { h: "Took", cell: (r) => `${r.ms} ms`, className: (r) => `right num ${p95 !== null && r.ms >= p95 && r.ms > 50 ? "status-4" : "muted"}` },
              ]}
              detail={(r) => (
                <>
                  <div className="op-detail-t mono">{r.method} {r.path}</div>
                  <Kv
                    rows={[
                      ["Status", <span key="s" className={`status-${String(r.status)[0]}`}>{r.status}</span>],
                      ["When", <span key="w" className="num">{when(r.at)} · {ago(r.at)}</span>],
                      ["Took", <span key="t" className="num">{r.ms} ms{p50 !== null ? ` (median in view ${ms(p50)})` : ""}</span>],
                      ["Size", <span key="b" className="num">{r.bytes == null ? "not given (streamed)" : `${bytes(r.bytes)} (${r.bytes.toLocaleString("en-US")} bytes)`}</span>],
                      ["User agent", <span key="u" className="mono">{r.ua || "—"}</span>],
                      ["Number", <span key="n" className="mono">#{r.seq}</span>],
                    ]}
                  />
                  <div className="gap2">
                    <Btn small onClick={() => { setFind(r.path); }}>Only this path</Btn>
                    <Btn small onClick={() => set("statuses", new Set([CLASSES[classOf(r.status)]]))}>Only {CLASSES[classOf(r.status)]}</Btn>
                    <Copy text={`${r.method} ${r.path}`} label="method and path" />
                  </div>
                </>
              )}
              empty={<Empty icon="logs" title={rows.length ? "Nothing matches" : "No requests yet"}>{rows.length ? "Change the facets, the search or the time range." : "Requests to /rest/v1, /auth/v1, /storage/v1 and /agents/v1 show here as they come."}</Empty>}
            />
            <div className="tfoot">
              <span>{num(shown.length)} in range{shown.length > 1000 ? ", the newest 1,000 listed" : ""}</span>
              <span className="sp" />
              <span className="hide-sm">{live ? "Live: new requests arrive every 2 s" : "Paused"}</span>
            </div>
          </section>
        }
      />
    </div>
  );
}

// ---- auth events ----

const FAILED = /fail|denied|locked|refused/;
const authAt = (e: AuthEvent) => (/^\d+$/.test(String(e.at)) ? Number(e.at) : Date.parse(e.at));

function AuthLog() {
  const ev = useApi<{ events: AuthEvent[] }>("/auth/v1/admin/events?limit=1000", 5000);
  const [find, setFind] = useState("");
  const [range, setRange] = useStored<RangeId>("fb.logs.range", "1h");
  const [density, setDensity] = useStored<Density>("fb.logs.density", "comfortable");
  const [kinds, setKinds] = useState<Set<string>>(new Set());
  const [outcome, setOutcome] = useState<Set<string>>(new Set());
  const now = useNow();
  useSearchKey();
  const events = ev.data?.events ?? [];
  const oldest = events.reduce((m, e) => Math.min(m, authAt(e)), now);
  const w = windowOf(range, oldest, now);
  const base = useMemo(() => {
    const s = find.trim().toLowerCase();
    return events.filter((e) => authAt(e) >= now - w.back && (!s || `${e.kind} ${e.email ?? ""} ${e.ip ?? ""} ${e.user_id ?? ""}`.toLowerCase().includes(s)));
  }, [events, find, now, w.back]);
  const outOf = (e: AuthEvent) => (FAILED.test(e.kind) ? "failed or refused" : "ok");
  const byKind = countBy(base.filter((e) => !outcome.size || outcome.has(outOf(e))), (e) => e.kind);
  const byOutcome = countBy(base.filter((e) => !kinds.size || kinds.has(e.kind)), outOf);
  const shown = base.filter((e) => (!kinds.size || kinds.has(e.kind)) && (!outcome.size || outcome.has(outOf(e))));
  const points = useMemo(() => bucket(shown, authAt, (e) => (FAILED.test(e.kind) ? 1 : 0), 2, w.step, w.n, now), [shown, w.step, w.n, now]);
  const bad = shown.filter((e) => FAILED.test(e.kind)).length;
  const users = new Set(shown.map((e) => e.user_id ?? e.email).filter(Boolean)).size;
  const ips = new Set(shown.map((e) => e.ip).filter(Boolean)).size;
  return (
    <div className="op-logs">
      <ConsoleHead
        title="Auth events"
        facts={
          ev.data && (
            <>
              <Fact label="Loaded">{num(events.length)}</Fact>
              {bad > 0 && <Fact label="Failed in range" tone="warn">{num(bad)}</Fact>}
              <Fact label="Kept">90 days</Fact>
            </>
          )
        }
      >
        <RangePick value={range} onChange={setRange} />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void ev.reload()} />
      </ConsoleHead>
      <Failed error={ev.error} what="auth events" />
      <Kpis label="Auth events in range">
        <Kpi label="Events" value={ev.data ? <Num n={shown.length} /> : "—"} sub={`in the last ${range === "all" ? "kept" : range}`} spark={<Spark values={points.map(sum)} />} />
        <Kpi label="Failed or refused" tone={bad ? "warn" : undefined} value={ev.data ? <Num n={bad} /> : "—"} sub={shown.length ? `${pct((bad / shown.length) * 100)} of events` : "none"} spark={<Spark values={points.map((p) => p.values[1])} color="var(--warning)" />} />
        <Kpi label="Users" value={ev.data ? <Num n={users} /> : "—"} sub="with an event in range" href="/auth/users/" />
        <Kpi label="Addresses" value={ev.data ? <Num n={ips} /> : "—"} sub="distinct IPs" />
      </Kpis>
      <Explorer
        facets={
          <>
            <Facet title="Outcome" options={byOutcome.map(([k, n]) => ({ key: k, n, tone: k === "ok" ? undefined : "status-4" }))} on={outcome} onToggle={(k) => setOutcome(flip(outcome, k))} onClear={() => setOutcome(new Set())} />
            <Facet title="Event" options={byKind.map(([k, n]) => ({ key: k, n, tone: FAILED.test(k) ? "status-4" : undefined }))} on={kinds} onToggle={(k) => setKinds(flip(kinds, k))} onClear={() => setKinds(new Set())} mono limit={10} />
          </>
        }
        chart={
          <Card title="Histogram" count={`by ${stepLabel(w.step)}`}>
            <TimeChart title="Auth events" height={150} stepMs={w.step} series={[{ name: "ok", color: "var(--violet)" }, { name: "failed or refused", color: "var(--warning)" }]} points={points} empty="No auth events in this range." />
          </Card>
        }
        list={
          <section className="card ov-card op-list" aria-labelledby="auth-h">
            <div className="ov-card-h">
              <h2 id="auth-h">Events</h2>
              <span className="ov-n num">{num(shown.length)}</span>
              <span className="sp" />
              <span className="op-hint hide-sm"><Kbd>/</Kbd> search <Kbd>Esc</Kbd> close</span>
              <SearchField value={find} onChange={setFind} placeholder="Kind, email or address" label="Filter events" />
              <DensityPick value={density} onChange={setDensity} />
            </div>
            <LogTable
              rows={shown}
              keyOf={(e) => e.id}
              density={density}
              loaded={!!ev.data}
              label="Auth events"
              cols={[
                { h: "Time", cell: (e) => when(e.at), className: "muted num" },
                { h: "Event", cell: (e) => e.kind, className: (e) => (FAILED.test(e.kind) ? "status-4" : undefined) },
                { h: "User", cell: (e) => e.email ?? <span className="muted">{e.user_id ?? "—"}</span> },
                { h: "Address", cell: (e) => e.ip ?? "—", className: "muted" },
              ]}
              detail={(e) => (
                <>
                  <Kv
                    rows={[
                      ["When", <span key="w" className="num">{when(e.at)} · {ago(e.at)}</span>],
                      ["User", e.user_id ? <span key="u" className="op-inline"><Link className="mono" href={`/auth/users/?id=${encodeURIComponent(e.user_id)}`}>{e.user_id}</Link><CopyBtn text={e.user_id} what="user id" /></span> : "—"],
                      ["Email", e.email ?? "—"],
                      ["Address", <span key="i" className="mono">{e.ip ?? "—"}</span>],
                      ["User agent", <span key="a" className="mono">{e.user_agent ?? "—"}</span>],
                    ]}
                  />
                  <pre className="code op-json" tabIndex={0}>{JSON.stringify(e, null, 2)}</pre>
                  <div className="gap2">
                    {e.email && <Btn small onClick={() => setFind(e.email ?? "")}>Only this user</Btn>}
                    {e.ip && <Btn small onClick={() => setFind(e.ip ?? "")}>Only this address</Btn>}
                    <Copy text={JSON.stringify(e)} label="the event as JSON" show="JSON" />
                  </div>
                </>
              )}
              empty={<Empty icon="lock" title={events.length ? "Nothing matches" : "No auth events yet"}>{events.length ? "Change the facets, the search or the time range." : undefined}</Empty>}
            />
            <div className="tfoot">
              <span>{num(shown.length)} in range{shown.length > 1000 ? ", the newest 1,000 listed" : ""}</span>
              <span className="sp" />
              <span className="hide-sm">The newest 1,000 events, refreshed every 5 s</span>
            </div>
          </section>
        }
      />
    </div>
  );
}

// ---- agent events ----

const AGENT_CLASSES = [
  { name: "merged", color: "var(--success)" },
  { name: "held", color: "var(--warning)" },
  { name: "rejected or failed", color: "var(--destructive)" },
  { name: "other", color: "var(--fg-lighter)" },
];
const agentClass = (t: string) => (t === "run.merged" ? 0 : t === "run.held" ? 1 : /reject|conflict|fail/.test(t) ? 2 : 3);
const agentTone = (t: string) => ["status-2", "status-4", "status-5", undefined][agentClass(t)];

/** At most this many agent events are kept in the page: the newest. */
const AGENT_MAX = 20_000;
const AGENT_PAGE = 1000;

/**
 * Agent events since `since` (ms), oldest first: a page of 1,000 at a time with an `after` cursor that advances (the
 * server's `<created_at>:<id>` when it gives one), then every 5 s the ones after the last. `reset` starts over.
 */
function useAgentEvents(on: boolean, since: number) {
  const [events, setEvents] = useState<AgentEvent[]>([]);
  const [error, setError] = useState<Error | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [gen, setGen] = useState(0);
  const run = useRef(0);
  const busy = useRef(-1);
  const cursor = useRef("0");
  useEffect(() => {
    if (!on) return;
    const me = ++run.current;
    cursor.current = String(Math.max(0, since));
    setEvents([]);
    setLoaded(false);
    const tick = async () => {
      if (busy.current === me) return;
      busy.current = me;
      try {
        const got = await drainEvents<AgentEvent>(
          (after) => api(`/agents/v1/events?limit=${AGENT_PAGE}&after=${encodeURIComponent(after)}`),
          cursor.current,
          AGENT_PAGE,
        );
        if (me !== run.current) return;
        cursor.current = got.cursor;
        if (got.events.length)
          setEvents((x) => {
            const all = x.concat(got.events);
            return all.length > AGENT_MAX ? all.slice(all.length - AGENT_MAX) : all;
          });
        setError(null);
      } catch (e) {
        if (me === run.current) setError(e as Error);
      } finally {
        if (busy.current === me) busy.current = -1;
        if (me === run.current) setLoaded(true);
      }
    };
    void tick();
    const t = setInterval(() => document.visibilityState === "visible" && void tick(), 5000);
    return () => clearInterval(t);
  }, [on, since, gen]);
  return { events, error, loaded, reset: () => setGen((g) => g + 1) };
}

function AgentLog() {
  const { project } = useProject();
  const [find, setFind] = useState("");
  const [range, setRange] = useStored<RangeId>("fb.logs.range", "1h");
  // from where the range starts (all: from the first kept event); the tail follows on from there
  const since = useMemo(() => {
    const r = RANGES.find((x) => x.id === range) ?? RANGES[1];
    return r.back === Infinity ? 0 : Date.now() - r.back;
  }, [range]);
  const tail = useAgentEvents(!!project.agents, since);
  const ev = { data: tail.loaded ? tail : undefined, error: tail.error };
  const [density, setDensity] = useStored<Density>("fb.logs.density", "comfortable");
  const [types, setTypes] = useState<Set<string>>(new Set());
  const [runs, setRuns] = useState<Set<string>>(new Set());
  const now = useNow();
  useSearchKey();
  const events = useMemo(() => [...tail.events].reverse(), [tail.events]);
  const oldest = events.reduce((m, e) => Math.min(m, e.created_at), now);
  const w = windowOf(range, oldest, now);
  const base = useMemo(() => {
    const s = find.trim().toLowerCase();
    return events.filter((e) => e.created_at >= now - w.back && (!s || `${e.type} ${e.run ?? ""}`.toLowerCase().includes(s)));
  }, [events, find, now, w.back]);
  const byType = countBy(base.filter((e) => !runs.size || runs.has(e.run ?? "")), (e) => e.type);
  const byRun = countBy(base.filter((e) => !types.size || types.has(e.type)), (e) => e.run);
  const shown = base.filter((e) => (!types.size || types.has(e.type)) && (!runs.size || runs.has(e.run ?? "")));
  const points = useMemo(() => bucket(shown, (e) => e.created_at, (e) => agentClass(e.type), 4, w.step, w.n, now), [shown, w.step, w.n, now]);
  const n = [0, 0, 0, 0];
  for (const e of shown) n[agentClass(e.type)]++;
  if (!project.agents)
    return (
      <div className="op-logs">
        <ConsoleHead title="Agent events" />
        <Callout tone="info" title="Agents are off">Agent events come from runs, which need the chronos engine on this server.</Callout>
      </div>
    );
  return (
    <div className="op-logs">
      <ConsoleHead
        title="Agent events"
        info="Agent events as webhooks receive them."
        facts={
          ev.data && (
            <>
              <Fact label="Loaded">{num(events.length)}</Fact>
              <Fact label="Runs in range">{num(new Set(base.map((e) => e.run).filter(Boolean)).size)}</Fact>
            </>
          )
        }
      >
        <RangePick value={range} onChange={setRange} />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={tail.reset} />
      </ConsoleHead>
      <Failed error={ev.error} what="agent events" />
      <Kpis label="Agent events in range">
        <Kpi label="Events" value={ev.data ? <Num n={shown.length} /> : "—"} sub={`in the last ${range === "all" ? "kept" : range}`} spark={<Spark values={points.map(sum)} />} />
        <Kpi label="Merged" value={ev.data ? <Num n={n[0]} /> : "—"} sub="run.merged" spark={<Spark values={points.map((p) => p.values[0])} color="var(--success)" />} href="/agents/runs/" />
        <Kpi label="Held" tone={n[1] ? "warn" : undefined} value={ev.data ? <Num n={n[1]} /> : "—"} sub="run.held" spark={<Spark values={points.map((p) => p.values[1])} color="var(--warning)" />} href="/agents/approvals/" />
        <Kpi label="Rejected or failed" tone={n[2] ? "bad" : undefined} value={ev.data ? <Num n={n[2]} /> : "—"} sub="rejects, conflicts, failures" spark={<Spark values={points.map((p) => p.values[2])} color="var(--destructive)" />} />
      </Kpis>
      <Explorer
        facets={
          <>
            <Facet title="Type" options={byType.map(([k, c]) => ({ key: k, n: c, tone: agentTone(k) }))} on={types} onToggle={(k) => setTypes(flip(types, k))} onClear={() => setTypes(new Set())} mono limit={10} />
            <Facet title="Run" options={byRun.map(([k, c]) => ({ key: k, n: c }))} on={runs} onToggle={(k) => setRuns(flip(runs, k))} onClear={() => setRuns(new Set())} mono limit={8} />
          </>
        }
        chart={
          <Card title="Histogram" count={`by ${stepLabel(w.step)}`}>
            <TimeChart title="Agent events" height={150} stepMs={w.step} series={AGENT_CLASSES} points={points} empty="No agent events in this range." />
          </Card>
        }
        list={
          <section className="card ov-card op-list" aria-labelledby="agent-h">
            <div className="ov-card-h">
              <h2 id="agent-h">Events</h2>
              <span className="ov-n num">{num(shown.length)}</span>
              <span className="sp" />
              <span className="op-hint hide-sm"><Kbd>/</Kbd> search <Kbd>Esc</Kbd> close</span>
              <SearchField value={find} onChange={setFind} placeholder="Type or run" label="Filter events" />
              <DensityPick value={density} onChange={setDensity} />
            </div>
            <LogTable
              rows={shown}
              keyOf={(e) => e.id}
              density={density}
              loaded={!!ev.data}
              label="Agent events"
              cols={[
                { h: "Time", cell: (e) => when(e.created_at), className: "muted num" },
                { h: "Event", cell: (e) => e.type, className: (e) => agentTone(e.type) },
                { h: "Run", cell: (e) => e.run ?? "—" },
                { h: "Data", cell: (e) => <span className="ellip op-path">{JSON.stringify(e.data)}</span>, className: "muted" },
              ]}
              detail={(e) => (
                <>
                  <div className="gap2">
                    <span className={`mono ${agentTone(e.type) ?? ""}`}>{e.type}</span>
                    <span className="muted num">{when(e.created_at)} · {ago(e.created_at)}</span>
                    <span className="sp" />
                    {e.run && <Link className="btn btn-sm" href={`/agents/runs/?id=${encodeURIComponent(e.run)}`}>Open run</Link>}
                    {e.run && <Btn small onClick={() => setRuns(new Set([e.run as string]))}>Only this run</Btn>}
                    <Copy text={JSON.stringify(e)} label="the event as JSON" show="JSON" />
                  </div>
                  <pre className="code op-json" tabIndex={0}>{JSON.stringify(e.data, null, 2)}</pre>
                </>
              )}
              empty={<Empty icon="bot" title={events.length ? "Nothing matches" : "No agent events yet"}>{events.length ? "Change the facets, the search or the time range." : undefined}</Empty>}
            />
            <div className="tfoot">
              <span>{num(shown.length)} in range{shown.length > 1000 ? ", the newest 1,000 listed" : ""}</span>
              <span className="sp" />
              <span className="hide-sm">{events.length >= AGENT_MAX ? "The newest 20,000 events" : "Every event in the range"}, refreshed every 5 s</span>
            </div>
          </section>
        }
      />
    </div>
  );
}
