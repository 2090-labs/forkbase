"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { LogsMenu } from "@/components/menus";
import { Btn, Empty, Failed, LoadingRows, PageHead, SearchField, Sheet } from "@/components/ui";
import { AgentEvent, api, AuthEvent, Req } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { when } from "@/lib/format";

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

function ApiLog() {
  const [rows, setRows] = useState<Req[]>([]);
  const [live, setLive] = useState(true);
  const [find, setFind] = useState("");
  const [only, setOnly] = useState<"all" | "errors">("all");
  const [err, setErr] = useState<Error | null>(null);
  const [loaded, setLoaded] = useState(false);
  const last = useRef(0);
  useEffect(() => {
    let stop = false;
    const tick = async () => {
      try {
        const r = await api<{ requests: Req[] }>(`/platform/v1/logs?after=${last.current}&limit=500`);
        if (stop) return;
        if (r.requests.length) {
          last.current = r.requests[0].seq;
          setRows((x) => [...r.requests, ...x].slice(0, 1000));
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
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return rows.filter((r) => (only === "all" || r.status >= 400) && (!f || r.path.toLowerCase().includes(f) || r.method.toLowerCase() === f || String(r.status) === f));
  }, [rows, find, only]);
  return (
    <>
      <PageHead title="API requests" sub="The last 1,000 requests this server answered, newest first. Kept in memory: a restart clears them. Paths only, never query strings.">
        <Live on={live} set={setLive} />
      </PageHead>
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Filter by path, method or status" label="Filter requests" />
        <button className="chip" onClick={() => setOnly(only === "all" ? "errors" : "all")} aria-pressed={only === "errors"}>
          {only === "errors" ? <b>Errors only</b> : "Errors only"}
        </button>
        <span className="sp" />
        <Btn kind="ghost" onClick={() => setRows([])}>Clear view</Btn>
      </div>
      <Failed error={err} what="the request log" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Requests">
          <table className="loglist">
            <thead><tr><th>Time</th><th>Status</th><th>Method</th><th>Path</th><th className="right">Took</th></tr></thead>
            {!loaded ? (
              <LoadingRows cols={5} />
            ) : (
              <tbody>
                {shown.map((r) => (
                  <tr key={r.seq}>
                    <td className="muted num">{when(r.at)}</td>
                    <td className={`status-${String(r.status)[0]}`}>{r.status}</td>
                    <td>{r.method}</td>
                    <td><span className="ellip" style={{ maxWidth: 520 }}>{r.path}</span></td>
                    <td className="right muted num">{r.ms} ms</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {loaded && !shown.length && <Empty icon="logs" title={rows.length ? "Nothing matches" : "No requests yet"}>{rows.length ? "Change the filter." : "Requests to /rest/v1, /auth/v1, /storage/v1 and /agents/v1 show here as they come."}</Empty>}
        </div>
        <div className="tfoot"><span>{shown.length} shown</span></div>
      </div>
    </>
  );
}

function AuthLog() {
  const ev = useApi<{ events: AuthEvent[] }>("/auth/v1/admin/events?limit=500", 5000);
  const [find, setFind] = useState("");
  const [open, setOpen] = useState<AuthEvent | null>(null);
  const list = (ev.data?.events ?? []).filter((e) => !find || `${e.kind} ${e.email ?? ""} ${e.ip ?? ""}`.toLowerCase().includes(find.toLowerCase()));
  return (
    <>
      <PageHead title="Auth events" sub="Sign-ups, sign-ins, failures, key rotations. Kept 90 days." />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Filter by kind, email or address" label="Filter events" />
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void ev.reload()} />
      </div>
      <Failed error={ev.error} what="auth events" />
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
                    <td className={/fail|denied|locked/.test(e.kind) ? "status-4" : undefined}>{e.kind}</td>
                    <td>{e.email ?? <span className="muted">{e.user_id ?? "—"}</span>}</td>
                    <td className="muted">{e.ip ?? "—"}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {ev.data && !list.length && <Empty icon="lock" title="No auth events yet" />}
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
  const [open, setOpen] = useState<AgentEvent | null>(null);
  const list = [...(ev.data?.events ?? [])].reverse().filter((e) => !find || `${e.type} ${e.run ?? ""}`.toLowerCase().includes(find.toLowerCase()));
  return (
    <>
      <PageHead title="Agent events" sub="What every run did, as webhooks receive it." />
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Filter by type or run" label="Filter events" />
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void ev.reload()} />
      </div>
      <Failed error={ev.error} what="agent events" />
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
          {ev.data && !list.length && <Empty icon="bot" title="No agent events yet" />}
        </div>
      </div>
      <Sheet open={!!open} onClose={() => setOpen(null)} title={open?.type ?? "Event"}>
        {open && <pre className="code" tabIndex={0}>{JSON.stringify(open, null, 2)}</pre>}
      </Sheet>
    </>
  );
}
