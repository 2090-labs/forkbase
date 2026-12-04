"use client";

import Link from "next/link";
import "../admin.css";
import { Frame, MenuLink, MenuSec, useProject } from "@/components/shell";
import { Btn, Copy, Empty, Failed, Icon, Pill, Secret, Select, Tabs, Toggle, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, KeyList } from "@/components/console";
import { num } from "@/lib/format";
import { api, apiBase, Column, Table } from "@/lib/api";
import { useApi, useQuery, useStored } from "@/lib/hooks";

type Lang = "js" | "py" | "curl";
type KeyShown = "env" | "anon" | "service";
const LANGS: { id: Lang; label: string }[] = [
  { id: "js", label: "JavaScript" },
  { id: "py", label: "Python" },
  { id: "curl", label: "curl" },
];

/** A plausible value for a column, for the insert and update examples. */
function sample(c: Column): any {
  const t = c.type.toLowerCase();
  if (/^(smallint|integer|bigint|int)/.test(t)) return 1;
  if (/^(numeric|real|double|decimal)/.test(t)) return 9.99;
  if (t === "boolean") return true;
  if (t === "uuid") return "00000000-0000-0000-0000-000000000000";
  if (/^timestamp/.test(t)) return "2026-01-01T00:00:00Z";
  if (t === "date") return "2026-01-01";
  if (/json/.test(t)) return { key: "value" };
  if (t.endsWith("[]")) return [];
  return c.name.includes("email") ? "ada@example.com" : c.name.includes("name") ? "Ada" : "text";
}

/** The columns an insert has to name: required, with no default, not generated. */
const toInsert = (t: Table) => {
  const need = t.columns.filter((c) => !c.nullable && !c.has_default && !(c.pk && /int/.test(c.type)));
  return need.length ? need : t.columns.filter((c) => !c.pk).slice(0, 2);
};
const pyVal = (v: any): string =>
  v === true ? "True" : v === false ? "False" : v === null ? "None" : Array.isArray(v) ? `[${v.map(pyVal).join(", ")}]` : typeof v === "object" ? `{${Object.entries(v).map(([k, x]) => `"${k}": ${pyVal(x)}`).join(", ")}}` : JSON.stringify(v);
const jsObj = (o: Record<string, any>) => `{ ${Object.entries(o).map(([k, v]) => `${/^[A-Za-z_$][\w$]*$/.test(k) ? k : JSON.stringify(k)}: ${JSON.stringify(v)}`).join(", ")} }`;
const pyObj = (o: Record<string, any>) => `{${Object.entries(o).map(([k, v]) => `"${k}": ${pyVal(v)}`).join(", ")}}`;

function useSnippets(lang: Lang, keyShown: KeyShown) {
  const { project } = useProject();
  const url = typeof window === "undefined" ? "" : apiBase();
  const key = keyShown === "anon" ? project.keys.anon : keyShown === "service" ? project.keys.service_role ?? "$FORKBASE_SERVICE_ROLE_KEY" : "$FORKBASE_ANON_KEY";
  const jsKey = keyShown === "env" ? "process.env.FORKBASE_ANON_KEY" : `'${key}'`;
  const pyKey = keyShown === "env" ? 'os.environ["FORKBASE_ANON_KEY"]' : `"${key}"`;
  const h = `-H "apikey: ${key}" \\\n  -H "Authorization: Bearer ${key}"`;
  return { url, key, jsKey, pyKey, h, lang };
}

type Code = { js: string; py: string; curl: string };
type Ep = { id: string; title: string; method?: string; path?: string; body?: React.ReactNode; aside?: React.ReactNode; code: Code | string };

const Method = ({ m }: { m: string }) => <span className={`ad-m ${m.toLowerCase()}`}>{m}</span>;

/** One endpoint: method and path, what it does, the example in the chosen language, and copy buttons. */
function Endpoint({ ep, s }: { ep: Ep; s: S }) {
  const toast = useToast();
  const code = typeof ep.code === "string" ? ep.code : ep.code[s.lang];
  const curl = typeof ep.code === "string" ? null : ep.code.curl;
  return (
    <section className="doc ad-ep" id={`ep-${ep.id}`} aria-labelledby={`ep-${ep.id}-h`}>
      <div>
        {ep.method && ep.path && (
          <div className="ad-ep-h">
            <Method m={ep.method} />
            <span className="mono">{ep.path}</span>
          </div>
        )}
        <h3 id={`ep-${ep.id}-h`}>{ep.title}</h3>
        {ep.body && <p>{ep.body}</p>}
        {ep.aside}
      </div>
      <div className="stack" style={{ gap: 6 }}>
        <pre className="code" tabIndex={0}>{code}</pre>
        <div className="ad-ep-tools">
          {curl && s.lang !== "curl" && !curl.startsWith("#") && (
            <Btn
              kind="ghost"
              small
              icon="term"
              aria-label={`Copy ${ep.title} as curl`}
              onClick={() => {
                void navigator.clipboard?.writeText(curl);
                toast.ok("Copied the curl command");
              }}
            >
              curl
            </Btn>
          )}
          <Copy text={code} label={ep.title} show="Copy" />
        </div>
      </div>
    </section>
  );
}

/** The page's endpoints in a card, with a sticky list of them beside it to jump to. */
function Reference({ eps, s, before, label }: { eps: Ep[]; s: S; before?: React.ReactNode; label: string }) {
  return (
    <div className="ad-api">
      <div className="stack-lg">
        {before}
        <div className="card"><div className="card-body">
          {eps.map((ep) => <Endpoint key={ep.id} ep={ep} s={s} />)}
        </div></div>
      </div>
      <nav className="ad-toc" aria-label={`On this page: ${label}`}>
        <h2>On this page</h2>
        {eps.map((ep) => (
          <a key={ep.id} href={`#ep-${ep.id}`}>
            {ep.method ? <Method m={ep.method} /> : null}
            <span className="ellipsis">{ep.title}</span>
          </a>
        ))}
      </nav>
    </div>
  );
}

export default function ApiDocs() {
  const { project } = useProject();
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const [q, setQ] = useQuery();
  const [lang, setLang] = useStored<Lang>("fb.api.lang", "js");
  const [keyShown, setKeyShown] = useStored<KeyShown>("fb.api.key", "env");
  const list = tables.data?.tables ?? [];
  const page = q.get("t") ? "table" : q.get("p") || "intro";
  const table = list.find((t) => `${t.schema}.${t.name}` === q.get("t"));
  const title = page === "table" ? table?.name ?? "Table" : page === "auth" ? "Authentication" : page === "storage" ? "Storage" : "Getting started";
  const views = list.filter((t) => t.view).length;
  const menu = (
    <>
      <MenuSec label="Guides">
        <MenuLink href="/api/" on={page === "intro"}>Getting started</MenuLink>
        <MenuLink href="/api/?p=auth" on={page === "auth"}>Authentication</MenuLink>
        <MenuLink href="/api/?p=storage" on={page === "storage"}>Storage</MenuLink>
      </MenuSec>
      <MenuSec label={`Tables and views · ${list.length}`}>
        {tables.data && !list.length && <div className="menu-empty">No tables yet.</div>}
        {list.map((t) => {
          const id = `${t.schema}.${t.name}`;
          return (
            <MenuLink key={id} href={`/api/?t=${encodeURIComponent(id)}`} on={q.get("t") === id} mono>
              {t.schema === "public" ? t.name : id}
            </MenuLink>
          );
        })}
      </MenuSec>
    </>
  );
  const s = useSnippets(lang, keyShown);
  return (
    <Frame section="api" menuTitle="API docs" menu={menu}>
      <ConsoleHead
        title={title === "Getting started" ? "API docs" : `${title} · API`}
        facts={
          page === "table" && table ? (
            <>
              <Fact label={table.view ? "View" : "Table"}>{table.schema}.{table.name}</Fact>
              <Fact label="Columns">{num(table.columns.length)}</Fact>
              {table.fks.length > 0 && <Fact label="Foreign keys">{num(table.fks.length)}</Fact>}
              <span className="ov-meta mono">/rest/v1/{table.name}</span>
            </>
          ) : (
            <>
              <Fact label="Clients">supabase-js, supabase-py</Fact>
              {tables.data && <Fact label="Tables">{num(list.length - views)}</Fact>}
              {tables.data && views > 0 && <Fact label="Views">{num(views)}</Fact>}
              {s.url && <span className="ov-meta mono">{s.url}</span>}
            </>
          )
        }
      >
        <Tabs small label="Language" value={lang} onChange={setLang} tabs={LANGS} />
        <Select
          label="Key in the examples"
          value={keyShown}
          onChange={(v) => setKeyShown(v as KeyShown)}
          width={210}
          options={[
            { value: "env", label: "Key from the environment" },
            { value: "anon", label: "Anon key" },
            { value: "service", label: "Service key (servers only)" },
          ]}
        />
      </ConsoleHead>
      <p className="ad-note">
        {page === "table" && table ? (
          <>Served at <code className="inline">/rest/v1/{table.name}</code>{table.schema !== "public" ? <> in the schema <code className="inline">{table.schema}</code></> : null}. Examples use real column names.</>
        ) : (
          "Forkbase speaks the Supabase APIs: these use supabase-js and supabase-py as they are."
        )}
      </p>
      <Failed error={tables.error} what="tables" />
      {page === "intro" && <Intro s={s} />}
      {page === "auth" && <AuthDocs s={s} />}
      {page === "storage" && <StorageDocs s={s} />}
      {page === "table" &&
        (table ? (
          <TableDocs key={`${table.schema}.${table.name}`} table={table} s={s} />
        ) : tables.data ? (
          <div className="card"><Empty icon="table" title="No such table">It may have been renamed or dropped. <button style={{ textDecoration: "underline" }} onClick={() => setQ({ t: null })}>Back to the start</button>.</Empty></div>
        ) : null)}
    </Frame>
  );
}

type S = ReturnType<typeof useSnippets>;

function Bases({ s }: { s: S }) {
  const { project } = useProject();
  const toast = useToast();
  const rows = [
    { k: "REST", p: "/rest/v1" },
    { k: "Auth", p: "/auth/v1" },
    { k: "Storage", p: "/storage/v1" },
    { k: "Realtime", p: "/realtime/v1" },
    { k: "Jobs", p: "/jobs/v1" },
    ...(project.agents ? [{ k: "Agents", p: "/agents/v1" }] : []),
  ];
  return (
    <Card title="Base paths" count={num(rows.length)} flush>
      <ul className="eps">
        {rows.map((r) => (
          <li key={r.k}>
            <span className="muted">{r.k}</span>
            <span className="mono ellipsis">{r.p}</span>
            <Btn
              kind="ghost"
              iconOnly
              small
              icon="copy"
              aria-label={`Copy the ${r.k} URL`}
              onClick={() => {
                void navigator.clipboard?.writeText(s.url + r.p);
                toast.ok(`Copied ${s.url + r.p}`);
              }}
            />
          </li>
        ))}
      </ul>
    </Card>
  );
}

function Intro({ s }: { s: S }) {
  const { project } = useProject();
  const eps: Ep[] = [
    {
      id: "connect",
      title: "Connect",
      method: "GET",
      path: "/rest/v1/",
      body: (
        <>
          Make one client with the project URL and a key. The anon key is safe in browsers and apps: what it reaches is up to your tables&apos; <Link href="/auth/policies/" style={{ textDecoration: "underline" }}>policies</Link>. The service key skips them, so it stays on servers.
        </>
      ),
      code: {
        js: `npm install @supabase/supabase-js\n\nimport { createClient } from '@supabase/supabase-js'\n\nconst forkbase = createClient('${s.url}', ${s.jsKey}, {\n  // emailed links and Google/GitHub sign-in hand back a one-time code\n  auth: { flowType: 'pkce' },\n})`,
        py: `pip install supabase\n\nimport os\nfrom supabase import create_client, ClientOptions\n\nforkbase = create_client(\n    "${s.url}", ${s.pyKey},\n    options=ClientOptions(flow_type="pkce"),\n)`,
        curl: `curl '${s.url}/rest/v1/' \\\n  ${s.h}`,
      },
    },
    {
      id: "errors",
      title: "Errors",
      body: (
        <>
          A refusal comes back with Postgres&apos; error code and a message: <code className="inline">42501</code> means a policy or grant said no, <code className="inline">PGRST301</code> a token that has expired.
        </>
      ),
      code: {
        js: `const { data, error } = await forkbase.from('orders').select()\nif (error) console.error(error.code, error.message)`,
        py: `try:\n    forkbase.table("orders").select("*").execute()\nexcept Exception as e:\n    print(e)`,
        curl: `# a refused request answers 4xx with\n# {"code": "42501", "message": "...", "hint": "..."}`,
      },
    },
  ];
  return (
    <Reference
      label="Getting started"
      s={s}
      eps={eps}
      before={
        <div className="ov-grid">
          <Card title="Keys" className="ad-kl" flush actions={<Link className="btn btn-sm" href="/settings/?tab=signing">Signing keys</Link>}>
            <KeyList
              rows={[
                { k: "Project URL", v: <Secret value={s.url} label="the project URL" />, plain: true },
                { k: "Anon key", v: <Secret value={project.keys.anon} label="the anon key" />, plain: true },
                { k: "Service key", v: project.keys.service_role ? <Secret value={project.keys.service_role} label="the service key" /> : <span className="muted">Admins only.</span>, plain: true },
              ]}
            />
            <div className="ov-card-b"><p className="ad-note">Both keys are JWTs this server signed. The service key is for servers only.</p></div>
          </Card>
          <Bases s={s} />
        </div>
      }
    />
  );
}

function TableDocs({ table, s }: { table: Table; s: S }) {
  const toast = useToast();
  const id = `${table.schema}.${table.name}`;
  const rt = useApi<{ tables: string[] }>("/realtime/v1/tables");
  const live = rt.data?.tables.includes(id) ?? false;
  const pk = table.pk[0] ?? table.columns[0]?.name ?? "id";
  const pkSample = sample(table.columns.find((c) => c.name === pk) ?? table.columns[0]);
  const ins = Object.fromEntries(toInsert(table).map((c) => [c.name, sample(c)]));
  const upd = Object.fromEntries(table.columns.filter((c) => !c.pk).slice(0, 1).map((c) => [c.name, sample(c)]));
  const filterCol = table.columns.find((c) => !c.pk && /text|char/.test(c.type)) ?? table.columns[0];
  const fv = filterCol ? sample(filterCol) : "x";
  const fk = table.fks[0];
  const pub = table.schema === "public";
  const fromJs = `forkbase${pub ? "" : `.schema('${table.schema}')`}.from('${table.name}')`;
  const fromPy = `forkbase${pub ? "" : `.schema("${table.schema}")`}.table("${table.name}")`;
  const rest = `${s.url}/rest/v1/${table.name}`;
  const path = `/rest/v1/${table.name}`;
  const prof = (w: boolean) => (pub ? "" : ` \\\n  -H "${w ? "Content" : "Accept"}-Profile: ${table.schema}"`);
  const cols = table.columns.slice(0, 3).map((c) => c.name).join(", ");
  const setLive = async (on: boolean) => {
    try {
      if (on) await api("/realtime/v1/tables", { method: "POST", body: { table: id } });
      else await api(`/realtime/v1/tables/${encodeURIComponent(id)}`, { method: "DELETE" });
      toast.ok(on ? `${table.name} sends its changes` : `${table.name} stopped sending changes`);
      void rt.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const eps: Ep[] = [
    {
      id: "read",
      title: "Read rows",
      method: "GET",
      path: `${path}?select=*`,
      body: <>Every row the key may see, under the table&apos;s policies. At most 1,000 rows a request: page with <code className="inline">range</code>.</>,
      code: { js: `const { data, error } = await ${fromJs}\n  .select('*')`, py: `rows = ${fromPy}.select("*").execute().data`, curl: `curl '${rest}?select=*' \\\n  ${s.h}${prof(false)}` },
    },
    {
      id: "page",
      title: "Pick columns and page",
      method: "GET",
      path: `${path}?select=…&order=…&limit=25`,
      code: {
        js: `const { data } = await ${fromJs}\n  .select('${cols}')\n  .order('${pk}', { ascending: false })\n  .range(0, 24)`,
        py: `rows = (${fromPy}\n    .select("${cols}")\n    .order("${pk}", desc=True)\n    .range(0, 24)\n    .execute().data)`,
        curl: `curl '${rest}?select=${cols.replace(/ /g, "")}&order=${pk}.desc&limit=25' \\\n  ${s.h}${prof(false)}`,
      },
    },
    ...(filterCol
      ? [
          {
            id: "filter",
            title: "Filter",
            method: "GET",
            path: `${path}?${filterCol.name}=eq.…`,
            body: <>Also <code className="inline">neq gt gte lt lte like ilike in is</code>, and <code className="inline">or</code> for either of several.</>,
            code: {
              js: `const { data } = await ${fromJs}\n  .select('*')\n  .eq('${filterCol.name}', ${JSON.stringify(fv)})`,
              py: `rows = ${fromPy}.select("*").eq("${filterCol.name}", ${pyVal(fv)}).execute().data`,
              curl: `curl '${rest}?${filterCol.name}=eq.${encodeURIComponent(String(fv))}' \\\n  ${s.h}${prof(false)}`,
            },
          },
        ]
      : []),
    ...(fk
      ? [
          {
            id: "embed",
            title: `With the ${fk.table} it points at`,
            method: "GET",
            path: `${path}?select=*,${fk.table}(*)`,
            body: "Foreign keys embed one level deep, either way.",
            code: { js: `const { data } = await ${fromJs}\n  .select('*, ${fk.table}(*)')`, py: `rows = ${fromPy}.select("*, ${fk.table}(*)").execute().data`, curl: `curl '${rest}?select=*,${fk.table}(*)' \\\n  ${s.h}${prof(false)}` },
          },
        ]
      : []),
    ...(!table.view
      ? [
          {
            id: "insert",
            title: "Insert",
            method: "POST",
            path,
            body: <>An array inserts several rows at once. <code className="inline">upsert</code> updates the row a key already names.</>,
            code: {
              js: `const { data, error } = await ${fromJs}\n  .insert(${jsObj(ins)})\n  .select()`,
              py: `row = ${fromPy}.insert(${pyObj(ins)}).execute().data`,
              curl: `curl -X POST '${rest}' \\\n  ${s.h}${prof(true)} \\\n  -H "Content-Type: application/json" \\\n  -H "Prefer: return=representation" \\\n  -d '${JSON.stringify(ins)}'`,
            },
          },
          ...(Object.keys(upd).length
            ? [
                {
                  id: "update",
                  title: "Update",
                  method: "PATCH",
                  path: `${path}?${pk}=eq.…`,
                  body: "Always with a filter: without one, every row the key may change is changed.",
                  code: {
                    js: `const { data, error } = await ${fromJs}\n  .update(${jsObj(upd)})\n  .eq('${pk}', ${JSON.stringify(pkSample)})\n  .select()`,
                    py: `rows = ${fromPy}.update(${pyObj(upd)}).eq("${pk}", ${pyVal(pkSample)}).execute().data`,
                    curl: `curl -X PATCH '${rest}?${pk}=eq.${encodeURIComponent(String(pkSample))}' \\\n  ${s.h}${prof(true)} \\\n  -H "Content-Type: application/json" \\\n  -d '${JSON.stringify(upd)}'`,
                  },
                },
              ]
            : []),
          {
            id: "delete",
            title: "Delete",
            method: "DELETE",
            path: `${path}?${pk}=eq.…`,
            code: {
              js: `const { error } = await ${fromJs}\n  .delete()\n  .eq('${pk}', ${JSON.stringify(pkSample)})`,
              py: `${fromPy}.delete().eq("${pk}", ${pyVal(pkSample)}).execute()`,
              curl: `curl -X DELETE '${rest}?${pk}=eq.${encodeURIComponent(String(pkSample))}' \\\n  ${s.h}${prof(true)}`,
            },
          },
        ]
      : []),
    {
      id: "listen",
      title: "Listen to changes",
      method: "WS",
      path: "/realtime/v1/websocket",
      body: "Inserts, updates and deletes, as they happen, to every key that may read the row.",
      aside: (
        <div style={{ marginTop: 12 }} className="gap2">
          {rt.data ? (
            <Toggle checked={live} onChange={(v) => void setLive(v)}>
              {live ? "This table sends its changes" : "This table doesn't send changes yet"}
            </Toggle>
          ) : (
            <Pill>realtime: {rt.error ? "unknown" : "…"}</Pill>
          )}
        </div>
      ),
      code: {
        js: `forkbase\n  .channel('${table.name}')\n  .on('postgres_changes',\n    { event: '*', schema: '${table.schema}', table: '${table.name}' },\n    (change) => console.log(change))\n  .subscribe()`,
        py: `# realtime needs the async client\nfrom supabase import acreate_client\n\nforkbase = await acreate_client(url, key)\nawait (forkbase.channel("${table.name}")\n  .on_postgres_changes("*", schema="${table.schema}", table="${table.name}",\n                       callback=print)\n  .subscribe())`,
        curl: `# a WebSocket, not curl:\n# ${s.url.replace(/^http/, "ws")}/realtime/v1/websocket?apikey=<key>&vsn=1.0.0`,
      },
    },
  ];
  return (
    <Reference
      label={table.name}
      s={s}
      eps={eps}
      before={
        <Card
          title="Columns"
          count={num(table.columns.length)}
          flush
          actions={
            <>
              {rt.data && <Pill tone={live ? "ok-p" : ""}>{live ? "realtime on" : "realtime off"}</Pill>}
              <Link className="btn btn-sm" href={`/tables/?t=${encodeURIComponent(id)}`}><Icon name="table" />Open in the table editor</Link>
            </>
          }
        >
          <div className="scroll" tabIndex={0} role="region" aria-label={`Columns of ${table.name}`}>
            <table className="ov-table ad-table doc-cols">
              <thead><tr><th>Column</th><th>Type</th><th>Required</th><th>Notes</th></tr></thead>
              <tbody>
                {table.columns.map((c) => {
                  const f = table.fks.find((x) => x.column === c.name);
                  return (
                    <tr key={c.name}>
                      <td className="mono">{c.name}</td>
                      <td className="mono muted">{c.type}</td>
                      <td>{c.nullable || c.has_default ? <span className="muted">no</span> : "yes"}</td>
                      <td className="muted">{[c.pk && "primary key", c.has_default && "has a default", f && `references ${f.table}.${f.ref_column}`].filter(Boolean).join(" · ")}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </Card>
      }
    />
  );
}

function AuthDocs({ s }: { s: S }) {
  const a = `${s.url}/auth/v1`;
  const json = `-H "Content-Type: application/json"`;
  const eps: Ep[] = [
    {
      id: "signup",
      title: "Sign up",
      method: "POST",
      path: "/auth/v1/signup",
      body: <>Turn sign-ups, passwords and verification on or off under <Link href="/auth/settings/" style={{ textDecoration: "underline" }}>Sign-in methods</Link>.</>,
      code: {
        js: `const { data, error } = await forkbase.auth.signUp({\n  email: 'ada@example.com',\n  password: 'a long password',\n})`,
        py: `forkbase.auth.sign_up({"email": "ada@example.com", "password": "a long password"})`,
        curl: `curl -X POST '${a}/signup' \\\n  ${s.h} \\\n  ${json} \\\n  -d '{"email": "ada@example.com", "password": "a long password"}'`,
      },
    },
    {
      id: "password",
      title: "Sign in with a password",
      method: "POST",
      path: "/auth/v1/token?grant_type=password",
      code: {
        js: `const { data, error } = await forkbase.auth.signInWithPassword({\n  email: 'ada@example.com',\n  password: 'a long password',\n})`,
        py: `forkbase.auth.sign_in_with_password({"email": "ada@example.com", "password": "a long password"})`,
        curl: `curl -X POST '${a}/token?grant_type=password' \\\n  ${s.h} \\\n  ${json} \\\n  -d '{"email": "ada@example.com", "password": "a long password"}'`,
      },
    },
    {
      id: "otp",
      title: "Email a sign-in link and code",
      method: "POST",
      path: "/auth/v1/otp",
      body: (
        <>
          The client keeps a PKCE verifier and trades the link&apos;s <code className="inline">?code=</code> for a session. The link may only send people to your site URL or a <Link href="/auth/settings/?tab=urls" style={{ textDecoration: "underline" }}>redirect URL</Link>.
        </>
      ),
      code: {
        js: `await forkbase.auth.signInWithOtp({\n  email: 'ada@example.com',\n  options: { emailRedirectTo: 'https://app.example.com/welcome' },\n})`,
        py: `forkbase.auth.sign_in_with_otp({"email": "ada@example.com"})`,
        curl: `curl -X POST '${a}/otp' \\\n  ${s.h} \\\n  ${json} \\\n  -d '{"email": "ada@example.com",\n       "code_challenge": "<base64url(sha256(verifier))>"}'`,
      },
    },
    {
      id: "oauth",
      title: "Sign in with Google or GitHub",
      method: "GET",
      path: "/auth/v1/authorize?provider=…",
      body: <>Set up the providers&apos; apps under <Link href="/auth/settings/?tab=providers" style={{ textDecoration: "underline" }}>Google and GitHub</Link>.</>,
      code: {
        js: `await forkbase.auth.signInWithOAuth({\n  provider: 'github',\n  options: { redirectTo: 'https://app.example.com/welcome' },\n})`,
        py: `forkbase.auth.sign_in_with_oauth({"provider": "github"})`,
        curl: `# a browser goes to\n${a}/authorize?provider=github&redirect_to=https://app.example.com/welcome`,
      },
    },
    {
      id: "user",
      title: "Who is signed in",
      method: "GET",
      path: "/auth/v1/user",
      code: { js: `const { data: { user } } = await forkbase.auth.getUser()`, py: `user = forkbase.auth.get_user()`, curl: `curl '${a}/user' \\\n  -H "apikey: ${s.key}" \\\n  -H "Authorization: Bearer <access token>"` },
    },
    {
      id: "logout",
      title: "Sign out",
      method: "POST",
      path: "/auth/v1/logout",
      code: { js: `await forkbase.auth.signOut()`, py: `forkbase.auth.sign_out()`, curl: `curl -X POST '${a}/logout' \\\n  -H "apikey: ${s.key}" \\\n  -H "Authorization: Bearer <access token>"` },
    },
  ];
  return <Reference label="Authentication" s={s} eps={eps} />;
}

function StorageDocs({ s }: { s: S }) {
  const buckets = useApi<{ id: string; name: string; public: boolean }[]>("/storage/v1/bucket");
  const b = buckets.data?.[0]?.name ?? "avatars";
  const o = `${s.url}/storage/v1/object`;
  const eps: Ep[] = [
    {
      id: "upload",
      title: "Upload a file",
      method: "POST",
      path: `/storage/v1/object/${b}/…`,
      body: (
        <>
          Who may upload is up to the <Link href="/auth/policies/?t=storage.objects" style={{ textDecoration: "underline" }}>policies on storage.objects</Link>. Buckets are made under <Link href="/storage/" style={{ textDecoration: "underline" }}>Storage</Link>.
        </>
      ),
      code: {
        js: `const { data, error } = await forkbase.storage\n  .from('${b}')\n  .upload('public/ada.png', file)`,
        py: `with open("ada.png", "rb") as f:\n    forkbase.storage.from_("${b}").upload("public/ada.png", f)`,
        curl: `curl -X POST '${o}/${b}/public/ada.png' \\\n  ${s.h} \\\n  -H "Content-Type: image/png" \\\n  --data-binary @ada.png`,
      },
    },
    {
      id: "download",
      title: "Download",
      method: "GET",
      path: `/storage/v1/object/authenticated/${b}/…`,
      code: { js: `const { data } = await forkbase.storage.from('${b}').download('public/ada.png')`, py: `data = forkbase.storage.from_("${b}").download("public/ada.png")`, curl: `curl '${o}/authenticated/${b}/public/ada.png' \\\n  ${s.h} -o ada.png` },
    },
    {
      id: "sign",
      title: "A link to share",
      method: "POST",
      path: `/storage/v1/object/sign/${b}/…`,
      code: {
        js: `// a public bucket\nforkbase.storage.from('${b}').getPublicUrl('public/ada.png')\n\n// a private one: works for an hour\nawait forkbase.storage.from('${b}').createSignedUrl('public/ada.png', 3600)`,
        py: `forkbase.storage.from_("${b}").create_signed_url("public/ada.png", 3600)`,
        curl: `curl -X POST '${s.url}/storage/v1/object/sign/${b}/public/ada.png' \\\n  ${s.h} \\\n  -H "Content-Type: application/json" \\\n  -d '{"expiresIn": 3600}'`,
      },
    },
    {
      id: "list",
      title: "List a folder",
      method: "POST",
      path: `/storage/v1/object/list/${b}`,
      code: {
        js: `const { data } = await forkbase.storage.from('${b}').list('public')`,
        py: `files = forkbase.storage.from_("${b}").list("public")`,
        curl: `curl -X POST '${s.url}/storage/v1/object/list/${b}' \\\n  ${s.h} \\\n  -H "Content-Type: application/json" \\\n  -d '{"prefix": "public"}'`,
      },
    },
  ];
  return (
    <Reference
      label="Storage"
      s={s}
      eps={eps}
      before={
        buckets.data && buckets.data.length > 0 ? (
          <Card title="Buckets" count={num(buckets.data.length)} flush actions={<Link className="btn btn-sm" href="/storage/">Storage</Link>}>
            <KeyList rows={buckets.data.map((x) => ({ k: x.public ? "public" : "private", v: x.name, action: x.name === b ? <Pill>in examples</Pill> : null }))} />
          </Card>
        ) : undefined
      }
    />
  );
}
