"use client";

import { Frame } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { Btn, Empty, Failed, LoadingRows, PageHead, Pill, useConfirm, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago } from "@/lib/format";

type Grant = { id: string; client_id: string; client: string; agent: string; scopes: string[]; created_at: number; last_used_at: number | null; member?: string | null; role?: string | null; read_only?: boolean | null };

/** MCP clients connected through OAuth: as which person (and role) or agent each works, its scopes; disconnect. */
export default function Connections() {
  const list = useApi<{ grants: Grant[] }>("/oauth/grants", 15000);
  const toast = useToast();
  const confirm = useConfirm();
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
  const base = typeof window === "undefined" ? "" : window.location.origin;
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead
        title="Connected apps"
        sub={<>MCP clients (Claude, Cursor, your own) connected at <code className="inline">{base}/mcp</code>. Each works as a person, with their role, or as an agent, through that agent&apos;s runs and merge policy.</>}
      />
      <Failed error={list.error} what="connected apps" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Connected apps">
          <table>
            <thead>
              <tr><th>App</th><th>Works as</th><th>May</th><th>Connected</th><th>Last used</th><th className="right"><span className="sr">Actions</span></th></tr>
            </thead>
            {!list.data ? (
              <LoadingRows cols={6} rows={2} />
            ) : (
              <tbody>
                {all.map((g) => (
                  <tr key={g.id}>
                    <td><div className="t">{g.client}</div><div className="sub mono">{g.client_id}</div></td>
                    <td>{g.member ? <span className="gap2"><span>{g.member}</span><Pill>{g.role}{g.read_only ? ", read-only" : ""}</Pill></span> : <span className="mono">{g.agent}</span>}</td>
                    <td><span className="gap2">{g.scopes.filter((s) => s !== "member").map((s) => <Pill key={s}>{s}</Pill>)}</span></td>
                    <td className="num muted">{ago(g.created_at)}</td>
                    <td className="num muted">{g.last_used_at ? ago(g.last_used_at) : "never"}</td>
                    <td className="right"><Btn small kind="danger" onClick={() => void remove(g)}>Disconnect</Btn></td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
          {list.data && !all.length && (
            <Empty icon="bot" title="No apps connected">
              Add <code className="inline">{base}/mcp</code> to an MCP client; it signs in here and works as you, with your role, or as an agent you pick.
            </Empty>
          )}
        </div>
      </div>
    </Frame>
  );
}
