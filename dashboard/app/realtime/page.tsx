"use client";

import "../platform-a.css";
import "../storage-rt.css";
import { useEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import { Frame, useCan } from "@/components/shell";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Pill, Num, SearchField, Tabs, Toggle, useToast, Select } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, SegBar, Spark } from "@/components/console";
import { api, objects, pgArray, runSql, Table } from "@/lib/api";
import { useApi, useStored } from "@/lib/hooks";
import { ago, bytes, num, when } from "@/lib/format";

type Listen = { id: number; event: string; schema: string; table?: string; filter?: string };
type Topic = { name: string; role: string; user: string | null; private?: boolean; listens: Listen[] };
type Socket = { id: number; role: string; user: string | null; since: number; topics: Topic[]; sent: number };
type Recent = { at: number; kind: "change" | "broadcast"; table?: string; op?: string; too_big?: boolean; topic?: string; private?: boolean; event?: string; bytes?: number };
type Channel = { name: string; private: boolean; sockets: number; presence: number };
type Inspect = { sockets: Socket[]; channels: Channel[]; tables: string[]; recent: Recent[]; heard: number; private_only: boolean };
type Settings = { private_only: boolean; private_only_source: "file" | "dashboard"; presence_limit: number };
type RtPolicy = { name: string; cmd: string; roles: string[]; using: string | null; check: string | null };

type Tab = "clients" | "channels" | "messages" | "tables" | "policies";
type Live = "1000" | "3000" | "10000" | "off";
type Kind = "all" | "change" | "broadcast";
const OPS = ["INSERT", "UPDATE", "DELETE"] as const;
const OP_COLOR: Record<string, string> = { INSERT: "var(--chart-2)", UPDATE: "var(--chart-4)", DELETE: "var(--chart-3)" };
/** Buckets of the message-rate chart: 30 of 10 seconds. */
const BUCKET = 10_000;
const BUCKETS = 30;

const listensTo = (l: Listen, table: string) => {
  const [s, t] = table.split(".");
  return l.schema === s && (!l.table || l.table === "*" || l.table === t);
};
const topicOf = (n: string) => n.replace(/^realtime:/, "");
const chKey = (name: string, priv?: boolean) => `${priv ? "p" : "o"}:${name}`;

export default function Realtime() {
  const [live, setLive] = useStored<Live>("fb.realtime.live", "3000");
  const r = useApi<Inspect>("/realtime/v1/inspect", live === "off" ? undefined : Number(live));
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const settings = useApi<Settings>("/realtime/v1/settings");
  const [tab, setTab] = useState<Tab>("clients");
  const { admin } = useCan();
  const toast = useToast();
  const [add, setAdd] = useState("");
  const d = r.data;
  // changes heard per second between polls, kept while the page is open (the server counts since it started)
  const prev = useRef<{ heard: number; t: number } | null>(null);
  const [rates, setRates] = useState<number[]>([]);
  // messages new since the last poll, to mark them in the stream
  const seen = useRef(0);
  const [fresh, setFresh] = useState(0);
  useEffect(() => {
    if (!d) return;
    const now = Date.now();
    const p = prev.current;
    if (p && now > p.t && d.heard >= p.heard) setRates((x) => [...x, ((d.heard - p.heard) * 1000) / (now - p.t)].slice(-60));
    prev.current = { heard: d.heard, t: now };
    setFresh(seen.current);
    seen.current = Math.max(seen.current, ...d.recent.map((m) => m.at));
  }, [d]);
  const candidates = (tables.data?.tables ?? []).filter((t) => !t.view).map((t) => `${t.schema}.${t.name}`).filter((n) => !d?.tables.includes(n));
  const enable = async (name: string) => {
    try {
      await api("/realtime/v1/tables", { method: "POST", body: { table: name } });
      toast.ok(`${name} sends changes now`);
      setAdd("");
      void r.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const setPrivateOnly = async (on: boolean | null) => {
    try {
      await api("/realtime/v1/settings", { method: "PATCH", body: { private_only: on } });
      toast.ok(on === null ? "Back to the file's setting" : on ? "Only private channels can be joined now" : "Public channels can be joined again");
      void settings.reload();
      void r.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const disable = async (name: string) => {
    try {
      await api(`/realtime/v1/tables/${encodeURIComponent(name)}`, { method: "DELETE" });
      toast.ok(`${name} no longer sends changes`);
      void r.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const sockets = d?.sockets ?? [];
  const recent = d?.recent ?? [];
  const topics = sockets.reduce((n, s) => n + s.topics.length, 0);
  const allListens = sockets.flatMap((s) => s.topics.flatMap((t) => t.listens));
  const sent = sockets.reduce((n, s) => n + s.sent, 0);
  const count = <T,>(xs: T[], k: (x: T) => string) => {
    const m = new Map<string, number>();
    for (const x of xs) m.set(k(x), (m.get(k(x)) ?? 0) + 1);
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
  };
  const roles = count(sockets, (s) => s.role);
  const changes = recent.filter((m) => m.kind === "change");
  const casts = recent.filter((m) => m.kind === "broadcast");
  const byTable = count(changes, (m) => m.table ?? "?");
  const ops = count(changes, (m) => (m.op ?? "?").toUpperCase());
  const busiest = [...(d?.channels ?? [])].sort((a, b) => b.sockets - a.sockets).slice(0, 6);
  const present = (d?.channels ?? []).reduce((n, c) => n + (c.presence ?? 0), 0);
  const privateCh = (d?.channels ?? []).filter((c) => c.private).length;
  // messages per 10s over the last 5 minutes, from the recent list (the server keeps the last 200)
  const series = useMemo(() => {
    const end = Date.now();
    const out = new Array(BUCKETS).fill(0);
    for (const m of recent) {
      const i = BUCKETS - 1 - Math.floor((end - m.at) / BUCKET);
      if (i >= 0 && i < BUCKETS) out[i]++;
    }
    return out;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [d]);
  const lastMin = recent.filter((m) => Date.now() - m.at < 60_000).length;
  const rateNow = rates.length ? rates[rates.length - 1] : null;
  const ch = useMemo(() => {
    const m = new Map<string, { sockets: number; listens: number; roles: Set<string>; changes: boolean }>();
    for (const s of sockets)
      for (const t of s.topics) {
        const k = chKey(t.name, t.private);
        const x = m.get(k) ?? { sockets: 0, listens: 0, roles: new Set<string>(), changes: false };
        x.sockets++;
        x.listens += t.listens.length;
        x.roles.add(t.role);
        x.changes ||= t.listens.length > 0;
        m.set(k, x);
      }
    return m;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [d]);
  return (
    <Frame section="realtime">
      <ConsoleHead
        title="Realtime"
        info="Who is connected to this server, what they listen to, and the last messages through it: where they went, never what they said. With several servers on one database, each shows its own clients; changes reach every server."
        facts={
          <>
            <Health ok={r.error ? false : d ? (live === "off" ? null : true) : null} label="Live" detail={r.error ? "unreachable" : live === "off" ? "paused" : `every ${Number(live) / 1000}s`} />
            {d && <Fact label="Clients">{num(d.sockets.length)}</Fact>}
            {d && <Fact label="Channels">{num(d.channels.length)}</Fact>}
            {d && <Fact label="Tables" tone={d.tables.length ? undefined : "warn"}>{num(d.tables.length)}</Fact>}
            {d && <Fact label="Public channels">{d.private_only ? "off" : "on"}</Fact>}
          </>
        }
      >
        <Tabs small label="Refresh" value={live} onChange={setLive} tabs={[{ id: "1000", label: "1s" }, { id: "3000", label: "3s" }, { id: "10000", label: "10s" }, { id: "off", label: "Paused" }]} />
        <Btn iconOnly icon="refresh" aria-label="Refresh now" onClick={() => void r.reload()} />
      </ConsoleHead>
      <Failed error={r.error} what="realtime" />
      <Kpis label="Realtime now">
        <Kpi label="Clients" value={d ? <Num n={d.sockets.length} /> : "—"} sub={d ? (roles.length ? roles.map(([k, n]) => `${num(n)} ${k}`).join(", ") : "none connected") : "…"} />
        <Kpi label="Subscriptions" value={d ? <Num n={topics} /> : "—"} sub={d ? `${num(allListens.length)} change ${allListens.length === 1 ? "listener" : "listeners"} · ${num(privateCh)} private` : "…"} />
        <Kpi label="Present" value={d ? <Num n={present} /> : "—"} sub="clients tracked in presence" />
        <Kpi label="Tables sending" value={d ? <Num n={d.tables.length} /> : "—"} sub="with Forkbase's trigger" />
        <Kpi
          label="Changes heard"
          value={d ? <Num n={d.heard} /> : "—"}
          sub={rateNow !== null ? `${rateNow < 10 ? rateNow.toFixed(1) : Math.round(rateNow)}/s now · since start` : "since this server started"}
          spark={rates.length > 1 ? <Spark values={rates} color="var(--chart-2)" /> : undefined}
        />
        <Kpi label="Messages, last minute" value={d ? <Num n={lastMin} /> : "—"} sub={d ? `${num(sent)} sent to clients connected now` : "…"} spark={d ? <Spark values={series} /> : undefined} />
      </Kpis>
      <div className="ov-grid">
        <section className="card ov-card" aria-label="Realtime detail">
          <div className="ov-card-h">
            <Tabs small label="Realtime" value={tab} onChange={setTab} tabs={[
              { id: "clients", label: "Clients", n: d?.sockets.length },
              { id: "channels", label: "Channels", n: d?.channels.length },
              { id: "messages", label: "Messages", n: d?.recent.length },
              { id: "tables", label: "Tables", n: d?.tables.length },
              { id: "policies", label: "Access" },
            ]} />
          </div>
          {tab === "clients" && <Clients d={d} />}
          {tab === "channels" && (
            <div className="scroll" tabIndex={0} role="region" aria-label="Channels">
              <table className="ov-table pa-table">
                <thead><tr><th>Channel</th><th>Kind</th><th>Roles</th><th className="right">Listeners</th><th className="right">Present</th><th className="right">Clients</th></tr></thead>
                {!d ? <LoadingRows cols={6} /> : (
                  <tbody>
                    {[...d.channels].sort((a, b) => b.sockets - a.sockets).map((c) => {
                      const x = ch.get(chKey(c.name, c.private));
                      return (
                        <tr key={chKey(c.name, c.private)}>
                          <td><span className="t mono">{topicOf(c.name)}</span></td>
                          <td>
                            {c.private ? <Pill tone="warn-p">private</Pill> : <Pill>public</Pill>}{" "}
                            {x?.changes ? <Pill tone="brand">changes</Pill> : <Pill>broadcast</Pill>}
                          </td>
                          <td className="muted">{x ? [...x.roles].join(", ") : "—"}</td>
                          <td className="right num">{num(x?.listens ?? 0)}</td>
                          <td className="right num">{num(c.presence ?? 0)}</td>
                          <td className="right num">{num(c.sockets)}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                )}
              </table>
              {d && !d.channels.length && <Empty icon="radio" title="No channels open" />}
            </div>
          )}
          {tab === "policies" && <Access settings={settings.data} admin={admin} onPrivateOnly={(v) => void setPrivateOnly(v)} />}
          {tab === "messages" && <Stream d={d} fresh={fresh} paused={live === "off"} onResume={() => setLive("3000")} onPause={() => setLive("off")} />}
          {tab === "tables" && (
            <>
              <div className="scroll" tabIndex={0} role="region" aria-label="Tables">
                <table className="ov-table pa-table">
                  <thead><tr><th>Table</th><th className="right">Listeners</th><th className="right">Recent changes</th><th className="right">Last change</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                  {!d ? <LoadingRows cols={5} /> : (
                    <tbody>
                      {d.tables.map((t) => {
                        const mine = changes.filter((m) => m.table === t);
                        return (
                          <tr key={t}>
                            <td><span className="t mono">{t}</span></td>
                            <td className="right num">{num(allListens.filter((l) => listensTo(l, t)).length)}</td>
                            <td className="right num">{num(mine.length)}</td>
                            <td className="right muted num" title={mine[0] ? when(mine[0].at) : undefined}>{mine[0] ? ago(mine[0].at) : "—"}</td>
                            <td className="right">{admin && <Btn small kind="ghost" onClick={() => void disable(t)}>Stop sending</Btn>}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  )}
                </table>
                {d && !d.tables.length && <Empty icon="radio" title="No table sends changes">Add one below, or list it in <code className="inline">realtime.tables</code>.</Empty>}
              </div>
              {admin && (
                <form className="toolbar pa-addrow" onSubmit={(e) => { e.preventDefault(); if (add) void enable(add); }}>
                  <Select label="Table" value={add} onChange={setAdd} options={candidates.map((c) => ({ value: c, label: c }))} placeholder="Choose a table" mono width={260} />
                  <Btn type="submit" icon="plus" disabled={!add}>Send its changes</Btn>
                  <span className="sp" />
                  <Cli cmd="POST /realtime/v1/tables" />
                </form>
              )}
            </>
          )}
        </section>
        <div className="pa-side">
          <Card title="Recent messages" count={d ? num(d.recent.length) : undefined} info="The last 200 messages this server heard or sent.">
            {d ? (
              <SegBar parts={[
                ...OPS.map((k) => ({ key: k, label: k[0] + k.slice(1).toLowerCase(), n: ops.find(([o]) => o === k)?.[1] ?? 0, color: OP_COLOR[k] })),
                { key: "bc", label: "Broadcasts", n: casts.length, color: "var(--violet)" },
              ]} />
            ) : <div className="ov-skel" style={{ height: 140 }} />}
          </Card>
          <Card title="Recent changes by table" flush>
            {byTable.length ? <BarList labelWidth="14ch" rows={byTable.slice(0, 6).map(([t, n]) => ({ key: t, label: <span className="mono">{t}</span>, n }))} /> : <p className="pa-empty">{d ? "No changes in the recent messages." : "…"}</p>}
          </Card>
          <Card title="Busiest channels" flush>
            {busiest.length ? <BarList labelWidth="14ch" rows={busiest.map((c) => ({ key: c.name, label: <span className="mono">{topicOf(c.name)}</span>, n: c.sockets, color: "var(--chart-2)" }))} /> : <p className="pa-empty">{d ? "No channels open." : "…"}</p>}
          </Card>
        </div>
      </div>
    </Frame>
  );
}

/** Who may use private channels: the policies on realtime.messages, and whether public channels are allowed. */
function Access({ settings, admin, onPrivateOnly }: { settings: Settings | undefined; admin: boolean; onPrivateOnly: (v: boolean | null) => void }) {
  const [pols, setPols] = useState<RtPolicy[] | null>(null);
  const [error, setError] = useState<Error | null>(null);
  useEffect(() => {
    runSql(
      `select policyname as name, cmd, roles::text as roles, qual, with_check from pg_policies
        where schemaname = 'realtime' and tablename = 'messages' order by policyname`,
    )
      .then(([a]) => setPols(objects(a).map((p) => ({ name: p.name!, cmd: (p.cmd ?? "ALL").toUpperCase(), roles: pgArray(p.roles), using: p.qual, check: p.with_check }))))
      .catch((e) => {
        setError(e);
        setPols([]);
      });
  }, []);
  const edit = "/auth/policies/?t=realtime.messages";
  return (
    <div className="scroll" tabIndex={0} role="region" aria-label="Access">
      <div className="sr-bar">
        {settings ? (
          <Toggle checked={settings.private_only} disabled={!admin} onChange={(v) => onPrivateOnly(v)}>Only private channels</Toggle>
        ) : <span className="muted">…</span>}
        {settings && <span className="muted">{settings.private_only_source === "dashboard" ? "set here" : "from realtime.private_only"}</span>}
        {admin && settings?.private_only_source === "dashboard" && <Btn small kind="ghost" onClick={() => onPrivateOnly(null)}>Use the file&apos;s</Btn>}
        <span className="sp" />
        {admin && <Link className="btn btn-sm" href={`${edit}&new=1`}>New policy</Link>}
        <Link className="btn btn-sm btn-ghost" href={edit}>Open in Policies</Link>
      </div>
      <Failed error={error} what="realtime policies" />
      <table className="ov-table pa-table">
        <thead><tr><th>Policy</th><th>Allows</th><th>Roles</th><th>When</th></tr></thead>
        {!pols ? <LoadingRows cols={4} /> : (
          <tbody>
            {pols.map((p) => (
              <tr key={p.name}>
                <td><span className="t">{p.name}</span></td>
                <td>{p.cmd === "SELECT" ? <Pill>join, receive</Pill> : p.cmd === "INSERT" ? <Pill tone="brand">send, track</Pill> : <Pill>{p.cmd.toLowerCase()}</Pill>}</td>
                <td className="muted">{p.roles.join(", ") || "public"}</td>
                <td className="mono muted">{p.using ?? p.check ?? "true"}</td>
              </tr>
            ))}
          </tbody>
        )}
      </table>
      {pols && !pols.length && !error && (
        <Empty icon="radio" title="No realtime policy">
          Private channels (<code className="inline">config: {"{ private: true }"}</code>) admit only the service key until a policy on <code className="inline">realtime.messages</code> lets people in.
        </Empty>
      )}
      {settings && (
        <Callout tone="info" title="How access is decided">
          Select policies let a person join a private channel and receive its broadcasts and presence; insert policies let them send. <code className="inline">realtime.topic()</code> is the channel&apos;s name; <code className="inline">extension</code> is <code className="inline">broadcast</code> or <code className="inline">presence</code>. Presence holds at most {num(settings.presence_limit)} clients a channel.
        </Callout>
      )}
    </div>
  );
}

function Clients({ d }: { d: Inspect | undefined }) {
  const [find, setFind] = useState("");
  const f = find.trim().toLowerCase();
  const shown = (d?.sockets ?? []).filter(
    (s) => !f || (s.user ?? "").toLowerCase().includes(f) || s.role.includes(f) || String(s.id) === f || s.topics.some((t) => t.name.toLowerCase().includes(f)),
  );
  return (
    <>
      {d && d.sockets.length > 0 && (
        <div className="sr-bar">
          <SearchField value={find} onChange={setFind} placeholder="User, role, channel" label="Find a client" />
          <span className="sp" />
          {f && <span className="muted num">{num(shown.length)} of {num(d.sockets.length)}</span>}
        </div>
      )}
      <div className="scroll" tabIndex={0} role="region" aria-label="Clients">
        <table className="ov-table pa-table">
          <thead><tr><th>Client</th><th>Listens to</th><th className="right">Sent</th><th className="right">Connected</th></tr></thead>
          {!d ? <LoadingRows cols={4} /> : (
            <tbody>
              {shown.map((s) => (
                <tr key={s.id}>
                  <td>
                    <div className="t">{s.user ?? <span className="muted">no user</span>}</div>
                    <div className="sub"><span className="mono">socket {s.id}</span>· <Pill>{s.role}</Pill></div>
                  </td>
                  <td>
                    {s.topics.length ? s.topics.map((t) => (
                      <div key={t.name} className="mono sr-topic">
                        <b>{topicOf(t.name)}</b>{t.private ? " (private)" : ""}{" "}
                        <span className="muted">{t.listens.length ? t.listens.map((l) => `${l.event} ${l.schema}.${l.table ?? "*"}${l.filter ? ` ${l.filter}` : ""}`).join("; ") : "broadcast"}</span>
                      </div>
                    )) : <span className="muted">nothing yet</span>}
                  </td>
                  <td className="right num">{num(s.sent)}</td>
                  <td className="right muted num" title={when(s.since)}>{ago(s.since).replace(" ago", "")}</td>
                </tr>
              ))}
            </tbody>
          )}
        </table>
        {d && !d.sockets.length && <Empty icon="radio" title="No one is connected">Clients connect to <code className="inline">/realtime/v1/websocket</code> with supabase-js&apos;s <code className="inline">channel()</code>.</Empty>}
        {d && d.sockets.length > 0 && !shown.length && <p className="pa-empty">No client matches.</p>}
      </div>
    </>
  );
}

/** The last messages, newest first, filterable; new ones since the last poll are marked. */
function Stream({ d, fresh, paused, onPause, onResume }: { d: Inspect | undefined; fresh: number; paused: boolean; onPause: () => void; onResume: () => void }) {
  const [kind, setKind] = useState<Kind>("all");
  const [ops, setOps] = useState<Set<string>>(new Set(OPS));
  const [find, setFind] = useState("");
  const recent = d?.recent ?? [];
  const f = find.trim().toLowerCase();
  const shown = recent.filter(
    (m) =>
      (kind === "all" || m.kind === kind) &&
      (m.kind !== "change" || ops.has((m.op ?? "").toUpperCase())) &&
      (!f || (m.kind === "change" ? m.table ?? "" : `${m.topic ?? ""} ${m.event ?? ""}`).toLowerCase().includes(f)),
  );
  const nCh = recent.filter((m) => m.kind === "change").length;
  const toggle = (o: string) => setOps((s) => {
    const n = new Set(s);
    if (n.has(o)) n.delete(o);
    else n.add(o);
    return n;
  });
  return (
    <>
      <div className="sr-bar">
        <Tabs small label="Kind" value={kind} onChange={setKind} tabs={[{ id: "all", label: "All", n: recent.length }, { id: "change", label: "Changes", n: nCh }, { id: "broadcast", label: "Broadcasts", n: recent.length - nCh }]} />
        {kind !== "broadcast" && (
          <span className="sr-chips" role="group" aria-label="Operations">
            {OPS.map((o) => (
              <button key={o} type="button" className={`sr-chip mono${ops.has(o) ? " on" : ""}`} aria-pressed={ops.has(o)} onClick={() => toggle(o)}>
                <i style={{ background: OP_COLOR[o] }} />{o}
              </button>
            ))}
          </span>
        )}
        <span className="sp" />
        <SearchField value={find} onChange={setFind} placeholder="Table, channel, event" label="Filter messages" />
        {paused ? <Btn small icon="play" onClick={onResume}>Resume</Btn> : <Btn small onClick={onPause}>Pause</Btn>}
      </div>
      <div className="scroll sr-stream" tabIndex={0} role="region" aria-label="Messages" aria-live={paused ? "off" : "polite"}>
        <table className="ov-table pa-table">
          <thead><tr><th>When</th><th>Kind</th><th>Where</th><th>What</th></tr></thead>
          {!d ? <LoadingRows cols={4} /> : (
            <tbody>
              {shown.map((m, i) => (
                <tr key={`${m.at}-${i}`} className={fresh && m.at > fresh ? "sr-new" : undefined}>
                  <td className="muted num mono" title={when(m.at)}>{new Date(m.at).toLocaleTimeString("en-US", { hour12: false })}.{String(m.at % 1000).padStart(3, "0")}</td>
                  <td>{m.kind === "change" ? <Pill tone="brand">change</Pill> : <Pill>broadcast</Pill>}</td>
                  <td className="mono">{m.kind === "change" ? m.table : topicOf(m.topic ?? "")}</td>
                  <td className="mono muted">
                    {m.kind === "change" ? (
                      <span className="sr-op"><i style={{ background: OP_COLOR[(m.op ?? "").toUpperCase()] ?? "var(--fg-muted)" }} />{m.op}{m.too_big ? " (row too big to send)" : ""}</span>
                    ) : (
                      `${m.event ?? "message"} · ${bytes(m.bytes ?? 0)}`
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          )}
        </table>
        {d && !recent.length && <Empty icon="radio" title="Nothing sent yet">Changes to the tables that send them, and broadcasts between clients, show here.</Empty>}
        {d && recent.length > 0 && !shown.length && <p className="pa-empty">No message matches.</p>}
      </div>
      {d && (
        <div className="tfoot">
          <span className="num">{num(shown.length)} of the last {num(recent.length)}</span>
          <span className="sp" />
          <span className="muted">{paused ? "Paused" : "Live"}</span>
        </div>
      )}
    </>
  );
}
