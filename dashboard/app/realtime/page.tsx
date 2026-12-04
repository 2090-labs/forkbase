"use client";

import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, PageHead, Pill, Num, Tabs, useToast, Select } from "@/components/ui";
import { api, Table } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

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
  return (
    <Frame section="realtime">
      <PageHead title="Realtime" sub="Who is connected to this server, what they listen to, and the last messages through it: where they went, never what they said. Updates every 3 seconds." />
      <Failed error={r.error} what="realtime" />
      <section className="stats" aria-label="Realtime now">
        <div className="stat"><span className="label">Connected clients</span><span className="v">{d ? <Num n={d.sockets.length} /> : "—"}</span><span className="s">on this server</span></div>
        <div className="stat"><span className="label">Channels</span><span className="v">{d ? <Num n={d.channels.length} /> : "—"}</span><span className="s">{topics} {topics === 1 ? "subscription" : "subscriptions"}</span></div>
        <div className="stat"><span className="label">Tables sending changes</span><span className="v">{d ? <Num n={d.tables.length} /> : "—"}</span><span className="s">with Forkbase&apos;s trigger</span></div>
        <div className="stat"><span className="label">Changes heard</span><span className="v">{d ? <Num n={d.heard} /> : "—"}</span><span className="s">since this server started</span></div>
      </section>
      <Tabs label="Realtime" value={tab} onChange={setTab} tabs={[
        { id: "clients", label: "Clients", n: d?.sockets.length },
        { id: "channels", label: "Channels", n: d?.channels.length },
        { id: "messages", label: "Recent messages", n: d?.recent.length },
        { id: "tables", label: "Tables", n: d?.tables.length },
      ]} />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label={tab}>
          {tab === "clients" && (
            <>
              <table>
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
                        <td className="right num">{s.sent.toLocaleString("en-US")}</td>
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
              <table>
                <thead><tr><th>Channel</th><th className="right">Clients</th></tr></thead>
                {!d ? <LoadingRows cols={2} /> : (
                  <tbody>{d.channels.map((c) => <tr key={c.name}><td className="t mono">{c.name}</td><td className="right num">{c.sockets}</td></tr>)}</tbody>
                )}
              </table>
              {d && !d.channels.length && <Empty icon="radio" title="No channels open" />}
            </>
          )}
          {tab === "messages" && (
            <>
              <table>
                <thead><tr><th>When</th><th>Kind</th><th>Where</th><th>What</th></tr></thead>
                {!d ? <LoadingRows cols={4} /> : (
                  <tbody>
                    {d.recent.map((m, i) => (
                      <tr key={i}>
                        <td className="muted num" title={when(m.at)}>{new Date(m.at).toLocaleTimeString("en-US", { hour12: false })}</td>
                        <td>{m.kind === "change" ? <Pill tone="brand">change</Pill> : <Pill>broadcast</Pill>}</td>
                        <td className="mono">{m.kind === "change" ? m.table : m.topic}</td>
                        <td className="mono muted">{m.kind === "change" ? `${m.op}${m.too_big ? " (row too big to send)" : ""}` : `${m.event ?? "message"} · ${m.bytes} B`}</td>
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
              <table>
                <thead><tr><th>Table</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                {!d ? <LoadingRows cols={2} /> : (
                  <tbody>
                    {d.tables.map((t) => (
                      <tr key={t}>
                        <td className="t mono">{t}</td>
                        <td className="right">{admin && <Btn small kind="ghost" onClick={() => void disable(t)}>Stop sending</Btn>}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {d && !d.tables.length && <Empty icon="radio" title="No table sends changes">Add one below, or list it in <code className="inline">realtime.tables</code>.</Empty>}
              {admin && (
                <form className="toolbar" style={{ padding: "10px 12px", borderTop: "1px solid var(--border-muted)" }} onSubmit={(e) => { e.preventDefault(); if (add) void enable(add); }}>
                  <Select label="Table" value={add} onChange={setAdd} options={candidates.map((c) => ({ value: c, label: c }))} placeholder="Choose a table" mono width={260} />
                  <Btn type="submit" icon="plus" disabled={!add}>Send its changes</Btn>
                  <span className="sp" />
                  <Cli cmd="POST /realtime/v1/tables" />
                </form>
              )}
            </>
          )}
        </div>
      </div>
      <Callout tone="info" title="This server only">With several Forkbase servers on one database, each shows its own clients; changes reach every server.</Callout>
    </Frame>
  );
}
