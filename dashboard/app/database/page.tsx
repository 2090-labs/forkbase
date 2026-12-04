"use client";

import "../data.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { DatabaseMenu, DB_TABS } from "@/components/menus";
import { SchemaDiagram } from "@/components/diagram";
import { Callout, Copy, Empty, Failed, Icon, LoadingRows, Num, Pill, SearchField, Select, Sheet, Tabs } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis } from "@/components/console";
import { Table } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { bytes, highlight, num } from "@/lib/format";

type Tab = (typeof DB_TABS)[number][0];
type Section<T> = T[] | { error: string };
type Db = {
  schema: string;
  schemas: string[];
  indexes: Section<{ table: string; name: string; definition: string; unique: boolean; primary: boolean; bytes: number | null }>;
  views: Section<{ name: string; materialized: boolean; definition: string | null }>;
  functions: Section<{ name: string; arguments: string | null; returns: string | null; language: string; kind: string; security_definer: boolean; definition: string | null }>;
  triggers: Section<{ name: string; table: string; definition: string; enabled: boolean }>;
  enums: Section<{ name: string; values: string[] }>;
  roles: Section<{ name: string; superuser: boolean; login: boolean; bypass_rls: boolean; create_role: boolean; create_db: boolean; system: boolean; forkbase: boolean }>;
};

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

export default function Database() {
  const { project } = useProject();
  const [q, setQ] = useQuery();
  const tab = (q.get("tab") as Tab) || "diagram";
  const schema = q.get("schema") || project.schemas[0] || "public";
  const db = useApi<Db>(`/platform/v1/database?schema=${encodeURIComponent(schema)}`);
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const stats = useApi<{ db_bytes: number | null }>("/platform/v1/stats?range=1h");
  const [find, setFind] = useState("");
  const [kind, setKind] = useState("all");
  const [bySize, setBySize] = useState(false);
  const [open, setOpen] = useState<{ title: string; sql: string } | null>(null);
  useEffect(() => {
    setKind("all");
    setFind("");
  }, [tab]);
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
  const tabHref = (t: Tab) => `/database/?tab=${t}&schema=${encodeURIComponent(schema)}`;
  const n = (s: unknown[] | null) => (s ? <Num n={s.length} /> : "—");

  const kinds: Partial<Record<Tab, { id: string; label: string; test: (x: any) => boolean }[]>> = {
    indexes: [
      { id: "primary", label: "Primary", test: (i) => i.primary },
      { id: "unique", label: "Unique", test: (i) => i.unique && !i.primary },
      { id: "plain", label: "Plain", test: (i) => !i.unique && !i.primary },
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

  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />} wide={tab === "diagram"}>
      <ConsoleHead
        title={label}
        facts={
          <>
            <Health ok={project.database.ok} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
            <Fact label="Schema"><span className="mono">{schema}</span></Fact>
            <Fact label="REST" tone={served ? undefined : "warn"}>{served ? "served" : "not served"}</Fact>
            {stats.data?.db_bytes != null && <Fact label="Size">{bytes(stats.data.db_bytes)}</Fact>}
          </>
        }
      >
        <Select label="Schema" value={schema} onChange={(v) => setQ({ schema: v })} options={schemas.map((s) => ({ value: s, label: s }))} mono width={180} />
        <Link className="btn" href={`/sql/?q=${encodeURIComponent(SQL_HINT[tab])}`}>New in SQL</Link>
      </ConsoleHead>

      <Kpis label={`The ${schema} schema`}>
        <Kpi label="Tables" value={tables.data ? <Num n={base.length} /> : "—"} sub={tables.data ? (noPk ? `${num(noPk)} without a primary key` : `${num(schemaTables.length - base.length)} views served`) : "…"} tone={noPk ? "warn" : undefined} href={tabHref("diagram")} />
        <Kpi label="Columns" value={tables.data ? <Num n={nCols} /> : "—"} sub={schemaTables.length ? `${(nCols / schemaTables.length).toFixed(1)} a table` : "no tables"} />
        <Kpi label="Foreign keys" value={tables.data ? <Num n={nFks} /> : "—"} sub={`${num(schemaTables.filter((t) => t.fks.length).length)} tables reference others`} href={tabHref("diagram")} />
        <Kpi label="Indexes" value={n(idx)} sub={idxBytes !== null ? `${bytes(idxBytes)} on disk` : "…"} href={tabHref("indexes")} />
        <Kpi label="Functions" value={n(fns)} sub={trg ? `${num(trg.length)} triggers` : "…"} href={tabHref("functions")} />
        <Kpi label="Views" value={n(views)} sub={enums ? `${num(enums.length)} enum types` : "…"} href={tabHref("views")} />
      </Kpis>

      <Failed error={db.error ?? tables.error} what="the database" />
      {failed && <Callout tone="bad" title="The database didn't answer this">{failed}</Callout>}
      {tab === "diagram" ? (
        !tables.data ? (
          <div className="card"><table><LoadingRows cols={3} /></table></div>
        ) : schemaTables.length ? (
          <>
            <Card title="Schema diagram" count={`${num(schemaTables.length)} tables, ${num(nFks)} links`} flush actions={<Link className="btn btn-sm" href="/tables/">Table editor</Link>}>
              <SchemaDiagram tables={schemaTables} />
            </Card>
            <div className="ov-grid3">
              <Card title="Columns by table" count={num(schemaTables.length)} flush>
                <BarList labelWidth="14ch" rows={[...schemaTables].sort((a, b) => b.columns.length - a.columns.length).slice(0, 8).map((t) => ({ key: t.name, label: <span className="mono">{t.name}</span>, n: t.columns.length, href: `/tables/?t=${encodeURIComponent(`${t.schema}.${t.name}`)}` }))} />
              </Card>
              <Card title="Most referenced" count={num(nFks)} flush>
                <Referenced tables={schemaTables} />
              </Card>
              <Card title="Index size by table" count={idxBytes !== null ? bytes(idxBytes) : undefined} flush actions={<Link className="btn btn-sm" href={tabHref("indexes")}>Indexes</Link>}>
                <IndexSizes idx={idx} schema={schema} />
              </Card>
            </div>
          </>
        ) : (
          <div className="card">
            <Empty icon="table" title={served ? `No tables in ${schema}` : `${schema} isn't served over REST`}>
              {served ? <>Make one in the <Link href="/tables/" style={{ textDecoration: "underline" }}>table editor</Link>.</> : <>The diagram shows the schemas in <code className="inline">rest.schemas</code>.</>}
            </Empty>
          </div>
        )
      ) : (
        <Card
          title={label}
          count={db.data && !failed ? (f || pick ? `${num(list.filter(keep).length)} of ${num(list.length)}` : num(list.length)) : undefined}
          flush
          actions={<div className="dt-tools"><SearchField value={find} onChange={setFind} placeholder={`Search ${label.toLowerCase()}`} label={`Search ${label.toLowerCase()}`} /></div>}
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
                head={["Index", "Table", "Kind", <button key="s" className="dt-th-btn" onClick={() => setBySize(!bySize)} aria-label="Sort by size">Size{bySize && <Icon name="down" size={12} />}</button>]}
                right={3}
                loading={!db.data}
                cols={4}
                rows={(idx ?? []).filter(keep).filter((i) => match(i.name, i.table, i.definition)).sort((a, b) => (bySize ? (b.bytes ?? 0) - (a.bytes ?? 0) : 0)).map((i) => ({
                  key: i.name,
                  onOpen: () => setOpen({ title: i.name, sql: i.definition + ";" }),
                  cells: [
                    <><div className="t mono">{i.name}</div><div className="sub mono">{i.definition.replace(/^CREATE (UNIQUE )?INDEX \S+ ON /, "")}</div></>,
                    <Link key="t" className="mono" href={`/tables/?t=${schema}.${i.table}`} onClick={(e) => e.stopPropagation()}>{i.table}</Link>,
                    i.primary ? <Pill tone="brand">primary key</Pill> : i.unique ? <Pill>unique</Pill> : <span className="muted">index</span>,
                    <span className="num muted">{i.bytes === null ? "—" : bytes(i.bytes)}</span>,
                  ],
                }))}
                empty={f || pick ? "No indexes match" : "No indexes"}
              />
            )}
            {tab === "views" && (
              <ObjTable head={["View", "Kind"]} loading={!db.data} cols={2}
                rows={(views ?? []).filter(keep).filter((v) => match(v.name, v.definition)).map((v) => ({
                  key: v.name,
                  onOpen: () => setOpen({ title: v.name, sql: `create ${v.materialized ? "materialized " : ""}view ${schema}.${v.name} as\n${(v.definition ?? "").trim()}` }),
                  cells: [
                    <><div className="t mono">{v.name}</div><div className="sub mono">{(v.definition ?? "").replace(/\s+/g, " ").trim().slice(0, 120)}</div></>,
                    v.materialized ? <Pill>materialized</Pill> : <span className="muted">view</span>,
                  ],
                }))}
                empty={f || pick ? "No views match" : "No views"}
              />
            )}
            {tab === "functions" && (
              <ObjTable head={["Function", "Returns", "Language", "Security"]} loading={!db.data} cols={4}
                rows={(fns ?? []).filter(keep).filter((x) => match(x.name, x.arguments, x.returns)).map((x) => ({
                  key: `${x.name}(${x.arguments})`,
                  onOpen: x.definition ? () => setOpen({ title: `${x.name}(${x.arguments ?? ""})`, sql: x.definition! }) : undefined,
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
              <ObjTable head={["Trigger", "Table", "State"]} loading={!db.data} cols={3}
                rows={(trg ?? []).filter(keep).filter((x) => match(x.name, x.table, x.definition)).map((x) => ({
                  key: `${x.table}.${x.name}`,
                  onOpen: () => setOpen({ title: x.name, sql: x.definition + ";" }),
                  cells: [
                    <><div className="t mono">{x.name}</div><div className="sub mono">{x.definition.replace(/^CREATE (CONSTRAINT )?TRIGGER \S+ /, "")}</div></>,
                    <Link key="t" className="mono" href={`/tables/?t=${schema}.${x.table}`} onClick={(e) => e.stopPropagation()}>{x.table}</Link>,
                    x.enabled ? <Pill tone="ok-p">enabled</Pill> : <Pill>disabled</Pill>,
                  ],
                }))}
                empty={f || pick ? "No triggers match" : "No triggers"}
              />
            )}
            {tab === "enums" && (
              <ObjTable head={["Type", "Values", "Count"]} right={2} loading={!db.data} cols={3}
                rows={(enums ?? []).filter((x) => match(x.name, ...x.values)).map((x) => ({
                  key: x.name,
                  onOpen: () => setOpen({ title: x.name, sql: `create type ${schema}.${x.name} as enum (${x.values.map((v) => `'${v.replace(/'/g, "''")}'`).join(", ")});` }),
                  cells: [
                    <div key="n" className="t mono">{x.name}</div>,
                    <span key="v" className="gap2" style={{ flexWrap: "wrap" }}>{x.values.map((v) => <Pill key={v}>{v}</Pill>)}</span>,
                    <span key="c" className="num muted">{x.values.length}</span>,
                  ],
                }))}
                empty={f ? "No enum types match" : "No enum types"}
              />
            )}
            {tab === "roles" && (
              <ObjTable head={["Role", "Can log in", "Row level security", "Rights"]} loading={!db.data} cols={4}
                rows={(roles ?? []).filter((r) => !r.system || f).filter(keep).filter((r) => match(r.name)).map((r) => ({
                  key: r.name,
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
          {tab === "roles" && <div className="dt-foot"><span>anon, authenticated and service_role are the API&apos;s; Forkbase runs requests as them. The pg_* system roles are hidden; search to see them.</span></div>}
        </Card>
      )}
      <Sheet open={!!open} onClose={() => setOpen(null)} title={open?.title ?? ""} wide foot={open && <><span className="sp" /><Copy text={open.sql} label="SQL" show="Copy SQL" /></>}>
        {open && <pre className="code" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(open.sql) }} />}
      </Sheet>
    </Frame>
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

function ObjTable({ head, rows, loading, cols, empty, right }: { head: React.ReactNode[]; rows: { key: string; cells: React.ReactNode[]; onOpen?: () => void }[]; loading: boolean; cols: number; empty: string; right?: number }) {
  return (
    <>
      <table className="dt-table">
        <thead>
          <tr>{head.map((h, i) => <th key={i} className={i === right ? "right" : undefined}>{h}</th>)}</tr>
        </thead>
        {loading ? (
          <LoadingRows cols={cols} />
        ) : (
          <tbody className={rows.some((r) => r.onOpen) ? "runs" : undefined}>
            {rows.map((r) => (
              <tr key={r.key} tabIndex={r.onOpen ? 0 : undefined} onClick={r.onOpen} onKeyDown={(e) => r.onOpen && e.key === "Enter" && r.onOpen()}>
                {r.cells.map((c, i) => <td key={i} className={i === right ? "right" : undefined}>{c}</td>)}
              </tr>
            ))}
          </tbody>
        )}
      </table>
      {!loading && !rows.length && <Empty icon="db" title={empty} />}
    </>
  );
}
