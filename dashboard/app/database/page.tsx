"use client";

import "../data.css";
import "../dbsql.css";
import Link from "next/link";
import { ReactNode, useCallback, useEffect, useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu, DB_TABS } from "@/components/menus";
import { Visualiser } from "@/components/visualiser";
import { Btn, Callout, Copy, Empty, Failed, Icon, LoadingRows, Num, Pill, SearchField, Select, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, KeyList, Kpi, Kpis, SegBar } from "@/components/console";
import { objects, runSql, Table } from "@/lib/api";
import { useApi, useKey, useQuery } from "@/lib/hooks";
import { ago, bytes, highlight, lit, num } from "@/lib/format";

type Tab = (typeof DB_TABS)[number][0];
type Section<T> = T[] | { error: string };
type Idx = { table: string; name: string; definition: string; unique: boolean; primary: boolean; bytes: number | null };
type Fn = { name: string; arguments: string | null; returns: string | null; language: string; kind: string; security_definer: boolean; definition: string | null };
type Db = {
  schema: string;
  schemas: string[];
  indexes: Section<Idx>;
  views: Section<{ name: string; materialized: boolean; definition: string | null }>;
  functions: Section<Fn>;
  triggers: Section<{ name: string; table: string; definition: string; enabled: boolean }>;
  enums: Section<{ name: string; values: string[] }>;
  roles: Section<{ name: string; superuser: boolean; login: boolean; bypass_rls: boolean; create_role: boolean; create_db: boolean; system: boolean; forkbase: boolean }>;
};

/** Per table, from pg_class and pg_stat_user_tables (admins only: read through the SQL endpoint). */
type TStat = { name: string; kind: string; total: number; heap: number; est: number | null; seq: number | null; idx: number | null; live: number | null; dead: number | null; vacuum: string | null; analyze: string | null };
/** Per index, from pg_stat_user_indexes. */
type IStat = { scans: number; reads: number };

const SQL_HINT: Record<Tab, string> = {
  diagram: "alter table <t> add foreign key (<col>) references <other> (id);",
  indexes: "create index on <table> (<column>);",
  views: "create view <name> as select ...;",
  functions: "create function <name>(...) returns ... language sql as $$ ... $$;",
  triggers: "create trigger <name> after insert on <table> for each row execute function <fn>();",
  enums: "create type <name> as enum ('a', 'b');",
  roles: "create role <name> nologin;",
};

function rows<T>(s: Section<T> | undefined): T[] | null {
  return Array.isArray(s) ? s : null;
}

const n0 = (v: string | null) => (v === null || v === "" ? null : Number(v));

/** Table sizes and scan counts, and index scan counts, for one schema. Null when not an admin or the engine has no
 * such catalog (the Chronos engine may lack the statistics views). */
function useCatalog(schema: string, on: boolean) {
  const [t, setT] = useState<TStat[] | null>(null);
  const [i, setI] = useState<Map<string, IStat> | null>(null);
  const [n, setN] = useState(0);
  useEffect(() => {
    setT(null);
    setI(null);
    if (!on) return;
    let live = true;
    const s = lit(schema);
    void runSql(
      `select c.relname::text as name, c.relkind::text as kind, pg_total_relation_size(c.oid)::bigint as total, pg_relation_size(c.oid)::bigint as heap,
              c.reltuples::bigint as est, s.seq_scan::bigint as seq, s.idx_scan::bigint as idx, s.n_live_tup::bigint as live, s.n_dead_tup::bigint as dead,
              greatest(s.last_vacuum, s.last_autovacuum)::text as vacuum, greatest(s.last_analyze, s.last_autoanalyze)::text as analyze
       from pg_class c join pg_namespace n on n.oid = c.relnamespace left join pg_stat_user_tables s on s.relid = c.oid
       where n.nspname = ${s} and c.relkind in ('r', 'p', 'm')`,
    )
      .then(([r]) => {
        if (!live) return;
        setT(
          objects(r).map((o) => ({
            name: o.name ?? "",
            kind: o.kind ?? "r",
            total: Number(o.total ?? 0),
            heap: Number(o.heap ?? 0),
            est: n0(o.est) !== null && n0(o.est)! >= 0 ? n0(o.est) : null,
            seq: n0(o.seq),
            idx: n0(o.idx),
            live: n0(o.live),
            dead: n0(o.dead),
            vacuum: o.vacuum,
            analyze: o.analyze,
          })),
        );
      })
      .catch(() => live && setT(null));
    void runSql(`select indexrelname::text as name, idx_scan::bigint as scans, idx_tup_read::bigint as reads from pg_stat_user_indexes where schemaname = ${s}`)
      .then(([r]) => {
        if (!live) return;
        setI(new Map(objects(r).map((o) => [o.name ?? "", { scans: Number(o.scans ?? 0), reads: Number(o.reads ?? 0) }])));
      })
      .catch(() => live && setI(null));
    return () => {
      live = false;
    };
  }, [schema, on, n]);
  return { tables: t, indexes: i, reload: useCallback(() => setN((x) => x + 1), []) };
}

/** An index definition's parts: method, key columns (top-level commas), and what follows (INCLUDE, WHERE). */
function parseIdx(def: string): { method: string; cols: string[]; rest: string } | null {
  const m = / USING (\w+) \(/.exec(def);
  if (!m) return null;
  let i = m.index + m[0].length;
  const start = i;
  let d = 1;
  let q: string | null = null;
  for (; i < def.length && d; i++) {
    const c = def[i];
    if (q) {
      if (c === q) q = null;
    } else if (c === "'" || c === '"') q = c;
    else if (c === "(") d++;
    else if (c === ")") d--;
  }
  const inner = def.slice(start, i - 1);
  const cols: string[] = [];
  let cur = "";
  d = 0;
  q = null;
  for (const c of inner) {
    if (q) {
      if (c === q) q = null;
    } else if (c === "'" || c === '"') q = c;
    else if (c === "(") d++;
    else if (c === ")") d--;
    else if (c === "," && !d) {
      cols.push(cur.trim());
      cur = "";
      continue;
    }
    cur += c;
  }
  if (cur.trim()) cols.push(cur.trim());
  return { method: m[1].toLowerCase(), cols, rest: def.slice(i).trim() };
}

type Hint = { kind: "duplicate" | "covered" | "unused"; of?: string };

/** Hints read from the catalog alone: two indexes with the same definition, a plain btree index whose columns lead
 * another btree index on the same table, and (with statistics) a plain index never scanned. */
function indexHints(idx: Idx[], stats: Map<string, IStat> | null): Map<string, Hint[]> {
  const out = new Map<string, Hint[]>();
  const add = (k: string, h: Hint) => out.set(k, [...(out.get(k) ?? []), h]);
  const parsed = idx.map((i) => ({ i, p: parseIdx(i.definition) }));
  const rank = (i: Idx) => (i.primary ? 2 : i.unique ? 1 : 0);
  for (let a = 0; a < parsed.length; a++) {
    for (let b = a + 1; b < parsed.length; b++) {
      const [x, y] = [parsed[a], parsed[b]];
      if (!x.p || !y.p || x.i.table !== y.i.table) continue;
      if (x.p.method === y.p.method && x.p.rest === y.p.rest && x.p.cols.join(",") === y.p.cols.join(",")) {
        const [keepI, drop] = rank(x.i) >= rank(y.i) ? [x.i, y.i] : [y.i, x.i];
        add(drop.name, { kind: "duplicate", of: keepI.name });
      }
    }
  }
  for (const x of parsed) {
    if (!x.p || x.i.unique || x.i.primary || x.p.method !== "btree" || x.p.rest || out.has(x.i.name)) continue;
    const by = parsed.find((y) => y !== x && y.p && y.i.table === x.i.table && y.p.method === "btree" && !/\bWHERE\b/.test(y.p.rest) && y.p.cols.length > x.p!.cols.length && x.p!.cols.every((c, k) => y.p!.cols[k] === c));
    if (by) add(x.i.name, { kind: "covered", of: by.i.name });
  }
  if (stats)
    for (const i of idx) {
      const s = stats.get(i.name);
      if (s && s.scans === 0 && !i.unique && !i.primary) add(i.name, { kind: "unused" });
    }
  return out;
}

type Open = { title: string; sql: string; facts?: { k: ReactNode; v: ReactNode; plain?: boolean }[]; drop?: { what: string; sql: string } };

/** A name as SQL quotes it. */
const qi = (n: string) => `"${n.replace(/"/g, '""')}"`;
/** A function's arguments as `drop function` takes them: without their defaults. */
const argTypes = (a: string) => a.split(",").map((x) => x.replace(/\s+DEFAULT\s+.*$/i, "").trim()).filter(Boolean).join(", ");

export default function Database() {
  const { project } = useProject();
  const { admin } = useCan();
  const [q, setQ] = useQuery();
  const tab = (q.get("tab") as Tab) || "diagram";
  const schema = q.get("schema") || project.schemas[0] || "public";
  const db = useApi<Db>(`/platform/v1/database?schema=${encodeURIComponent(schema)}`);
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const stats = useApi<{ db_bytes: number | null }>("/platform/v1/stats?range=1h");
  const cat = useCatalog(schema, admin);
  const [find, setFind] = useState("");
  const [kind, setKind] = useState("all");
  const [open, setOpen] = useState<Open | null>(null);
  const confirm = useConfirm();
  const toast = useToast();
  const dropIt = async (o: Open) => {
    if (!o.drop) return;
    const ok = await confirm({ title: `Delete the ${o.drop.what} ${o.title.replace(/\(.*$/, "")}?`, body: <>Runs <code className="inline">{o.drop.sql}</code>. Anything that needs it refuses the change.</>, ok: `Delete ${o.drop.what}`, danger: true });
    if (!ok) return;
    try {
      await runSql(o.drop.sql);
      toast.ok(`Deleted ${o.title.replace(/\(.*$/, "")}`);
      setOpen(null);
      reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  useEffect(() => {
    setKind("all");
    setFind("");
  }, [tab]);
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(".dq-find input");
    if (el) {
      e.preventDefault();
      el.focus();
    }
  });
  const label = DB_TABS.find(([id]) => id === tab)?.[1] ?? "Database";
  const section = tab === "diagram" ? null : (db.data?.[tab] as Section<any> | undefined);
  const failed = section && !Array.isArray(section) ? section.error : null;
  const f = find.trim().toLowerCase();
  const match = (...s: (string | null | undefined)[]) => !f || s.some((x) => (x ?? "").toLowerCase().includes(f));
  const schemaTables = useMemo(() => (tables.data?.tables ?? []).filter((t) => t.schema === schema), [tables.data, schema]);
  const schemas = db.data?.schemas?.length ? db.data.schemas : project.schemas;
  const served = project.schemas.includes(schema);

  const idx = rows(db.data?.indexes);
  const views = rows(db.data?.views);
  const fns = rows(db.data?.functions);
  const trg = rows(db.data?.triggers);
  const enums = rows(db.data?.enums);
  const roles = rows(db.data?.roles);
  const base = schemaTables.filter((t) => !t.view);
  const nCols = schemaTables.reduce((a, t) => a + t.columns.length, 0);
  const nFks = schemaTables.reduce((a, t) => a + t.fks.length, 0);
  const noPk = base.filter((t) => !t.pk.length).length;
  const idxBytes = idx ? idx.reduce((a, i) => a + (i.bytes ?? 0), 0) : null;
  const hints = useMemo(() => (idx ? indexHints(idx, cat.indexes) : new Map<string, Hint[]>()), [idx, cat.indexes]);
  const tBytes = cat.tables ? cat.tables.reduce((a, t) => a + t.total, 0) : null;
  const tabHref = (t: Tab) => `/database/?tab=${t}&schema=${encodeURIComponent(schema)}`;
  const n = (s: unknown[] | null) => (s ? <Num n={s.length} /> : "—");
  const reload = () => {
    void db.reload();
    void tables.reload();
    cat.reload();
  };

  const kinds: Partial<Record<Tab, { id: string; label: string; test: (x: any) => boolean }[]>> = {
    indexes: [
      { id: "primary", label: "Primary", test: (i) => i.primary },
      { id: "unique", label: "Unique", test: (i) => i.unique && !i.primary },
      { id: "plain", label: "Plain", test: (i) => !i.unique && !i.primary },
      { id: "hints", label: "With hints", test: (i) => hints.has(i.name) },
    ],
    views: [
      { id: "view", label: "Views", test: (v) => !v.materialized },
      { id: "mat", label: "Materialized", test: (v) => v.materialized },
    ],
    functions: [
      { id: "invoker", label: "Invoker", test: (x) => !x.security_definer },
      { id: "definer", label: "Definer", test: (x) => x.security_definer },
    ],
    triggers: [
      { id: "on", label: "Enabled", test: (x) => x.enabled },
      { id: "off", label: "Disabled", test: (x) => !x.enabled },
    ],
    roles: [
      { id: "api", label: "API", test: (r) => r.forkbase },
      { id: "login", label: "Can log in", test: (r) => r.login },
      { id: "bypass", label: "Bypass RLS", test: (r) => r.bypass_rls || r.superuser },
    ],
  };
  const list: any[] = (section && Array.isArray(section) ? section : []).filter((r: any) => tab !== "roles" || !r.system || f);
  const kindDefs = kinds[tab];
  const pick = kindDefs?.find((k) => k.id === kind);
  const keep = (x: any) => !pick || pick.test(x);
  const sqlLink = (s: string) => `/sql/?q=${encodeURIComponent(s)}`;

  // per-tab measures
  const enumUse = useMemo(() => {
    const m = new Map<string, { table: string; column: string }[]>();
    for (const t of schemaTables) for (const c of t.columns) for (const e of enums ?? []) if (c.type === e.name || c.type === `${schema}.${e.name}` || c.type === `${e.name}[]`) m.set(e.name, [...(m.get(e.name) ?? []), { table: t.name, column: c.name }]);
    return m;
  }, [schemaTables, enums, schema]);
  const idxMax = Math.max(1, ...(idx ?? []).map((i) => i.bytes ?? 0));
  const nHints = { dup: [...hints.values()].filter((h) => h.some((x) => x.kind === "duplicate" || x.kind === "covered")).length, unused: [...hints.values()].filter((h) => h.some((x) => x.kind === "unused")).length };
  const userRoles = (roles ?? []).filter((r) => !r.system);

  const kpis: Record<Tab, ReactNode> = {
    diagram: (
      <Kpis label={`The ${schema} schema`}>
        <Kpi label="Tables" value={tables.data ? <Num n={base.length} /> : "—"} sub={tables.data ? (noPk ? `${num(noPk)} without a primary key` : `${num(schemaTables.length - base.length)} views served`) : "…"} tone={noPk ? "warn" : undefined} />
        <Kpi label="Columns" value={tables.data ? <Num n={nCols} /> : "—"} sub={schemaTables.length ? `${(nCols / schemaTables.length).toFixed(1)} a table` : "no tables"} />
        <Kpi label="Foreign keys" value={tables.data ? <Num n={nFks} /> : "—"} sub={`${num(schemaTables.filter((t) => t.fks.length).length)} tables reference others`} />
        {tBytes !== null && <Kpi label="Table size" value={bytes(tBytes)} sub={`indexes and TOAST included`} />}
        <Kpi label="Indexes" value={n(idx)} sub={idxBytes !== null ? `${bytes(idxBytes)} on disk` : "…"} href={tabHref("indexes")} />
        <Kpi label="Functions" value={n(fns)} sub={trg ? `${num(trg.length)} triggers` : "…"} href={tabHref("functions")} />
        <Kpi label="Views" value={n(views)} sub={enums ? `${num(enums.length)} enum types` : "…"} href={tabHref("views")} />
      </Kpis>
    ),
    indexes: (
      <Kpis label="Indexes">
        <Kpi label="Indexes" value={n(idx)} sub={idx ? `on ${num(new Set(idx.map((i) => i.table)).size)} tables` : "…"} />
        <Kpi label="Size" value={idxBytes !== null ? bytes(idxBytes) : "—"} sub={tBytes ? `${Math.round(((idxBytes ?? 0) / tBytes) * 100)}% of table size` : undefined} />
        <Kpi label="Unique" value={idx ? <Num n={idx.filter((i) => i.unique).length} /> : "—"} sub={idx ? `${num(idx.filter((i) => i.primary).length)} primary keys` : "…"} />
        <Kpi label="Overlapping" value={idx ? <Num n={nHints.dup} /> : "—"} sub="duplicate or covered" tone={nHints.dup ? "warn" : undefined} />
        <Kpi label="Never scanned" value={cat.indexes ? <Num n={nHints.unused} /> : "—"} sub={cat.indexes ? "plain indexes, since stats reset" : admin ? "no statistics" : "admins see scans"} tone={nHints.unused ? "warn" : undefined} />
      </Kpis>
    ),
    views: (
      <Kpis label="Views">
        <Kpi label="Views" value={n(views)} sub={views ? `${num(views.filter((v) => !v.materialized).length)} plain` : "…"} />
        <Kpi label="Materialized" value={views ? <Num n={views.filter((v) => v.materialized).length} /> : "—"} sub={cat.tables ? `${bytes(cat.tables.filter((t) => t.kind === "m").reduce((a, t) => a + t.total, 0))} stored` : undefined} />
        <Kpi label="Served over REST" value={tables.data ? <Num n={schemaTables.filter((t) => t.view).length} /> : "—"} sub={served ? "read through /rest/v1" : "schema not served"} />
      </Kpis>
    ),
    functions: (
      <Kpis label="Functions">
        <Kpi label="Functions" value={fns ? <Num n={fns.filter((x) => x.kind === "function").length} /> : "—"} sub={fns ? `${num(fns.filter((x) => x.kind !== "function").length)} procedures and aggregates` : "…"} />
        <Kpi label="Security definer" value={fns ? <Num n={fns.filter((x) => x.security_definer).length} /> : "—"} sub="run as their owner" tone={fns?.some((x) => x.security_definer) ? "warn" : undefined} />
        <Kpi label="Languages" value={fns ? <Num n={new Set(fns.map((x) => x.language)).size} /> : "—"} sub={fns ? [...new Set(fns.map((x) => x.language))].slice(0, 3).join(", ") || "none" : "…"} />
        <Kpi label="Trigger functions" value={fns ? <Num n={fns.filter((x) => x.returns === "trigger").length} /> : "—"} sub={trg ? `${num(trg.length)} triggers use them` : "…"} href={tabHref("triggers")} />
      </Kpis>
    ),
    triggers: (
      <Kpis label="Triggers">
        <Kpi label="Triggers" value={n(trg)} sub={trg ? `on ${num(new Set(trg.map((x) => x.table)).size)} tables` : "…"} />
        <Kpi label="Enabled" value={trg ? <Num n={trg.filter((x) => x.enabled).length} /> : "—"} tone="ok" />
        <Kpi label="Disabled" value={trg ? <Num n={trg.filter((x) => !x.enabled).length} /> : "—"} tone={trg?.some((x) => !x.enabled) ? "warn" : undefined} />
      </Kpis>
    ),
    enums: (
      <Kpis label="Enum types">
        <Kpi label="Enum types" value={n(enums)} />
        <Kpi label="Values" value={enums ? <Num n={enums.reduce((a, e) => a + e.values.length, 0)} /> : "—"} sub={enums?.length ? `${(enums.reduce((a, e) => a + e.values.length, 0) / enums.length).toFixed(1)} a type` : undefined} />
        <Kpi label="Columns using them" value={tables.data && enums ? <Num n={[...enumUse.values()].reduce((a, u) => a + u.length, 0)} /> : "—"} sub={enums ? `${num(enums.filter((e) => !enumUse.has(e.name)).length)} types unused in served tables` : undefined} />
      </Kpis>
    ),
    roles: (
      <Kpis label="Roles">
        <Kpi label="Roles" value={roles ? <Num n={userRoles.length} /> : "—"} sub={roles ? `${num(roles.length - userRoles.length)} system roles hidden` : "…"} />
        <Kpi label="Can log in" value={roles ? <Num n={userRoles.filter((r) => r.login).length} /> : "—"} />
        <Kpi label="Bypass RLS" value={roles ? <Num n={userRoles.filter((r) => r.bypass_rls || r.superuser).length} /> : "—"} sub={roles ? `${num(userRoles.filter((r) => r.superuser).length)} superusers` : undefined} tone={userRoles.some((r) => (r.bypass_rls || r.superuser) && r.login && !r.forkbase) ? "warn" : undefined} />
        <Kpi label="API roles" value={roles ? <Num n={userRoles.filter((r) => r.forkbase).length} /> : "—"} sub="anon, authenticated, service_role" />
      </Kpis>
    ),
  };

  const side: Partial<Record<Tab, ReactNode>> = {
    indexes: (
      <>
        <Card title="Size by table" count={idxBytes !== null ? bytes(idxBytes) : undefined} flush>
          <IndexSizes idx={idx} schema={schema} />
        </Card>
        <Card title="Hints" count={num(hints.size)} info="Duplicate: same table, method, columns and predicate as another index. Covered: a plain btree index whose columns lead another btree index on the table. Never scanned: no scans in pg_stat_user_indexes since statistics were last reset; check replicas and rare jobs before dropping." flush>
          {!idx ? (
            <div className="dt-empty">…</div>
          ) : !hints.size ? (
            <div className="dt-empty">No overlapping{cat.indexes ? " or unused" : ""} indexes.</div>
          ) : (
            <ul className="dq-hints">
              {[...hints.entries()].map(([name, hs]) => {
                const i = idx.find((x) => x.name === name)!;
                return (
                  <li key={name}>
                    <button onClick={() => setOpen(idxOpen(i))}>
                      <span className="mono ellipsis">{name}</span>
                      <span className="dq-hint-k">{hs.map((h) => <HintPill key={h.kind} h={h} />)}</span>
                    </button>
                    <Copy text={`drop index ${schema}.${name};`} label="the drop statement" show="drop" />
                  </li>
                );
              })}
            </ul>
          )}
        </Card>
      </>
    ),
    views: cat.tables && views?.some((v) => v.materialized) ? (
      <Card title="Materialized size" flush>
        <SizeList rows={cat.tables.filter((t) => t.kind === "m").map((t) => ({ name: t.name, n: t.total }))} />
      </Card>
    ) : undefined,
    functions: fns?.length ? (
      <>
        <Card title="By language" count={num(new Set(fns.map((x) => x.language)).size)} flush>
          <BarList labelWidth="12ch" rows={count(fns.map((x) => x.language)).map(([k, v]) => ({ key: k, label: <span className="mono">{k}</span>, n: v }))} />
        </Card>
        <Card title="Security" flush>
          <div className="ov-card-b">
            <SegBar parts={[{ key: "inv", label: "Invoker", n: fns.filter((x) => !x.security_definer).length, color: "var(--chart-1)" }, { key: "def", label: "Definer", n: fns.filter((x) => x.security_definer).length, color: "var(--warning)" }]} />
          </div>
        </Card>
      </>
    ) : undefined,
    triggers: trg?.length ? (
      <Card title="By table" count={num(new Set(trg.map((x) => x.table)).size)} flush>
        <BarList labelWidth="14ch" rows={count(trg.map((x) => x.table)).slice(0, 10).map(([k, v]) => ({ key: k, label: <span className="mono">{k}</span>, n: v, href: `/tables/?t=${encodeURIComponent(`${schema}.${k}`)}` }))} />
      </Card>
    ) : undefined,
  };

  function idxOpen(i: Idx): Open {
    const s = cat.indexes?.get(i.name);
    const p = parseIdx(i.definition);
    return {
      title: i.name,
      sql: i.definition + ";",
      drop: i.primary ? undefined : { what: "index", sql: `drop index ${qi(schema)}.${qi(i.name)}` },
      facts: [
        { k: "Table", v: <Link href={`/tables/?t=${encodeURIComponent(`${schema}.${i.table}`)}`}>{i.table}</Link> },
        { k: "Kind", v: i.primary ? "primary key" : i.unique ? "unique" : "plain", plain: true },
        ...(p ? [{ k: "Method", v: p.method }, { k: "Columns", v: p.cols.join(", ") }] : []),
        { k: "Size", v: bytes(i.bytes), plain: true },
        ...(s ? [{ k: "Scans", v: num(s.scans), plain: true }, { k: "Tuples read", v: num(s.reads), plain: true }] : []),
        ...(hints.get(i.name) ?? []).map((h) => ({ k: "Hint", v: <HintPill h={h} />, plain: true })),
      ],
    };
  }

  const searchBox = (
    <span className="dq-find">
      <SearchField value={find} onChange={setFind} placeholder={`Search ${label.toLowerCase()}  /`} label={`Search ${label.toLowerCase()}`} />
    </span>
  );

  const main =
    tab === "diagram" ? null : (
      <Card
        title={label}
        info={tab === "roles" ? "anon, authenticated and service_role are the API's roles: Forkbase runs requests as them. The pg_* system roles are hidden; search to see them." : undefined}
        count={db.data && !failed ? (f || pick ? `${num(list.filter(keep).length)} of ${num(list.length)}` : num(list.length)) : undefined}
        flush
        actions={<div className="dt-tools">{searchBox}</div>}
      >
        {kindDefs && (
          <div className="dt-tabs">
            <Tabs
              small
              label={`Filter ${label.toLowerCase()}`}
              value={kind}
              onChange={setKind}
              tabs={[{ id: "all", label: "All", n: list.length }, ...kindDefs.map((k) => ({ id: k.id, label: k.label, n: list.filter(k.test).length }))]}
            />
          </div>
        )}
        <div className="scroll" tabIndex={0} role="region" aria-label={label}>
          {tab === "indexes" && (
            <ObjTable
              head={[{ label: "Index", sort: "name" }, { label: "Table", sort: "table" }, { label: "Kind", sort: "kind" }, ...(cat.indexes ? [{ label: "Scans", sort: "scans", right: true }] : []), { label: "Size", sort: "bytes", right: true }]}
              loading={!db.data}
              rows={(idx ?? []).filter(keep).filter((i) => match(i.name, i.table, i.definition)).map((i) => {
                const s = cat.indexes?.get(i.name);
                return {
                  key: i.name,
                  vals: { name: i.name, table: i.table, kind: i.primary ? 0 : i.unique ? 1 : 2, scans: s?.scans ?? null, bytes: i.bytes },
                  onOpen: () => setOpen(idxOpen(i)),
                  cells: [
                    <>
                      <div className="t mono">{i.name} {(hints.get(i.name) ?? []).map((h) => <HintPill key={h.kind} h={h} />)}</div>
                      <div className="sub mono">{i.definition.replace(/^CREATE (UNIQUE )?INDEX \S+ ON /, "")}</div>
                    </>,
                    <Link key="t" className="mono" href={`/tables/?t=${schema}.${i.table}`} onClick={(e) => e.stopPropagation()}>{i.table}</Link>,
                    i.primary ? <Pill tone="brand">primary key</Pill> : i.unique ? <Pill>unique</Pill> : <span className="muted">index</span>,
                    ...(cat.indexes ? [<span key="s" className={`num ${s?.scans ? "" : "muted"}`}>{s ? num(s.scans) : "—"}</span>] : []),
                    <SizeCell key="b" n={i.bytes} max={idxMax} />,
                  ],
                };
              })}
              empty={f || pick ? "No indexes match" : "No indexes"}
            />
          )}
          {tab === "views" && (
            <ObjTable
              head={[{ label: "View", sort: "name" }, { label: "Kind", sort: "kind" }, ...(cat.tables ? [{ label: "Size", sort: "bytes", right: true }] : [])]}
              loading={!db.data}
              rows={(views ?? []).filter(keep).filter((v) => match(v.name, v.definition)).map((v) => {
                const st = cat.tables?.find((t) => t.name === v.name);
                return {
                  key: v.name,
                  vals: { name: v.name, kind: v.materialized ? 1 : 0, bytes: st?.total ?? null },
                  onOpen: () =>
                    setOpen({
                      title: v.name,
                      sql: `create ${v.materialized ? "materialized " : ""}view ${schema}.${v.name} as\n${(v.definition ?? "").trim()}`,
                      drop: { what: v.materialized ? "materialized view" : "view", sql: `drop ${v.materialized ? "materialized " : ""}view ${qi(schema)}.${qi(v.name)}` },
                      facts: [
                        { k: "Kind", v: v.materialized ? "materialized" : "view", plain: true },
                        { k: "REST", v: schemaTables.some((t) => t.view && t.name === v.name) ? `/rest/v1/${v.name}` : "not served" },
                        ...(st ? [{ k: "Size", v: bytes(st.total), plain: true }] : []),
                      ],
                    }),
                  cells: [
                    <><div className="t mono">{v.name}</div><div className="sub mono">{(v.definition ?? "").replace(/\s+/g, " ").trim().slice(0, 120)}</div></>,
                    v.materialized ? <Pill>materialized</Pill> : <span className="muted">view</span>,
                    ...(cat.tables ? [<span key="s" className="num muted">{st ? bytes(st.total) : "—"}</span>] : []),
                  ],
                };
              })}
              empty={f || pick ? "No views match" : "No views"}
            />
          )}
          {tab === "functions" && (
            <ObjTable
              head={[{ label: "Function", sort: "name" }, { label: "Returns", sort: "returns" }, { label: "Language", sort: "language" }, { label: "Security", sort: "sec" }]}
              loading={!db.data}
              rows={(fns ?? []).filter(keep).filter((x) => match(x.name, x.arguments, x.returns)).map((x) => ({
                key: `${x.name}(${x.arguments})`,
                vals: { name: x.name, returns: x.returns, language: x.language, sec: x.security_definer ? 1 : 0 },
                onOpen: x.definition
                  ? () =>
                      setOpen({
                        title: `${x.name}(${x.arguments ?? ""})`,
                        sql: x.definition!,
                        drop: x.kind === "function" || x.kind === "procedure" ? { what: x.kind, sql: `drop ${x.kind} ${qi(schema)}.${qi(x.name)}(${argTypes(x.arguments ?? "")})` } : undefined,
                        facts: [
                          { k: "Kind", v: x.kind, plain: true },
                          { k: "Arguments", v: x.arguments || "none" },
                          { k: "Returns", v: x.returns ?? "—" },
                          { k: "Language", v: x.language },
                          { k: "Security", v: x.security_definer ? "definer (runs as its owner)" : "invoker", plain: true },
                        ],
                      })
                  : undefined,
                cells: [
                  <><div className="t mono">{x.name}<span className="muted">({x.arguments})</span></div>{x.kind !== "function" && <div className="sub">{x.kind}</div>}</>,
                  <span className="mono muted">{x.returns ?? "—"}</span>,
                  <span className="mono">{x.language}</span>,
                  x.security_definer ? <Pill tone="held">definer</Pill> : <span className="muted">invoker</span>,
                ],
              }))}
              empty={f || pick ? "No functions match" : "No functions"}
            />
          )}
          {tab === "triggers" && (
            <ObjTable
              head={[{ label: "Trigger", sort: "name" }, { label: "Table", sort: "table" }, { label: "Timing", sort: "timing" }, { label: "State", sort: "state" }]}
              loading={!db.data}
              rows={(trg ?? []).filter(keep).filter((x) => match(x.name, x.table, x.definition)).map((x) => {
                const timing = /\b(BEFORE|AFTER|INSTEAD OF)\s+(.+?)\s+ON\s/i.exec(x.definition);
                const fn = /EXECUTE (?:FUNCTION|PROCEDURE)\s+(.+)$/i.exec(x.definition)?.[1];
                return {
                  key: `${x.table}.${x.name}`,
                  vals: { name: x.name, table: x.table, timing: timing?.[0] ?? "", state: x.enabled ? 0 : 1 },
                  onOpen: () =>
                    setOpen({
                      title: x.name,
                      sql: x.definition + ";",
                      drop: { what: "trigger", sql: `drop trigger ${qi(x.name)} on ${qi(schema)}.${qi(x.table)}` },
                      facts: [
                        { k: "Table", v: <Link href={`/tables/?t=${encodeURIComponent(`${schema}.${x.table}`)}`}>{x.table}</Link> },
                        ...(timing ? [{ k: "When", v: `${timing[1].toLowerCase()} ${timing[2].toLowerCase()}`, plain: true }] : []),
                        ...(fn ? [{ k: "Runs", v: fn }] : []),
                        { k: "State", v: x.enabled ? "enabled" : "disabled", plain: true },
                      ],
                    }),
                  cells: [
                    <><div className="t mono">{x.name}</div><div className="sub mono">{fn ?? x.definition.replace(/^CREATE (CONSTRAINT )?TRIGGER \S+ /, "")}</div></>,
                    <Link key="t" className="mono" href={`/tables/?t=${schema}.${x.table}`} onClick={(e) => e.stopPropagation()}>{x.table}</Link>,
                    <span key="w" className="muted">{timing ? `${timing[1].toLowerCase()} ${timing[2].toLowerCase()}` : "—"}</span>,
                    x.enabled ? <Pill tone="ok-p">enabled</Pill> : <Pill>disabled</Pill>,
                  ],
                };
              })}
              empty={f || pick ? "No triggers match" : "No triggers"}
            />
          )}
          {tab === "enums" && (
            <ObjTable
              head={[{ label: "Type", sort: "name" }, { label: "Values" }, { label: "Count", sort: "count", right: true }, { label: "Used by", sort: "used", right: true }]}
              loading={!db.data}
              rows={(enums ?? []).filter((x) => match(x.name, ...x.values)).map((x) => {
                const use = enumUse.get(x.name) ?? [];
                return {
                  key: x.name,
                  vals: { name: x.name, count: x.values.length, used: use.length },
                  onOpen: () =>
                    setOpen({
                      title: x.name,
                      drop: { what: "enum type", sql: `drop type ${qi(schema)}.${qi(x.name)}` },
                      sql: `create type ${schema}.${x.name} as enum (${x.values.map((v) => `'${v.replace(/'/g, "''")}'`).join(", ")});`,
                      facts: [
                        { k: "Values", v: num(x.values.length), plain: true },
                        ...use.map((u) => ({ k: "Column", v: <Link href={`/tables/?t=${encodeURIComponent(`${schema}.${u.table}`)}`}>{`${u.table}.${u.column}`}</Link> })),
                      ],
                    }),
                  cells: [
                    <div key="n" className="t mono">{x.name}</div>,
                    <span key="v" className="gap2" style={{ flexWrap: "wrap" }}>{x.values.map((v) => <Pill key={v}>{v}</Pill>)}</span>,
                    <span key="c" className="num muted">{x.values.length}</span>,
                    <span key="u" className={`num ${use.length ? "" : "muted"}`} title={use.map((u) => `${u.table}.${u.column}`).join(", ")}>{tables.data ? num(use.length) : "—"}</span>,
                  ],
                };
              })}
              empty={f ? "No enum types match" : "No enum types"}
            />
          )}
          {tab === "roles" && (
            <ObjTable
              head={[{ label: "Role", sort: "name" }, { label: "Can log in", sort: "login" }, { label: "Row level security", sort: "rls" }, { label: "Rights" }]}
              loading={!db.data}
              rows={(roles ?? []).filter((r) => !r.system || f).filter(keep).filter((r) => match(r.name)).map((r) => ({
                key: r.name,
                vals: { name: r.name, login: r.login ? 0 : 1, rls: r.bypass_rls || r.superuser ? 0 : 1 },
                cells: [
                  <><span className="t mono">{r.name}</span> {r.forkbase && <Pill tone="brand">API</Pill>}</>,
                  r.login ? "yes" : <span className="muted">no</span>,
                  r.bypass_rls || r.superuser ? <Pill tone="held">bypasses</Pill> : <span className="muted">applies</span>,
                  <span className="muted">{[r.superuser && "superuser", r.create_role && "create role", r.create_db && "create database"].filter(Boolean).join(", ") || "—"}</span>,
                ],
              }))}
              empty={f || pick ? "No roles match" : "No roles"}
            />
          )}
        </div>
      </Card>
    );

  if (tab === "diagram")
    return (
      <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />} full>
        {!tables.data ? (
          tables.error ? <div className="ag-pad"><Failed error={tables.error} what="the tables" /></div> : <div className="vz-load" aria-busy="true" />
        ) : schemaTables.length ? (
          <Visualiser tables={schemaTables} schema={schema} schemas={schemas} onSchema={(v) => setQ({ schema: v })} />
        ) : (
          <div className="vz-empty">
            <Select label="Schema" value={schema} onChange={(v) => setQ({ schema: v })} options={schemas.map((s) => ({ value: s, label: s }))} mono width={200} />
            <Empty icon="table" title={served ? `No tables in ${schema}` : `${schema} isn't served over REST`}>
              {served ? <>Make one in the <Link href="/tables/" style={{ textDecoration: "underline" }}>table editor</Link>.</> : <>The visualiser shows the schemas in <code className="inline">rest.schemas</code>.</>}
            </Empty>
          </div>
        )}
      </Frame>
    );
  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title={label}
        facts={
          <>
            <Fact label="Schema"><span className="mono">{schema}</span></Fact>
            <Fact label="REST" tone={served ? undefined : "warn"}>{served ? "served" : "not served"}</Fact>
            {stats.data?.db_bytes != null && <Fact label="Database">{bytes(stats.data.db_bytes)}</Fact>}
            {tBytes !== null && <Fact label="This schema">{bytes(tBytes)}</Fact>}
            <Fact label="Schemas">{num(schemas.length)}</Fact>
          </>
        }
      >
        <Select label="Schema" value={schema} onChange={(v) => setQ({ schema: v })} options={schemas.map((s) => ({ value: s, label: s }))} mono width={180} />
        <Btn kind="ghost" iconOnly icon="refresh" aria-label="Read the catalog again" disabled={db.loading} onClick={reload} />
        <Link className="btn" href={sqlLink(SQL_HINT[tab])}>New in SQL</Link>
      </ConsoleHead>

      {kpis[tab]}

      <Failed error={db.error ?? tables.error} what="the database" />
      {failed && <Callout tone="bad" title="The database didn't answer this">{failed}</Callout>}
      {side[tab] ? (
        <div className="ov-grid dq-grid">
          {main}
          <div className="dq-side">{side[tab]}</div>
        </div>
      ) : (
        main
      )}
      <Sheet
        open={!!open}
        onClose={() => setOpen(null)}
        title={open?.title ?? ""}
        wide
        foot={
          open && (
            <>
              {admin && open.drop && <Btn kind="danger" icon="trash" onClick={() => void dropIt(open)}>Delete</Btn>}
              <Link className="btn" href={sqlLink(open.sql)}>Open in SQL editor</Link>
              <span className="sp" />
              <Copy text={open.sql} label="SQL" show="Copy SQL" />
            </>
          )
        }
      >
        {open && (
          <div className="dq-def">
            {open.facts && <KeyList rows={open.facts} />}
            <pre className="code" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(open.sql) }} />
          </div>
        )}
      </Sheet>
    </Frame>
  );
}

function count(xs: string[]): [string, number][] {
  const m = new Map<string, number>();
  for (const x of xs) m.set(x, (m.get(x) ?? 0) + 1);
  return [...m.entries()].sort((a, b) => b[1] - a[1]);
}

function HintPill({ h }: { h: Hint }) {
  const text = h.kind === "duplicate" ? `duplicate of ${h.of}` : h.kind === "covered" ? `covered by ${h.of}` : "never scanned";
  return <Pill tone={h.kind === "unused" ? "" : "held"}>{text}</Pill>;
}

function SizeCell({ n, max }: { n: number | null; max: number }) {
  return (
    <span className="dq-size">
      <span className="dq-size-t" aria-hidden="true"><i style={{ width: `${((n ?? 0) / max) * 100}%` }} /></span>
      <span className="num muted">{n === null ? "—" : bytes(n)}</span>
    </span>
  );
}

function SizeList({ rows }: { rows: { name: string; n: number }[] }) {
  if (!rows.length) return <div className="dt-empty">Nothing stored.</div>;
  const max = Math.max(1, ...rows.map((r) => r.n));
  return (
    <ul className="qbars dt-sizes" style={{ ["--qlw" as string]: "14ch" }}>
      {[...rows].sort((a, b) => b.n - a.n).slice(0, 8).map((r) => (
        <li key={r.name}>
          <div className="q-row">
            <span className="q-l ellipsis mono">{r.name}</span>
            <span className="q-bar"><i style={{ width: `${(r.n / max) * 100}%`, minWidth: r.n ? 3 : 0, background: "var(--chart-3)" }} /></span>
            <b className="num">{bytes(r.n)}</b>
          </div>
        </li>
      ))}
    </ul>
  );
}

/** Each table's size, estimated rows, how it is read (index vs sequential scans) and dead rows waiting for vacuum. */
function TableStats({ stats, tables, idx, schema }: { stats: TStat[]; tables: Table[]; idx: Idx[] | null; schema: string }) {
  const [sort, setSort] = useState<{ k: keyof TStat | "idxn" | "seqShare"; asc: boolean }>({ k: "total", asc: false });
  const max = Math.max(1, ...stats.map((s) => s.total));
  const rows = stats
    .filter((s) => s.kind !== "m")
    .map((s) => {
      const reads = (s.seq ?? 0) + (s.idx ?? 0);
      return { ...s, idxn: idx ? idx.filter((i) => i.table === s.name).length : 0, seqShare: reads ? (s.seq ?? 0) / reads : null, served: tables.some((t) => t.name === s.name) };
    })
    .sort((a, b) => {
      const [x, y] = [a[sort.k], b[sort.k]];
      const c = typeof x === "string" || typeof y === "string" ? String(x ?? "").localeCompare(String(y ?? "")) : (Number(x ?? -1) - Number(y ?? -1));
      return sort.asc ? c : -c;
    });
  const th = (k: typeof sort.k, label: string, right = true) => (
    <th className={right ? "right" : undefined} aria-sort={sort.k === k ? (sort.asc ? "ascending" : "descending") : undefined}>
      <button className="dt-th-btn" onClick={() => setSort(sort.k === k ? { k, asc: !sort.asc } : { k, asc: k === "name" })}>
        {label}
        {sort.k === k && <Icon name={sort.asc ? "up" : "down"} size={12} />}
      </button>
    </th>
  );
  return (
    <Card title="Tables" count={num(rows.length)} info="Sizes include indexes and TOAST. Rows are the planner's estimate (pg_class.reltuples), refreshed by analyze. Scans and dead rows count since statistics were last reset." flush>
      <div className="scroll" tabIndex={0} role="region" aria-label="Table statistics">
        <table className="dt-table dq-stats">
          <thead>
            <tr>
              {th("name", "Table", false)}
              {th("est", "Rows (est.)")}
              {th("total", "Size")}
              {th("idxn", "Indexes")}
              {th("seqShare", "Sequential reads")}
              {th("dead", "Dead rows")}
              {th("analyze", "Analyzed", false)}
            </tr>
          </thead>
          <tbody>
            {rows.map((s) => (
              <tr key={s.name}>
                <td>
                  <Link className="t mono" href={`/tables/?t=${encodeURIComponent(`${schema}.${s.name}`)}`}>{s.name}</Link>
                  {!s.served && <span className="muted"> not served</span>}
                </td>
                <td className="right num">{s.est === null ? <span className="muted">not analyzed</span> : num(s.est)}</td>
                <td className="right"><SizeCell n={s.total} max={max} /></td>
                <td className="right num">{num(s.idxn)}</td>
                <td className="right num">
                  {s.seqShare === null ? <span className="muted">no reads</span> : <span className={s.seqShare > 0.5 && (s.est ?? 0) > 10_000 ? "dq-warn" : undefined} title={`${num(s.seq)} sequential, ${num(s.idx)} index scans`}>{Math.round(s.seqShare * 100)}%</span>}
                </td>
                <td className="right num">
                  {s.dead === null ? "—" : <span className={s.live && s.dead > s.live * 0.2 && s.dead > 1000 ? "dq-warn" : "muted"}>{num(s.dead)}</span>}
                </td>
                <td className="muted">{s.analyze ? ago(s.analyze) : "never"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Card>
  );
}

/** Tables by how many foreign keys in the schema point at them. */
function Referenced({ tables }: { tables: Table[] }) {
  const by = new Map<string, number>();
  for (const t of tables) for (const fk of t.fks) if (fk.schema === t.schema || tables.some((x) => x.schema === fk.schema && x.name === fk.table)) by.set(`${fk.schema}.${fk.table}`, (by.get(`${fk.schema}.${fk.table}`) ?? 0) + 1);
  const rows = [...by.entries()].sort((a, b) => b[1] - a[1]).slice(0, 8);
  if (!rows.length) return <div className="dt-empty">No foreign keys in this schema.</div>;
  return <BarList labelWidth="14ch" rows={rows.map(([k, n]) => ({ key: k, label: <span className="mono">{k.split(".")[1]}</span>, n, color: "var(--chart-2)", href: `/tables/?t=${encodeURIComponent(k)}` }))} />;
}

/** The bytes of each table's indexes, summed, largest first. */
function IndexSizes({ idx, schema }: { idx: { table: string; bytes: number | null }[] | null; schema: string }) {
  if (!idx) return <div className="dt-empty">…</div>;
  const by = new Map<string, number>();
  for (const i of idx) by.set(i.table, (by.get(i.table) ?? 0) + (i.bytes ?? 0));
  const rows = [...by.entries()].sort((a, b) => b[1] - a[1]).slice(0, 8);
  if (!rows.length) return <div className="dt-empty">No indexes in this schema.</div>;
  const max = Math.max(1, ...rows.map((r) => r[1]));
  return (
    <ul className="qbars dt-sizes" style={{ ["--qlw" as string]: "14ch" }}>
      {rows.map(([t, b]) => (
        <li key={t}>
          <Link href={`/tables/?t=${encodeURIComponent(`${schema}.${t}`)}`}>
            <span className="q-l ellipsis mono">{t}</span>
            <span className="q-bar"><i style={{ width: `${(b / max) * 100}%`, minWidth: b ? 3 : 0, background: "var(--chart-3)" }} /></span>
            <b className="num">{bytes(b)}</b>
          </Link>
        </li>
      ))}
    </ul>
  );
}

type Col = { label: ReactNode; sort?: string; right?: boolean };
type Row = { key: string; cells: ReactNode[]; onOpen?: () => void; vals?: Record<string, string | number | null> };

/** A catalog table: sortable by any header with a sort key, rows open a side sheet, arrow keys move between rows. */
function ObjTable({ head, rows, loading, empty }: { head: Col[]; rows: Row[]; loading: boolean; empty: string }) {
  const [sort, setSort] = useState<{ k: string; asc: boolean } | null>(null);
  const sorted = useMemo(() => {
    if (!sort) return rows;
    return [...rows].sort((a, b) => {
      const [x, y] = [a.vals?.[sort.k] ?? null, b.vals?.[sort.k] ?? null];
      if (x === y) return 0;
      if (x === null) return 1;
      if (y === null) return -1;
      const c = typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y));
      return sort.asc ? c : -c;
    });
  }, [rows, sort]);
  return (
    <>
      <table className="dt-table">
        <thead>
          <tr>
            {head.map((h, i) => (
              <th key={i} className={h.right ? "right" : undefined} aria-sort={h.sort && sort?.k === h.sort ? (sort.asc ? "ascending" : "descending") : undefined}>
                {h.sort ? (
                  <button className="dt-th-btn" onClick={() => setSort(sort && sort.k === h.sort ? (sort.asc ? { k: h.sort!, asc: false } : null) : { k: h.sort!, asc: !h.right })}>
                    {h.label}
                    {sort?.k === h.sort && <Icon name={sort.asc ? "up" : "down"} size={12} />}
                  </button>
                ) : (
                  h.label
                )}
              </th>
            ))}
          </tr>
        </thead>
        {loading ? (
          <LoadingRows cols={head.length} />
        ) : (
          <tbody className={rows.some((r) => r.onOpen) ? "runs" : undefined}>
            {sorted.map((r) => (
              <tr
                key={r.key}
                tabIndex={r.onOpen ? 0 : undefined}
                onClick={r.onOpen}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && r.onOpen) r.onOpen();
                  const to = e.key === "ArrowDown" ? e.currentTarget.nextElementSibling : e.key === "ArrowUp" ? e.currentTarget.previousElementSibling : null;
                  if (to instanceof HTMLElement) {
                    e.preventDefault();
                    to.focus();
                  }
                }}
              >
                {r.cells.map((c, i) => <td key={i} className={head[i]?.right ? "right" : undefined}>{c}</td>)}
              </tr>
            ))}
          </tbody>
        )}
      </table>
      {!loading && !rows.length && <Empty icon="db" title={empty} />}
    </>
  );
}
