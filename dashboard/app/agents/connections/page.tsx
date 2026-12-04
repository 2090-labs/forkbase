"use client";

import { Branded } from "@/components/logos";
import "../../agents-core.css";
import { useEffect, useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { Btn, Copy, Empty, Failed, Kv, Pill, SearchField, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, KeyList } from "@/components/console";
import { countBy, Find, useSlashFind } from "@/components/agents-core-kit";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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
    if (!(await confirm({ title: `Disconnect ${g.client}?`, body: "Its tokens stop working now. Runs it started stay as they are.", ok: "Disconnect", danger: true }))) return false;
    try {
      await api(`/oauth/grants/${g.id}`, { method: "DELETE" });
      toast.ok("Disconnected");
      void list.reload();
      return true;
    } catch (e: any) {
      toast.bad(e.message);
      return false;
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
  const [q, setQ] = useQuery();
  const open = q.get("id");
  const wide = useWide();
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => shown.map((g) => g.id), [shown]), open, go);

  const head = (
    <>
      <ConsoleHead
        title="Connected apps"
        info="MCP clients signed in through OAuth. Each works as a person, with their role, or as an agent, through that agent's runs and merge policy."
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
    </>
  );

  const queue = (
    <Queue
      label="Connected apps"
      head={
        <>
          <div className="rn-tabs">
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
          <QueueTools>
            <span className="apv-find"><Find><SearchField value={find} onChange={setFind} placeholder="Search app, person, agent" label="Search connected apps" /></Find></span>
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void list.reload()} />
          </QueueTools>
        </>
      }
      loading={!list.data && !list.error}
      empty={
        list.data && !shown.length ? (
          all.length ? (
            <Empty icon="bot" title="No apps match">Change the filter or the search.</Empty>
          ) : (
            <Empty icon="bot" title="No apps connected">Add <code className="inline">{mcp}</code> to an MCP client. It signs in here and works as you, with your role, or as an agent you pick.</Empty>
          )
        ) : null
      }
      foot={<><span>{num(shown.length)} {shown.length === 1 ? "app" : "apps"}, last used first</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span></>}
    >
      {shown.map((g) => (
        <Item
          key={g.id}
          on={open === g.id}
          onOpen={() => go(g.id)}
          title={<Branded name={g.client} />}
          meta={
            <>
              {g.member ? <span className="gap2"><span>{g.member}</span><Pill>{g.role}{g.read_only ? ", read-only" : ""}</Pill></span> : <span className="mono">{g.agent}</span>}
              {g.scopes.filter((x) => x !== "member").map((x) => <Pill key={x}>{x}</Pill>)}
            </>
          }
          aside={<span className="num muted" title={g.last_used_at ? when(g.last_used_at) : undefined}>{g.last_used_at ? ago(g.last_used_at) : "never"}</span>}
        />
      ))}
    </Queue>
  );

  const summary = (
    <Summary>
      <Card title="Connect" flush>
        <KeyList
          rows={[
            { k: "MCP URL", v: mcp, action: <Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the MCP URL" disabled={!base} onClick={() => copy(mcp, mcp)} /> },
            { k: "Sign-in", v: "OAuth", plain: true },
          ]}
        />
      </Card>
      <div className="apv-sum-grid">
        <Card title="Scopes granted" count={list.data ? num(scopes.length) : undefined} flush>
          {list.data ? (
            scopes.length ? (
              <BarList labelWidth="12ch" rows={scopes.map(([x, k]) => ({ key: x, label: <span className="mono">{x}</span>, n: k }))} />
            ) : (
              <p className="muted ag-pad">No apps connected.</p>
            )
          ) : (
            <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
          )}
        </Card>
        <Card title="Never used" count={list.data ? num(never) : undefined} flush>
          {list.data && never > 0 ? (
            <ul className="ag-mini">
              {all.filter((g) => !g.last_used_at).slice(0, 5).map((g) => (
                <li key={g.id}><span className="ellipsis">{g.client}</span><span className="muted num">connected {ago(g.created_at)}</span></li>
              ))}
            </ul>
          ) : (
            <p className="muted ag-pad">{list.data ? "Every app has been used." : "…"}</p>
          )}
        </Card>
      </div>
    </Summary>
  );

  const sel = all.find((g) => g.id === open) ?? null;
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title={sel?.client ?? ""}
      head={sel && <Copy text={sel.client_id} label="client id" />}
      foot={sel && <><span className="sp" /><Btn kind="danger" onClick={() => void remove(sel).then((ok) => ok && setQ({ id: null }, false))}>Disconnect</Btn></>}
      {...steps}
    >
      {sel && (
        <Kv
          rows={[
            ["Works as", sel.member ? <span key="m" className="gap2"><span>{sel.member}</span><Pill>{sel.role}{sel.read_only ? ", read-only" : ""}</Pill></span> : <span key="a" className="mono">{sel.agent}</span>],
            ["May", <span key="s" className="gap2">{sel.scopes.filter((x) => x !== "member").map((x) => <Pill key={x}>{x}</Pill>)}</span>],
            ["Connected", <span key="c" title={when(sel.created_at)}>{ago(sel.created_at)}</span>],
            ["Last used", sel.last_used_at ? <span key="l" title={when(sel.last_used_at)}>{ago(sel.last_used_at)}</span> : "never"],
          ]}
        />
      )}
    </Pane>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {sel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
    </Frame>
  );
}
