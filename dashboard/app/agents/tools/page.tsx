"use client";

import "../../agents-platform.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Check, Empty, Failed, Kv, LoadingRows, PageHead, Pill, SearchField, Select, Sheet, Tabs, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Kpi, Kpis, SegBar } from "@/components/console";
import { Bars, CopyBtn, useSlashFocus } from "@/components/agents-platform-kit";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Server = { connection: string; url: string | null; status: string | null; error: string | null; info: any; synced_at: number | null; tools: number; on: number; new: number; changed: number };
type Tool = {
  id: string;
  server: string;
  name: string;
  state: "new" | "approved" | "changed" | "gone";
  kind: "read" | "write";
  enabled: boolean;
  title: string | null;
  description: string | null;
  read_only_hint: boolean | null;
  destructive_hint: boolean | null;
  definition: any;
  approved_definition: any | null;
  approved_by: string | null;
  agents: string[];
  updated_at: number;
};

const STATE: Record<Tool["state"], [string, string]> = {
  new: ["new", "info-p"],
  approved: ["approved", "ok-p"],
  changed: ["changed upstream", "bad-p"],
  gone: ["gone", ""],
};

function ToolSheet({ tool, admin, onClose, onDone }: { tool: Tool | null; admin: boolean; onClose: () => void; onDone: () => void }) {
  const toast = useToast();
  const [kind, setKind] = useState<string>("write");
  const [busy, setBusy] = useState(false);
  const [shownFor, setShownFor] = useState<string | null>(null);
  if (tool && shownFor !== tool.id) {
    setShownFor(tool.id);
    setKind(tool.kind);
  }
  const patch = async (body: object, done: string) => {
    if (!tool) return;
    setBusy(true);
    try {
      await api(`/gateway/v1/tools/${encodeURIComponent(tool.id)}`, { method: "PATCH", body });
      toast.ok(done);
      onDone();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  const t = tool;
  return (
    <Sheet
      open={!!t}
      onClose={onClose}
      title={t ? t.id : ""}
      wide
      foot={
        t && admin ? (
          <>
            {t.state !== "approved" && t.state !== "gone" && (
              <Btn kind="primary" disabled={busy} onClick={() => patch({ approve: true, kind, enabled: true }, `${t.id} approved and on`)}>
                Approve this definition and turn on
              </Btn>
            )}
            {t.state === "approved" && (
              <Btn kind={t.enabled ? "default" : "primary"} disabled={busy} onClick={() => patch({ kind, enabled: !t.enabled }, t.enabled ? "Turned off" : "Turned on")}>
                {t.enabled ? "Turn off" : "Turn on"}
              </Btn>
            )}
            {t.state === "approved" && kind !== t.kind && <Btn disabled={busy} onClick={() => patch({ kind }, "Saved")}>Save kind</Btn>}
          </>
        ) : null
      }
    >
      {t && (
        <div className="stack">
          {t.state === "changed" && (
            <Callout tone="bad" title="Its definition changed upstream">
              Agents can&apos;t call it until you approve the new definition. Compare the two below: a changed description can carry instructions to the agent.
            </Callout>
          )}
          <Kv
            rows={[
              ["Server", <Link key="s" href="/settings/connections/">{t.server}</Link>],
              ["Name upstream", <span key="n" className="mono">{t.name}</span>],
              ["State", <Pill key="st" tone={STATE[t.state][1]}>{STATE[t.state][0]}</Pill>],
              ["Server's hints", <span key="h">{t.read_only_hint ? "read-only" : "may change things"}{t.destructive_hint ? ", destructive" : ""}</span>],
              ["Approved by", t.approved_by ?? "nobody yet"],
              ["Agents", t.agents.length ? t.agents.join(", ") : "none"],
            ]}
          />
          <div>
            <h2 className="sec" style={{ marginBottom: 8 }}>Kind</h2>
            <Select
              label="Kind"
              value={kind}
              onChange={setKind}
              disabled={!admin}
              options={[
                { value: "write", label: "Write: called only after the run merges" },
                { value: "read", label: "Read: called at once" },
              ]}
              width={340}
            />
            <p className="muted" style={{ marginTop: 6 }}>The server&apos;s own hint is only a hint: a tool you mark read runs before anyone reviews the run.</p>
          </div>
          {t.state === "changed" && t.approved_definition && (
            <div>
              <h2 className="sec" style={{ marginBottom: 8 }}>Approved definition</h2>
              <pre className="code" tabIndex={0}>{JSON.stringify(t.approved_definition, null, 2)}</pre>
            </div>
          )}
          <div>
            <h2 className="sec" style={{ marginBottom: 8 }}>{t.state === "changed" ? "Definition upstream now" : "Definition"}</h2>
            <pre className="code" tabIndex={0}>{JSON.stringify(t.definition, null, 2)}</pre>
          </div>
        </div>
      )}
    </Sheet>
  );
}

function Assign({ tools, agent, setAgent, onDone }: { tools: Tool[]; agent: string; setAgent: (a: string) => void; onDone: () => void }) {
  const agents = useApi<{ agents: { name: string }[] }>("/agents/v1/agents");
  const current = useApi<{ tools: string[] }>(agent ? `/gateway/v1/agents/${encodeURIComponent(agent)}/tools` : null);
  const [picked, setPicked] = useState<string[] | null>(null);
  const [shownFor, setShownFor] = useState(agent);
  if (shownFor !== agent) {
    setShownFor(agent);
    setPicked(null);
  }
  const toast = useToast();
  const chosen = picked ?? current.data?.tools ?? [];
  const save = async () => {
    try {
      await api(`/gateway/v1/agents/${encodeURIComponent(agent)}/tools`, { method: "PUT", body: { tools: chosen } });
      toast.ok(`${agent}'s tools saved`);
      setPicked(null);
      void current.reload();
      onDone();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const usable = tools.filter((t) => t.state !== "gone");
  return (
    <Card
      id="ap-assign"
      title="Give tools to an agent"
      count={agent && current.data ? `${num(chosen.length)} of ${num(usable.length)}` : undefined}
      actions={<Select label="Agent" value={agent} onChange={setAgent} options={(agents.data?.agents ?? []).map((a) => ({ value: a.name, label: a.name }))} placeholder="Choose an agent" width={240} />}
    >
      <p className="muted" style={{ margin: 0 }}>An agent sees only its tools (and only those approved and on). Its policy can narrow them further with <code className="inline">[forkbase] tools = [...]</code>.</p>
      {agent && (
        <>
          <div className="ap-grants">
            {usable.map((t) => (
              <Check key={t.id} checked={chosen.includes(t.id)} onChange={(on) => setPicked(on ? [...chosen, t.id] : chosen.filter((x) => x !== t.id))}>
                <span className="mono">{t.id}</span> {t.kind === "write" ? <Pill>write</Pill> : null} {!(t.enabled && t.state === "approved") ? <span className="muted">off</span> : null}
              </Check>
            ))}
          </div>
          <div className="gap2">
            <Btn kind="primary" onClick={save} disabled={picked === null}>Save</Btn>
            {picked !== null && <Btn onClick={() => setPicked(null)}>Reset</Btn>}
          </div>
        </>
      )}
    </Card>
  );
}

const STATE_COLOR: Record<Tool["state"], string> = { approved: "var(--success)", new: "var(--info)", changed: "var(--destructive)", gone: "var(--fg-muted)" };

export default function ToolsPage() {
  const { project } = useProject();
  const { admin } = useCan();
  const servers = useApi<{ servers: Server[] }>(project.agents ? "/gateway/v1/mcp-servers" : null, 15000);
  const tools = useApi<{ tools: Tool[] }>(project.agents ? "/gateway/v1/tools" : null, 15000);
  const agentList = useApi<{ agents: { name: string }[] }>(project.agents ? "/agents/v1/agents" : null);
  const [open, setOpen] = useState<string | null>(null);
  const [tab, setTab] = useState<"all" | "review" | "on" | "off" | "write">("all");
  const [server, setServer] = useState("");
  const [find, setFind] = useState("");
  const [syncing, setSyncing] = useState<string | null>(null);
  const [assignTo, setAssignTo] = useState("");
  useSlashFocus(".ap-find-tools");
  const toast = useToast();
  const all = tools.data?.tools ?? [];
  const review = all.filter((t) => t.state === "new" || t.state === "changed");
  const on = all.filter((t) => t.enabled && t.state === "approved");
  const writes = all.filter((t) => t.kind === "write");
  const f = find.trim().toLowerCase();
  const rows = useMemo(
    () =>
      all
        .filter((t) =>
          tab === "review" ? t.state === "new" || t.state === "changed" : tab === "on" ? t.enabled && t.state === "approved" : tab === "off" ? !(t.enabled && t.state === "approved") : tab === "write" ? t.kind === "write" : true,
        )
        .filter((t) => !server || t.server === server)
        .filter((t) => !f || t.id.toLowerCase().includes(f) || (t.description ?? "").toLowerCase().includes(f) || t.agents.some((a) => a.toLowerCase().includes(f))),
    [all, tab, f, server],
  );
  const grants = useMemo(() => {
    const m = new Map<string, number>();
    for (const a of agentList.data?.agents ?? []) m.set(a.name, 0);
    for (const t of all) for (const a of t.agents) m.set(a, (m.get(a) ?? 0) + 1);
    return [...m.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  }, [all, agentList.data]);
  const withTools = grants.filter(([, n]) => n > 0).length;
  const reload = () => {
    void tools.reload();
    void servers.reload();
  };
  const sync = async (name: string) => {
    setSyncing(name);
    try {
      const r = await api<{ tools: number; new: string[]; changed: string[]; gone: string[] }>(`/gateway/v1/mcp-servers/${encodeURIComponent(name)}/sync`, { method: "POST" });
      toast.ok(`${name}: ${r.tools} tools, ${r.new.length} new, ${r.changed.length} changed, ${r.gone.length} gone`);
      reload();
    } catch (e: any) {
      toast.bad(e.message);
      reload();
    } finally {
      setSyncing(null);
    }
  };
  const syncAll = async () => {
    for (const s of servers.data?.servers ?? []) await sync(s.connection);
  };
  const list = servers.data?.servers ?? [];
  const failedSync = list.filter((s) => s.status === "failed");
  const pickAgent = (a: string) => {
    setAssignTo(a);
    requestAnimationFrame(() => document.getElementById("ap-assign")?.scrollIntoView({ behavior: "smooth", block: "start" }));
  };
  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <PageHead title="Tools" sub="Tools of other MCP servers your agents call through Forkbase." />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Tools"
        facts={
          <>
            {servers.data && <Fact label="MCP servers" tone={failedSync.length ? "bad" : undefined}>{num(list.length)}</Fact>}
            {tools.data && <Fact label="Tools">{num(all.length)}</Fact>}
            {tools.data && <Fact label="On" tone={on.length ? "ok" : undefined}>{num(on.length)}</Fact>}
            {tools.data && review.length > 0 && <Fact label="To review" tone="warn">{num(review.length)}</Fact>}
            <span className="ov-meta">pinned on approval; write tools run after the merge</span>
          </>
        }
      >
        {admin && list.length > 0 && <Btn icon="refresh" disabled={!!syncing} onClick={() => void syncAll()}>{syncing ? `Syncing ${syncing}…` : "Sync all"}</Btn>}
        <Link className="btn" href="/settings/connections/">Connections</Link>
      </ConsoleHead>
      <Failed error={servers.error} what="MCP servers" />
      {review.length > 0 && admin && (
        <Callout tone="info" title={`${review.length} ${review.length === 1 ? "tool waits" : "tools wait"} for review`}>
          New tools start off. Open one, check what it does, say whether it reads or writes, and approve it.
        </Callout>
      )}

      <Kpis label="Tools">
        <Kpi label="Tools" value={tools.data ? num(all.length) : "—"} sub={servers.data ? `from ${num(list.length)} ${list.length === 1 ? "server" : "servers"}` : "…"} />
        <Kpi label="On" tone={tools.data && all.length && !on.length ? "warn" : undefined} value={tools.data ? num(on.length) : "—"} sub={tools.data ? `${num(all.length - on.length)} off` : "…"} />
        <Kpi label="To review" tone={review.length ? "warn" : undefined} value={tools.data ? num(review.length) : "—"} sub={tools.data ? `${num(all.filter((t) => t.state === "changed").length)} changed upstream` : "…"} />
        <Kpi label="Write tools" value={tools.data ? num(writes.length) : "—"} sub="called after the merge" />
        <Kpi label="Agents with tools" value={tools.data && agentList.data ? num(withTools) : "—"} sub={agentList.data ? `of ${num(agentList.data.agents.length)} agents` : "…"} href="/agents/agents/" />
      </Kpis>

      <Card title="MCP servers" count={servers.data ? num(list.length) : undefined} flush>
        {!servers.data ? (
          <table className="ap-table"><LoadingRows cols={6} rows={2} /></table>
        ) : list.length === 0 ? (
          <Empty icon="plug" title="No MCP servers">
            Add a <Link href="/settings/connections/">connection</Link> of kind MCP (its URL and bearer token), then sync it here.
          </Empty>
        ) : (
          <div className="scroll" tabIndex={0} role="region" aria-label="MCP servers">
            <table className="ap-table ap-srv">
              <thead><tr><th>Server</th><th>Status</th><th>URL</th><th className="right">Tools</th><th className="right">On</th><th className="right">Synced</th><th className="right"><span className="sr">Sync</span></th></tr></thead>
              <tbody>
                {list.map((s) => (
                  <tr key={s.connection}>
                    <td>
                      <button type="button" className="ap-sort" onClick={() => setServer(server === s.connection ? "" : s.connection)} aria-pressed={server === s.connection} title="Show only its tools">
                        <span className="t mono">{s.connection}</span>
                      </button>
                      {s.error && <div className="sub bad" title={s.error}>{s.error}</div>}
                    </td>
                    <td>{s.status === "failed" ? <Pill tone="bad-p">sync failed</Pill> : s.status ? <Pill tone="ok-p">synced</Pill> : <Pill>not synced</Pill>}</td>
                    <td>{s.url ? <span className="ap-url"><span className="mono" title={s.url}>{s.url}</span><CopyBtn text={s.url} what={`the URL of ${s.connection}`} /></span> : <span className="muted">—</span>}</td>
                    <td className="right num">
                      {num(s.tools)}
                      {s.new ? <span className="ap-delta" style={{ color: "var(--info)" }}>{s.new} new</span> : null}
                      {s.changed ? <span className="ap-delta up">{s.changed} changed</span> : null}
                    </td>
                    <td className="right num">{num(s.on)}</td>
                    <td className="right muted num" title={s.synced_at ? when(s.synced_at) : undefined}>{s.synced_at ? ago(s.synced_at) : "never"}</td>
                    <td className="right ap-w">{admin && <Btn small icon="refresh" disabled={!!syncing} onClick={() => void sync(s.connection)}>{syncing === s.connection ? "Syncing…" : "Sync now"}</Btn>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>

      <div className="ov-grid">
        <Card title="Tools" count={tools.data ? num(rows.length) : undefined} flush>
          <div className="ap-tools">
            <Tabs
              tabs={[
                { id: "all", label: "All", n: all.length },
                { id: "review", label: "To review", n: review.length },
                { id: "on", label: "On", n: on.length },
                { id: "off", label: "Off", n: all.length - on.length },
                { id: "write", label: "Write", n: writes.length },
              ]}
              value={tab}
              onChange={setTab}
              label="Show"
              small
            />
            <span className="sp" />
            {list.length > 1 && (
              <Select label="Server" value={server} onChange={setServer} width={170} options={[{ value: "", label: "All servers" }, ...list.map((s) => ({ value: s.connection, label: s.connection }))]} />
            )}
            <span className="ap-find-tools"><SearchField value={find} onChange={setFind} placeholder="Search tools and agents  /" label="Search tools" /></span>
          </div>
          <Failed error={tools.error} what="tools" />
          <div className="scroll" tabIndex={0} role="region" aria-label="Tools">
            <table className="ap-table">
              <thead><tr><th>Tool</th><th>State</th><th>Kind</th><th>Agents</th><th className="right">On</th></tr></thead>
              {!tools.data ? (
                <LoadingRows cols={5} />
              ) : (
                <tbody className="rows">
                  {rows.map((t) => (
                    <tr key={t.id} tabIndex={0} onClick={() => setOpen(t.id)} onKeyDown={(e) => e.key === "Enter" && setOpen(t.id)}>
                      <td>
                        <div className="t mono">{t.id}</div>
                        <div className="sub" title={t.description ?? undefined}>{t.title ? `${t.title}. ` : ""}{(t.description ?? "").slice(0, 160)}</div>
                      </td>
                      <td><Pill tone={STATE[t.state][1]}>{STATE[t.state][0]}</Pill></td>
                      <td>{t.kind === "write" ? <Pill tone="warn-p">write</Pill> : <span className="muted">read</span>}{t.destructive_hint ? <span className="muted"> · destructive</span> : null}</td>
                      <td className="muted" title={t.agents.join(", ")}>{t.agents.length ? <><span className="num">{t.agents.length}</span> {t.agents.slice(0, 3).join(", ")}{t.agents.length > 3 ? "…" : ""}</> : "none"}</td>
                      <td className="right">{t.enabled ? <Pill tone="ok-p">on</Pill> : <span className="muted">off</span>}</td>
                    </tr>
                  ))}
                </tbody>
              )}
            </table>
            {tools.data && !rows.length && <Empty icon="check" title={tab === "review" ? "Nothing to review" : "No tools"}>{tab === "review" ? "Every tool is approved." : all.length ? "No tool matches this filter." : "Sync an MCP server to list its tools."}</Empty>}
          </div>
        </Card>

        <div className="ap-stack">
          <Card title="By state" count={tools.data ? num(all.length) : undefined}>
            <SegBar parts={(["approved", "new", "changed", "gone"] as const).map((k) => ({ key: k, label: STATE[k][0][0].toUpperCase() + STATE[k][0].slice(1), n: all.filter((t) => t.state === k).length, color: STATE_COLOR[k] }))} />
          </Card>
          <Card title="Grants by agent" count={agentList.data ? num(grants.length) : undefined} flush>
            <Bars
              labelWidth="13ch"
              empty="No agents yet."
              rows={grants.slice(0, 10).map(([a, n]) => ({ key: a, label: <span className="mono">{a}</span>, n, onClick: admin ? () => pickAgent(a) : undefined }))}
            />
            {grants.length > 10 && <div className="ap-foot"><span>{num(grants.length - 10)} more agents</span></div>}
          </Card>
        </div>
      </div>

      {admin && all.length > 0 && <Assign tools={all} agent={assignTo} setAgent={setAssignTo} onDone={reload} />}
      <ToolSheet tool={all.find((t) => t.id === open) ?? null} admin={admin} onClose={() => setOpen(null)} onDone={reload} />
    </Frame>
  );
}
