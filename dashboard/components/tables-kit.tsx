"use client";

// The table editor's catalog reads and side parts: live facts about the open table (sizes, row estimate, scans,
// vacuum times), its indexes, per-column stats, and SQL for copying rows. Every read is a catalog query through the
// SQL endpoint; one that the database can't answer (the Chronos engine lacks some pg_stat views) gives null, and the
// screen leaves that fact out rather than showing a made-up value.

import { useEffect, useState } from "react";
import { BarList, KeyList } from "@/components/console";
import { Btn, Failed, Info, LoadingRows, Sheet } from "@/components/ui";
import { Column, objects, runSql, Table } from "@/lib/api";
import { ident, lit, num } from "@/lib/format";

const reg = (t: { schema: string; name: string }) => `${lit(`${ident(t.schema)}.${ident(t.name)}`)}::regclass`;
const n = (v: string | null | undefined) => (v === null || v === undefined || v === "" ? null : Number(v));
const yes = (v: string | null | undefined) => v === "t" || v === "true";

export type Stats = {
  /** pg_class.reltuples; null when never analyzed (-1) or unknown */
  est: number | null;
  total: number | null;
  heap: number | null;
  idx: number | null;
  live: number | null;
  dead: number | null;
  seqScan: number | null;
  idxScan: number | null;
  ins: number | null;
  upd: number | null;
  del: number | null;
  lastVacuum: string | null;
  lastAnalyze: string | null;
};

export type Index = { name: string; def: string; unique: boolean; primary: boolean; size: number | null; scans: number | null };

async function one(sql: string): Promise<Record<string, string | null> | null> {
  try {
    return objects((await runSql(sql))[0])[0] ?? null;
  } catch {
    return null;
  }
}

/** Sizes, row estimate and activity of a table; each part on its own so one the database lacks doesn't hide the rest. */
export async function loadStats(t: Table): Promise<Stats> {
  const r = reg(t);
  const [a, b, c] = await Promise.all([
    one(`select c.reltuples::bigint as est from pg_class c where c.oid = ${r}`),
    t.view ? Promise.resolve(null) : one(`select pg_total_relation_size(${r}) as total, pg_relation_size(${r}) as heap, pg_indexes_size(${r}) as idx`),
    t.view
      ? Promise.resolve(null)
      : one(
          `select n_live_tup as live, n_dead_tup as dead, seq_scan, idx_scan, n_tup_ins as ins, n_tup_upd as upd, n_tup_del as del,
                  greatest(last_vacuum, last_autovacuum)::text as vac, greatest(last_analyze, last_autoanalyze)::text as ana
             from pg_stat_user_tables where relid = ${r}`,
        ),
  ]);
  const est = n(a?.est);
  return {
    est: est !== null && est >= 0 ? est : null,
    total: n(b?.total),
    heap: n(b?.heap),
    idx: n(b?.idx),
    live: n(c?.live),
    dead: n(c?.dead),
    seqScan: n(c?.seq_scan),
    idxScan: n(c?.idx_scan),
    ins: n(c?.ins),
    upd: n(c?.upd),
    del: n(c?.del),
    lastVacuum: c?.vac ?? null,
    lastAnalyze: c?.ana ?? null,
  };
}

/** The table's indexes with their definition, size and scans since the stats were last reset. */
export async function loadIndexes(t: Table): Promise<Index[]> {
  const r = reg(t);
  let rows: Record<string, string | null>[];
  try {
    rows = objects(
      (
        await runSql(
          `select i.relname as name, pg_get_indexdef(x.indexrelid) as def, x.indisunique as uniq, x.indisprimary as prim,
                  pg_relation_size(x.indexrelid) as size, s.idx_scan as scans
             from pg_index x join pg_class i on i.oid = x.indexrelid
             left join pg_stat_user_indexes s on s.indexrelid = x.indexrelid
            where x.indrelid = ${r} order by i.relname`,
        )
      )[0],
    );
  } catch {
    // without sizes and scans, which not every database has
    rows = objects((await runSql(`select indexname as name, indexdef as def from pg_indexes where schemaname = ${lit(t.schema)} and tablename = ${lit(t.name)} order by indexname`))[0]);
  }
  return rows.map((x) => ({
    name: x.name ?? "",
    def: x.def ?? "",
    unique: yes(x.uniq) || /create unique/i.test(x.def ?? ""),
    primary: yes(x.prim) || (x.name ?? "").endsWith("_pkey"),
    size: n(x.size),
    scans: n(x.scans),
  }));
}

/** For each index whose definition (name aside) repeats an earlier one: the earlier one's name. */
export function duplicates(list: Index[]): Map<string, string> {
  const seen = new Map<string, string>();
  const out = new Map<string, string>();
  for (const i of list) {
    const key = i.def.replace(/INDEX\s+\S+\s+ON/i, "INDEX ON");
    const first = seen.get(key);
    if (first) out.set(i.name, first);
    else seen.set(key, i.name);
  }
  return out;
}

/** Rows as one INSERT statement, the values as SQL literals. */
export function insertSql(t: Table, rows: Record<string, any>[]): string {
  const cols = t.columns.map((c) => c.name);
  const vals = rows.map((r) => `  (${cols.map((c) => lit(r[c])).join(", ")})`);
  return `insert into ${ident(t.schema)}.${ident(t.name)} (${cols.map(ident).join(", ")}) values\n${vals.join(",\n")};`;
}

/** Types min/max work on in Postgres. */
const ORDERED = /^(smallint|integer|bigint|numeric|decimal|real|double|money|text|character|varchar|char|citext|name|date|time|timestamp|interval)/;

type ColStats = { rows: number; filled: number; distinct: number | null; min: string | null; max: string | null; top: { v: string | null; n: number }[] };

/** Counts, nulls, distinct values, range and the commonest values of one column, over the whole table. */
export function ColStatsSheet({ table, col, onClose }: { table: Table; col: Column | null; onClose: () => void }) {
  const [s, setS] = useState<ColStats | null>(null);
  const [err, setErr] = useState<Error | null>(null);
  useEffect(() => {
    if (!col) return;
    setS(null);
    setErr(null);
    const t = `${ident(table.schema)}.${ident(table.name)}`;
    const c = ident(col.name);
    const ord = ORDERED.test(col.type.toLowerCase());
    const json = /^json$/.test(col.type.toLowerCase());
    let gone = false;
    runSql(
      `select count(*) as rows, count(${c}) as filled${json ? "" : `, count(distinct ${c}) as distinct`}${ord ? `, min(${c})::text as min, max(${c})::text as max` : ""} from ${t};
       select ${c}::text as v, count(*) as n from ${t} group by 1 order by 2 desc, 1 limit 8;`,
    )
      .then(([a, b]) => {
        if (gone) return;
        const x = objects(a)[0] ?? {};
        setS({
          rows: Number(x.rows ?? 0),
          filled: Number(x.filled ?? 0),
          distinct: n(x.distinct),
          min: x.min ?? null,
          max: x.max ?? null,
          top: objects(b).map((r) => ({ v: r.v, n: Number(r.n ?? 0) })),
        });
      })
      .catch((e) => !gone && setErr(e));
    return () => {
      gone = true;
    };
  }, [col, table]);
  const nulls = s ? s.rows - s.filled : 0;
  return (
    <Sheet open={!!col} onClose={onClose} title={col ? `${col.name} stats` : "Column stats"} head={<>{col && <code className="inline">{col.type}</code>}<Info label="About these stats">Over every row of the table: the grid&apos;s filters don&apos;t apply.</Info></>} foot={<><span className="sp" /><Btn onClick={onClose}>Close</Btn></>}>
      <Failed error={err} what="the column's stats" />
      {!s && !err && <LoadingRows cols={2} rows={5} />}
      {s && (
        <>
          <div className="tb-statgrid">
            <div><span>Rows</span><b className="num">{num(s.rows)}</b></div>
            <div><span>NULL</span><b className="num">{num(nulls)}</b><small className="num">{s.rows ? `${((nulls / s.rows) * 100).toFixed(1)}%` : "—"}</small></div>
            <div><span>Distinct</span><b className="num">{s.distinct === null ? "—" : num(s.distinct)}</b>{s.distinct !== null && s.filled > 0 && s.distinct === s.filled && <small>all unique</small>}</div>
          </div>
          {(s.min !== null || s.max !== null) && <KeyList rows={[{ k: "Min", v: s.min ?? "NULL" }, { k: "Max", v: s.max ?? "NULL" }]} />}
          {s.top.length > 0 && (
            <>
              <span className="label">Most common values</span>
              <BarList labelWidth="22ch" rows={s.top.map((t, i) => ({ key: String(i), label: <span className={`mono ${t.v === null ? "muted" : ""}`}>{t.v ?? "NULL"}</span>, n: t.n }))} />
            </>
          )}
        </>
      )}
    </Sheet>
  );
}
