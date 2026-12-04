"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Check, Empty, Failed, Kv, LoadingRows, PageHead, Pill, SearchField, Select, Sheet, Tabs, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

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

function Assign({ tools, onDone }: { tools: Tool[]; onDone: () => void }) {
  const agents = useApi<{ agents: { name: string }[] }>("/agents/v1/agents");
  const [agent, setAgent] = useState("");
  const current = useApi<{ tools: string[] }>(agent ? `/gateway/v1/agents/${encodeURIComponent(agent)}/tools` : null);
  const [picked, setPicked] = useState<string[] | null>(null);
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
    <section className="panel" style={{ marginTop: 16 }}>
      <h2>Give tools to an agent</h2>
      <p>An agent sees only its tools (and only those approved and on). Its policy can narrow them further with <code className="inline">[forkbase] tools = [...]</code>.</p>
      <Select label="Agent" value={agent} onChange={(v) => { setAgent(v); setPicked(null); }} options={(agents.data?.agents ?? []).map((a) => ({ value: a.name, label: a.name }))} placeholder="Choose an agent" width={260} />
      {agent && (
        <>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(260px, 1fr))", gap: 6 }}>
            {usable.map((t) => (
              <Check key={t.id} checked={chosen.includes(t.id)} onChange={(on) => setPicked(on ? [...chosen, t.id] : chosen.filter((x) => x !== t.id))}>
                <span className="mono">{t.id}</span> {t.kind === "write" ? <Pill>write</Pill> : null}
              </Check>
            ))}
          </div>
          <div className="foot"><Btn kind="primary" onClick={save} disabled={picked === null}>Save</Btn></div>
        </>
      )}
    </section>
  );
}

export default function ToolsPage() {
  const { project } = useProject();
  const { admin } = useCan();
  const servers = useApi<{ servers: Server[] }>(project.agents ? "/gateway/v1/mcp-servers" : null, 15000);
  const tools = useApi<{ tools: Tool[] }>(project.agents ? "/gateway/v1/tools" : null, 15000);
  const [open, setOpen] = useState<string | null>(null);
  const [tab, setTab] = useState<"all" | "review" | "on">("all");
  const [find, setFind] = useState("");
  const [syncing, setSyncing] = useState<string | null>(null);
  const toast = useToast();
  const all = tools.data?.tools ?? [];
  const review = all.filter((t) => t.state === "new" || t.state === "changed");
  const f = find.trim().toLowerCase();
  const rows = useMemo(
    () =>
      all
        .filter((t) => (tab === "review" ? t.state === "new" || t.state === "changed" : tab === "on" ? t.enabled && t.state === "approved" : true))
        .filter((t) => !f || t.id.toLowerCase().includes(f) || (t.description ?? "").toLowerCase().includes(f)),
    [all, tab, f],
  );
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
  const list = servers.data?.servers ?? [];
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead
        title="Tools"
        sub="Tools of other MCP servers your agents call through Forkbase. Each is pinned when you approve it, so a description changed upstream can't reach an agent unseen. A write tool is called only after the agent's run merges."
      />
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={servers.error} what="MCP servers" />
          <div className="grid2" style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(300px, 1fr))", gap: 12, marginBottom: 16 }}>
            {!servers.data ? null : list.length === 0 ? (
              <div className="card" style={{ gridColumn: "1 / -1" }}>
                <Empty icon="plug" title="No MCP servers">
                  Add a <Link href="/settings/connections/">connection</Link> of kind MCP (its URL and bearer token), then sync it here.
                </Empty>
              </div>
            ) : (
              list.map((s) => (
                <section key={s.connection} className="panel">
                  <div className="gap2">
                    <h2>{s.connection}</h2>
                    {s.status === "failed" ? <Pill tone="bad-p">sync failed</Pill> : s.status ? <Pill tone="ok-p">synced</Pill> : <Pill>not synced</Pill>}
                  </div>
                  <p className="mono" style={{ wordBreak: "break-all" }}>{s.url}</p>
                  {s.error && <p className="bad">{s.error}</p>}
                  <p>
                    {s.tools} tools, {s.on} on{s.new ? `, ${s.new} new` : ""}{s.changed ? `, ${s.changed} changed` : ""}
                    {s.synced_at ? <span className="muted" title={when(s.synced_at)}> · synced {ago(s.synced_at)}</span> : null}
                  </p>
                  {admin && <div className="foot"><Btn small icon="refresh" disabled={syncing === s.connection} onClick={() => sync(s.connection)}>{syncing === s.connection ? "Syncing…" : "Sync now"}</Btn></div>}
                </section>
              ))
            )}
          </div>
          {review.length > 0 && admin && (
            <Callout tone="info" title={`${review.length} ${review.length === 1 ? "tool waits" : "tools wait"} for review`}>
              New tools start off. Open one, check what it does, say whether it reads or writes, and approve it.
            </Callout>
          )}
          <div className="toolbar">
            <Tabs tabs={[{ id: "all", label: "All", n: all.length }, { id: "review", label: "To review", n: review.length }, { id: "on", label: "On" }]} value={tab} onChange={setTab} label="Show" small />
            <SearchField value={find} onChange={setFind} placeholder="Search tools" label="Search tools" />
          </div>
          <Failed error={tools.error} what="tools" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Tools">
              <table>
                <thead><tr><th>Tool</th><th>State</th><th>Kind</th><th>Agents</th><th className="right">On</th></tr></thead>
                {!tools.data ? <LoadingRows cols={5} /> : (
                  <tbody>
                    {rows.map((t) => (
                      <tr key={t.id} className="click" onClick={() => setOpen(t.id)}>
                        <td>
                          <div className="t mono">{t.id}</div>
                          <div className="sub">{(t.description ?? "").slice(0, 140)}</div>
                        </td>
                        <td><Pill tone={STATE[t.state][1]}>{STATE[t.state][0]}</Pill></td>
                        <td>{t.kind}</td>
                        <td className="muted">{t.agents.length ? t.agents.join(", ") : "none"}</td>
                        <td className="right">{t.enabled ? <Pill tone="ok-p">on</Pill> : <span className="muted">off</span>}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {tools.data && !rows.length && <Empty icon="check" title={tab === "review" ? "Nothing to review" : "No tools"}>{tab === "review" ? "Every tool is approved." : "Sync an MCP server to list its tools."}</Empty>}
            </div>
          </div>
          {admin && all.length > 0 && <Assign tools={all} onDone={reload} />}
          <ToolSheet tool={all.find((t) => t.id === open) ?? null} admin={admin} onClose={() => setOpen(null)} onDone={reload} />
        </>
      )}
    </Frame>
  );
}
