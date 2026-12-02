"use client";

import { Popover as PO } from "@animate-ui/react/primitives/radix-ui";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, MenuSec, useProject } from "@/components/shell";
import { Btn, Callout, Cli, Empty, Icon, Pill, SearchField, Sheet, Tabs, useConfirm, useToast, Select, Check, Menu, Failed } from "@/components/ui";
import { accessText, ColInfo, exposed, ColumnSheet, NewTableSheet, Structure, structure } from "@/components/schema";
import { call, Column, parseLossless, runSql, Table } from "@/lib/api";
import { ident, lit } from "@/lib/format";
import { useApi, useQuery } from "@/lib/hooks";
import { cell, num } from "@/lib/format";
import { useRouter } from "next/navigation";

const PAGE = 100;

export default function Tables() {
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const { project } = useProject();
  const [q, setQ] = useQuery();
  const [find, setFind] = useState("");
  const [making, setMaking] = useState(false);
  const list = tables.data?.tables ?? [];
  const cur = q.get("t");
  const table = list.find((t) => `${t.schema}.${t.name}` === cur) ?? (cur ? undefined : list[0]);
  const shown = list.filter((t) => t.name.toLowerCase().includes(find.toLowerCase()));
  useEffect(() => {
    document.title = `${table ? table.name : "Table editor"} · Forkbase`;
  }, [table]);
  const menu = (
    <>
      <MenuSec>
        <Btn icon="plus" style={{ width: "100%", justifyContent: "center", marginBottom: 12 }} onClick={() => setMaking(true)}>
          New table
        </Btn>
        <SearchField value={find} onChange={setFind} placeholder="Search tables" label="Search tables" />
      </MenuSec>
      <MenuSec label={`Tables · ${list.length}`}>
        {tables.loading && !list.length && <div className="menu-empty">Loading…</div>}
        {!tables.loading && !list.length && <div className="menu-empty">No tables yet.</div>}
        {shown.map((t) => {
          const id = `${t.schema}.${t.name}`;
          const on = table && `${table.schema}.${table.name}` === id;
          return (
            <a key={id} href={`?t=${encodeURIComponent(id)}`} aria-current={on ? "page" : undefined} onClick={(e) => { e.preventDefault(); setQ({ t: id }); }}>
              <Icon name={t.view ? "eye" : "table"} size={14} style={{ color: "var(--fg-lighter)" }} />
              <span className="tx mono">{t.schema === "public" ? t.name : id}</span>
            </a>
          );
        })}
      </MenuSec>
    </>
  );
  return (
    <Frame section="tables" menuTitle="Table editor" menu={menu} full>
      <h1 className="sr">Table editor</h1>
      {tables.error ? (
        <div style={{ padding: 40 }}><Callout tone="bad" title="Couldn't read the tables">{tables.error.message}</Callout></div>
      ) : table ? (
        <Editor
          key={`${table.schema}.${table.name}`}
          table={table}
          tables={list}
          onSchema={tables.reload}
          onGone={() => {
            setQ({ t: null });
            void tables.reload();
          }}
          onRenamed={(id) => {
            void tables.reload().then(() => setQ({ t: id }));
          }}
        />
      ) : tables.loading ? null : cur ? (
        <div style={{ padding: 40 }}><Empty icon="table" title={`No table ${cur}`}>It may have been dropped. Pick another on the left.</Empty></div>
      ) : (
        <div style={{ padding: 40 }}>
          <Empty icon="table" title="No tables yet">
            <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New table</Btn>
            <p style={{ marginTop: 12 }}>Tables in <code className="inline">public</code> are served at <code className="inline">/rest/v1</code>. Or write one in the <Link href="/sql/?new=table" style={{ textDecoration: "underline" }}>SQL editor</Link>.</p>
          </Empty>
        </div>
      )}
      <NewTableSheet
        open={making}
        onClose={() => setMaking(false)}
        schemas={project.schemas}
        tables={list}
        onDone={(id) => {
          setMaking(false);
          void tables.reload().then(() => setQ({ t: id }));
        }}
      />
    </Frame>
  );
}

type Row = Record<string, any>;
type Filter = { col: string; op: string; val: string } | null;

function Editor({ table, tables, onSchema, onGone, onRenamed }: { table: Table; tables: Table[]; onSchema: () => void; onGone: () => void; onRenamed: (id: string) => void }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [rows, setRows] = useState<Row[] | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [page, setPage] = useState(0);
  const [order, setOrder] = useState<{ col: string; asc: boolean } | null>(table.pk[0] ? { col: table.pk[0], asc: true } : null);
  const [sel, setSel] = useState<Set<number>>(new Set());
  const [edit, setEdit] = useState<Row | "new" | null>(null);
  const [tab, setTab] = useState<"data" | "definition">("data");
  const router = useRouter();
  const id = `${table.schema}.${table.name}`;
  const [filter, setFilter] = useState<Filter>(null);
  const [filterOpen, setFilterOpen] = useState(false);
  // bumped after a structure change: the rows are read again, and a sort or filter on a column that may be gone is dropped
  const [rev, setRev] = useState(0);
  const schemaChanged = () => {
    onSchema();
    setFilter(null);
    setOrder(null);
    setPage(0);
    setRev((n) => n + 1);
  };
  const prof = { "accept-profile": table.schema, "content-profile": table.schema };
  const path = `/rest/v1/${encodeURIComponent(table.name)}`;
  const filterQs = filter ? `&${encodeURIComponent(filter.col)}=${filter.op === "is" ? "is.null" : `${filter.op}.${encodeURIComponent(quoted(filter.op === "ilike" ? `*${filter.val}*` : filter.val))}`}` : "";

  const load = async () => {
    setErr(null);
    try {
      const o = order ? `&order=${encodeURIComponent(order.col)}.${order.asc ? "asc" : "desc"}` : "";
      const res = await call(`${path}?select=*&limit=${PAGE}&offset=${page * PAGE}${o}${filterQs}`, { headers: { ...prof, prefer: "count=exact" } });
      const range = res.headers.get("content-range");
      setTotal(range ? Number(range.split("/")[1]) : null);
      setRows(parseLossless(await res.text()));
      setSel(new Set());
    } catch (e: any) {
      setErr(e.message);
      setRows([]);
    }
  };
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [page, order, filterQs, rev]);

  const match = (r: Row) => table.pk.map((k) => `${encodeURIComponent(k)}=eq.${encodeURIComponent(quoted(cell(r[k])))}`).join("&");
  const remove = async () => {
    const picked = [...sel].map((i) => rows![i]);
    if (!table.pk.length) return toast.bad("This table has no primary key, so rows can't be picked out to delete.");
    const ok = await confirm({ title: `Delete ${picked.length} ${picked.length === 1 ? "row" : "rows"}?`, body: <>From <code className="inline">{table.schema}.{table.name}</code>. This can&apos;t be undone here.</>, ok: "Delete", danger: true });
    if (!ok) return;
    try {
      for (const r of picked) await call(`${path}?${match(r)}`, { method: "DELETE", headers: prof });
      toast.ok(`Deleted ${picked.length} ${picked.length === 1 ? "row" : "rows"}`);
      void load();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const from = total === 0 ? 0 : page * PAGE + 1;
  const to = page * PAGE + (rows?.length ?? 0);
  const last = total !== null ? Math.max(0, Math.ceil(total / PAGE) - 1) : page;
  const ro = table.view;

  return (
    <div className="editor">
      <div className="ed-bar">
        <Icon name={ro ? "eye" : "table"} size={14} style={{ color: "var(--fg-lighter)" }} />
        <span className="t">{table.schema}.{table.name}</span>
        {ro && <Pill>view</Pill>}
        <div style={{ marginLeft: 12 }}>
          <Tabs small label="Table view" value={tab} onChange={setTab} tabs={[{ id: "data", label: "Data" }, { id: "definition", label: "Structure" }]} />
        </div>
        <span className="sp" />
        <Btn kind="ghost" icon="shield" onClick={() => router.push(`/auth/policies/?t=${encodeURIComponent(id)}`)}>Policies</Btn>
        <Btn kind="ghost" icon="code" onClick={() => router.push(`/api/?t=${encodeURIComponent(id)}`)}>API</Btn>
        {tab === "data" && (
          <>
            {sel.size > 0 && (
              <Btn kind="danger" icon="trash" onClick={remove}>
                Delete {sel.size}
              </Btn>
            )}
            <PO.Root open={filterOpen} onOpenChange={setFilterOpen}>
              <PO.Trigger asChild>
              <button className="chip">
                <Icon name={filter ? "check" : "plus"} />
                {filter ? (
                  <>
                    <b className="mono">{filter.col}</b> {filter.op === "is" ? "is null" : `${filter.op} ${filter.val}`}
                  </>
                ) : (
                  "Filter"
                )}
              </button>
              </PO.Trigger>
              <PO.Portal>
                <PO.Content className="pop pop-form" align="end" sideOffset={6} aria-label="Filter rows">
                  <FilterBox cols={table.columns} value={filter} onDone={(f) => { setFilter(f); setPage(0); setFilterOpen(false); }} />
                </PO.Content>
              </PO.Portal>
            </PO.Root>
            <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void load()} />
            {!ro && (
              <Btn kind="primary" icon="plus" onClick={() => setEdit("new")}>
                Insert row
              </Btn>
            )}
          </>
        )}
      </div>
      {tab === "definition" ? (
        <Definition table={table} tables={tables} onSchema={schemaChanged} onGone={onGone} onRenamed={onRenamed} />
      ) : (
        <>
          {err && <div style={{ padding: 16 }}><Callout tone="bad" title="The REST API refused">{err}</Callout></div>}
          <div className="ed-grid" tabIndex={0} role="region" aria-label={`Rows of ${table.name}`}>
            <table>
              <thead>
                <tr>
                  <th className="sel">
                    <Check
                      label="Select all rows"
                      checked={!!rows?.length && sel.size === rows.length}
                      onChange={(v) => setSel(v && rows ? new Set(rows.map((_, i) => i)) : new Set())}
                    />
                  </th>
                  {table.columns.map((c) => (
                    <th key={c.name}>
                      <button
                        onClick={() => setOrder(order?.col === c.name ? { col: c.name, asc: !order.asc } : { col: c.name, asc: true })}
                        aria-label={`Sort by ${c.name}`}
                      >
                        {c.pk && <Icon name="key2" size={12} className="key" />}
                        {c.name}
                        <span className="ty">{c.type}</span>
                        {order?.col === c.name && <Icon name={order.asc ? "up" : "down"} size={12} />}
                      </button>
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {(rows ?? []).map((r, i) => (
                  <tr key={i} aria-selected={sel.has(i)} onDoubleClick={() => !ro && setEdit(r)}>
                    <td className="sel">
                      <Check
                        label={`Select row ${i + 1}`}
                        checked={sel.has(i)}
                        onChange={(v) => {
                          const n = new Set(sel);
                          v ? n.add(i) : n.delete(i);
                          setSel(n);
                        }}
                      />
                    </td>
                    {table.columns.map((c) => (
                      <td key={c.name} className={r[c.name] === null ? "null" : undefined} title={cell(r[c.name])}>
                        {cell(r[c.name])}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
            {rows && !rows.length && !err && (
              <Empty icon="table" title={filter ? "No rows match" : "This table is empty"}>
                {filter ? "Change or clear the filter." : ro ? "The view gives no rows." : "Insert a row, or load data with SQL."}
              </Empty>
            )}
          </div>
          <div className="ed-foot">
            <Btn small iconOnly icon="up" style={{ transform: "rotate(-90deg)" }} aria-label="Previous page" disabled={page === 0} onClick={() => setPage(page - 1)} />
            <span className="num">
              {rows ? `${num(from)}–${num(to)}` : "…"} of {total === null ? "…" : num(total)} {total === 1 ? "row" : "rows"}
            </span>
            <Btn small iconOnly icon="up" style={{ transform: "rotate(90deg)" }} aria-label="Next page" disabled={page >= last} onClick={() => setPage(page + 1)} />
            <span className="sp" />
            <span className="hide-sm">Double-click a row to edit it</span>
          </div>
        </>
      )}
      <RowSheet
        table={table}
        row={edit}
        onClose={() => setEdit(null)}
        onSaved={() => {
          setEdit(null);
          void load();
        }}
        prof={prof}
        path={path}
        match={match}
      />
    </div>
  );
}

function FilterBox({ cols, value, onDone }: { cols: Column[]; value: Filter; onDone: (f: Filter) => void }) {
  const [col, setCol] = useState(value?.col ?? cols[0]?.name ?? "");
  const [op, setOp] = useState(value?.op ?? "eq");
  const [val, setVal] = useState(value?.val ?? "");
  return (
    <form
      className="stack"
      style={{ width: 320 }}
      onSubmit={(e) => {
        e.preventDefault();
        onDone({ col, op, val });
      }}
    >
      <div className="gap2" style={{ flexWrap: "nowrap" }}>
        <Select mono label="Column" value={col} onChange={setCol} options={cols.map((c) => ({ value: c.name, label: c.name }))} />
        <Select
          label="Operator"
          value={op}
          onChange={setOp}
          width={120}
          options={[
            { value: "eq", label: "=" },
            { value: "neq", label: "≠" },
            { value: "gt", label: ">" },
            { value: "lt", label: "<" },
            { value: "ilike", label: "contains" },
            { value: "is", label: "is null" },
          ]}
        />
      </div>
      {op !== "is" && <input className="in mono" aria-label="Value" value={val} onChange={(e) => setVal(e.target.value)} placeholder="value" autoFocus />}
      <div className="gap2" style={{ justifyContent: "flex-end" }}>
        {value && <Btn kind="ghost" onClick={() => onDone(null)}>Clear</Btn>}
        <Btn type="submit" kind="primary">Apply</Btn>
      </div>
    </form>
  );
}

/**
 * A filter value in the REST grammar's quotes, so it matches exactly: unquoted values are trimmed and lose surrounding
 * quotes there, which could make an edit or delete hit a different row.
 */
function quoted(v: string): string {
  return `"${v.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

/** Text-like types, where an empty string is a value of its own. */
const TEXTY = /^(text|character|varchar|char|citext|name|bpchar)/;

/** A form value as JSON for the column's type. */
function typed(c: Column, v: string): any {
  const t = c.type.toLowerCase();
  // arrays and JSON first: `integer[]` must not take the scalar number branch
  if (t === "json" || t === "jsonb" || t.endsWith("[]") || t === "array") {
    try {
      return JSON.parse(v);
    } catch {
      return v;
    }
  }
  if (/^(smallint|integer|bigint|numeric|real|double precision|decimal)/.test(t)) {
    const n = Number(v);
    if (!Number.isFinite(n) || v.trim() === "") return v;
    // bigint and numeric go as decimal strings: a JS number would round them past 2^53
    return /^(bigint|numeric|decimal)/.test(t) ? v.trim() : n;
  }
  if (t === "boolean") return v === "true" ? true : v === "false" ? false : v;
  return v;
}

function RowSheet({ table, row, onClose, onSaved, prof, path, match }: { table: Table; row: Row | "new" | null; onClose: () => void; onSaved: () => void; prof: Record<string, string>; path: string; match: (r: Row) => string }) {
  const toast = useToast();
  const isNew = row === "new";
  const [vals, setVals] = useState<Record<string, string>>({});
  const [nulls, setNulls] = useState<Record<string, boolean>>({});
  // what the row held when the sheet opened: an edit sends only the fields that differ from it, so untouched
  // values (numeric, jsonb, generated columns) never round-trip through the browser
  const [orig, setOrig] = useState<{ vals: Record<string, string>; nulls: Record<string, boolean> }>({ vals: {}, nulls: {} });
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    if (!row) return;
    const v: Record<string, string> = {};
    const n: Record<string, boolean> = {};
    for (const c of table.columns) {
      const x = row === "new" ? null : row[c.name];
      v[c.name] = x === null || x === undefined ? "" : typeof x === "object" ? JSON.stringify(x) : String(x);
      n[c.name] = row !== "new" && x === null;
    }
    setVals(v);
    setNulls(n);
    setOrig({ vals: v, nulls: n });
    setErr(null);
  }, [row, table]);
  const save = async () => {
    setBusy(true);
    setErr(null);
    const body: Row = {};
    for (const c of table.columns) {
      if (!isNew && vals[c.name] === orig.vals[c.name] && !!nulls[c.name] === !!orig.nulls[c.name]) continue;
      if (nulls[c.name]) body[c.name] = null;
      // a blank field on a new row is left to the database (its default, identity or NULL) when it has one, or when
      // "" can't be a value of its type at all (identity columns report no default in information_schema)
      else if (vals[c.name] === "" && (isNew ? c.has_default || c.nullable || !TEXTY.test(c.type.toLowerCase()) : false)) {
        if (!isNew) body[c.name] = c.nullable ? null : "";
      } else body[c.name] = typed(c, vals[c.name]);
    }
    if (!isNew && !Object.keys(body).length) {
      setBusy(false);
      onClose();
      return;
    }
    try {
      if (isNew) await call(path, { method: "POST", body, headers: { ...prof, prefer: "return=minimal" } });
      else await call(`${path}?${match(row as Row)}`, { method: "PATCH", body, headers: { ...prof, prefer: "return=minimal" } });
      toast.ok(isNew ? "Row inserted" : "Row saved");
      onSaved();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const verb = isNew ? "insert" : "update";
  return (
    <Sheet
      open={!!row}
      onClose={onClose}
      title={isNew ? `Insert a row into ${table.name}` : `Edit a row of ${table.name}`}
      foot={
        <>
          <Cli cmd={`supabase.from('${table.name}').${verb}({...})`} />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={busy} onClick={save}>{busy ? "Saving…" : isNew ? "Insert" : "Save"}</Btn>
        </>
      }
    >
      {!isNew && !table.pk.length && <Callout title="No primary key">Rows of this table can&apos;t be picked out one by one, so they can&apos;t be edited here.</Callout>}
      {err && <Callout tone="bad" title="The database refused">{err}</Callout>}
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        {table.columns.map((c) => (
          <label className="fl" key={c.name}>
            <span>
              <span className="mono" style={{ color: "var(--fg)" }}>{c.name}</span> <span className="mono muted">{c.type}</span>
              {c.pk && <> · <span style={{ color: "var(--warning)" }}>primary key</span></>}
            </span>
            {/json|\[\]/.test(c.type) || c.type === "text" && (vals[c.name]?.length ?? 0) > 60 ? (
              <textarea className="in" value={vals[c.name] ?? ""} disabled={nulls[c.name]} onChange={(e) => setVals({ ...vals, [c.name]: e.target.value })} />
            ) : (
              <input
                className="in mono"
                value={vals[c.name] ?? ""}
                disabled={nulls[c.name]}
                placeholder={isNew && c.has_default ? "default" : c.nullable ? "NULL" : ""}
                onChange={(e) => setVals({ ...vals, [c.name]: e.target.value })}
              />
            )}
            {c.nullable && (
              <label className="check" style={{ fontSize: 12 }}>
                <Check checked={!!nulls[c.name]} onChange={(v) => setNulls({ ...nulls, [c.name]: v })} label={`${c.name} is NULL`} />
                NULL
              </label>
            )}
          </label>
        ))}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}

function Definition({ table, tables, onSchema, onGone, onRenamed }: { table: Table; tables: Table[]; onSchema: () => void; onGone: () => void; onRenamed: (id: string) => void }) {
  const toast = useToast();
  const confirm = useConfirm();
  const router = useRouter();
  const [info, setInfo] = useState<Structure | null>(null);
  const [err, setErr] = useState<Error | null>(null);
  const [col, setCol] = useState<ColInfo | "new" | null>(null);
  const [renaming, setRenaming] = useState(false);
  const t = `${ident(table.schema)}.${ident(table.name)}`;
  const load = async () => {
    try {
      setInfo(await structure(table));
      setErr(null);
    } catch (e: any) {
      setErr(e);
    }
  };
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [table]);
  const changed = () => {
    setCol(null);
    void load();
    onSchema();
  };
  const dropCol = async (c: ColInfo) => {
    const ok = await confirm({ title: `Delete the column ${c.name}?`, body: <>Every row&apos;s {c.name} is gone for good, with any index or policy that needs it refusing the change.</>, ok: "Delete column", danger: true });
    if (!ok) return;
    try {
      await runSql(`alter table ${t} drop column ${ident(c.name)}`);
      toast.ok(`Deleted ${c.name}`);
      changed();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const dropTable = async () => {
    const ok = await confirm({ title: `Delete the table ${table.name}?`, body: <>Every row of <code className="inline">{table.schema}.{table.name}</code> is gone for good. Tables whose foreign keys point at it stop the change.</>, ok: "Delete table", danger: true, type: table.name });
    if (!ok) return;
    try {
      await runSql(`drop table ${t}`);
      toast.ok(`Deleted ${table.name}`);
      onGone();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const setApi = async (on: boolean) => {
    if (!on) {
      const ok = await confirm({ title: `Close ${table.name} to the API?`, body: "The anon key and signed-in people lose all access to it through /rest/v1, realtime and the SDKs. The service key keeps it.", ok: "Close it", danger: true });
      if (!ok) return;
    }
    try {
      await runSql(on ? `grant select, insert, update, delete on table ${t} to anon, authenticated` : `revoke all on table ${t} from anon, authenticated`);
      toast.ok(on ? `${table.name} is open to the API` : `${table.name} is closed to the API`);
      void load();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const open = !!info && (exposed(info.anon) || exposed(info.authenticated));
  const ddl = useMemo(() => {
    if (!info) return "";
    const cols = info.cols.map((c) => `  ${ident(c.name)} ${c.type}${c.identity ? " generated by default as identity" : c.def ? ` default ${c.def}` : ""}${c.notnull ? " not null" : ""}`);
    for (const k of info.cons) cols.push(`  constraint ${ident(k.name)} ${k.def}`);
    return `${table.view ? "-- a view: its columns\n" : ""}create table ${t} (\n${cols.join(",\n")}\n);${info.rls ? `\nalter table ${t} enable row level security;` : ""}${info.comment ? `\ncomment on table ${t} is ${lit(info.comment)};` : ""}`;
  }, [info, table, t]);
  const ro = table.view;
  return (
    <div style={{ padding: 24, overflow: "auto" }} className="stack-lg">
      <Failed error={err} what="the table's structure" />
      {!ro && info && (
        <div className="gap2" style={{ alignItems: "center" }}>
          {info.rls ? <Pill tone="ok-p">RLS on · {info.policies} {info.policies === 1 ? "policy" : "policies"}</Pill> : <Pill tone="warn-p">RLS off</Pill>}
          <Pill tone={open ? "" : "warn-p"}>{open ? "API: open" : "API: service key only"}</Pill>
          <span className="muted mono" style={{ fontSize: 12 }} title="What each role may do, before policies">anon: {accessText(info.anon)} · authenticated: {accessText(info.authenticated)}</span>
          {info.comment && <span className="muted">{info.comment}</span>}
          <span className="sp" style={{ flex: 1 }} />
          <Btn icon="plus" kind="primary" onClick={() => setCol("new")}>Add column</Btn>
          <Menu
            label="Table actions"
            trigger={<Btn iconOnly icon="more" aria-label="Table actions" />}
            items={[
              { label: "Rename table", icon: "edit", onSelect: () => setRenaming(true) },
              open
                ? { label: "Close to the API", icon: "lock", onSelect: () => void setApi(false) }
                : { label: "Open to the API", icon: "plug", onSelect: () => void setApi(true) },
              { label: "Policies", icon: "shield", onSelect: () => router.push(`/auth/policies/?t=${encodeURIComponent(`${table.schema}.${table.name}`)}`) },
              "sep",
              { label: "Delete table", icon: "trash", danger: true, onSelect: () => void dropTable() },
            ]}
          />
        </div>
      )}
      <div className="card">
        <table>
          <thead><tr><th>Column</th><th>Type</th><th>Default</th><th>Constraints</th>{!ro && <th className="right"><span className="sr">Actions</span></th>}</tr></thead>
          <tbody>
            {(info?.cols ?? []).map((c) => {
              const cons = (info?.cons ?? []).filter((k) => k.cols.includes(c.name));
              return (
                <tr key={c.name}>
                  <td className="mono">{c.name}{c.comment && <div className="muted" style={{ fontFamily: "var(--font-sans)", fontSize: 12 }}>{c.comment}</div>}</td>
                  <td className="mono muted">{c.type}</td>
                  <td className="mono muted">{c.identity ? "identity" : c.def ?? "—"}</td>
                  <td>
                    <div className="gap2" style={{ gap: 4 }}>
                      {c.notnull && <Pill>not null</Pill>}
                      {cons.map((k) =>
                        k.kind === "p" ? <Pill key={k.name} tone="warn-p">primary</Pill>
                        : k.kind === "u" ? <Pill key={k.name}>unique</Pill>
                        : k.kind === "f" ? <span key={k.name} className="mono muted" title={k.def}>→ {k.def.replace(/^FOREIGN KEY \([^)]*\) REFERENCES /, "")}</span>
                        : <Pill key={k.name}>check</Pill>,
                      )}
                    </div>
                  </td>
                  {!ro && (
                    <td className="right">
                      <Menu
                        label={`Actions for ${c.name}`}
                        trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for ${c.name}`} />}
                        items={[
                          { label: "Edit column", icon: "edit", onSelect: () => setCol(c) },
                          "sep",
                          { label: "Delete column", icon: "trash", danger: true, onSelect: () => void dropCol(c) },
                        ]}
                      />
                    </td>
                  )}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <pre className="code" tabIndex={0}>{ddl}</pre>
      <p className="muted">
        Served at <code className="inline">/rest/v1/{table.name}</code>. Anything else: the <Link href={`/sql/?q=${encodeURIComponent(`alter table ${t} `)}`} style={{ textDecoration: "underline" }}>SQL editor</Link>.
      </p>
      <ColumnSheet
        open={!!col}
        table={table}
        col={col === "new" ? null : col}
        info={info}
        tables={tables}
        onClose={() => setCol(null)}
        onDone={changed}
      />
      <RenameSheet open={renaming} table={table} onClose={() => setRenaming(false)} onDone={(id) => { setRenaming(false); onRenamed(id); }} />
    </div>
  );
}

function RenameSheet({ open, table, onClose, onDone }: { open: boolean; table: Table; onClose: () => void; onDone: (id: string) => void }) {
  const toast = useToast();
  const [name, setName] = useState(table.name);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    if (open) {
      setName(table.name);
      setErr(null);
    }
  }, [open, table]);
  const sql = `alter table ${ident(table.schema)}.${ident(table.name)} rename to ${ident(name.trim() || table.name)}`;
  const save = async () => {
    try {
      await runSql(sql);
      toast.ok(`Renamed to ${name.trim()}`);
      onDone(`${table.schema}.${name.trim()}`);
    } catch (e: any) {
      setErr(e.message);
    }
  };
  const ok = !!name.trim() && name.trim() !== table.name;
  return (
    <Sheet open={open} onClose={onClose} title={`Rename ${table.name}`} foot={<><Cli cmd={sql} /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={!ok} onClick={save}>Rename</Btn></>}>
      {err && <Callout tone="bad" title="The database refused">{err}</Callout>}
      <Callout title="Apps that call it by its old name stop working">Its REST path becomes <code className="inline">/rest/v1/{name.trim() || "…"}</code>.</Callout>
      <form className="form" onSubmit={(e) => { e.preventDefault(); if (ok) void save(); }}>
        <label className="fl">
          <span>New name</span>
          <input className="in mono" value={name} onChange={(e) => setName(e.target.value)} required data-autofocus />
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
