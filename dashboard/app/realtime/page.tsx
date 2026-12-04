"use client";

import "../platform-a.css";
import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { Btn, Cli, Empty, Failed, LoadingRows, Pill, Num, Tabs, useToast, Select } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, SegBar } from "@/components/console";
import { api, Table } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, bytes, num, when } from "@/lib/format";

type Listen = { id: number; event: string; schema: string; table?: string; filter?: string };
type Topic = { name: string; role: string; user: string | null; listens: Listen[] };
type Socket = { id: number; role: string; user: string | null; since: number; topics: Topic[]; sent: number };
type Recent = { at: number; kind: "change" | "broadcast"; table?: string; op?: string; too_big?: boolean; topic?: string; event?: string; bytes?: number };
type Inspect = { sockets: Socket[]; channels: { name: string; sockets: number }[]; tables: string[]; recent: Recent[]; heard: number };

type Tab = "clients" | "channels" | "messages" | "tables";

export default function Realtime() {
  const r = useApi<Inspect>("/realtime/v1/inspect", 3000);
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const [tab, setTab] = useState<Tab>("clients");
  const { admin } = useCan();
  const toast = useToast();
  const [add, setAdd] = useState("");
  const d = r.data;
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
  const disable = async (name: string) => {
    try {
      await api(`/realtime/v1/tables/${encodeURIComponent(name)}`, { method: "DELETE" });
      toast.ok(`${name} no longer sends changes`);
      void r.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const topics = (d?.sockets ?? []).reduce((n, s) => n + s.topics.length, 0);
  const listens = (d?.sockets ?? []).reduce((n, s) => n + s.topics.reduce((m, t) => m + t.listens.length, 0), 0);
  const sent = (d?.sockets ?? []).reduce((n, s) => n + s.sent, 0);
  const count = <T,>(xs: T[], k: (x: T) => string) => {
    const m = new Map<string, number>();
    for (const x of xs) m.set(k(x), (m.get(k(x)) ?? 0) + 1);
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
  };
  const roles = count(d?.sockets ?? [], (s) => s.role);
  const changes = (d?.recent ?? []).filter((m) => m.kind === "change");
  const casts = (d?.recent ?? []).filter((m) => m.kind === "broadcast");
  const byTable = count(changes, (m) => m.table ?? "?");
  const ops = count(changes, (m) => (m.op ?? "?").toUpperCase());
  const busiest = [...(d?.channels ?? [])].sort((a, b) => b.sockets - a.sockets).slice(0, 6);
  const OP_COLOR: Record<string, string> = { INSERT: "var(--chart-2)", UPDATE: "var(--chart-4)", DELETE: "var(--chart-3)" };
  return (
    <Frame section="realtime">
      <ConsoleHead
        title="Realtime"
        facts={
          <>
            <Health ok={r.error ? false : d ? true : null} label="Live" detail={r.error ? "unreachable" : "every 3s"} />
            {d && <Fact label="Clients">{num(d.sockets.length)}</Fact>}
            {d && <Fact label="Channels">{num(d.channels.length)}</Fact>}
            {d && <Fact label="Tables" tone={d.tables.length ? undefined : "warn"}>{num(d.tables.length)}</Fact>}
          </>
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void r.reload()} />
      </ConsoleHead>
      <p className="pa-lede">Who is connected to this server, what they listen to, and the last messages through it: where they went, never what they said. With several servers on one database, each shows its own clients; changes reach every server.</p>
      <Failed error={r.error} what="realtime" />
      <Kpis label="Realtime now">
        <Kpi label="Clients" value={d ? <Num n={d.sockets.length} /> : "—"} sub={d ? (roles.length ? roles.map(([k, n]) => `${num(n)} ${k}`).join(", ") : "none connected") : "…"} />
        <Kpi label="Subscriptions" value={d ? <Num n={topics} /> : "—"} sub={d ? `${num(listens)} change ${listens === 1 ? "listener" : "listeners"}` : "…"} />
        <Kpi label="Tables sending" value={d ? <Num n={d.tables.length} /> : "—"} sub="with Forkbase's trigger" />
        <Kpi label="Changes heard" value={d ? <Num n={d.heard} /> : "—"} sub="since this server started" />
        <Kpi label="Messages sent" value={d ? <Num n={sent} /> : "—"} sub="to clients connected now" />
      </Kpis>
      <div className="ov-grid">
      <section className="card ov-card" aria-label="Realtime detail">
        <div className="ov-card-h">
          <Tabs small label="Realtime" value={tab} onChange={setTab} tabs={[
            { id: "clients", label: "Clients", n: d?.sockets.length },
            { id: "channels", label: "Channels", n: d?.channels.length },
            { id: "messages", label: "Recent messages", n: d?.recent.length },
            { id: "tables", label: "Tables", n: d?.tables.length },
          ]} />
        </div>
        <div className="scroll" tabIndex={0} role="region" aria-label={tab}>
          {tab === "clients" && (
            <>
              <table className="ov-table pa-table">
                <thead><tr><th>Client</th><th>Listens to</th><th className="right">Sent</th><th className="right">Connected</th></tr></thead>
                {!d ? <LoadingRows cols={4} /> : (
                  <tbody>
                    {d.sockets.map((s) => (
                      <tr key={s.id}>
                        <td>
                          <div className="t">{s.user ?? <span className="muted">no user</span>}</div>
                          <div className="sub"><span className="mono">socket {s.id}</span>· <Pill>{s.role}</Pill></div>
                        </td>
                        <td>
                          {s.topics.length ? s.topics.map((t) => (
                            <div key={t.name} className="mono" style={{ fontSize: 13 }}>
                              <b>{t.name.replace(/^realtime:/, "")}</b>{" "}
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
            </>
          )}
          {tab === "channels" && (
            <>
              <table className="ov-table pa-table">
                <thead><tr><th>Channel</th><th className="right">Clients</th></tr></thead>
                {!d ? <LoadingRows cols={2} /> : (
                  <tbody>{d.channels.map((c) => <tr key={c.name}><td><span className="t mono">{c.name}</span></td><td className="right num">{num(c.sockets)}</td></tr>)}</tbody>
                )}
              </table>
              {d && !d.channels.length && <Empty icon="radio" title="No channels open" />}
            </>
          )}
          {tab === "messages" && (
            <>
              <table className="ov-table pa-table">
                <thead><tr><th>When</th><th>Kind</th><th>Where</th><th>What</th></tr></thead>
                {!d ? <LoadingRows cols={4} /> : (
                  <tbody>
                    {d.recent.map((m, i) => (
                      <tr key={i}>
                        <td className="muted num" title={when(m.at)}>{new Date(m.at).toLocaleTimeString("en-US", { hour12: false })}</td>
                        <td>{m.kind === "change" ? <Pill tone="brand">change</Pill> : <Pill>broadcast</Pill>}</td>
                        <td className="mono">{m.kind === "change" ? m.table : m.topic}</td>
                        <td className="mono muted">{m.kind === "change" ? `${m.op}${m.too_big ? " (row too big to send)" : ""}` : `${m.event ?? "message"} · ${bytes(m.bytes ?? 0)}`}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {d && !d.recent.length && <Empty icon="radio" title="Nothing sent yet">Changes to the tables that send them, and broadcasts between clients, show here.</Empty>}
            </>
          )}
          {tab === "tables" && (
            <>
              <table className="ov-table pa-table">
                <thead><tr><th>Table</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                {!d ? <LoadingRows cols={2} /> : (
                  <tbody>
                    {d.tables.map((t) => (
                      <tr key={t}>
                        <td><span className="t mono">{t}</span></td>
                        <td className="right">{admin && <Btn small kind="ghost" onClick={() => void disable(t)}>Stop sending</Btn>}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {d && !d.tables.length && <Empty icon="radio" title="No table sends changes">Add one below, or list it in <code className="inline">realtime.tables</code>.</Empty>}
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
        </div>
      </section>
      <div className="pa-side">
        <Card title="Recent messages" count={d ? num(d.recent.length) : undefined}>
          {d ? (
            <SegBar parts={[
              ...["INSERT", "UPDATE", "DELETE"].map((k) => ({ key: k, label: k[0] + k.slice(1).toLowerCase(), n: ops.find(([o]) => o === k)?.[1] ?? 0, color: OP_COLOR[k] })),
              { key: "bc", label: "Broadcasts", n: casts.length, color: "var(--violet)" },
            ]} />
          ) : <div className="ov-skel" style={{ height: 140 }} />}
        </Card>
        <Card title="Recent changes by table" flush>
          {byTable.length ? <BarList labelWidth="14ch" rows={byTable.slice(0, 6).map(([t, n]) => ({ key: t, label: <span className="mono">{t}</span>, n }))} /> : <p className="pa-empty">{d ? "No changes in the recent messages." : "…"}</p>}
        </Card>
        <Card title="Busiest channels" flush>
          {busiest.length ? <BarList labelWidth="14ch" rows={busiest.map((c) => ({ key: c.name, label: <span className="mono">{c.name.replace(/^realtime:/, "")}</span>, n: c.sockets, color: "var(--chart-2)" }))} /> : <p className="pa-empty">{d ? "No channels open." : "…"}</p>}
        </Card>
      </div>
      </div>
    </Frame>
  );
}
