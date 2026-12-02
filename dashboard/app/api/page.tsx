"use client";

import Link from "next/link";
import { useEffect } from "react";
import { Frame, MenuLink, MenuSec, useProject } from "@/components/shell";
import { Copy, Empty, Failed, Icon, PageHead, Pill, Secret, Select, Tabs, Toggle, useToast } from "@/components/ui";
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

function Doc({ title, children, code }: { title: string; children?: React.ReactNode; code: string }) {
  return (
    <div className="doc">
      <div>
        <h3>{title}</h3>
        {children && <p>{children}</p>}
      </div>
      <div className="stack" style={{ gap: 6 }}>
        <pre className="code" tabIndex={0}>{code}</pre>
        <div style={{ alignSelf: "flex-end" }}><Copy text={code} label={`Copy: ${title}`} /></div>
      </div>
    </div>
  );
}

export default function ApiDocs() {
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const [q, setQ] = useQuery();
  const [lang, setLang] = useStored<Lang>("fb.api.lang", "js");
  const [keyShown, setKeyShown] = useStored<KeyShown>("fb.api.key", "env");
  const list = tables.data?.tables ?? [];
  const page = q.get("t") ? "table" : q.get("p") || "intro";
  const table = list.find((t) => `${t.schema}.${t.name}` === q.get("t"));
  const title = page === "table" ? table?.name ?? "Table" : page === "auth" ? "Authentication" : page === "storage" ? "Storage" : "Getting started";
  useEffect(() => {
    document.title = `${title} · API docs · Forkbase`;
  }, [title]);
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
      <PageHead title={title} sub={page === "table" ? <>Served at <code className="inline">/rest/v1/{table?.name}</code>{table?.schema !== "public" && table ? <> in the schema <code className="inline">{table.schema}</code></> : null}.</> : "Forkbase speaks the Supabase APIs: these use supabase-js and supabase-py as they are."}>
        <div style={{ width: 200 }}>
          <Select
            label="Key in the examples"
            value={keyShown}
            onChange={(v) => setKeyShown(v as KeyShown)}
            options={[
              { value: "env", label: "Key from the environment" },
              { value: "anon", label: "Anon key" },
              { value: "service", label: "Service key (servers only)" },
            ]}
          />
        </div>
      </PageHead>
      <div className="gap2" style={{ marginBottom: 8 }}>
        <Tabs label="Language" value={lang} onChange={setLang} tabs={LANGS} />
      </div>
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

function Intro({ s }: { s: S }) {
  const { project } = useProject();
  const client =
    s.lang === "js"
      ? `npm install @supabase/supabase-js\n\nimport { createClient } from '@supabase/supabase-js'\n\nconst forkbase = createClient('${s.url}', ${s.jsKey}, {\n  // emailed links and Google/GitHub sign-in hand back a one-time code\n  auth: { flowType: 'pkce' },\n})`
      : s.lang === "py"
        ? `pip install supabase\n\nimport os\nfrom supabase import create_client, ClientOptions\n\nforkbase = create_client(\n    "${s.url}", ${s.pyKey},\n    options=ClientOptions(flow_type="pkce"),\n)`
        : `curl '${s.url}/rest/v1/' \\\n  ${s.h}`;
  return (
    <div className="card"><div className="card-body">
      <Doc title="Connect" code={client}>
        Make one client with the project URL and a key. The anon key is safe in browsers and apps: what it reaches is up to your tables&apos; <Link href="/auth/policies/" style={{ textDecoration: "underline" }}>policies</Link>. The service key skips them, so it stays on servers.
      </Doc>
      <div className="doc">
        <div>
          <h3>Keys</h3>
          <p>Both are JWTs this server signed. Rotate them under <Link href="/settings/?tab=signing" style={{ textDecoration: "underline" }}>Signing keys</Link>.</p>
        </div>
        <div className="stack">
          <span className="label">Project URL</span>
          <Secret value={s.url} label="the project URL" />
          <span className="label">Anon key</span>
          <Secret value={project.keys.anon} label="the anon key" />
          <span className="label">Service key · servers only</span>
          {project.keys.service_role ? <Secret value={project.keys.service_role} label="the service key" /> : <span className="muted">Admins only.</span>}
        </div>
      </div>
      <Doc
        title="Errors"
        code={s.lang === "js" ? `const { data, error } = await forkbase.from('orders').select()\nif (error) console.error(error.code, error.message)` : s.lang === "py" ? `try:\n    forkbase.table("orders").select("*").execute()\nexcept Exception as e:\n    print(e)` : `# a refused request answers 4xx with\n# {"code": "42501", "message": "...", "hint": "..."}`}
      >
        A refusal comes back with Postgres&apos; error code and a message: <code className="inline">42501</code> means a policy or grant said no, <code className="inline">PGRST301</code> a token that has expired.
      </Doc>
    </div></div>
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
  const from = s.lang === "py" ? `forkbase${pub ? "" : `.schema("${table.schema}")`}.table("${table.name}")` : `forkbase${pub ? "" : `.schema('${table.schema}')`}.from('${table.name}')`;
  const rest = `${s.url}/rest/v1/${table.name}`;
  const prof = (w: boolean) => (pub ? "" : ` \\\n  -H "${w ? "Content" : "Accept"}-Profile: ${table.schema}"`);
  const pick = (js: string, py: string, curl: string) => (s.lang === "js" ? js : s.lang === "py" ? py : curl);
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
  return (
    <div className="stack-lg">
      <div className="card">
        <div className="card-head"><h2>Columns</h2><span className="sp" /><Link className="btn ghost" href={`/tables/?t=${encodeURIComponent(id)}`}><Icon name="table" />Open in the table editor</Link></div>
        <div className="scroll" tabIndex={0} role="region" aria-label={`Columns of ${table.name}`}>
          <table className="doc-cols">
            <thead><tr><th>Column</th><th>Type</th><th>Required</th><th>Notes</th></tr></thead>
            <tbody>
              {table.columns.map((c) => {
                const f = table.fks.find((x) => x.column === c.name);
                return (
                  <tr key={c.name}>
                    <td className="mono">{c.name}</td>
                    <td className="mono muted">{c.type}</td>
                    <td>{c.nullable || c.has_default ? <span className="muted">no</span> : "yes"}</td>
                    <td className="muted">{[c.pk && "primary key", c.has_default && "has a default", f && `→ ${f.table}.${f.ref_column}`].filter(Boolean).join(" · ")}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
      <div className="card"><div className="card-body">
        <Doc title="Read rows" code={pick(`const { data, error } = await ${from}\n  .select('*')`, `rows = ${from}.select("*").execute().data`, `curl '${rest}?select=*' \\\n  ${s.h}${prof(false)}`)}>
          Every row the key may see, under the table&apos;s policies. At most 1,000 rows a request: page with <code className="inline">range</code>.
        </Doc>
        <Doc title="Pick columns and page" code={pick(`const { data } = await ${from}\n  .select('${cols}')\n  .order('${pk}', { ascending: false })\n  .range(0, 24)`, `rows = (${from}\n    .select("${cols}")\n    .order("${pk}", desc=True)\n    .range(0, 24)\n    .execute().data)`, `curl '${rest}?select=${cols.replace(/ /g, "")}&order=${pk}.desc&limit=25' \\\n  ${s.h}${prof(false)}`)} />
        {filterCol && (
          <Doc title="Filter" code={pick(`const { data } = await ${from}\n  .select('*')\n  .eq('${filterCol.name}', ${JSON.stringify(fv)})`, `rows = ${from}.select("*").eq("${filterCol.name}", ${pyVal(fv)}).execute().data`, `curl '${rest}?${filterCol.name}=eq.${encodeURIComponent(String(fv))}' \\\n  ${s.h}${prof(false)}`)}>
            Also <code className="inline">neq gt gte lt lte like ilike in is</code>, and <code className="inline">or</code> for either of several.
          </Doc>
        )}
        {fk && (
          <Doc title={`With the ${fk.table} it points at`} code={pick(`const { data } = await ${from}\n  .select('*, ${fk.table}(*)')`, `rows = ${from}.select("*, ${fk.table}(*)").execute().data`, `curl '${rest}?select=*,${fk.table}(*)' \\\n  ${s.h}${prof(false)}`)}>
            Foreign keys embed one level deep, either way.
          </Doc>
        )}
        {!table.view && (
          <>
            <Doc title="Insert" code={pick(`const { data, error } = await ${from}\n  .insert(${jsObj(ins)})\n  .select()`, `row = ${from}.insert(${pyObj(ins)}).execute().data`, `curl -X POST '${rest}' \\\n  ${s.h}${prof(true)} \\\n  -H "Content-Type: application/json" \\\n  -H "Prefer: return=representation" \\\n  -d '${JSON.stringify(ins)}'`)}>
              An array inserts several rows at once. <code className="inline">upsert</code> updates the row a key already names.
            </Doc>
            {Object.keys(upd).length > 0 && (
              <Doc title="Update" code={pick(`const { data, error } = await ${from}\n  .update(${jsObj(upd)})\n  .eq('${pk}', ${JSON.stringify(pkSample)})\n  .select()`, `rows = ${from}.update(${pyObj(upd)}).eq("${pk}", ${pyVal(pkSample)}).execute().data`, `curl -X PATCH '${rest}?${pk}=eq.${encodeURIComponent(String(pkSample))}' \\\n  ${s.h}${prof(true)} \\\n  -H "Content-Type: application/json" \\\n  -d '${JSON.stringify(upd)}'`)}>
                Always with a filter: without one, every row the key may change is changed.
              </Doc>
            )}
            <Doc title="Delete" code={pick(`const { error } = await ${from}\n  .delete()\n  .eq('${pk}', ${JSON.stringify(pkSample)})`, `${from}.delete().eq("${pk}", ${pyVal(pkSample)}).execute()`, `curl -X DELETE '${rest}?${pk}=eq.${encodeURIComponent(String(pkSample))}' \\\n  ${s.h}${prof(true)}`)} />
          </>
        )}
        <div className="doc">
          <div>
            <h3>Listen to changes</h3>
            <p>Inserts, updates and deletes, as they happen, to every key that may read the row.</p>
            <div style={{ marginTop: 12 }} className="gap2">
              {rt.data ? (
                <Toggle checked={live} onChange={(v) => void setLive(v)}>
                  {live ? "This table sends its changes" : "This table doesn't send changes yet"}
                </Toggle>
              ) : (
                <Pill>realtime: {rt.error ? "unknown" : "…"}</Pill>
              )}
            </div>
          </div>
          <div className="stack" style={{ gap: 6 }}>
            <pre className="code" tabIndex={0}>{s.lang === "js" ? `forkbase\n  .channel('${table.name}')\n  .on('postgres_changes',\n    { event: '*', schema: '${table.schema}', table: '${table.name}' },\n    (change) => console.log(change))\n  .subscribe()` : s.lang === "py" ? `# realtime needs the async client\nfrom supabase import acreate_client\n\nforkbase = await acreate_client(url, key)\nawait (forkbase.channel("${table.name}")\n  .on_postgres_changes("*", schema="${table.schema}", table="${table.name}",\n                       callback=print)\n  .subscribe())` : `# a WebSocket, not curl:\n# ${s.url.replace(/^http/, "ws")}/realtime/v1/websocket?apikey=<key>&vsn=1.0.0`}</pre>
          </div>
        </div>
      </div></div>
    </div>
  );
}

function AuthDocs({ s }: { s: S }) {
  const pick = (js: string, py: string, curl: string) => (s.lang === "js" ? js : s.lang === "py" ? py : curl);
  const a = `${s.url}/auth/v1`;
  const json = `-H "Content-Type: application/json"`;
  return (
    <div className="card"><div className="card-body">
      <Doc title="Sign up" code={pick(`const { data, error } = await forkbase.auth.signUp({\n  email: 'ada@example.com',\n  password: 'a long password',\n})`, `forkbase.auth.sign_up({"email": "ada@example.com", "password": "a long password"})`, `curl -X POST '${a}/signup' \\\n  ${s.h} \\\n  ${json} \\\n  -d '{"email": "ada@example.com", "password": "a long password"}'`)}>
        Turn sign-ups, passwords and verification on or off under <Link href="/auth/settings/" style={{ textDecoration: "underline" }}>Sign-in methods</Link>.
      </Doc>
      <Doc title="Sign in with a password" code={pick(`const { data, error } = await forkbase.auth.signInWithPassword({\n  email: 'ada@example.com',\n  password: 'a long password',\n})`, `forkbase.auth.sign_in_with_password({"email": "ada@example.com", "password": "a long password"})`, `curl -X POST '${a}/token?grant_type=password' \\\n  ${s.h} \\\n  ${json} \\\n  -d '{"email": "ada@example.com", "password": "a long password"}'`)} />
      <Doc title="Email a sign-in link and code" code={pick(`await forkbase.auth.signInWithOtp({\n  email: 'ada@example.com',\n  options: { emailRedirectTo: 'https://app.example.com/welcome' },\n})`, `forkbase.auth.sign_in_with_otp({"email": "ada@example.com"})`, `curl -X POST '${a}/otp' \\\n  ${s.h} \\\n  ${json} \\\n  -d '{"email": "ada@example.com",\n       "code_challenge": "<base64url(sha256(verifier))>"}'`)}>
        The client keeps a PKCE verifier and trades the link&apos;s <code className="inline">?code=</code> for a session. The link may only send people to your site URL or a <Link href="/auth/settings/?tab=urls" style={{ textDecoration: "underline" }}>redirect URL</Link>.
      </Doc>
      <Doc title="Sign in with Google or GitHub" code={pick(`await forkbase.auth.signInWithOAuth({\n  provider: 'github',\n  options: { redirectTo: 'https://app.example.com/welcome' },\n})`, `forkbase.auth.sign_in_with_oauth({"provider": "github"})`, `# a browser goes to\n${a}/authorize?provider=github&redirect_to=https://app.example.com/welcome`)}>
        Set up the providers&apos; apps under <Link href="/auth/settings/?tab=providers" style={{ textDecoration: "underline" }}>Google and GitHub</Link>.
      </Doc>
      <Doc title="Who is signed in" code={pick(`const { data: { user } } = await forkbase.auth.getUser()`, `user = forkbase.auth.get_user()`, `curl '${a}/user' \\\n  -H "apikey: ${s.key}" \\\n  -H "Authorization: Bearer <access token>"`)} />
      <Doc title="Sign out" code={pick(`await forkbase.auth.signOut()`, `forkbase.auth.sign_out()`, `curl -X POST '${a}/logout' \\\n  -H "apikey: ${s.key}" \\\n  -H "Authorization: Bearer <access token>"`)} />
    </div></div>
  );
}

function StorageDocs({ s }: { s: S }) {
  const buckets = useApi<{ id: string; name: string; public: boolean }[]>("/storage/v1/bucket");
  const b = buckets.data?.[0]?.name ?? "avatars";
  const pick = (js: string, py: string, curl: string) => (s.lang === "js" ? js : s.lang === "py" ? py : curl);
  const o = `${s.url}/storage/v1/object`;
  return (
    <div className="card"><div className="card-body">
      <Doc title="Upload a file" code={pick(`const { data, error } = await forkbase.storage\n  .from('${b}')\n  .upload('public/ada.png', file)`, `with open("ada.png", "rb") as f:\n    forkbase.storage.from_("${b}").upload("public/ada.png", f)`, `curl -X POST '${o}/${b}/public/ada.png' \\\n  ${s.h} \\\n  -H "Content-Type: image/png" \\\n  --data-binary @ada.png`)}>
        Who may upload is up to the <Link href="/auth/policies/?t=storage.objects" style={{ textDecoration: "underline" }}>policies on storage.objects</Link>. Buckets are made under <Link href="/storage/" style={{ textDecoration: "underline" }}>Storage</Link>.
      </Doc>
      <Doc title="Download" code={pick(`const { data } = await forkbase.storage.from('${b}').download('public/ada.png')`, `data = forkbase.storage.from_("${b}").download("public/ada.png")`, `curl '${o}/authenticated/${b}/public/ada.png' \\\n  ${s.h} -o ada.png`)} />
      <Doc title="A link to share" code={pick(`// a public bucket\nforkbase.storage.from('${b}').getPublicUrl('public/ada.png')\n\n// a private one: works for an hour\nawait forkbase.storage.from('${b}').createSignedUrl('public/ada.png', 3600)`, `forkbase.storage.from_("${b}").create_signed_url("public/ada.png", 3600)`, `curl -X POST '${s.url}/storage/v1/object/sign/${b}/public/ada.png' \\\n  ${s.h} \\\n  -H "Content-Type: application/json" \\\n  -d '{"expiresIn": 3600}'`)} />
      <Doc title="List a folder" code={pick(`const { data } = await forkbase.storage.from('${b}').list('public')`, `files = forkbase.storage.from_("${b}").list("public")`, `curl -X POST '${s.url}/storage/v1/object/list/${b}' \\\n  ${s.h} \\\n  -H "Content-Type: application/json" \\\n  -d '{"prefix": "public"}'`)} />
    </div></div>
  );
}
