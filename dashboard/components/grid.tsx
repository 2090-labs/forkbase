"use client";

import { useEffect, useMemo, useState } from "react";
import { call, Column, jsonText, Table } from "@/lib/api";
import { highlightJson } from "@/lib/format";
import { Btn, Callout, Cli, Copy, Sheet, useToast } from "./ui";

/** RFC 4180 CSV: quoted fields, doubled quotes, newlines inside quotes, CRLF or LF. */
export function parseCsv(text: string): string[][] {
  const out: string[][] = [];
  let row: string[] = [];
  let f = "";
  let q = false;
  const s = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (q) {
      if (c === '"') {
        if (s[i + 1] === '"') {
          f += '"';
          i++;
        } else q = false;
      } else f += c;
    } else if (c === '"' && f === "") q = true;
    else if (c === ",") {
      row.push(f);
      f = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && s[i + 1] === "\n") i++;
      row.push(f);
      f = "";
      if (row.length > 1 || row[0] !== "") out.push(row);
      row = [];
    } else f += c;
  }
  if (f !== "" || row.length) {
    row.push(f);
    out.push(row);
  }
  return out;
}

function csvField(v: any): string {
  if (v === null || v === undefined) return "";
  const t = typeof v === "object" ? jsonText(v) : String(v);
  return /[",\n\r]/.test(t) || /^\s|\s$/.test(t) ? `"${t.replace(/"/g, '""')}"` : t;
}

export function toCsv(cols: string[], rows: Record<string, any>[]): string {
  return [cols.map(csvField).join(","), ...rows.map((r) => cols.map((c) => csvField(r[c])).join(","))].join("\r\n") + "\r\n";
}

export function download(name: string, text: string, type = "text/csv;charset=utf-8") {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** A JSON value, pretty and highlighted, in a sheet. */
export function JsonSheet({ value, title, onClose }: { value: any; title: string; onClose: () => void }) {
  const text = useMemo(() => (value === undefined ? "" : jsonText(value, 2)), [value]);
  return (
    <Sheet open={value !== undefined} onClose={onClose} title={title} foot={<><span className="sp" /><Copy text={text} label="JSON" show="Copy JSON" /><Btn onClick={onClose}>Close</Btn></>}>
      <pre className="code json" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlightJson(text) }} />
    </Sheet>
  );
}

const BATCH = 500;

/**
 * CSV into a table: the header names the columns, rows go in batches as REST inserts. An empty field is left to the
 * column's default when it has one, NULL when it may be, else sent as "".
 */
export function CsvImportSheet({ open, table, typed, prof, path, onClose, onDone }: { open: boolean; table: Table; typed: (c: Column, v: string) => any; prof: Record<string, string>; path: string; onClose: () => void; onDone: () => void }) {
  const toast = useToast();
  const [name, setName] = useState("");
  const [grid, setGrid] = useState<string[][] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [done, setDone] = useState(0);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!open) return;
    setName("");
    setGrid(null);
    setErr(null);
    setDone(0);
    setBusy(false);
  }, [open]);
  const head = grid?.[0] ?? [];
  const body = grid?.slice(1) ?? [];
  const byName = new Map(table.columns.map((c) => [c.name, c]));
  // a generated column is the database's to fill: its values in the file are skipped, as an export of the table has them
  const used = head.map((h) => {
    const c = byName.get(h.trim());
    return c && !c.generated ? c : null;
  });
  const unknown = head.filter((h, i) => !used[i] && !byName.get(h.trim())?.generated);
  const gen = head.filter((h) => byName.get(h.trim())?.generated);
  const missing = table.columns.filter((c) => !c.nullable && !c.has_default && !c.generated && !head.some((h) => h.trim() === c.name));
  const ragged = body.findIndex((r) => r.length !== head.length);

  const read = async (f: File | undefined) => {
    if (!f) return;
    setErr(null);
    setDone(0);
    if (f.size > 50 * 1024 * 1024) return setErr("At most 50 MB here; load bigger files with COPY in SQL.");
    setName(f.name);
    try {
      const g = parseCsv(await f.text());
      if (g.length < 2) return setErr("The file needs a header row and at least one row.");
      setGrid(g);
    } catch (e: any) {
      setErr(e.message);
    }
  };

  const go = async () => {
    if (!grid) return;
    setBusy(true);
    setErr(null);
    let n = 0;
    try {
      for (let i = 0; i < body.length; i += BATCH) {
        const batch = body.slice(i, i + BATCH).map((r) => {
          const o: Record<string, any> = {};
          used.forEach((c, k) => {
            if (!c) return;
            const v = r[k] ?? "";
            if (v === "") {
              if (c.has_default) return;
              o[c.name] = c.nullable ? null : "";
            } else o[c.name] = typed(c, v);
          });
          return o;
        });
        await call(path, { method: "POST", body: batch, headers: { ...prof, prefer: "return=minimal" } });
        n += batch.length;
        setDone(n);
      }
      toast.ok(`Imported ${n.toLocaleString("en-US")} ${n === 1 ? "row" : "rows"} into ${table.name}`);
      onDone();
    } catch (e: any) {
      setErr(`Stopped at row ${(n + 1).toLocaleString("en-US")} (${n.toLocaleString("en-US")} imported before it): ${e.message}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Sheet
      open={open}
      onClose={onClose}
      wide
      title={`Import CSV into ${table.name}`}
      foot={
        <>
          <Cli cmd={`POST /rest/v1/${table.name}  [ {...}, ... ]`} />
          <span className="sp" />
          <Btn onClick={onClose}>{done && !busy ? "Close" : "Cancel"}</Btn>
          <Btn kind="primary" disabled={busy || !grid || !used.some(Boolean) || ragged >= 0 || !!missing.length} onClick={() => void go()}>
            {busy ? `Importing… ${done.toLocaleString("en-US")} of ${body.length.toLocaleString("en-US")}` : grid ? `Import ${body.length.toLocaleString("en-US")} ${body.length === 1 ? "row" : "rows"}` : "Import"}
          </Btn>
        </>
      }
    >
      <p className="muted">The first row names the columns. Rows go in as inserts of {BATCH} at a time; a refused batch stops the import, and the batches before it stay.</p>
      <label className="drop">
        <input type="file" accept=".csv,text/csv" onChange={(e) => void read(e.target.files?.[0])} />
        <span>{name ? <><b className="mono">{name}</b> · {body.length.toLocaleString("en-US")} rows, {head.length} columns. Pick another file to replace it.</> : "Pick a .csv file"}</span>
      </label>
      {err && <Callout tone="bad" title="Can't import">{err}</Callout>}
      {grid && (
        <>
          {!!unknown.length && <Callout tone="info" title={`${unknown.length} ${unknown.length === 1 ? "column isn't" : "columns aren't"} in ${table.name}, so ${unknown.length === 1 ? "it is" : "they are"} skipped`}><span className="mono">{unknown.join(", ")}</span></Callout>}
          {!!gen.length && <Callout tone="info" title={`${gen.length === 1 ? "A generated column is" : `${gen.length} generated columns are`} skipped`}>The database computes <span className="mono">{gen.join(", ")}</span> from the other columns.</Callout>}
          {!!missing.length && <Callout tone="bad" title="Required columns are missing">{missing.map((c) => c.name).join(", ")} can&apos;t be empty and have no default. Add them to the file.</Callout>}
          {ragged >= 0 && <Callout tone="bad" title={`Row ${ragged + 2} has ${body[ragged].length} fields, the header ${head.length}`}>Every row needs as many fields as the header. A comma inside a value needs quotes.</Callout>}
          <span className="label">The first rows</span>
          <div className="scroll grid-prev" tabIndex={0} role="region" aria-label="Preview">
            <table>
              <thead>
                <tr>{head.map((h, i) => <th key={i} className={used[i] ? "mono" : "mono muted"}>{h}{!used[i] && " (skipped)"}</th>)}</tr>
              </thead>
              <tbody>
                {body.slice(0, 5).map((r, i) => (
                  <tr key={i}>{head.map((_, k) => <td key={k} className={`mono ${r[k] ? "" : "null"}`}>{r[k] || (used[k]?.has_default ? "default" : "NULL")}</td>)}</tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </Sheet>
  );
}
