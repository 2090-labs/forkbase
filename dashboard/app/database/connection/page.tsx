"use client";

import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Callout, Copy, Failed, Kv, LoadingRows, PageHead, Pill, Secret } from "@/components/ui";
import { useApi } from "@/lib/hooks";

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
  const c = useApi<Conn>("/platform/v1/connection");
  const d = c.data?.database;
  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <PageHead title="Connection" sub="Where apps reach this project: over HTTP, or straight to the database. Passwords are never shown here; it says where they are." />
      <Failed error={c.error} what="the connection" />
      {!c.data || !d ? (
        <div className="card"><table><LoadingRows cols={2} /></table></div>
      ) : (
        <>
          <section className="stack">
            <div className="sec-head"><h2 className="sec">Database</h2><Pill>{c.data.mode} mode</Pill>{d.pooler && <Pill tone="brand">pooler</Pill>}</div>
            <div className="panel">
              <span className="label">Connection string</span>
              <div className="gap2">
                <code className="inline mono" style={{ flex: 1, overflowWrap: "anywhere" }}>{d.url}</code>
                <Copy text={d.url} label="the connection string" />
              </div>
              <small className="muted">Replace <b className="mono">{c.data.mode === "chronos" ? "ENGINE_TOKEN" : "PASSWORD"}</b> with {d.password}.</small>
            </div>
            <Kv
              rows={[
                ["Host", <span key="h" className="mono">{d.host}</span>],
                ["Port", <span key="p" className="mono">{d.port}</span>],
                ["Database", <span key="d" className="mono">{d.database}</span>],
                ["User", <span key="u" className="mono">{d.user}</span>],
                ...(d.sslmode ? [["SSL", <span key="s" className="mono">sslmode={d.sslmode}</span>] as [string, React.ReactNode]] : []),
                ["Forkbase's own pool", <span key="pool" className="num">{d.pool_size} connections</span>],
              ]}
            />
            {c.data.mode === "chronos" ? (
              <Callout tone="info" title="Agents get their own URL">{d.worlds}. Its rows are a fork of main; a merge policy decides what reaches main.</Callout>
            ) : d.pooler ? (
              <Callout tone="info" title="This URL goes through a pooler">Session features (LISTEN, prepared statements across transactions) may not work through a transaction pooler: realtime needs a direct connection for LISTEN.</Callout>
            ) : null}
          </section>
          <section className="stack">
            <h2 className="sec">HTTP</h2>
            <Kv
              rows={[
                ["Project URL", <Copy key="a" text={c.data.api} label="the project URL" show={c.data.api} />],
                ["REST", <Copy key="r" text={c.data.rest} label="the REST URL" show={c.data.rest} />],
                ["Realtime", <Copy key="w" text={c.data.realtime} label="the realtime URL" show={c.data.realtime} />],
                ["MCP", <Copy key="m" text={c.data.mcp} label="the MCP URL" show={c.data.mcp} />],
                ["Anon key", <Secret key="k" value={project.keys.anon} label="the anon key" />],
                ["Service role key", admin && project.keys.service_role ? <Secret key="s" value={project.keys.service_role} label="the service_role key" /> : <span key="s" className="muted">Admins only</span>],
              ]}
            />
          </section>
        </>
      )}
    </Frame>
  );
}
