"use client";

import { Branded } from "@/components/logos";
import "../../agents-core.css";
import { useEffect, useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { Btn, Empty, Failed, LoadingRows, Pill, SearchField, Tabs, useConfirm, useToast } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, KeyList } from "@/components/console";
import { countBy, Find, useSlashFind } from "@/components/agents-core-kit";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Grant = { id: string; client_id: string; client: string; agent: string; scopes: string[]; created_at: number; last_used_at: number | null; member?: string | null; role?: string | null; read_only?: boolean | null };

const DAY = 86_400_000;

/** MCP clients connected through OAuth: as which person (and role) or agent each works, its scopes; disconnect. */
export default function Connections() {
  const list = useApi<{ grants: Grant[] }>("/oauth/grants", 15000);
  const toast = useToast();
  const confirm = useConfirm();
  const [find, setFind] = useState("");
  const [as, setAs] = useState<"all" | "people" | "agents">("all");
  useSlashFind();
  const all = list.data?.grants ?? [];
  const remove = async (g: Grant) => {
    if (!(await confirm({ title: `Disconnect ${g.client}?`, body: "Its tokens stop working now. Runs it started stay as they are.", ok: "Disconnect", danger: true }))) return;
    try {
      await api(`/oauth/grants/${g.id}`, { method: "DELETE" });
      toast.ok("Disconnected");
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const [base, setBase] = useState("");
  useEffect(() => setBase(window.location.origin), []);
  const mcp = `${base}/mcp`;
  const people = all.filter((g) => g.member).length;
  const now = Date.now();
  const used24 = all.filter((g) => g.last_used_at && now - g.last_used_at < DAY).length;
  const never = all.filter((g) => !g.last_used_at).length;
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((g) => as === "all" || (as === "people" ? !!g.member : !g.member))
      .filter((g) => !f || g.client.toLowerCase().includes(f) || g.client_id.includes(f) || (g.member ?? "").toLowerCase().includes(f) || (g.agent ?? "").toLowerCase().includes(f))
      .sort((a, b) => (b.last_used_at ?? 0) - (a.last_used_at ?? 0) || b.created_at - a.created_at);
  }, [all, as, find]);
  const scopes = useMemo(() => countBy(all.flatMap((g) => g.scopes.filter((s) => s !== "member").map((s) => ({ s }))), (x) => x.s), [all]);
  const copy = (text: string, what: string) => {
    void navigator.clipboard?.writeText(text);
    toast.ok(`Copied ${what}`);
  };
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Connected apps"
        facts={
          list.data ? (
            <>
              <Fact label="Apps">{num(all.length)}</Fact>
              <Fact label="As people">{num(people)}</Fact>
              <Fact label="As agents">{num(all.length - people)}</Fact>
              <Fact label="Used in 24h">{num(used24)}</Fact>
            </>
          ) : undefined
        }
      >
        <Btn icon="copy" onClick={() => copy(mcp, "the MCP URL")} disabled={!base}>Copy MCP URL</Btn>
      </ConsoleHead>
      <Failed error={list.error} what="connected apps" />
      <div className="ov-grid">
        <Card
          title="Apps"
          count={list.data ? num(shown.length) : undefined}
          flush
          actions={
            <Find>
              <SearchField value={find} onChange={setFind} placeholder="Search app, person, agent" label="Search connected apps" />
            </Find>
          }
        >
          <div className="ag-tabs">
            <Tabs
              small
              label="Works as"
              value={as}
              onChange={setAs}
              tabs={[
                { id: "all", label: "All", n: list.data ? all.length : null },
                { id: "people", label: "People", n: list.data ? people : null },
                { id: "agents", label: "Agents", n: list.data ? all.length - people : null },
              ]}
            />
          </div>
          <div className="scroll" tabIndex={0} role="region" aria-label="Connected apps">
            <table className="ag-table">
              <thead>
                <tr><th>App</th><th>Works as</th><th>May</th><th className="right">Connected</th><th className="right">Last used</th><th className="right"><span className="sr">Actions</span></th></tr>
              </thead>
              {!list.data ? (
                <LoadingRows cols={6} rows={2} />
              ) : (
                <tbody>
                  {shown.map((g) => (
                    <tr key={g.id}>
                      <td><div className="t"><Branded name={g.client} /></div><div className="sub mono">{g.client_id}</div></td>
                      <td>{g.member ? <span className="gap2"><span>{g.member}</span><Pill>{g.role}{g.read_only ? ", read-only" : ""}</Pill></span> : <span className="mono">{g.agent}</span>}</td>
                      <td><span className="gap2">{g.scopes.filter((s) => s !== "member").map((s) => <Pill key={s}>{s}</Pill>)}</span></td>
                      <td className="right num muted" title={when(g.created_at)}>{ago(g.created_at)}</td>
                      <td className="right num muted" title={g.last_used_at ? when(g.last_used_at) : undefined}>{g.last_used_at ? ago(g.last_used_at) : "never"}</td>
                      <td className="right"><Btn small kind="danger" onClick={() => void remove(g)}>Disconnect</Btn></td>
                    </tr>
                  ))}
                </tbody>
              )}
            </table>
            {list.data && !shown.length && (
              all.length ? (
                <Empty icon="bot" title="No apps match">Change the filter or the search.</Empty>
              ) : (
                <Empty icon="bot" title="No apps connected">
                  Add <code className="inline">{mcp}</code> to an MCP client; it signs in here and works as you, with your role, or as an agent you pick.
                </Empty>
              )
            )}
          </div>
          <div className="tfoot">
            <span>{shown.length} {shown.length === 1 ? "app" : "apps"}, last used first</span>
            <span className="sp" />
            <span className="hide-sm"><kbd>/</kbd> search</span>
          </div>
        </Card>

        <div className="ag-side">
          <Card title="Connect" flush>
            <KeyList
              rows={[
                { k: "MCP URL", v: mcp, action: <Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the MCP URL" disabled={!base} onClick={() => copy(mcp, mcp)} /> },
                { k: "Sign-in", v: "OAuth", plain: true },
              ]}
            />
            <p className="muted ag-note ag-pad-x">Claude, Cursor or your own client. Each works as a person, with their role, or as an agent, through that agent&apos;s runs and merge policy.</p>
          </Card>
          <Card title="Scopes granted" count={list.data ? num(scopes.length) : undefined} flush>
            {list.data ? (
              scopes.length ? (
                <BarList labelWidth="12ch" rows={scopes.map(([s, k]) => ({ key: s, label: <span className="mono">{s}</span>, n: k }))} />
              ) : (
                <p className="muted ag-pad">No apps connected.</p>
              )
            ) : (
              <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
            )}
          </Card>
          {list.data && never > 0 && (
            <Card title="Never used" count={num(never)} flush>
              <ul className="ag-mini">
                {all.filter((g) => !g.last_used_at).slice(0, 5).map((g) => (
                  <li key={g.id}><span className="ellipsis">{g.client}</span><span className="muted num">connected {ago(g.created_at)}</span></li>
                ))}
              </ul>
            </Card>
          )}
        </div>
      </div>
    </Frame>
  );
}
