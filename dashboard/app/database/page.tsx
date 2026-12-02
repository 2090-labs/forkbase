"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { DatabaseMenu, DB_TABS } from "@/components/menus";
import { SchemaDiagram } from "@/components/diagram";
import { Callout, Copy, Empty, Failed, LoadingRows, PageHead, Pill, SearchField, Select, Sheet } from "@/components/ui";
import { Table } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { bytes, highlight } from "@/lib/format";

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

const SUB: Record<Tab, string> = {
  diagram: "Tables and the foreign keys between them. Click a table to open it.",
  indexes: "Every index on the schema's tables, with its definition and size.",
  views: "Views and materialized views, with the query each one runs.",
  functions: "Functions and procedures, with their source.",
  triggers: "Triggers on the schema's tables (Forkbase's realtime trigger among them).",
  enums: "Enum types and their values, in order.",
  roles: "The database's roles. anon, authenticated and service_role are the API's; Forkbase runs requests as them.",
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
  const [find, setFind] = useState("");
  const [open, setOpen] = useState<{ title: string; sql: string } | null>(null);
  const label = DB_TABS.find(([id]) => id === tab)?.[1] ?? "Database";
  const section = tab === "diagram" ? null : (db.data?.[tab] as Section<any> | undefined);
  const failed = section && !Array.isArray(section) ? section.error : null;
  const f = find.trim().toLowerCase();
  const match = (...s: (string | null | undefined)[]) => !f || s.some((x) => (x ?? "").toLowerCase().includes(f));
  const schemaTables = useMemo(() => (tables.data?.tables ?? []).filter((t) => t.schema === schema), [tables.data, schema]);
  const schemas = db.data?.schemas?.length ? db.data.schemas : project.schemas;

  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />} wide={tab === "diagram"}>
      <PageHead title={label} sub={SUB[tab]}>
        <Select
          label="Schema"
          value={schema}
          onChange={(v) => setQ({ schema: v })}
          options={schemas.map((s) => ({ value: s, label: s }))}
          mono
          width={180}
        />
      </PageHead>
      <Failed error={db.error ?? tables.error} what="the database" />
      {failed && <Callout tone="bad" title="The database didn't answer this">{failed}</Callout>}
      {tab === "diagram" ? (
        !tables.data ? (
          <div className="card"><table><LoadingRows cols={3} /></table></div>
        ) : schemaTables.length ? (
          <>
            {!project.schemas.includes(schema) && <Callout tone="info" title={`${schema} isn't served over REST`}>Only the schemas in <code className="inline">rest.schemas</code> show here.</Callout>}
            <SchemaDiagram tables={schemaTables} />
          </>
        ) : (
          <div className="card">
            <Empty icon="table" title={project.schemas.includes(schema) ? `No tables in ${schema}` : `${schema} isn't served over REST`}>
              {project.schemas.includes(schema) ? <>Make one in the <Link href="/tables/" style={{ textDecoration: "underline" }}>table editor</Link>.</> : <>The diagram shows the schemas in <code className="inline">rest.schemas</code>.</>}
            </Empty>
          </div>
        )
      ) : (
        <>
          <div className="toolbar">
            <SearchField value={find} onChange={setFind} placeholder={`Search ${label.toLowerCase()}`} label={`Search ${label.toLowerCase()}`} />
            <span className="sp" />
            <span className="muted hide-sm">New ones in the <Link href={`/sql/?q=${encodeURIComponent(SQL_HINT[tab])}`} style={{ textDecoration: "underline" }}>SQL editor</Link></span>
          </div>
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label={label}>
              {tab === "indexes" && (
                <ObjTable head={["Index", "Table", "Kind", "Size"]} right={3} loading={!db.data} cols={4}
                  rows={(rows(db.data?.indexes) ?? []).filter((i) => match(i.name, i.table, i.definition)).map((i) => ({
                    key: i.name,
                    onOpen: () => setOpen({ title: i.name, sql: i.definition + ";" }),
                    cells: [
                      <><div className="t mono">{i.name}</div><div className="sub mono">{i.definition.replace(/^CREATE (UNIQUE )?INDEX \S+ ON /, "")}</div></>,
                      <Link key="t" className="mono" href={`/tables/?t=${schema}.${i.table}`}>{i.table}</Link>,
                      i.primary ? <Pill tone="brand">primary key</Pill> : i.unique ? <Pill>unique</Pill> : <span className="muted">index</span>,
                      <span className="num muted">{i.bytes === null ? "—" : bytes(i.bytes)}</span>,
                    ],
                  }))}
                  empty="No indexes"
                />
              )}
              {tab === "views" && (
                <ObjTable head={["View", "Kind"]} loading={!db.data} cols={2}
                  rows={(rows(db.data?.views) ?? []).filter((v) => match(v.name, v.definition)).map((v) => ({
                    key: v.name,
                    onOpen: () => setOpen({ title: v.name, sql: `create ${v.materialized ? "materialized " : ""}view ${schema}.${v.name} as\n${(v.definition ?? "").trim()}` }),
                    cells: [
                      <><div className="t mono">{v.name}</div><div className="sub mono">{(v.definition ?? "").replace(/\s+/g, " ").trim().slice(0, 120)}</div></>,
                      v.materialized ? <Pill>materialized</Pill> : <span className="muted">view</span>,
                    ],
                  }))}
                  empty="No views"
                />
              )}
              {tab === "functions" && (
                <ObjTable head={["Function", "Returns", "Language", "Security"]} loading={!db.data} cols={4}
                  rows={(rows(db.data?.functions) ?? []).filter((x) => match(x.name, x.arguments, x.returns)).map((x) => ({
                    key: `${x.name}(${x.arguments})`,
                    onOpen: x.definition ? () => setOpen({ title: `${x.name}(${x.arguments ?? ""})`, sql: x.definition! }) : undefined,
                    cells: [
                      <><div className="t mono">{x.name}<span className="muted">({x.arguments})</span></div>{x.kind !== "function" && <div className="sub">{x.kind}</div>}</>,
                      <span className="mono muted">{x.returns ?? "—"}</span>,
                      <span className="mono">{x.language}</span>,
                      x.security_definer ? <Pill tone="held">definer</Pill> : <span className="muted">invoker</span>,
                    ],
                  }))}
                  empty="No functions"
                />
              )}
              {tab === "triggers" && (
                <ObjTable head={["Trigger", "Table", "State"]} loading={!db.data} cols={3}
                  rows={(rows(db.data?.triggers) ?? []).filter((x) => match(x.name, x.table, x.definition)).map((x) => ({
                    key: `${x.table}.${x.name}`,
                    onOpen: () => setOpen({ title: x.name, sql: x.definition + ";" }),
                    cells: [
                      <><div className="t mono">{x.name}</div><div className="sub mono">{x.definition.replace(/^CREATE (CONSTRAINT )?TRIGGER \S+ /, "")}</div></>,
                      <Link key="t" className="mono" href={`/tables/?t=${schema}.${x.table}`}>{x.table}</Link>,
                      x.enabled ? <Pill tone="ok-p">enabled</Pill> : <Pill>disabled</Pill>,
                    ],
                  }))}
                  empty="No triggers"
                />
              )}
              {tab === "enums" && (
                <ObjTable head={["Type", "Values"]} loading={!db.data} cols={2}
                  rows={(rows(db.data?.enums) ?? []).filter((x) => match(x.name, ...x.values)).map((x) => ({
                    key: x.name,
                    onOpen: () => setOpen({ title: x.name, sql: `create type ${schema}.${x.name} as enum (${x.values.map((v) => `'${v.replace(/'/g, "''")}'`).join(", ")});` }),
                    cells: [
                      <div key="n" className="t mono">{x.name}</div>,
                      <span key="v" className="gap2" style={{ flexWrap: "wrap" }}>{x.values.map((v) => <Pill key={v}>{v}</Pill>)}</span>,
                    ],
                  }))}
                  empty="No enum types"
                />
              )}
              {tab === "roles" && (
                <ObjTable head={["Role", "Can log in", "Row level security", "Rights"]} loading={!db.data} cols={4}
                  rows={(rows(db.data?.roles) ?? []).filter((r) => !r.system || f).filter((r) => match(r.name)).map((r) => ({
                    key: r.name,
                    cells: [
                      <><span className="t mono">{r.name}</span> {r.forkbase && <Pill tone="brand">API</Pill>}</>,
                      r.login ? "yes" : <span className="muted">no</span>,
                      r.bypass_rls || r.superuser ? <Pill tone="held">bypasses</Pill> : <span className="muted">applies</span>,
                      <span className="muted">{[r.superuser && "superuser", r.create_role && "create role", r.create_db && "create database"].filter(Boolean).join(", ") || "—"}</span>,
                    ],
                  }))}
                  empty="No roles"
                />
              )}
            </div>
            {tab === "roles" && <div className="tfoot"><span>The pg_* system roles are hidden; search to see them.</span></div>}
          </div>
        </>
      )}
      <Sheet open={!!open} onClose={() => setOpen(null)} title={open?.title ?? ""} wide foot={open && <><span className="sp" /><Copy text={open.sql} label="SQL" show="Copy SQL" /></>}>
        {open && <pre className="code" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(open.sql) }} />}
      </Sheet>
    </Frame>
  );
}

function ObjTable({ head, rows, loading, cols, empty, right }: { head: string[]; rows: { key: string; cells: React.ReactNode[]; onOpen?: () => void }[]; loading: boolean; cols: number; empty: string; right?: number }) {
  return (
    <>
      <table>
        <thead>
          <tr>{head.map((h, i) => <th key={h} className={i === right ? "right" : undefined}>{h}</th>)}</tr>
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
