"use client";

import "../../data.css";
import Link from "next/link";
import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Callout, Failed, LoadingRows, Pill, Secret, Tabs, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health, KeyList } from "@/components/console";
import { useApi, useStored } from "@/lib/hooks";
import { num } from "@/lib/format";

type Conn = {
  mode: "postgres" | "chronos";
  api: string;
  rest: string;
  realtime: string;
  mcp: string;
  database: {
    url: string;
    host: string;
    port: number;
    database: string;
    user: string;
    pooler: boolean;
    pool_size: number;
    sslmode?: string;
    password: string;
    worlds?: string;
  };
};

export default function Connection() {
  const { project } = useProject();
  const { admin } = useCan();
  const toast = useToast();
  const c = useApi<Conn>("/platform/v1/connection");
  const d = c.data?.database;
  const [snip, setSnip] = useStored<"psql" | "env">("fb.conn.snip", "psql");
  const copy = (v: string, what: string) => (
    <Btn
      kind="ghost"
      iconOnly
      small
      icon="copy"
      aria-label={`Copy the ${what}`}
      onClick={() => {
        void navigator.clipboard?.writeText(v);
        toast.ok(`Copied the ${what}`);
      }}
    />
  );
  const secretName = c.data?.mode === "chronos" ? "ENGINE_TOKEN" : "PASSWORD";
  const snippet = !c.data || !d ? "" : snip === "psql" ? `psql "${d.url}"` : [`DATABASE_URL="${d.url}"`, `FORKBASE_URL="${c.data.api}"`, `FORKBASE_ANON_KEY="${project.keys.anon}"`].join("\n");
  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title="Connection"
        facts={
          <>
            <Health ok={project.database.ok} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
            {c.data && <Fact label="Mode">{c.data.mode}</Fact>}
            {d && <Fact label="Pooler">{d.pooler ? "yes" : "no"}</Fact>}
            {d && <Fact label="Own pool">{num(d.pool_size)}</Fact>}
            {d?.sslmode && <Fact label="SSL">{d.sslmode}</Fact>}
          </>
        }
      />
      <Failed error={c.error} what="the connection" />
      {!c.data || !d ? (
        !c.error && <div className="card"><table><LoadingRows cols={2} /></table></div>
      ) : (
        <>
          <div className="ov-grid">
            <Card title="Database" actions={<>{d.pooler && <Pill tone="brand">pooler</Pill>}<Pill>{c.data.mode} mode</Pill></>}>
              <div className="dt-url">
                <code>{d.url}</code>
                {copy(d.url, "connection string")}
              </div>
              <span className="dt-note">Replace <b className="mono">{secretName}</b> with {d.password}. Passwords are never shown here.</span>
              <div className="dt-keys">
                <KeyList
                  rows={[
                    { k: "Host", v: d.host, action: copy(d.host, "host") },
                    { k: "Port", v: String(d.port), action: copy(String(d.port), "port") },
                    { k: "Database", v: d.database, action: copy(d.database, "database name") },
                    { k: "User", v: d.user, action: copy(d.user, "user") },
                    ...(d.sslmode ? [{ k: "SSL", v: `sslmode=${d.sslmode}` }] : []),
                    { k: "Forkbase's pool", v: `${num(d.pool_size)} connections`, plain: true },
                  ]}
                />
              </div>
              {c.data.mode === "chronos" ? (
                <Callout tone="info" title="Agents get their own URL">{d.worlds}. Its rows are a fork of main; a merge policy decides what reaches main.</Callout>
              ) : d.pooler ? (
                <Callout tone="info" title="This URL goes through a pooler">Session features (LISTEN, prepared statements across transactions) may not work through a transaction pooler: realtime needs a direct connection for LISTEN.</Callout>
              ) : null}
            </Card>
            <div className="dt-side">
              <Card title="HTTP" flush>
                <div className="dt-keys">
                  <KeyList
                    rows={[
                      { k: "Project URL", v: c.data.api, action: copy(c.data.api, "project URL") },
                      { k: "REST", v: c.data.rest, action: copy(c.data.rest, "REST URL") },
                      { k: "Realtime", v: c.data.realtime, action: copy(c.data.realtime, "realtime URL") },
                      { k: "MCP", v: c.data.mcp, action: copy(c.data.mcp, "MCP URL") },
                    ]}
                  />
                </div>
              </Card>
              <Card title="Keys" flush actions={<Link className="btn btn-sm" href="/settings/">Settings</Link>}>
                <div className="dt-keys">
                  <KeyList
                    rows={[
                      { k: "Anon key", v: <Secret value={project.keys.anon} label="the anon key" />, plain: true },
                      { k: "Service role", v: admin && project.keys.service_role ? <Secret value={project.keys.service_role} label="the service_role key" /> : <span className="muted">Admins only</span>, plain: true },
                    ]}
                  />
                </div>
              </Card>
            </div>
          </div>
          <Card
            title="Connect"
            className="dt-snip"
            actions={
              <>
                <Tabs small label="Snippet" value={snip} onChange={setSnip} tabs={[{ id: "psql", label: "psql" }, { id: "env", label: ".env" }]} />
                {copy(snippet, snip === "psql" ? "psql command" : ".env lines")}
              </>
            }
          >
            <pre className="code" tabIndex={0}>{snippet}</pre>
            <span className="dt-note">Replace <b className="mono">{secretName}</b> before running it.</span>
          </Card>
        </>
      )}
    </Frame>
  );
}
