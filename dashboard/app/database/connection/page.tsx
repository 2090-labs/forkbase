"use client";

import "../../data.css";
import "../../storage-rt.css";
import Link from "next/link";
import { ReactNode, useMemo } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Failed, LoadingRows, Pill, Secret, Tabs, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health, Info, KeyList } from "@/components/console";
import { Brand, Logo } from "@/components/logos";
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

type Format = "uri" | "dsn" | "jdbc";
type Snip = "psql" | "env" | "node" | "python" | "prisma" | "supabase" | "curl";

/** The URL's parts as written: scheme, user, password placeholder, host, port, database and its query parameters. */
function parse(url: string) {
  const m = url.match(/^([a-z][a-z0-9+.-]*):\/\/(?:([^:@/]*)(?::([^@/]*))?@)?(\[[^\]]+\]|[^/?:]*)(?::(\d+))?(?:\/([^?#]*))?(?:\?([^#]*))?/i);
  if (!m) return null;
  const params: [string, string][] = [];
  for (const kv of (m[7] ?? "").split("&").filter(Boolean)) {
    const i = kv.indexOf("=");
    params.push(i < 0 ? [decodeURIComponent(kv), ""] : [decodeURIComponent(kv.slice(0, i)), decodeURIComponent(kv.slice(i + 1))]);
  }
  return { scheme: m[1], user: m[2] ?? "", password: m[3] ?? "", host: m[4] ?? "", port: m[5] ?? "", db: m[6] ?? "", query: m[7] ?? "", params };
}

export default function Connection() {
  const { project } = useProject();
  const { admin } = useCan();
  const toast = useToast();
  const c = useApi<Conn>("/platform/v1/connection");
  const d = c.data?.database;
  const [snip, setSnip] = useStored<Snip>("fb.conn.snip", "psql");
  const [format, setFormat] = useStored<Format>("fb.conn.format", "uri");
  const copyText = (v: string, what: string) => {
    void navigator.clipboard?.writeText(v);
    toast.ok(`Copied the ${what}`);
  };
  const copy = (v: string, what: string) => <Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy the ${what}`} onClick={() => copyText(v, what)} />;
  const secretName = c.data?.mode === "chronos" ? "ENGINE_TOKEN" : "PASSWORD";
  const u = useMemo(() => (d ? parse(d.url) : null), [d]);
  const sslmode = d?.sslmode ?? u?.params.find(([k]) => k === "sslmode")?.[1];

  const formatted = !d || !u ? "" : format === "uri" ? d.url : format === "dsn"
    ? [`host=${d.host}`, `port=${d.port}`, `dbname=${d.database}`, `user=${u.user || d.user}`, `password=${secretName}`, ...u.params.map(([k, v]) => `${k}=${v}`)].join(" ")
    : `jdbc:postgresql://${d.host}:${d.port}/${d.database}?${[`user=${encodeURIComponent(u.user || d.user)}`, `password=${secretName}`, ...u.params.map(([k, v]) => `${k}=${encodeURIComponent(v)}`)].join("&")}`;

  const snips: { id: Snip; label: string; brand?: Brand; file?: string; code: string }[] = !c.data || !d ? [] : [
    { id: "psql", label: "psql", brand: "postgresql", code: `psql "${d.url}"` },
    { id: "env", label: ".env", brand: "dotenv", file: ".env", code: [`DATABASE_URL="${d.url}"`, `FORKBASE_URL="${c.data.api}"`, `FORKBASE_ANON_KEY="${project.keys.anon}"`].join("\n") },
    { id: "node", label: "Node", brand: "javascript", file: "db.mjs", code: `import pg from "pg";\n\nconst pool = new pg.Pool({ connectionString: process.env.DATABASE_URL });\nconst { rows } = await pool.query("select now()");\nconsole.log(rows[0]);` },
    { id: "python", label: "Python", brand: "python", file: "db.py", code: `import os\nimport psycopg\n\nwith psycopg.connect(os.environ["DATABASE_URL"]) as conn:\n    print(conn.execute("select now()").fetchone())` },
    { id: "prisma", label: "Prisma", file: "schema.prisma", code: `datasource db {\n  provider = "postgresql"\n  url      = env("DATABASE_URL")\n}` },
    { id: "supabase", label: "supabase-js", brand: "supabase", file: "client.ts", code: `import { createClient } from "@supabase/supabase-js";\n\nexport const forkbase = createClient(\n  process.env.FORKBASE_URL!,\n  process.env.FORKBASE_ANON_KEY!,\n);` },
    { id: "curl", label: "curl", brand: "curl", code: `curl "${c.data.rest}/<table>?select=*&limit=10" \\\n  -H "apikey: $FORKBASE_ANON_KEY" \\\n  -H "authorization: Bearer $FORKBASE_ANON_KEY"` },
  ];
  const cur = snips.find((s) => s.id === snip) ?? snips[0];
  const needsSecret = !!cur && cur.code.includes(secretName);

  const seg = (cls: string, text: string, title: string): ReactNode => (text ? <span className={`sr-u ${cls}`} title={title}>{text}</span> : null);

  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title="Connection"
        info="Where apps reach the database and this server. Passwords and tokens are never shown here: each value says where to find it."
        facts={
          <>
            <Health ok={project.database.ok} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
            {c.data && <Fact label="Mode">{c.data.mode}</Fact>}
            {d && <Fact label="Pooler" tone={d.pooler ? "warn" : undefined}>{d.pooler ? "yes" : "direct"}</Fact>}
            {d && <Fact label="Own pool">{num(d.pool_size)}</Fact>}
            {sslmode && <Fact label="SSL">{sslmode}</Fact>}
          </>
        }
      >
        {d && <Btn icon="copy" onClick={() => copyText(d.url, "connection string")}>Copy URL</Btn>}
      </ConsoleHead>
      <Failed error={c.error} what="the connection" />
      {!c.data || !d ? (
        !c.error && <div className="card"><table><LoadingRows cols={2} /></table></div>
      ) : (
        <>
          <div className="ov-grid">
            <Card
              title="Connection string"
              info={
                c.data.mode === "chronos" ? (
                  <>Agents get their own URL: {d.worlds}. Its rows are a fork of main; a merge policy decides what reaches main.</>
                ) : d.pooler ? (
                  <>This URL goes through a pooler. Session features (LISTEN, prepared statements across transactions) may not work through a transaction pooler: realtime needs a direct connection for LISTEN.</>
                ) : (
                  <>A direct connection to Postgres, the one Forkbase itself uses.</>
                )
              }
              actions={
                <>
                  {d.pooler ? <Pill tone="warn-p">pooler</Pill> : <Pill>direct</Pill>}
                  <Tabs small label="Format" value={format} onChange={setFormat} tabs={[{ id: "uri", label: "URI" }, { id: "dsn", label: "Key=value" }, { id: "jdbc", label: "JDBC" }]} />
                </>
              }
            >
              <div className="sr-url">
                <code aria-label="Connection string">
                  {format === "uri" && u ? (
                    <>
                      {seg("s", `${u.scheme}://`, "Scheme")}
                      {seg("us", u.user, "User")}
                      {u.password && <>{":"}{seg("pw", u.password, `Password: replace with ${d.password}`)}</>}
                      {(u.user || u.password) && "@"}
                      {seg("h", u.host, "Host")}
                      {u.port && <>{":"}{seg("po", u.port, "Port")}</>}
                      {"/"}
                      {seg("db", u.db, "Database")}
                      {u.query && <>{"?"}{seg("q", u.query, "Parameters")}</>}
                    </>
                  ) : (
                    formatted
                  )}
                </code>
                {copy(formatted, format === "uri" ? "connection string" : format === "dsn" ? "key=value string" : "JDBC URL")}
              </div>
              <div className="sr-parts">
                <KeyList
                  rows={[
                    { k: "Host", v: d.host, action: copy(d.host, "host") },
                    { k: "Port", v: String(d.port), action: copy(String(d.port), "port") },
                    { k: "Database", v: d.database, action: copy(d.database, "database name") },
                    { k: "User", v: d.user, action: copy(u?.user || d.user, "user") },
                    { k: "Password", v: <span><b className="mono">{secretName}</b> <span className="muted">· {d.password}</span></span>, plain: true },
                    ...(u?.params ?? []).map(([k, v]) => ({ k: <span className="mono">{k}</span>, v: v || <span className="muted">set</span>, action: v ? copy(v, k) : undefined })),
                    ...(d.sslmode && !u?.params.some(([k]) => k === "sslmode") ? [{ k: "SSL", v: `sslmode=${d.sslmode}` }] : []),
                    { k: "Forkbase's pool", v: `${num(d.pool_size)} connections`, plain: true },
                  ]}
                />
              </div>
            </Card>
            <div className="dt-side">
              <Card title="HTTP" flush count={4}>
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
          {cur && (
            <Card
              title="Connect from"
              className="dt-snip sr-snip"
              actions={
                <>
                  {cur.file && <span className="mono muted sr-file">{cur.file}</span>}
                  <Btn small icon="copy" onClick={() => copyText(cur.code, `${cur.label} snippet`)}>Copy</Btn>
                </>
              }
              flush
            >
              <div className="sr-snip-tabs">
                <Tabs
                  small
                  label="Client"
                  value={cur.id}
                  onChange={setSnip}
                  tabs={snips.map((s) => ({ id: s.id, label: <span className="branded">{s.brand && <Logo brand={s.brand} size={13} />}<span>{s.label}</span></span> }))}
                />
              </div>
              <pre className="code sr-pre" tabIndex={0}>{cur.code}</pre>
              {needsSecret && (
                <div className="dt-foot">
                  <span>Replace <b className="mono">{secretName}</b> before running it</span>
                  <Info label="Where the secret is">{d.password}</Info>
                </div>
              )}
            </Card>
          )}
        </>
      )}
    </Frame>
  );
}
