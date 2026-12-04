"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { LogsMenu } from "@/components/menus";
import { Btn, Copy, Empty, Failed, Kv, LoadingRows, PageHead, SearchField, Sheet, Tabs } from "@/components/ui";
import { TimeChart } from "@/components/chart";
import { AgentEvent, api, AuthEvent, Req } from "@/lib/api";
import { useApi, useQuery, useStored } from "@/lib/hooks";
import { ago, bytes, when } from "@/lib/format";

export default function Logs() {
  const [q] = useQuery();
  const src = q.get("src") || "api";
  return (
    <Frame section="logs" menuTitle="Logs" menu={<LogsMenu />}>
      {src === "auth" ? <AuthLog /> : src === "agents" ? <AgentLog /> : <ApiLog />}
    </Frame>
  );
}

function Live({ on, set }: { on: boolean; set: (v: boolean) => void }) {
  return (
    <Btn onClick={() => set(!on)} aria-pressed={on}>
      <span className={`live ${on ? "" : "off"}`}>{on ? "Live" : "Paused"}</span>
    </Btn>
  );
}

/** The log's time ranges: how far back, and the histogram's bucket. */
const RANGES = [
  { id: "15m", label: "15 min", back: 15 * 60_000, step: 30_000 },
  { id: "1h", label: "1 hour", back: 3600_000, step: 60_000 },
  { id: "24h", label: "24 hours", back: 86400_000, step: 30 * 60_000 },
  { id: "all", label: "All kept", back: Infinity, step: 0 },
] as const;
type RangeId = (typeof RANGES)[number]["id"];

/** Rows within the range, and a histogram of them by `classes` (each row's class index, -1 for none). */
function useHistogram<T>(rows: T[], at: (r: T) => number, range: RangeId, classify: (r: T) => number, nClasses: number, now: number) {
  return useMemo(() => {
    const r = RANGES.find((x) => x.id === range)!;
    const oldest = rows.reduce((m, x) => Math.min(m, at(x)), now);
    const back = r.back === Infinity ? Math.max(60_000, now - oldest) : r.back;
    const step = r.step || Math.max(10_000, Math.ceil(back / 60 / 10_000) * 10_000);
    const n = Math.max(1, Math.ceil(back / step));
    const start = Math.floor(now / step) * step - (n - 1) * step;
    const points = Array.from({ length: n }, (_, i) => ({ at: start + i * step, values: Array<number>(nClasses).fill(0) as (number | null)[] }));
    const inRange = rows.filter((x) => at(x) >= now - back);
    for (const x of inRange) {
      const i = Math.floor((at(x) - start) / step);
      const k = classify(x);
      if (i >= 0 && i < n && k >= 0) points[i].values[k] = (points[i].values[k] ?? 0) + 1;
    }
    return { inRange, points, step };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rows, range, now, nClasses]);
}

/** Now, a tick at a time, so a time range moves with the clock. */
function useNow(every = 10_000) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), every);
    return () => clearInterval(t);
  }, [every]);
  return now;
}

function RangePick({ value, onChange }: { value: RangeId; onChange: (v: RangeId) => void }) {
  return <Tabs small label="Time range" value={value} onChange={onChange} tabs={RANGES.map((r) => ({ id: r.id, label: r.label }))} />;
}

const CLASSES = ["2xx", "3xx", "4xx", "5xx"] as const;
const classOf = (status: number) => Math.min(3, Math.max(0, Math.floor(status / 100) - 2));

function ApiLog() {
  const [rows, setRows] = useState<Req[]>([]);
  const [live, setLive] = useState(true);
  const [find, setFind] = useState("");
  const [range, setRange] = useStored<RangeId>("fb.logs.range", "1h");
  const [statuses, setStatuses] = useState<Set<number>>(new Set());
  const [methods, setMethods] = useState<Set<string>>(new Set());
  const [open, setOpen] = useState<Req | null>(null);
  const [err, setErr] = useState<Error | null>(null);
  const [loaded, setLoaded] = useState(false);
  const last = useRef(0);
  const now = useNow(live ? 2000 : 60_000);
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
  // the search and method facet narrow the histogram too; the status facet only the list, so its counts stay whole
  const searched = useMemo(() => {
    const f = find.trim().toLowerCase();
    return rows.filter((r) => (!methods.size || methods.has(r.method)) && (!f || r.path.toLowerCase().includes(f) || String(r.status) === f));
  }, [rows, find, methods]);
  const h = useHistogram(searched, (r) => r.at, range, (r) => classOf(r.status), 4, now);
  const counts = useMemo(() => {
    const c = [0, 0, 0, 0];
    for (const r of h.inRange) c[classOf(r.status)]++;
    return c;
  }, [h.inRange]);
  const methodsSeen = useMemo(() => [...new Set(rows.map((r) => r.method))].sort(), [rows]);
  const shown = useMemo(() => h.inRange.filter((r) => !statuses.size || statuses.has(classOf(r.status))), [h.inRange, statuses]);
  const slow = useMemo(() => {
    const t = [...h.inRange].map((r) => r.ms).sort((a, b) => a - b);
    return t.length ? t[Math.min(t.length - 1, Math.ceil(t.length * 0.95) - 1)] : null;
  }, [h.inRange]);
  const toggle = <V,>(set: Set<V>, v: V, put: (s: Set<V>) => void) => {
    const n = new Set(set);
    n.has(v) ? n.delete(v) : n.add(v);
    put(n);
  };
  return (
    <>
      <PageHead title="API requests" sub="The last 5,000 requests this server answered. Kept in memory: a restart clears them. Paths only, never query strings.">
        <Live on={live} set={setLive} />
      </PageHead>
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Filter by path or status" label="Filter requests" />
        <RangePick value={range} onChange={setRange} />
        <span className="sp" />
        <Btn kind="ghost" onClick={() => setRows([])}>Clear view</Btn>
      </div>
      <div className="toolbar facets" role="group" aria-label="Facets">
        <span className="label">Status</span>
        {CLASSES.map((c, i) => (
          <button key={c} className="chip" aria-pressed={statuses.has(i)} onClick={() => toggle(statuses, i, setStatuses)}>
            <span className={`status-${i + 2}`}>{c}</span> <span className="num muted">{counts[i].toLocaleString("en-US")}</span>
          </button>
        ))}
        {methodsSeen.length > 1 && (
          <>
            <span className="label" style={{ marginLeft: 8 }}>Method</span>
            {methodsSeen.map((m) => (
              <button key={m} className="chip mono" aria-pressed={methods.has(m)} onClick={() => toggle(methods, m, setMethods)}>
                {m}
              </button>
            ))}
          </>
        )}
        {(statuses.size > 0 || methods.size > 0) && <Btn kind="ghost" small onClick={() => { setStatuses(new Set()); setMethods(new Set()); }}>Clear</Btn>}
        <span className="sp" />
        {slow !== null && <span className="muted num hide-sm">p95 {slow} ms</span>}
      </div>
      <Failed error={err} what="the request log" />
      <div className="panel">
        <TimeChart
          title={`Requests by ${h.step >= 60_000 ? `${h.step / 60_000} min` : `${h.step / 1000} s`}`}
          stepMs={h.step}
          series={[
            { name: "2xx", color: "var(--violet)" },
            { name: "3xx", color: "var(--success)" },
            { name: "4xx", color: "var(--warning)" },
            { name: "5xx", color: "var(--destructive)" },
          ]}
          points={h.points}
          empty={rows.length ? "No requests in this range." : "No requests yet."}
        />
      </div>
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Requests">
          <table className="loglist">
            <thead><tr><th>Time</th><th>Status</th><th>Method</th><th>Path</th><th className="right">Size</th><th className="right">Took</th></tr></thead>
            {!loaded ? (
              <LoadingRows cols={6} />
            ) : (
              <tbody className="rows">
                {shown.slice(0, 1000).map((r) => (
                  <tr key={r.seq} tabIndex={0} aria-selected={open?.seq === r.seq} onClick={() => setOpen(r)} onKeyDown={(k) => k.key === "Enter" && setOpen(r)}>
                    <td className="muted num">{when(r.at)}</td>
                    <td className={`status-${String(r.status)[0]}`}>{r.status}</td>
                    <td>{r.method}</td>
                    <td><span className="ellip" style={{ maxWidth: 520 }}>{r.path}</span></td>
                    <td className="right muted num">{r.bytes == null ? "—" : bytes(r.bytes)}</td>
                    <td className={`right num ${slow !== null && r.ms >= slow && r.ms > 50 ? "status-4" : "muted"}`}>{r.ms} ms</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {loaded && !shown.length && <Empty icon="logs" title={rows.length ? "Nothing matches" : "No requests yet"}>{rows.length ? "Change the filter or the time range." : "Requests to /rest/v1, /auth/v1, /storage/v1 and /agents/v1 show here as they come."}</Empty>}
        </div>
        <div className="tfoot">
          <span>{shown.length.toLocaleString("en-US")} in range{shown.length > 1000 ? ", the newest 1,000 listed" : ""}</span>
          <span className="sp" />
          <span className="hide-sm">{live ? "Live: new requests arrive every 2 s" : "Paused"}</span>
        </div>
      </div>
      <Sheet open={!!open} onClose={() => setOpen(null)} title="Request">
        {open && (
          <>
            <div className="sh-title mono">{open.method} {open.path}</div>
            <Kv
              rows={[
                ["Status", <span key="s" className={`status-${String(open.status)[0]}`}>{open.status}</span>],
                ["When", <span key="w" className="num">{when(open.at)} · {ago(open.at)}</span>],
                ["Took", <span key="t" className="num">{open.ms} ms</span>],
                ["Size", <span key="b" className="num">{open.bytes == null ? "not given (streamed)" : `${bytes(open.bytes)} (${open.bytes.toLocaleString("en-US")} bytes)`}</span>],
                ["User agent", <span key="u" className="mono">{open.ua || "—"}</span>],
                ["Number", <span key="n" className="mono">#{open.seq}</span>],
              ]}
            />
            <div className="gap2">
              <Btn onClick={() => { setFind(open.path); setOpen(null); }}>Only this path</Btn>
              <Copy text={`${open.method} ${open.path}`} label="method and path" />
            </div>
            <p className="muted">The query string and body aren&apos;t kept: they can hold tokens and personal data.</p>
          </>
        )}
      </Sheet>
    </>
  );
}

const FAILED = /fail|denied|locked|refused/;

function AuthLog() {
  const ev = useApi<{ events: AuthEvent[] }>("/auth/v1/admin/events?limit=1000", 5000);
  const [find, setFind] = useState("");
  const [range, setRange] = useStored<RangeId>("fb.logs.range", "1h");
  const [open, setOpen] = useState<AuthEvent | null>(null);
  const now = useNow();
  const found = useMemo(() => (ev.data?.events ?? []).filter((e) => !find || `${e.kind} ${e.email ?? ""} ${e.ip ?? ""}`.toLowerCase().includes(find.toLowerCase())), [ev.data, find]);
  const h = useHistogram(found, (e) => (/^\d+$/.test(String(e.at)) ? Number(e.at) : Date.parse(e.at)), range, (e) => (FAILED.test(e.kind) ? 1 : 0), 2, now);
  const list = h.inRange;
  return (
    <>
      <PageHead title="Auth events" sub="Sign-ups, sign-ins, failures, key rotations. Kept 90 days." />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Filter by kind, email or address" label="Filter events" />
        <RangePick value={range} onChange={setRange} />
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void ev.reload()} />
      </div>
      <Failed error={ev.error} what="auth events" />
      <div className="panel">
        <TimeChart title="Auth events" stepMs={h.step} series={[{ name: "ok", color: "var(--violet)" }, { name: "failed or refused", color: "var(--warning)" }]} points={h.points} />
      </div>
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Auth events">
          <table className="loglist">
            <thead><tr><th>Time</th><th>Event</th><th>User</th><th>Address</th></tr></thead>
            {!ev.data ? (
              <LoadingRows cols={4} />
            ) : (
              <tbody className="rows">
                {list.map((e) => (
                  <tr key={e.id} tabIndex={0} onClick={() => setOpen(e)} onKeyDown={(k) => k.key === "Enter" && setOpen(e)}>
                    <td className="muted num">{when(e.at)}</td>
                    <td className={FAILED.test(e.kind) ? "status-4" : undefined}>{e.kind}</td>
                    <td>{e.email ?? <span className="muted">{e.user_id ?? "—"}</span>}</td>
                    <td className="muted">{e.ip ?? "—"}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {ev.data && !list.length && <Empty icon="lock" title={found.length ? "None in this range" : "No auth events yet"} />}
        </div>
      </div>
      <Sheet open={!!open} onClose={() => setOpen(null)} title={open?.kind ?? "Event"}>
        {open && <pre className="code" tabIndex={0}>{JSON.stringify(open, null, 2)}</pre>}
      </Sheet>
    </>
  );
}

function AgentLog() {
  const { project } = useProject();
  const ev = useApi<{ events: AgentEvent[] }>(project.agents ? "/agents/v1/events?limit=1000" : null, 5000);
  const [find, setFind] = useState("");
  const [range, setRange] = useStored<RangeId>("fb.logs.range", "1h");
  const [open, setOpen] = useState<AgentEvent | null>(null);
  const now = useNow();
  const found = useMemo(() => [...(ev.data?.events ?? [])].reverse().filter((e) => !find || `${e.type} ${e.run ?? ""}`.toLowerCase().includes(find.toLowerCase())), [ev.data, find]);
  const h = useHistogram(found, (e) => e.created_at, range, (e) => (e.type === "run.merged" ? 0 : e.type === "run.held" ? 1 : /reject|conflict|fail/.test(e.type) ? 2 : 3), 4, now);
  const list = h.inRange;
  return (
    <>
      <PageHead title="Agent events" sub="What every run did, as webhooks receive it." />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Filter by type or run" label="Filter events" />
        <RangePick value={range} onChange={setRange} />
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void ev.reload()} />
      </div>
      <Failed error={ev.error} what="agent events" />
      <div className="panel">
        <TimeChart
          title="Agent events"
          stepMs={h.step}
          series={[
            { name: "merged", color: "var(--success)" },
            { name: "held", color: "var(--warning)" },
            { name: "rejected or failed", color: "var(--destructive)" },
            { name: "other", color: "var(--fg-lighter)" },
          ]}
          points={h.points}
        />
      </div>
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Agent events">
          <table className="loglist">
            <thead><tr><th>Time</th><th>Event</th><th>Run</th><th>Data</th></tr></thead>
            {!ev.data ? (
              <LoadingRows cols={4} />
            ) : (
              <tbody className="rows">
                {list.map((e) => (
                  <tr key={e.id} tabIndex={0} onClick={() => setOpen(e)} onKeyDown={(k) => k.key === "Enter" && setOpen(e)}>
                    <td className="muted num">{when(e.created_at)}</td>
                    <td className={e.type === "run.held" ? "status-4" : e.type === "run.merged" ? "status-2" : undefined}>{e.type}</td>
                    <td>{e.run ?? "—"}</td>
                    <td className="muted"><span className="ellip" style={{ maxWidth: 420 }}>{JSON.stringify(e.data)}</span></td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {ev.data && !list.length && <Empty icon="bot" title={found.length ? "None in this range" : "No agent events yet"} />}
        </div>
      </div>
      <Sheet open={!!open} onClose={() => setOpen(null)} title={open?.type ?? "Event"}>
        {open && <pre className="code" tabIndex={0}>{JSON.stringify(open, null, 2)}</pre>}
      </Sheet>
    </>
  );
}
