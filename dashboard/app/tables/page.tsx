"use client";

import "../data.css";
import "../tables.css";
import { Popover as PO } from "@animate-ui/react/primitives/radix-ui";
import Link from "next/link";
import { useEffect, useMemo, useRef, useState } from "react";
import { Frame, MenuSec, useProject } from "@/components/shell";
import { Btn, Callout, Cli, Empty, Icon, Info, Pill, SearchField, Sheet, Tabs, useConfirm, useToast, Select, Check, Menu, Failed, LoadingRows } from "@/components/ui";
import { ConsoleHead, Fact, Kpi, Kpis, Card, KeyList } from "@/components/console";
import { accessText, ColInfo, exposed, ColumnSheet, NewTableSheet, Structure, structure } from "@/components/schema";
import { ColStatsSheet, duplicates, Index, insertSql, loadIndexes, loadStats, Stats } from "@/components/tables-kit";
import { api, call, Column, jsonText, parseExact, parseLossless, runSql, Table } from "@/lib/api";
import { ago, bytes, highlight, highlightJson, ident, lit } from "@/lib/format";
import { useApi, useQuery, useStored } from "@/lib/hooks";
import { CsvImportSheet, download, JsonSheet, toCsv } from "@/components/grid";
import { cell, num } from "@/lib/format";
import { useRouter } from "next/navigation";

const SIZES = [25, 50, 100, 250, 500];

export default function Tables() {
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const { project } = useProject();
  const [q, setQ] = useQuery();
  const [find, setFind] = useState("");
  const [making, setMaking] = useState(false);
  const list = tables.data?.tables ?? [];
  const cur = q.get("t");
  const table = list.find((t) => `${t.schema}.${t.name}` === cur) ?? (cur ? undefined : list[0]);
  const shown = list.filter((t) => `${t.schema}.${t.name}`.toLowerCase().includes(find.toLowerCase()));
  const nTables = list.filter((t) => !t.view).length;
  const nViews = list.length - nTables;
  useEffect(() => {
    if (!table) document.title = "Table editor · Forkbase";
  }, [table]);
  const item = (t: Table) => {
    const id = `${t.schema}.${t.name}`;
    const on = table && `${table.schema}.${table.name}` === id;
    return (
      <a key={id} href={`?t=${encodeURIComponent(id)}`} aria-current={on ? "page" : undefined} onClick={(e) => { e.preventDefault(); setQ({ t: id, f: null }); }}>
        <Icon name={t.view ? "eye" : "table"} size={14} style={{ color: "var(--fg-lighter)" }} />
        <span className="tx mono">{t.schema === "public" ? t.name : id}</span>
        {!t.view && !t.pk.length && <span className="tb-nopk" title="No primary key: rows can't be edited">no pk</span>}
        <span className="dt-count" title={`${t.columns.length} columns`}>{t.columns.length}</span>
      </a>
    );
  };
  const menu = (
    <>
      <MenuSec>
        <Btn icon="plus" style={{ width: "100%", justifyContent: "center", marginBottom: 12 }} onClick={() => setMaking(true)}>
          New table
        </Btn>
        <SearchField value={find} onChange={setFind} placeholder="Search tables" label="Search tables" />
      </MenuSec>
      <MenuSec label={`Tables · ${nTables}`}>
        {tables.loading && !list.length && <div className="menu-empty">Loading…</div>}
        {!tables.loading && !list.length && <div className="menu-empty">No tables yet.</div>}
        {!!list.length && !shown.length && <div className="menu-empty">No match.</div>}
        {shown.filter((t) => !t.view).map(item)}
      </MenuSec>
      {nViews > 0 && <MenuSec label={`Views · ${nViews}`}>{shown.filter((t) => t.view).map(item)}</MenuSec>}
    </>
  );
  return (
    <Frame section="tables" menuTitle="Table editor" menu={menu} full>
      {!table && <h1 className="sr">Table editor</h1>}
      {tables.error ? (
        <div style={{ padding: 40 }}><Callout tone="bad" title="Couldn't read the tables">{tables.error.message}</Callout></div>
      ) : table ? (
        <Editor
          key={`${table.schema}.${table.name}:${q.get("f") ?? ""}`}
          table={table}
          initial={q.get("f")}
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
type Filter = { col: string; op: string; val: string };

/** Filters from the URL (`f`, JSON), as a foreign-key link sets them; what doesn't parse is dropped. */
function filtersFrom(f: string | null | undefined, cols: Column[]): Filter[] {
  if (!f) return [];
  try {
    const v = JSON.parse(f);
    return (Array.isArray(v) ? v : []).filter((x) => x && cols.some((c) => c.name === x.col) && typeof x.op === "string" && typeof x.val === "string");
  } catch {
    return [];
  }
}

const OPS: Record<string, string> = { eq: "=", neq: "≠", gt: ">", lt: "<", gte: "≥", lte: "≤", ilike: "contains", is: "is null" };

/** A column's value as text in an input: NULL is empty. */
const asText = (v: any) => (v === null || v === undefined ? "" : typeof v === "object" ? jsonText(v) : String(v));

/** JSON and array columns open in the row sheet, not inline. */
const structured = (c: Column) => /json|\[\]|^array$/.test(c.type.toLowerCase());

/** The widest a column gets dragged, and the narrowest. */
const WMIN = 60;
const WMAX = 800;

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));
const isMac = () => typeof navigator !== "undefined" && /mac/i.test(navigator.platform);

const KEYS: [string, string][] = [
  ["Arrows", "move between cells"],
  ["⌘/Ctrl + arrow", "jump to the edge"],
  ["Enter or F2", "edit the cell"],
  ["Tab", "save and move right, while editing"],
  ["Shift + Enter", "open the row"],
  ["Space", "select the row (Shift for a range)"],
  ["⌘/Ctrl + A", "select every row on the page"],
  ["⌘/Ctrl + C", "copy the cell"],
  ["Delete", "delete the selected rows"],
  ["Page up / down", "previous or next page"],
  ["Esc", "clear the selection"],
];

function Editor({ table, tables, onSchema, onGone, onRenamed, initial }: { table: Table; tables: Table[]; onSchema: () => void; onGone: () => void; onRenamed: (id: string) => void; initial?: string | null }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [rows, setRows] = useState<Row[] | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [page, setPage] = useState(0);
  const [PAGE, setPageSize] = useStored<number>("fb.tables.pagesize", 100);
  const [order, setOrder] = useState<{ col: string; asc: boolean } | null>(table.pk[0] ? { col: table.pk[0], asc: true } : null);
  const [sel, setSel] = useState<Set<number>>(new Set());
  const [open, setOpen] = useState<number | "new" | null>(null);
  const [tab, setTab] = useState<"data" | "definition">("data");
  const router = useRouter();
  const id = `${table.schema}.${table.name}`;
  const [filters, setFilters] = useState<Filter[]>(() => filtersFrom(initial, table.columns));
  const [filterOpen, setFilterOpen] = useState<number | "new" | null>(null);
  const [seed, setSeed] = useState<string | null>(null);
  const [cellEdit, setCellEdit] = useState<{ i: number; col: string; val: string } | null>(null);
  const [json, setJson] = useState<{ title: string; value: any } | undefined>(undefined);
  const [importing, setImporting] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [widths, setWidths] = useStored<Record<string, number>>(`fb.cols.${table.schema}.${table.name}`, {});
  const [hidden, setHidden] = useStored<string[]>(`fb.tables.hidden.${id}`, []);
  const [act, setAct] = useState<{ r: number; c: number } | null>(null);
  const [statCol, setStatCol] = useState<Column | null>(null);
  const [info, setInfo] = useState<Structure | null>(null);
  const [infoErr, setInfoErr] = useState<Error | null>(null);
  const [stats, setStats] = useState<Stats | null>(null);
  const [indexes, setIndexes] = useState<Index[] | null>(null);
  const [idxErr, setIdxErr] = useState<Error | null>(null);
  const rt = useApi<{ tables: string[] }>("/realtime/v1/tables");
  const gridRef = useRef<HTMLDivElement>(null);
  const lastPick = useRef<number | null>(null);
  const shift = useRef(false);
  // bumped after a structure change: the rows are read again, and a sort or filter on a column that may be gone is dropped
  const [rev, setRev] = useState(0);
  const schemaChanged = () => {
    onSchema();
    setFilters([]);
    setOrder(null);
    setPage(0);
    setRev((n) => n + 1);
  };
  const prof = { "accept-profile": table.schema, "content-profile": table.schema };
  const path = `/rest/v1/${encodeURIComponent(table.name)}`;
  // every filter is a query parameter of its own: the REST API ANDs them
  const filterQs = filters
    .map((f) => `&${encodeURIComponent(f.col)}=${f.op === "is" ? "is.null" : `${f.op}.${encodeURIComponent(quoted(f.op === "ilike" ? `*${f.val}*` : f.val))}`}`)
    .join("");
  const orderQs = () => (order ? `&order=${encodeURIComponent(order.col)}.${order.asc ? "asc" : "desc"}` : "");
  const cols = table.columns.filter((c) => !hidden.includes(c.name));
  const ro = table.view;

  const load = async () => {
    setErr(null);
    try {
      const res = await call(`${path}?select=*&limit=${PAGE}&offset=${page * PAGE}${orderQs()}${filterQs}`, { headers: { ...prof, prefer: "count=exact" } });
      const range = res.headers.get("content-range");
      setTotal(range ? Number(range.split("/")[1]) : null);
      const got = parseLossless(await res.text());
      setRows(got);
      setSel(new Set());
      lastPick.current = null;
      setAct((a) => (a && Array.isArray(got) && got.length ? { r: Math.min(a.r, got.length - 1), c: a.c } : null));
    } catch (e: any) {
      setErr(e.message);
      setRows([]);
    }
  };
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [page, order, filterQs, rev, PAGE]);

  /** The catalog side: structure (RLS, policies, grants), sizes and activity, indexes. */
  const loadMeta = async () => {
    void structure(table).then((s) => { setInfo(s); setInfoErr(null); }, (e) => setInfoErr(e));
    void loadStats(table).then(setStats, () => setStats(null));
    void loadIndexes(table).then((x) => { setIndexes(x); setIdxErr(null); }, (e) => setIdxErr(e));
  };
  useEffect(() => {
    void loadMeta();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rev]);

  useEffect(() => {
    if (!act) return;
    document.getElementById(`tb-${act.r}-${act.c}`)?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [act]);

  const focusGrid = () => requestAnimationFrame(() => gridRef.current?.focus({ preventScroll: true }));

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
      void loadStats(table).then(setStats, () => setStats(null));
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  /** One cell, saved where it is: a PATCH of that column, the row read back. */
  const saveCell = async (refocus = false) => {
    const e = cellEdit;
    if (!e || !rows) return;
    setCellEdit(null);
    if (refocus) focusGrid();
    const r = rows[e.i];
    const c = table.columns.find((x) => x.name === e.col);
    if (!c || c.generated || asText(r[c.name]) === e.val) return;
    // emptied: NULL where it may be, else "" for text
    const v = e.val === "" && (c.nullable || !TEXTY.test(c.type.toLowerCase())) ? null : typed(c, e.val);
    try {
      const res = await call(`${path}?${match(r)}`, { method: "PATCH", body: { [c.name]: v }, headers: { ...prof, prefer: "return=representation" } });
      const back = parseLossless(await res.text());
      if (Array.isArray(back) && back.length === 1) setRows((x) => x && x.map((row, k) => (k === e.i ? back[0] : row)));
      else void load();
      toast.ok(<>Saved <code>{c.name}</code></>);
    } catch (err: any) {
      toast.bad(err.message);
    }
  };

  /** Edit a cell in place where it can be; otherwise (JSON, arrays, no primary key, a view) open the row. */
  const startEdit = (i: number, c: Column | undefined) => {
    if (!rows || !c) return;
    const v = rows[i]?.[c.name];
    // a generated column is the database's to compute: it opens read-only in the row, never as an inline edit
    if (ro || !table.pk.length || c.generated || structured(c) || (v !== null && typeof v === "object")) return setOpen(i);
    setCellEdit({ i, col: c.name, val: asText(v) });
  };

  /** Every row the filters let through (at most 100,000), as CSV. */
  const exportCsv = async () => {
    setExporting(true);
    const all: Row[] = [];
    const MAX = 100_000;
    try {
      while (all.length < MAX) {
        const res = await call(`${path}?select=*&limit=1000&offset=${all.length}${orderQs()}${filterQs}`, { headers: prof });
        const part = parseLossless(await res.text());
        if (!Array.isArray(part) || !part.length) break;
        all.push(...part);
        if (part.length < 1000) break;
      }
      download(`${table.name}.csv`, toCsv(table.columns.map((c) => c.name), all.slice(0, MAX)));
      toast.ok(`Exported ${num(Math.min(all.length, MAX))} ${all.length === 1 ? "row" : "rows"}${all.length >= MAX ? " (the first 100,000)" : ""}`);
    } catch (err: any) {
      toast.bad(err.message);
    } finally {
      setExporting(false);
    }
  };

  const picked = () => [...sel].sort((a, b) => a - b).map((i) => rows![i]).filter(Boolean);
  const copyText = (text: string, what: string) => {
    void navigator.clipboard?.writeText(text);
    toast.ok(`Copied ${what}`);
  };
  const copySelected = () => {
    const p = picked();
    copyText(jsonText(p, 2), `${num(p.length)} ${p.length === 1 ? "row" : "rows"} as JSON`);
  };
  const copySelectedSql = () => {
    const p = picked();
    copyText(insertSql(table, p), `${num(p.length)} ${p.length === 1 ? "row" : "rows"} as SQL`);
  };
  const exportSelected = () => {
    const p = picked();
    download(`${table.name}-selected.csv`, toCsv(table.columns.map((c) => c.name), p));
    toast.ok(`Exported ${num(p.length)} ${p.length === 1 ? "row" : "rows"}`);
  };

  /** Tick or untick a row; with Shift held, every row from the last one picked. */
  const pick = (i: number, v: boolean) => {
    const n = new Set(sel);
    const from = lastPick.current;
    if (shift.current && from !== null) {
      for (let k = Math.min(from, i); k <= Math.max(from, i); k++) v ? n.add(k) : n.delete(k);
    } else v ? n.add(i) : n.delete(i);
    lastPick.current = i;
    shift.current = false;
    setSel(n);
  };

  /** Drag a header's right edge to size its column; double-click the edge to size it back. */
  const resize = (col: string, startX: number, startW: number) => {
    const move = (ev: MouseEvent) => setWidths({ ...widths, [col]: Math.min(WMAX, Math.max(WMIN, Math.round(startW + ev.clientX - startX))) });
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      document.body.style.cursor = "";
    };
    document.body.style.cursor = "col-resize";
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };
  const fkOf = (col: string) => table.fks.find((f) => f.column === col);

  const from = total === 0 ? 0 : page * PAGE + 1;
  const to = page * PAGE + (rows?.length ?? 0);
  const last = total !== null ? Math.max(0, Math.ceil(total / PAGE) - 1) : page;
  const A = act && rows && act.r < rows.length && act.c < cols.length ? act : null;

  const onKey = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const t = e.target as HTMLElement;
    if (cellEdit || t.tagName === "INPUT" || t.tagName === "TEXTAREA") return;
    const mod = e.metaKey || e.ctrlKey;
    if (e.key === "PageDown" && page < last) return (e.preventDefault(), setPage(page + 1));
    if (e.key === "PageUp" && page > 0) return (e.preventDefault(), setPage(page - 1));
    if (!rows?.length || !cols.length) return;
    const R = rows.length - 1;
    const C = cols.length - 1;
    const a = A ?? { r: 0, c: 0 };
    const go = (r: number, c: number) => {
      e.preventDefault();
      setAct({ r: clamp(r, 0, R), c: clamp(c, 0, C) });
    };
    switch (e.key) {
      case "ArrowDown":
        return go(mod ? R : A ? a.r + 1 : 0, a.c);
      case "ArrowUp":
        return go(mod ? 0 : a.r - 1, a.c);
      case "ArrowRight":
        return go(a.r, mod ? C : A ? a.c + 1 : 0);
      case "ArrowLeft":
        return go(a.r, mod ? 0 : a.c - 1);
      case "Home":
        return go(mod ? 0 : a.r, 0);
      case "End":
        return go(mod ? R : a.r, C);
      case "Enter":
      case "F2":
        if (!A) return;
        e.preventDefault();
        return e.shiftKey ? setOpen(A.r) : startEdit(A.r, cols[A.c]);
      case " ":
        if (!A) return;
        e.preventDefault();
        shift.current = e.shiftKey;
        return pick(A.r, !sel.has(A.r));
      case "Escape":
        if (sel.size) setSel(new Set());
        else setAct(null);
        return;
      case "Delete":
      case "Backspace":
        if (sel.size && !ro) {
          e.preventDefault();
          void remove();
        }
        return;
    }
    if (mod && e.key.toLowerCase() === "a") {
      e.preventDefault();
      setSel(new Set(rows.map((_, i) => i)));
      return;
    }
    if (mod && e.key.toLowerCase() === "c" && A && !window.getSelection()?.toString()) {
      e.preventDefault();
      const c = cols[A.c];
      copyText(asText(rows[A.r][c.name]), `${c.name}`);
    }
  };

  // ---- facts for the head ----
  const exact = total !== null && !filters.length ? total : null;
  const apiOpen = !!info && (exposed(info.anon) || exposed(info.authenticated));
  const live = rt.data?.tables.includes(id) ?? false;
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
  const t = `${ident(table.schema)}.${ident(table.name)}`;
  const sortLabel = (asc: boolean) => (asc ? "ascending" : "descending");

  const filterPop = (k: number | "new", f: Filter | null) => (
    <PO.Portal>
      <PO.Content className="pop pop-form" align="start" sideOffset={6} aria-label={f ? "Change the filter" : "Add a filter"}>
        <FilterBox
          cols={table.columns}
          value={f}
          seed={k === "new" ? seed : null}
          onDone={(n) => {
            if (k === "new") {
              if (n) setFilters([...filters, n]);
            } else setFilters(n ? filters.map((x, j) => (j === k ? n : x)) : filters.filter((_, j) => j !== k));
            setPage(0);
            setFilterOpen(null);
            setSeed(null);
          }}
        />
      </PO.Content>
    </PO.Portal>
  );

  return (
    <div className="editor tb">
      <div className="tb-head">
        <ConsoleHead
          title={table.schema === "public" ? table.name : id}
          info={<>Served at <code>/rest/v1/{table.name}</code>{table.schema !== "public" && <> with the <code>{table.schema}</code> profile</>}. Rows are read and written through the REST API, under the service key; facts come from the catalog.</>}
          facts={
            <>
              {ro && <Fact label="View">read only</Fact>}
              <span title={exact !== null ? "Exact count" : stats?.est != null ? "The planner's estimate (pg_class.reltuples)" : undefined}>
                <Fact label="Rows">{exact !== null ? num(exact) : stats?.est != null ? `~${num(stats.est)}` : "…"}</Fact>
              </span>
              <Fact label="Columns">{num(table.columns.length)}</Fact>
              {stats?.total != null && <span title={`Table ${bytes(stats.heap)} · indexes ${bytes(stats.idx)}`}><Fact label="Size">{bytes(stats.total)}</Fact></span>}
              {indexes && !ro && <Fact label="Indexes">{num(indexes.length)}</Fact>}
              {table.fks.length > 0 && <Fact label="Foreign keys">{num(table.fks.length)}</Fact>}
              {!ro && info && <Fact label="RLS" tone={info.rls ? "ok" : "warn"}>{info.rls ? `on · ${info.policies} ${info.policies === 1 ? "policy" : "policies"}` : "off"}</Fact>}
              {!ro && info && <Fact label="API" tone={apiOpen ? undefined : "warn"}>{apiOpen ? "open" : "service key only"}</Fact>}
              {rt.data && !ro && <Fact label="Realtime">{live ? "on" : "off"}</Fact>}
              {!ro && !table.pk.length && <Fact label="Primary key" tone="bad">none</Fact>}
            </>
          }
        >
          <Tabs small label="Table view" value={tab} onChange={setTab} tabs={[{ id: "data", label: "Data" }, { id: "definition", label: "Structure" }]} />
          <Btn kind="ghost" icon="shield" onClick={() => router.push(`/auth/policies/?t=${encodeURIComponent(id)}`)}>Policies</Btn>
          <Btn kind="ghost" icon="code" onClick={() => router.push(`/api/?t=${encodeURIComponent(id)}`)}>API</Btn>
          <Menu
            label="More for this table"
            trigger={<Btn iconOnly icon="more" aria-label="More for this table" />}
            items={[
              { label: "Query in SQL editor", icon: "sql", onSelect: () => router.push(`/sql/?q=${encodeURIComponent(`select * from ${t} limit 100;`)}`) },
              { label: "Copy name", icon: "copy", onSelect: () => copyText(t, t) },
              { label: "Copy REST path", icon: "copy", onSelect: () => copyText(`/rest/v1/${table.name}`, "the REST path") },
              ...(rt.data && !ro
                ? (["sep", live ? { label: "Stop sending changes", icon: "radio", onSelect: () => void setLive(false) } : { label: "Send changes over realtime", icon: "radio", onSelect: () => void setLive(true) }] as const)
                : []),
            ]}
          />
        </ConsoleHead>
      </div>
      {tab === "definition" ? (
        <Definition
          table={table}
          tables={tables}
          info={info}
          infoErr={infoErr}
          stats={stats}
          exact={exact}
          indexes={indexes}
          idxErr={idxErr}
          onReload={loadMeta}
          onStats={setStatCol}
          onSchema={schemaChanged}
          onGone={onGone}
          onRenamed={onRenamed}
        />
      ) : (
        <>
          <div className="tb-bar">
            {filters.map((f, k) => (
              <span className="tb-chip" key={k}>
                <PO.Root open={filterOpen === k} onOpenChange={(o) => setFilterOpen(o ? k : null)}>
                  <PO.Trigger asChild>
                    <button className="chip" aria-pressed="true" aria-label={`Filter ${f.col} ${OPS[f.op] ?? f.op} ${f.val}: change it`}>
                      <Icon name="search" size={13} />
                      <b className="mono">{f.col}</b> {f.op === "is" ? "is null" : <>{OPS[f.op] ?? f.op} <span className="mono">{f.val}</span></>}
                    </button>
                  </PO.Trigger>
                  {filterPop(k, f)}
                </PO.Root>
                <button className="tb-x" aria-label={`Remove the filter on ${f.col}`} onClick={() => { setFilters(filters.filter((_, j) => j !== k)); setPage(0); }}>
                  <Icon name="x" size={12} />
                </button>
              </span>
            ))}
            <PO.Root open={filterOpen === "new"} onOpenChange={(o) => { setFilterOpen(o ? "new" : null); if (!o) setSeed(null); }}>
              <PO.Trigger asChild>
                <button className="chip">
                  <Icon name="plus" />
                  {filters.length ? "And" : "Filter"}
                </button>
              </PO.Trigger>
              {filterPop("new", null)}
            </PO.Root>
            {order && (
              <span className="tb-chip">
                <button className="chip" aria-pressed="true" aria-label={`Sorted by ${order.col} ${sortLabel(order.asc)}: reverse it`} onClick={() => setOrder({ ...order, asc: !order.asc })}>
                  <Icon name={order.asc ? "up" : "down"} size={13} />
                  <b className="mono">{order.col}</b> {order.asc ? "asc" : "desc"}
                </button>
                <button className="tb-x" aria-label="Remove the sort" onClick={() => setOrder(null)}>
                  <Icon name="x" size={12} />
                </button>
              </span>
            )}
            {filters.length > 1 && <Btn kind="ghost" small onClick={() => { setFilters([]); setPage(0); }}>Clear filters</Btn>}
            <span className="sp" />
            <PO.Root>
              <PO.Trigger asChild>
                <Btn kind="ghost" icon="eye" aria-label="Show or hide columns">
                  Columns{hidden.length > 0 && <span className="tb-n num">{cols.length}/{table.columns.length}</span>}
                </Btn>
              </PO.Trigger>
              <PO.Portal>
                <PO.Content className="pop tb-cols" align="end" sideOffset={6} aria-label="Columns shown">
                  <div className="tb-cols-h">
                    <span className="label">Columns shown</span>
                    <span className="sp" />
                    <Btn small kind="ghost" disabled={!hidden.length} onClick={() => setHidden([])}>Show all</Btn>
                  </div>
                  <div className="tb-cols-l">
                    {table.columns.map((c) => (
                      <Check key={c.name} checked={!hidden.includes(c.name)} onChange={(v) => setHidden(v ? hidden.filter((x) => x !== c.name) : [...hidden, c.name])}>
                        <span className="mono">{c.name}</span>
                        <span className="tb-ty">{c.type}</span>
                      </Check>
                    ))}
                  </div>
                </PO.Content>
              </PO.Portal>
            </PO.Root>
            <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => { void load(); void loadMeta(); }} />
            <Menu
              label="CSV"
              trigger={<Btn iconOnly icon="download" aria-label="Import or export CSV" disabled={exporting} />}
              items={[
                { label: exporting ? "Exporting…" : filters.length ? "Export the filtered rows as CSV" : "Export as CSV", icon: "download", onSelect: () => void exportCsv() },
                ...(!ro ? [{ label: "Import a CSV…", icon: "upload", onSelect: () => setImporting(true) }] : []),
              ]}
            />
            {!ro && (
              <Btn kind="primary" icon="plus" onClick={() => setOpen("new")}>
                Insert row
              </Btn>
            )}
          </div>
          {sel.size > 0 && (
            <div className="tb-selbar" role="region" aria-label="Selected rows">
              <b className="num">{num(sel.size)}</b> {sel.size === 1 ? "row" : "rows"} selected
              <span className="tb-sep" aria-hidden="true" />
              <Btn small kind="ghost" icon="copy" onClick={copySelected}>JSON</Btn>
              <Btn small kind="ghost" icon="sql" onClick={copySelectedSql}>SQL insert</Btn>
              <Btn small kind="ghost" icon="download" onClick={exportSelected}>CSV</Btn>
              {sel.size === 1 && <Btn small kind="ghost" icon="ext" onClick={() => setOpen([...sel][0])}>Open</Btn>}
              <span className="sp" />
              {!ro && <Btn small kind="danger" icon="trash" onClick={remove}>Delete {num(sel.size)}</Btn>}
              <Btn small kind="ghost" onClick={() => setSel(new Set())}>Clear</Btn>
            </div>
          )}
          {err && <div style={{ padding: 16 }}><Callout tone="bad" title="The REST API refused">{err}</Callout></div>}
          <div
            className="ed-grid"
            ref={gridRef}
            tabIndex={0}
            role="region"
            aria-label={`Rows of ${table.name}. Arrow keys move between cells.`}
            aria-activedescendant={A ? `tb-${A.r}-${A.c}` : undefined}
            onKeyDown={onKey}
          >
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
                  <th className="dt-rn"><span className="sr">Row number</span>#</th>
                  <th className="sel"><span className="sr">Open row</span></th>
                  {cols.map((c) => {
                    const fk = fkOf(c.name);
                    const tip = [c.type, c.pk ? "primary key" : c.nullable ? "nullable" : "not null", c.generated ? "generated, read-only" : c.has_default ? "has a default" : "", fk ? `references ${fk.schema}.${fk.table}(${fk.ref_column})` : ""].filter(Boolean).join(" · ");
                    return (
                      <th key={c.name} style={widths[c.name] ? { width: widths[c.name], minWidth: widths[c.name], maxWidth: widths[c.name] } : undefined}>
                        <div className="tb-th">
                          <button
                            className="tb-sort"
                            onClick={() => setOrder(order?.col === c.name ? { col: c.name, asc: !order.asc } : { col: c.name, asc: true })}
                            aria-label={`Sort by ${c.name}`}
                            title={tip}
                          >
                            {c.pk && <Icon name="key2" size={14} className="key" />}
                            <span className="tb-cn">{c.name}</span>
                            <span className="ty">{c.type}{c.nullable && !c.pk ? "?" : ""}</span>
                            {fk && <span className="tb-tag fk">fk</span>}
                            {c.has_default && <span className="tb-tag">def</span>}
                            {order?.col === c.name && <Icon name={order.asc ? "up" : "down"} size={14} />}
                          </button>
                          <Menu
                            label={`${c.name} options`}
                            trigger={<button className="tb-colmenu" aria-label={`${c.name} options`}><Icon name="down" size={12} /></button>}
                            items={[
                              { label: "Sort ascending", icon: "up", onSelect: () => setOrder({ col: c.name, asc: true }) },
                              { label: "Sort descending", icon: "down", onSelect: () => setOrder({ col: c.name, asc: false }) },
                              { label: "Filter by this column", icon: "search", onSelect: () => { setSeed(c.name); setTimeout(() => setFilterOpen("new"), 0); } },
                              { label: "Column stats", icon: "zap", onSelect: () => setStatCol(c) },
                              ...(fk ? [{ label: `Open ${fk.table}`, icon: "right", onSelect: () => router.push(`/tables/?t=${encodeURIComponent(`${fk.schema}.${fk.table}`)}`) }] : []),
                              "sep",
                              { label: "Copy name", icon: "copy", onSelect: () => copyText(c.name, c.name) },
                              { label: "Hide column", icon: "eye", onSelect: () => setHidden([...hidden, c.name]) },
                              ...(!ro ? [{ label: "Edit in structure", icon: "edit", onSelect: () => setTab("definition") }] : []),
                            ]}
                          />
                        </div>
                        <span
                          className="col-resize"
                          role="separator"
                          aria-orientation="vertical"
                          aria-label={`Resize ${c.name}`}
                          onMouseDown={(e) => {
                            e.preventDefault();
                            resize(c.name, e.clientX, (e.currentTarget.parentElement as HTMLElement).getBoundingClientRect().width);
                          }}
                          onDoubleClick={() => {
                            const n = { ...widths };
                            delete n[c.name];
                            setWidths(n);
                          }}
                        />
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <tbody>
                {rows === null && !err && (
                  <tr><td colSpan={cols.length + 3} className="tb-loading"><LoadingRows cols={Math.min(6, cols.length || 1)} rows={6} /></td></tr>
                )}
                {(rows ?? []).map((r, i) => (
                  <tr key={i} aria-selected={sel.has(i)} className={A?.r === i ? "tb-cur" : undefined}>
                    <td className="sel" onClickCapture={(e) => (shift.current = e.shiftKey)}>
                      <Check label={`Select row ${from + i}`} checked={sel.has(i)} onChange={(v) => pick(i, v)} />
                    </td>
                    <td className="dt-rn num">{num(from + i)}</td>
                    <td className="sel">
                      <button className="row-open" aria-label={`Open row ${from + i}`} title="Open the row" onClick={() => setOpen(i)}>
                        <Icon name="ext" size={13} />
                      </button>
                    </td>
                    {cols.map((c, ci) => {
                      const v = r[c.name];
                      const w = widths[c.name];
                      const style = w ? { width: w, minWidth: w, maxWidth: w } : undefined;
                      if (cellEdit && cellEdit.i === i && cellEdit.col === c.name)
                        return (
                          <td key={c.name} className="editing" style={style}>
                            <input
                              className="cell-in"
                              autoFocus
                              onFocus={(e) => e.currentTarget.select()}
                              aria-label={`${c.name}, row ${from + i}`}
                              value={cellEdit.val}
                              placeholder={c.nullable ? "NULL" : ""}
                              onChange={(e) => setCellEdit({ ...cellEdit, val: e.target.value })}
                              onKeyDown={(e) => {
                                if (e.key === "Enter") {
                                  e.preventDefault();
                                  void saveCell(true);
                                }
                                if (e.key === "Tab") {
                                  e.preventDefault();
                                  void saveCell(true);
                                  setAct({ r: i, c: clamp(ci + (e.shiftKey ? -1 : 1), 0, cols.length - 1) });
                                }
                                if (e.key === "Escape") {
                                  e.stopPropagation();
                                  setCellEdit(null);
                                  focusGrid();
                                }
                              }}
                              onBlur={() => void saveCell()}
                            />
                          </td>
                        );
                      const fk = v !== null && v !== undefined ? fkOf(c.name) : undefined;
                      const isObj = v !== null && typeof v === "object";
                      const on = A?.r === i && A.c === ci;
                      return (
                        <td
                          key={c.name}
                          id={`tb-${i}-${ci}`}
                          className={`${v === null ? "null" : ""} ${on ? "tb-act" : ""}`}
                          style={style}
                          title={isObj ? undefined : cell(v)}
                          onMouseDown={() => setAct({ r: i, c: ci })}
                          onClick={(e) => {
                            if (!(e.target as HTMLElement).closest("button")) gridRef.current?.focus({ preventScroll: true });
                          }}
                          onDoubleClick={() => startEdit(i, c)}
                        >
                          {isObj ? (
                            <button className="json-chip" onClick={() => setJson({ title: `${c.name} · row ${from + i}`, value: v })} aria-label={`Show ${c.name} as JSON`}>
                              {Array.isArray(v) ? `[${v.length}]` : "{…}"} <span className="ellip">{jsonText(v)}</span>
                            </button>
                          ) : fk ? (
                            <span className="fk-cell">
                              <span className="ellip">{cell(v)}</span>
                              <button
                                className="fk-go"
                                aria-label={`Open the ${fk.table} row whose ${fk.ref_column} is ${cell(v)}`}
                                title={`${fk.schema}.${fk.table} where ${fk.ref_column} = ${cell(v)}`}
                                onClick={() => router.push(fkHref(fk, v))}
                              >
                                <Icon name="right" size={14} />
                              </button>
                            </span>
                          ) : typeof v === "boolean" ? (
                            <span className={`tb-bool ${v ? "on" : ""}`}>{String(v)}</span>
                          ) : (
                            cell(v)
                          )}
                        </td>
                      );
                    })}
                  </tr>
                ))}
              </tbody>
            </table>
            {rows && !rows.length && !err && (
              <Empty icon="table" title={filters.length ? "No rows match" : "This table is empty"}>
                {filters.length ? "Change or clear the filters." : ro ? "The view gives no rows." : "Insert a row, import a CSV, or load data with SQL."}
              </Empty>
            )}
            {rows && rows.length > 0 && !cols.length && (
              <Empty icon="eye" title="Every column is hidden"><Btn onClick={() => setHidden([])}>Show all columns</Btn></Empty>
            )}
          </div>
          <div className="ed-foot">
            <span className="dt-pager">
              <Btn small iconOnly icon="left" aria-label="First page" disabled={page === 0} onClick={() => setPage(0)} />
              <Btn small iconOnly icon="up" style={{ transform: "rotate(-90deg)" }} aria-label="Previous page (Page up)" disabled={page === 0} onClick={() => setPage(page - 1)} />
            </span>
            <span className="num">
              {rows ? `${num(from)}–${num(to)}` : "…"} of {total === null ? "…" : num(total)} {total === 1 ? "row" : "rows"}
              {filters.length > 0 && <span className="muted"> matching</span>}
            </span>
            <span className="dt-pager">
              <Btn small iconOnly icon="up" style={{ transform: "rotate(90deg)" }} aria-label="Next page (Page down)" disabled={page >= last} onClick={() => setPage(page + 1)} />
              <Btn small iconOnly icon="right" aria-label="Last page" disabled={page >= last} onClick={() => setPage(last)} />
            </span>
            <span className="muted num hide-sm">page {num(page + 1)} of {num(last + 1)}</span>
            <Select label="Rows a page" value={String(PAGE)} onChange={(v) => { setPageSize(Number(v)); setPage(0); }} options={SIZES.map((n) => ({ value: String(n), label: `${n} a page` }))} width={130} />
            <span className="sp" />
            {A && rows && cols[A.c] && (
              <span className="tb-pos hide-sm">
                <span className="mono">{cols[A.c].name}</span> · row {num(from + A.r)}
              </span>
            )}
            <span className="hide-sm">{ro ? "A view: read only" : table.pk.length ? "Double-click or Enter edits a cell" : "No primary key: rows can't be edited here"}</span>
            <Info label="Keyboard shortcuts">
              <span className="tb-keys">
                {KEYS.map(([k, v]) => (
                  <span key={k}><kbd>{isMac() ? k.replace("⌘/Ctrl", "⌘") : k.replace("⌘/Ctrl", "Ctrl")}</kbd> {v}</span>
                ))}
              </span>
            </Info>
          </div>
        </>
      )}
      <JsonSheet value={json?.value} title={json?.title ?? "JSON"} onClose={() => setJson(undefined)} />
      <ColStatsSheet table={table} col={statCol} onClose={() => setStatCol(null)} />
      <CsvImportSheet
        open={importing}
        table={table}
        typed={typed}
        prof={prof}
        path={path}
        onClose={() => setImporting(false)}
        onDone={() => {
          setImporting(false);
          void load();
          void loadStats(table).then(setStats, () => setStats(null));
        }}
      />
      <RowSheet
        table={table}
        row={open === "new" ? "new" : open !== null && rows ? rows[open] ?? null : null}
        pos={typeof open === "number" && rows ? { at: open, of: rows.length, n: from + open } : null}
        onMove={(i) => setOpen(i)}
        onClose={() => {
          setOpen(null);
          focusGrid();
        }}
        onSaved={() => {
          setOpen(null);
          void load();
        }}
        prof={prof}
        path={path}
        match={match}
      />
    </div>
  );
}

/** The grid of a referenced table, filtered to the row a foreign-key value points at. */
function fkHref(fk: Table["fks"][number], v: any) {
  return `/tables/?t=${encodeURIComponent(`${fk.schema}.${fk.table}`)}&f=${encodeURIComponent(JSON.stringify([{ col: fk.ref_column, op: "eq", val: asText(v) }]))}`;
}

function FilterBox({ cols, value, seed, onDone }: { cols: Column[]; value: Filter | null; seed?: string | null; onDone: (f: Filter | null) => void }) {
  const [col, setCol] = useState(value?.col ?? seed ?? cols[0]?.name ?? "");
  const [op, setOp] = useState(value?.op ?? "eq");
  const [val, setVal] = useState(value?.val ?? "");
  const type = cols.find((c) => c.name === col)?.type;
  return (
    <form
      className="stack"
      style={{ width: 340 }}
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
            ...Object.entries(OPS).map(([v, l]) => ({ value: v, label: l })),
          ]}
        />
      </div>
      {op !== "is" && <input className="in mono" aria-label="Value" value={val} onChange={(e) => setVal(e.target.value)} placeholder={type ? `${type} value` : "value"} autoFocus />}
      <div className="gap2" style={{ justifyContent: "flex-end" }}>
        {value && <Btn kind="ghost" onClick={() => onDone(null)}>Remove</Btn>}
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
      // exactly: a number past 2^53 inside the value is sent back as typed, not rounded
      return parseExact(v);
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

function RowSheet({
  table,
  row,
  pos,
  onMove,
  onClose,
  onSaved,
  prof,
  path,
  match,
}: {
  table: Table;
  row: Row | "new" | null;
  pos: { at: number; of: number; n: number } | null;
  onMove: (i: number) => void;
  onClose: () => void;
  onSaved: () => void;
  prof: Record<string, string>;
  path: string;
  match: (r: Row) => string;
}) {
  const toast = useToast();
  const router = useRouter();
  const isNew = row === "new";
  const ro = table.view;
  const canSave = !ro && (isNew || table.pk.length > 0);
  const [view, setView] = useState<"form" | "json">("form");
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
      v[c.name] = x === null || x === undefined ? "" : typeof x === "object" ? jsonText(x) : String(x);
      n[c.name] = row !== "new" && x === null;
    }
    setVals(v);
    setNulls(n);
    setOrig({ vals: v, nulls: n });
    setErr(null);
  }, [row, table]);
  useEffect(() => {
    if (isNew) setView("form");
  }, [isNew]);
  const dirty = table.columns.some((c) => vals[c.name] !== orig.vals[c.name] || !!nulls[c.name] !== !!orig.nulls[c.name]);
  const save = async () => {
    if (!canSave) return;
    setBusy(true);
    setErr(null);
    const body: Row = {};
    for (const c of table.columns) {
      if (c.generated) continue;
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
  const text = row && row !== "new" ? jsonText(row, 2) : "";
  const copy = (s: string, what: string) => {
    void navigator.clipboard?.writeText(s);
    toast.ok(`Copied ${what}`);
  };
  const move = (d: number) => {
    if (!pos) return;
    const n = pos.at + d;
    if (n < 0 || n >= pos.of) return;
    if (dirty && !busy) return toast.bad("Save or cancel the changes first.");
    onMove(n);
  };
  const fkOf = (col: string) => table.fks.find((f) => f.column === col);
  return (
    <Sheet
      open={!!row}
      onClose={onClose}
      title={isNew ? `Insert a row into ${table.name}` : ro ? `Row of ${table.name}` : `Edit a row of ${table.name}`}
      head={
        !isNew && (
          <>
            {pos && (
              <span className="tb-rownav">
                <Btn small kind="ghost" iconOnly icon="up" aria-label="Previous row" disabled={pos.at === 0} onClick={() => move(-1)} />
                <span className="num muted">row {num(pos.n)}</span>
                <Btn small kind="ghost" iconOnly icon="down" aria-label="Next row" disabled={pos.at >= pos.of - 1} onClick={() => move(1)} />
              </span>
            )}
            <Tabs small label="Row view" value={view} onChange={setView} tabs={[{ id: "form", label: "Form" }, { id: "json", label: "JSON" }]} />
          </>
        )
      }
      foot={
        <>
          {!isNew && (
            <Menu
              label="Copy the row"
              align="start"
              trigger={<Btn kind="ghost" icon="copy">Copy</Btn>}
              items={[
                { label: "As JSON", icon: "code", onSelect: () => copy(text, "the row as JSON") },
                { label: "As SQL insert", icon: "sql", onSelect: () => copy(insertSql(table, [row as Row]), "the row as SQL") },
                ...(table.pk.length ? [{ label: "Its primary key", icon: "key2", onSelect: () => copy(table.pk.map((k) => asText((row as Row)[k])).join(", "), "the primary key") }] : []),
              ]}
            />
          )}
          {!ro && <Cli cmd={`supabase.from('${table.name}').${verb}({...})`} />}
          <span className="sp" />
          <Btn onClick={onClose}>{canSave ? "Cancel" : "Close"}</Btn>
          {canSave && <Btn kind="primary" disabled={busy} onClick={save}>{busy ? "Saving…" : isNew ? "Insert" : "Save"}</Btn>}
        </>
      }
    >
      {!isNew && !ro && !table.pk.length && <Callout title="No primary key">Rows of this table can&apos;t be picked out one by one, so they can&apos;t be edited here.</Callout>}
      {err && <Callout tone="bad" title="The database refused">{err}</Callout>}
      {view === "json" && !isNew ? (
        <pre className="code json" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlightJson(text) }} />
      ) : (
        <form
          className="form"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {table.columns.map((c) => {
            const fk = fkOf(c.name);
            const v = row && row !== "new" ? row[c.name] : null;
            return (
              <label className="fl" key={c.name}>
                <span className="tb-fl">
                  <span className="mono" style={{ color: "var(--fg)" }}>{c.name}</span> <span className="mono muted">{c.type}</span>
                  {c.pk && <span className="tb-tag key">primary key</span>}
                  {!c.pk && !c.nullable && !c.generated && <span className="tb-tag">not null</span>}
                  {c.generated ? <span className="tb-tag" title="The database computes it from the other columns">generated</span> : c.has_default && <span className="tb-tag">default</span>}
                  {fk && (
                    <span className="tb-tag fk" title={`References ${fk.schema}.${fk.table}(${fk.ref_column})`}>
                      {fk.table}.{fk.ref_column}
                    </span>
                  )}
                  {fk && v !== null && v !== undefined && (
                    <button type="button" className="fk-go" aria-label={`Open the ${fk.table} row whose ${fk.ref_column} is ${cell(v)}`} onClick={() => router.push(fkHref(fk, v))}>
                      <Icon name="right" size={14} />
                    </button>
                  )}
                </span>
                {/json|\[\]/.test(c.type) || c.type === "text" && (vals[c.name]?.length ?? 0) > 60 ? (
                  <textarea className="in" value={vals[c.name] ?? ""} readOnly={!canSave || c.generated} disabled={nulls[c.name]} onChange={(e) => setVals({ ...vals, [c.name]: e.target.value })} />
                ) : (
                  <input
                    className="in mono"
                    value={vals[c.name] ?? ""}
                    readOnly={!canSave || c.generated}
                    disabled={nulls[c.name] || (isNew && c.generated)}
                    placeholder={isNew && c.generated ? "generated" : isNew && c.has_default ? "default" : c.nullable ? "NULL" : ""}
                    onChange={(e) => setVals({ ...vals, [c.name]: e.target.value })}
                  />
                )}
                {c.nullable && canSave && !c.generated && (
                  <label className="check" style={{ fontSize: 13 }}>
                    <Check checked={!!nulls[c.name]} onChange={(v) => setNulls({ ...nulls, [c.name]: v })} label={`${c.name} is NULL`} />
                    NULL
                  </label>
                )}
              </label>
            );
          })}
          <button type="submit" hidden />
        </form>
      )}
    </Sheet>
  );
}

function Definition({
  table,
  tables,
  info,
  infoErr,
  stats,
  exact,
  indexes,
  idxErr,
  onReload,
  onStats,
  onSchema,
  onGone,
  onRenamed,
}: {
  table: Table;
  tables: Table[];
  info: Structure | null;
  infoErr: Error | null;
  stats: Stats | null;
  exact: number | null;
  indexes: Index[] | null;
  idxErr: Error | null;
  onReload: () => void;
  onStats: (c: Column) => void;
  onSchema: () => void;
  onGone: () => void;
  onRenamed: (id: string) => void;
}) {
  const toast = useToast();
  const confirm = useConfirm();
  const router = useRouter();
  const [col, setCol] = useState<ColInfo | "new" | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [showDef, setShowDef] = useState<Index | null>(null);
  const t = `${ident(table.schema)}.${ident(table.name)}`;
  const id = `${table.schema}.${table.name}`;
  const changed = () => {
    setCol(null);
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
      onReload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const open = !!info && (exposed(info.anon) || exposed(info.authenticated));
  const ddl = useMemo(() => {
    if (!info) return "";
    const cols = info.cols.map((c) => `  ${ident(c.name)} ${c.type}${c.identity ? " generated by default as identity" : c.generated && c.def ? ` generated always as (${c.def}) stored` : c.def ? ` default ${c.def}` : ""}${c.notnull ? " not null" : ""}`);
    for (const k of info.cons) cols.push(`  constraint ${ident(k.name)} ${k.def}`);
    const idx = (indexes ?? []).filter((i) => !i.primary && !info.cons.some((k) => k.name === i.name)).map((i) => `${i.def};`);
    return `${table.view ? "-- a view: its columns\n" : ""}create table ${t} (\n${cols.join(",\n")}\n);${info.rls ? `\nalter table ${t} enable row level security;` : ""}${info.comment ? `\ncomment on table ${t} is ${lit(info.comment)};` : ""}${idx.length ? `\n${idx.join("\n")}` : ""}`;
  }, [info, table, t, indexes]);
  const ro = table.view;
  const dups = useMemo(() => duplicates(indexes ?? []), [indexes]);
  const incoming = tables.flatMap((x) => x.fks.filter((f) => f.schema === table.schema && f.table === table.name).map((f) => ({ from: x, f })));
  const tableMenu = !ro && info && (
    <Menu
      label="Table actions"
      trigger={<Btn iconOnly icon="more" aria-label="Table actions" />}
      items={[
        { label: "Rename table", icon: "edit", onSelect: () => setRenaming(true) },
        open ? { label: "Close to the API", icon: "lock", onSelect: () => void setApi(false) } : { label: "Open to the API", icon: "plug", onSelect: () => void setApi(true) },
        { label: "Policies", icon: "shield", onSelect: () => router.push(`/auth/policies/?t=${encodeURIComponent(id)}`) },
        "sep",
        { label: "Delete table", icon: "trash", danger: true, onSelect: () => void dropTable() },
      ]}
    />
  );
  const s = stats;
  const scans = s && s.seqScan !== null ? s.seqScan + (s.idxScan ?? 0) : null;
  const writes = s && s.ins !== null ? s.ins + (s.upd ?? 0) + (s.del ?? 0) : null;
  const deadShare = s && s.dead !== null && s.live !== null && s.live + s.dead > 0 ? s.dead / (s.live + s.dead) : null;
  return (
    <div className="tb-def">
      <Failed error={infoErr} what="the table's structure" />
      {!ro && s && (s.total !== null || s.est !== null || scans !== null) && (
        <Kpis label="Table measures">
          <Kpi label="Rows" value={exact !== null ? num(exact) : s.est !== null ? `~${num(s.est)}` : "—"} sub={exact !== null ? "exact count" : "planner estimate"} />
          {s.total !== null && <Kpi label="Total size" value={bytes(s.total)} sub={`table ${bytes(s.heap)} · indexes ${bytes(s.idx)}`} />}
          {s.dead !== null && <Kpi label="Dead rows" value={num(s.dead)} tone={deadShare !== null && deadShare > 0.2 && s.dead > 1000 ? "warn" : undefined} sub={deadShare !== null ? `${(deadShare * 100).toFixed(1)}% of row versions` : undefined} />}
          {scans !== null && <Kpi label="Scans" value={num(scans)} sub={`${num(s.idxScan ?? 0)} by index · ${num(s.seqScan)} sequential`} />}
          {writes !== null && <Kpi label="Rows written" value={num(writes)} sub={`${num(s.ins)} inserted · ${num(s.upd)} updated · ${num(s.del)} deleted`} />}
        </Kpis>
      )}
      <div className="ov-grid">
        <div className="tb-colm">
          <Card
            title="Columns"
            count={info ? num(info.cols.length) : undefined}
            flush
            actions={
              !ro && info && (
                <>
                  <Btn icon="plus" kind="primary" small onClick={() => setCol("new")}>Add column</Btn>
                  {tableMenu}
                </>
              )
            }
          >
            {!info && !infoErr ? (
              <div style={{ padding: 18 }}><LoadingRows cols={4} rows={4} /></div>
            ) : (
              <table className="tb-tbl">
                <thead><tr><th>Column</th><th>Type</th><th>Default</th><th>Constraints</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                <tbody>
                  {(info?.cols ?? []).map((c) => {
                    const cons = (info?.cons ?? []).filter((k) => k.cols.includes(c.name));
                    const tc = table.columns.find((x) => x.name === c.name);
                    return (
                      <tr key={c.name}>
                        <td className="mono">{c.name}{c.comment && <div className="muted tb-sub">{c.comment}</div>}</td>
                        <td className="mono muted">{c.type}</td>
                        <td className="mono muted tb-def-v">{c.identity ? "identity" : c.generated ? <>generated as {c.def}</> : c.def ?? "—"}</td>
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
                        <td className="right">
                          <Menu
                            label={`Actions for ${c.name}`}
                            trigger={<Btn kind="ghost" iconOnly small icon="more" aria-label={`Actions for ${c.name}`} />}
                            items={[
                              ...(tc ? [{ label: "Column stats", icon: "zap", onSelect: () => onStats(tc) }] : []),
                              ...(!ro
                                ? ([
                                    { label: "Edit column", icon: "edit", onSelect: () => setCol(c) },
                                    "sep",
                                    { label: "Delete column", icon: "trash", danger: true, onSelect: () => void dropCol(c) },
                                  ] as const)
                                : []),
                            ]}
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </Card>
          {!ro && (
            <Card title="Indexes" count={indexes ? num(indexes.length) : undefined} flush info="Size and scans come from pg_stat_user_indexes, counted since the statistics were last reset. An index with no scans that isn't a key may be unused.">
              <Failed error={idxErr} what="the indexes" />
              {!indexes && !idxErr ? (
                <div style={{ padding: 18 }}><LoadingRows cols={3} rows={2} /></div>
              ) : indexes && !indexes.length ? (
                <div className="dt-empty">No indexes. Lookups by any column read the whole table.</div>
              ) : (
                indexes && (
                  <table className="tb-tbl">
                    <thead><tr><th>Index</th><th>Kind</th><th className="right">Size</th><th className="right">Scans</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                    <tbody>
                      {indexes.map((i) => (
                        <tr key={i.name}>
                          <td>
                            <button className="tb-link mono" onClick={() => setShowDef(i)}>{i.name}</button>
                            <div className="muted tb-sub mono">{i.def.replace(/^CREATE (UNIQUE )?INDEX \S+ ON \S+ /i, "")}</div>
                          </td>
                          <td>
                            <div className="gap2" style={{ gap: 4 }}>
                              {i.primary ? <Pill tone="warn-p">primary</Pill> : i.unique ? <Pill>unique</Pill> : <Pill>index</Pill>}
                              {i.scans === 0 && !i.primary && !i.unique && <Pill tone="warn-p">no scans</Pill>}
                              {dups.has(i.name) && <span title={`Same definition as ${dups.get(i.name)}`}><Pill tone="warn-p">duplicate</Pill></span>}
                            </div>
                          </td>
                          <td className="right num">{i.size === null ? "—" : bytes(i.size)}</td>
                          <td className="right num">{i.scans === null ? "—" : num(i.scans)}</td>
                          <td className="right"><Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy the definition of ${i.name}`} onClick={() => { void navigator.clipboard?.writeText(`${i.def};`); toast.ok(`Copied ${i.name}`); }} /></td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )
              )}
            </Card>
          )}
          <Card
            title="Definition"
            flush
            actions={
              <>
                <Btn kind="ghost" small icon="copy" disabled={!ddl} onClick={() => { void navigator.clipboard?.writeText(ddl); toast.ok("Copied the definition"); }}>Copy</Btn>
                <Link className="btn btn-ghost btn-sm" href={`/sql/?q=${encodeURIComponent(`alter table ${t} `)}`}><Icon name="sql" />Alter in SQL editor</Link>
              </>
            }
          >
            <pre className="code tb-ddl" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(ddl) }} />
          </Card>
        </div>
        <div className="tb-colm">
          {!ro && info && (
            <Card title="Access" info="What the API's two roles may do before policies, and whether row level security filters them." actions={tableMenu}>
              <KeyList
                rows={[
                  { k: "Row level security", v: info.rls ? <Pill tone="ok-p">on</Pill> : <Pill tone="warn-p">off</Pill>, plain: true },
                  { k: "Policies", v: num(info.policies), action: <Btn kind="ghost" small onClick={() => router.push(`/auth/policies/?t=${encodeURIComponent(id)}`)}>Open</Btn> },
                  { k: "API", v: open ? "open" : "service key only", action: <Btn kind="ghost" small onClick={() => void setApi(!open)}>{open ? "Close" : "Open"}</Btn> },
                  { k: "anon", v: accessText(info.anon) },
                  { k: "authenticated", v: accessText(info.authenticated) },
                  ...(info.comment ? [{ k: "Description", v: info.comment, plain: true }] : []),
                ]}
              />
              {!info.rls && open && <Callout title="Anyone with the anon key can read and change every row">Turn on row level security, then add policies.</Callout>}
            </Card>
          )}
          <Card title="Relations" count={num(table.fks.length + incoming.length)}>
            {!table.fks.length && !incoming.length ? (
              <span className="muted">No foreign keys to or from {table.name}.</span>
            ) : (
              <ul className="tb-rel">
                {table.fks.map((f) => (
                  <li key={`o${f.column}`}>
                    <span className="mono">{f.column}</span>
                    <Icon name="right" size={14} />
                    <Link className="mono" href={`/tables/?t=${encodeURIComponent(`${f.schema}.${f.table}`)}`}>{f.schema === "public" ? f.table : `${f.schema}.${f.table}`}</Link>
                    <span className="mono muted">.{f.ref_column}</span>
                  </li>
                ))}
                {incoming.map(({ from, f }) => (
                  <li key={`i${from.schema}.${from.name}.${f.column}`}>
                    <Link className="mono" href={`/tables/?t=${encodeURIComponent(`${from.schema}.${from.name}`)}`}>{from.schema === "public" ? from.name : `${from.schema}.${from.name}`}</Link>
                    <span className="mono muted">.{f.column}</span>
                    <Icon name="right" size={14} />
                    <span className="mono">{f.ref_column}</span>
                  </li>
                ))}
              </ul>
            )}
          </Card>
          {!ro && s && (s.live !== null || s.lastVacuum || s.lastAnalyze) && (
            <Card title="Maintenance" info="From pg_stat_user_tables: autovacuum and manual runs alike.">
              <KeyList
                rows={[
                  { k: "Live rows", v: num(s.live) },
                  { k: "Dead rows", v: num(s.dead) },
                  { k: "Last vacuum", v: <span title={s.lastVacuum ?? undefined}>{s.lastVacuum ? ago(s.lastVacuum) : "never"}</span> },
                  { k: "Last analyze", v: <span title={s.lastAnalyze ?? undefined}>{s.lastAnalyze ? ago(s.lastAnalyze) : "never"}</span> },
                ]}
              />
            </Card>
          )}
        </div>
      </div>
      <ColumnSheet
        open={!!col}
        table={table}
        col={col === "new" ? null : col}
        info={info}
        tables={tables}
        onClose={() => setCol(null)}
        onDone={changed}
      />
      <Sheet
        open={!!showDef}
        onClose={() => setShowDef(null)}
        title={showDef?.name ?? "Index"}
        foot={
          <>
            <span className="sp" />
            <Btn icon="copy" onClick={() => { if (showDef) { void navigator.clipboard?.writeText(`${showDef.def};`); toast.ok(`Copied ${showDef.name}`); } }}>Copy</Btn>
            <Btn onClick={() => setShowDef(null)}>Close</Btn>
          </>
        }
      >
        {showDef && (
          <>
            <pre className="code" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(`${showDef.def};`) }} />
            <KeyList
              rows={[
                { k: "Kind", v: showDef.primary ? "primary key" : showDef.unique ? "unique" : "index", plain: true },
                { k: "Size", v: showDef.size === null ? "—" : bytes(showDef.size) },
                { k: "Scans", v: showDef.scans === null ? "—" : num(showDef.scans) },
                ...(dups.has(showDef.name) ? [{ k: "Duplicate of", v: dups.get(showDef.name)! }] : []),
              ]}
            />
            {!showDef.primary && (
              <Link className="btn" href={`/sql/?q=${encodeURIComponent(`drop index ${ident(table.schema)}.${ident(showDef.name)};`)}`}><Icon name="sql" />Drop in SQL editor</Link>
            )}
          </>
        )}
      </Sheet>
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
