"use client";

import "../../admin.css";
import "../../dbsql.css";
import "./graphql.css";
import { KeyboardEvent as KE, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Frame, MenuLink, MenuSec, useProject } from "@/components/shell";
import { Btn, Empty, Pill, SearchField, Select } from "@/components/ui";
import { ConsoleHead, Fact } from "@/components/console";
import { ApiError, call } from "@/lib/api";
import { useStored } from "@/lib/hooks";
import { highlightJson, num } from "@/lib/format";

type Who = "anon" | "service";

/** A type reference as introspection gives it. */
type TRef = { kind: string; name: string | null; ofType: TRef | null };
type IField = { name: string; description: string | null; args?: IInput[]; type: TRef };
type IInput = { name: string; description: string | null; type: TRef; defaultValue: string | null };
type IType = { kind: string; name: string; description: string | null; fields: IField[] | null; inputFields: IInput[] | null; enumValues: { name: string }[] | null };
type ISchema = { queryType: { name: string }; mutationType: { name: string } | null; types: IType[] };

const SCHEMA_QUERY = `query Schema {
  __schema {
    queryType { name }
    mutationType { name }
    types {
      kind name description
      fields { name description args { name description type { ...T } defaultValue } type { ...T } }
      inputFields { name description type { ...T } defaultValue }
      enumValues { name }
    }
  }
}
fragment T on __Type { kind name ofType { kind name ofType { kind name ofType { kind name } } } }`;

const START = `# Ask for what you need; ⌘↵ runs it.
# The explorer on the right lists every collection and its fields.
{
  __typename
}`;

const mod = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl ";

const GQL_KW = /^(query|mutation|subscription|fragment|on|true|false|null)$/;

function esc(s: string) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** A GraphQL document as HTML, in the SQL editor's colours. */
function highlightGql(text: string): string {
  let out = "";
  const re = /(#[^\n]*)|("""[\s\S]*?(?:"""|$)|"(?:[^"\\\n]|\\.)*"?)|(-?\b\d+(?:\.\d+)?(?:[eE][+-]?\d+)?\b)|(\$?[A-Za-z_][A-Za-z0-9_]*)|([\s\S])/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text))) {
    if (m[1]) out += `<span class="cm">${esc(m[1])}</span>`;
    else if (m[2]) out += `<span class="st">${esc(m[2])}</span>`;
    else if (m[3]) out += `<span class="nb">${m[3]}</span>`;
    else if (m[4]) out += GQL_KW.test(m[4]) || m[4].startsWith("$") ? `<span class="kw">${m[4]}</span>` : m[4];
    else out += esc(m[5]);
  }
  return out;
}

/** `[Blog!]!` from a type reference. */
function typeText(t: TRef | null): string {
  if (!t) return "";
  if (t.kind === "NON_NULL") return `${typeText(t.ofType)}!`;
  if (t.kind === "LIST") return `[${typeText(t.ofType)}]`;
  return t.name ?? "";
}

function baseName(t: TRef | null): string {
  while (t && !t.name) t = t.ofType;
  return t?.name ?? "";
}

/** The operations a document names, for picking one to run. */
function operations(doc: string): string[] {
  const clean = doc.replace(/#[^\n]*/g, "").replace(/"(?:[^"\\]|\\.)*"/g, '""');
  const out: string[] = [];
  const re = /\b(query|mutation|subscription)\s+([_A-Za-z][_0-9A-Za-z]*)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(clean))) out.push(m[2]);
  return out;
}

function Editor({ label, value, onChange, onRun, lang, grow }: { label: string; value: string; onChange: (v: string) => void; onRun: () => void; lang: "gql" | "json"; grow?: boolean }) {
  const lines = value.split("\n").length;
  const html = useMemo(() => (lang === "gql" ? highlightGql(value) : highlightJson(value)) + "\n", [value, lang]);
  const onKey = (e: KE<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      onRun();
      return;
    }
    if (e.key === "Tab" && !e.shiftKey) {
      e.preventDefault();
      const t = e.currentTarget;
      const [a, b] = [t.selectionStart, t.selectionEnd];
      onChange(value.slice(0, a) + "  " + value.slice(b));
      requestAnimationFrame(() => t.setSelectionRange(a + 2, a + 2));
    }
  };
  return (
    <div className={`code-area gq-code ${grow ? "gq-grow" : ""}`}>
      <div className="gutter" aria-hidden="true">
        {Array.from({ length: lines }).map((_, i) => (
          <div key={i}>{i + 1}</div>
        ))}
      </div>
      <div className="ed">
        <pre aria-hidden="true" dangerouslySetInnerHTML={{ __html: html }} />
        <textarea aria-label={label} spellCheck={false} autoCapitalize="off" autoCorrect="off" value={value} onChange={(e) => onChange(e.target.value)} onKeyDown={onKey} />
      </div>
    </div>
  );
}

/** The schema explorer: the root types' fields, then any type opened from them. */
function Explorer({ schema, error, loading, onInsert }: { schema: ISchema | null; error: string | null; loading: boolean; onInsert: (text: string) => void }) {
  const [trail, setTrail] = useState<string[]>([]);
  const [find, setFind] = useState("");
  const types = useMemo(() => new Map((schema?.types ?? []).map((t) => [t.name, t])), [schema]);
  const open = (name: string) => {
    const t = types.get(name);
    if (t && t.kind !== "SCALAR") setTrail((p) => [...p, name]);
  };
  const here = trail.length ? types.get(trail[trail.length - 1]) ?? null : null;

  if (error) return <div className="gq-ex-msg bad">{error}</div>;
  if (loading && !schema) return <div className="gq-ex-msg">Reading the schema…</div>;
  if (!schema) return null;

  const TypeLink = ({ t }: { t: TRef }) => {
    const b = baseName(t);
    const kind = types.get(b)?.kind;
    const text = typeText(t);
    return kind && kind !== "SCALAR" ? (
      <button type="button" className="gq-type" onClick={() => open(b)}>{text}</button>
    ) : (
      <span className="gq-type gq-scalar">{text}</span>
    );
  };

  const fieldRow = (f: IField | IInput, isField: boolean) => {
    const args = isField ? (f as IField).args ?? [] : [];
    return (
      <li key={f.name} className="gq-f">
        <div className="gq-f-h">
          {isField ? (
            <button type="button" className="gq-name" title="Add to the query" onClick={() => onInsert(f.name)}>{f.name}</button>
          ) : (
            <span className="gq-name">{f.name}</span>
          )}
          {args.length > 0 && <span className="muted">({args.length === 1 ? "1 argument" : `${args.length} arguments`})</span>}
          <span className="gq-colon">:</span>
          <TypeLink t={f.type} />
          {"defaultValue" in f && f.defaultValue != null && <span className="muted"> = {f.defaultValue}</span>}
        </div>
        {f.description && <p className="gq-desc">{f.description}</p>}
        {args.length > 0 && (
          <ul className="gq-args">
            {args.map((a) => (
              <li key={a.name}>
                <span className="gq-arg">{a.name}</span>
                <span className="gq-colon">:</span>
                <TypeLink t={a.type} />
                {a.defaultValue != null && <span className="muted"> = {a.defaultValue}</span>}
              </li>
            ))}
          </ul>
        )}
      </li>
    );
  };

  if (!here) {
    const roots = [schema.queryType.name, schema.mutationType?.name].filter(Boolean) as string[];
    const q = find.trim().toLowerCase();
    const named = (schema.types ?? [])
      .filter((t) => !t.name.startsWith("__") && (!q || t.name.toLowerCase().includes(q)))
      .sort((a, b) => a.name.localeCompare(b.name));
    return (
      <div className="gq-ex">
        <div className="gq-ex-sec">Entry points</div>
        <ul className="gq-list">
          {roots.map((r) => (
            <li key={r}>
              <button type="button" className="gq-type" onClick={() => open(r)}>{r}</button>
              <span className="muted"> · {num(types.get(r)?.fields?.length ?? 0)} fields</span>
            </li>
          ))}
        </ul>
        <div className="gq-ex-sec">All types · {num(named.length)}</div>
        <div className="gq-find">
          <SearchField value={find} onChange={setFind} placeholder="Find a type" label="Find a type" />
        </div>
        <ul className="gq-list">
          {named.map((t) => (
            <li key={t.name}>
              {t.kind === "SCALAR" ? <span className="gq-type gq-scalar">{t.name}</span> : <button type="button" className="gq-type" onClick={() => open(t.name)}>{t.name}</button>}
              <span className="muted"> · {t.kind.toLowerCase().replace("_", " ")}</span>
            </li>
          ))}
        </ul>
      </div>
    );
  }
  return (
    <div className="gq-ex">
      <div className="gq-ex-top">
        <Btn small kind="ghost" icon="left" onClick={() => setTrail((p) => p.slice(0, -1))}>{trail.length > 1 ? trail[trail.length - 2] : "Schema"}</Btn>
      </div>
      <h3 className="gq-ex-title">
        {here.name} <Pill>{here.kind.toLowerCase().replace("_", " ")}</Pill>
      </h3>
      {here.description && <p className="gq-desc">{here.description}</p>}
      {here.fields && <ul className="gq-fields">{here.fields.map((f) => fieldRow(f, true))}</ul>}
      {here.inputFields && <ul className="gq-fields">{here.inputFields.map((f) => fieldRow(f, false))}</ul>}
      {here.enumValues && (
        <ul className="gq-fields">
          {here.enumValues.map((v) => (
            <li key={v.name} className="gq-f">
              <span className="gq-name">{v.name}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

type Answer = { status: number; ms: number; body: any; text: string };

export default function GraphqlPage() {
  const { project } = useProject();
  const service = !!project.keys.service_role;
  const [who, setWho] = useStored<Who>("fb.gql.who", "anon");
  const role: Who = who === "service" && service ? "service" : "anon";
  const [doc, setDoc] = useStored<string>("fb.gql.query", START);
  const [vars, setVars] = useStored<string>("fb.gql.variables", "{}");
  const [opName, setOpName] = useState("");
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [busy, setBusy] = useState(false);
  const [schema, setSchema] = useState<ISchema | null>(null);
  const [schemaErr, setSchemaErr] = useState<string | null>(null);
  const [schemaBusy, setSchemaBusy] = useState(false);
  const ops = useMemo(() => operations(doc), [doc]);
  const op = ops.includes(opName) ? opName : ops[0] ?? "";
  const docRef = useRef(doc);
  docRef.current = doc;

  /** Posts a document with the chosen key: the answer, whatever its status. */
  const post = useCallback(
    async (body: any) => {
      const key = role === "anon" ? project.keys.anon : project.keys.service_role ?? project.keys.anon;
      try {
        const res = await call("/graphql/v1", { method: "POST", body, key });
        const text = await res.text();
        return { status: res.status, text };
      } catch (e) {
        if (e instanceof ApiError) return { status: e.status, text: typeof e.body === "string" ? e.body : JSON.stringify(e.body ?? { errors: [{ message: e.message }] }) };
        throw e;
      }
    },
    [role, project.keys.anon, project.keys.service_role],
  );

  const loadSchema = useCallback(async () => {
    setSchemaBusy(true);
    setSchemaErr(null);
    try {
      const r = await post({ query: SCHEMA_QUERY });
      const b = JSON.parse(r.text);
      if (b?.data?.__schema) setSchema(b.data.__schema);
      else setSchemaErr(b?.errors?.[0]?.message ?? `The schema could not be read (${r.status}).`);
    } catch (e: any) {
      setSchemaErr(e?.message ?? "The schema could not be read.");
    } finally {
      setSchemaBusy(false);
    }
  }, [post]);

  useEffect(() => {
    void loadSchema();
  }, [loadSchema]);

  const run = useCallback(async () => {
    let variables: any = {};
    const v = vars.trim();
    if (v) {
      try {
        variables = JSON.parse(v);
      } catch {
        setAnswer({ status: 0, ms: 0, body: null, text: JSON.stringify({ errors: [{ message: "The variables are not JSON: write an object, like {\"id\": 1}." }] }, null, 2) });
        return;
      }
    }
    setBusy(true);
    const t0 = performance.now();
    try {
      const r = await post({ query: docRef.current, variables, operationName: op || undefined });
      let body: any = null;
      let text = r.text;
      try {
        body = JSON.parse(r.text);
        text = JSON.stringify(body, null, 2);
      } catch {}
      setAnswer({ status: r.status, ms: Math.round(performance.now() - t0), body, text });
    } catch (e: any) {
      setAnswer({ status: 0, ms: Math.round(performance.now() - t0), body: null, text: JSON.stringify({ errors: [{ message: e?.message ?? "The request failed." }] }, null, 2) });
    } finally {
      setBusy(false);
    }
  }, [vars, op, post]);

  /** A field name from the explorer, typed at the end of the document's last selection. */
  const insert = (name: string) => {
    const at = doc.lastIndexOf("}");
    if (at < 0) return setDoc(`${doc}\n${name}`);
    setDoc(`${doc.slice(0, at).replace(/\s*$/, "")}\n  ${name}\n${doc.slice(at)}`);
  };

  const errors: any[] = answer?.body?.errors ?? [];
  const menu = (
    <>
      <MenuSec label="Guides">
        <MenuLink href="/api/">Getting started</MenuLink>
        <MenuLink href="/api/?p=auth">Authentication</MenuLink>
        <MenuLink href="/api/?p=storage">Storage</MenuLink>
        <MenuLink href="/api/graphql/" on>GraphQL</MenuLink>
      </MenuSec>
    </>
  );

  return (
    <Frame section="api" menuTitle="API docs" menu={menu} wide>
      <ConsoleHead
        title="GraphQL"
        info={
          <>
            <code>/graphql/v1</code> as the key you pick: grants and row-level security apply, and the schema is that
            role&apos;s. Name things in camelCase with <code>comment on schema public is e&apos;@graphql(&#123;&quot;inflect_names&quot;: true&#125;)&apos;</code>.
          </>
        }
        facts={
          <>
            <Fact label="Runs as">{role === "anon" ? "anon" : "service_role"}</Fact>
            {schema && <Fact label="Types">{num(schema.types.filter((t) => !t.name.startsWith("__")).length)}</Fact>}
          </>
        }
      >
        <Select
          label="Run as"
          value={role}
          onChange={(v) => {
            setWho(v as Who);
            setSchema(null);
          }}
          width={200}
          options={[{ value: "anon", label: "Anon key" }, ...(service ? [{ value: "service", label: "Service key (no policies)" }] : [])]}
        />
        {ops.length > 1 && <Select label="Operation" value={op} onChange={setOpName} width={180} mono options={ops.map((o) => ({ value: o, label: o }))} />}
        <Btn kind="ghost" icon="refresh" onClick={() => void loadSchema()} disabled={schemaBusy}>Schema</Btn>
        <Btn kind="primary" icon="play" onClick={() => void run()} disabled={busy}>
          {busy ? "Running…" : <>Run <kbd>{mod}↵</kbd></>}
        </Btn>
      </ConsoleHead>
      <div className="gq">
        <section className="card gq-pane" aria-label="Query">
          <div className="res-bar">Query</div>
          <Editor label="GraphQL query" value={doc} onChange={setDoc} onRun={() => void run()} lang="gql" grow />
          <div className="res-bar gq-sub">Variables</div>
          <Editor label="Variables (JSON)" value={vars} onChange={setVars} onRun={() => void run()} lang="json" />
        </section>
        <section className="card gq-pane" aria-label="Answer">
          <div className="res-bar">
            Answer
            <span className="sp" />
            {answer && (
              <>
                {errors.length > 0 ? <Pill tone="red">{errors.length === 1 ? "1 error" : `${errors.length} errors`}</Pill> : answer.status === 200 ? <Pill tone="green">ok</Pill> : null}
                {answer.status > 0 && <span className="mono muted">{answer.status}</span>}
                <span className="mono muted">{num(answer.ms)} ms</span>
              </>
            )}
          </div>
          <div className="res-body">
            {answer ? (
              <pre className="dq-json" dangerouslySetInnerHTML={{ __html: highlightJson(answer.text) }} />
            ) : (
              <Empty icon="play" title="Nothing run yet">Write a query and run it with {mod}↵.</Empty>
            )}
          </div>
        </section>
        <section className="card gq-pane gq-ex-pane" aria-label="Schema explorer">
          <div className="res-bar">Schema</div>
          <div className="res-body">
            <Explorer schema={schema} error={schemaErr} loading={schemaBusy} onInsert={insert} />
          </div>
        </section>
      </div>
    </Frame>
  );
}
