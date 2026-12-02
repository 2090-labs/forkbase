"use client";

import Link from "next/link";
import { useMemo, useState } from "react";
import { Table } from "@/lib/api";

const W = 220;
const HEAD = 30;
const ROW = 20;
const GAP_X = 90;
const GAP_Y = 28;
const MAX_ROWS = 14;

type Box = { t: Table; x: number; y: number; h: number; rows: string[] };

/** Columns, left to right, by how far a table is from the tables it points at: referenced tables first. */
function levels(tables: Table[]): Map<string, number> {
  const key = (s: string, n: string) => `${s}.${n}`;
  const here = new Set(tables.map((t) => key(t.schema, t.name)));
  const lvl = new Map<string, number>();
  const visit = (t: Table, seen: Set<string>): number => {
    const k = key(t.schema, t.name);
    if (lvl.has(k)) return lvl.get(k)!;
    if (seen.has(k)) return 0;
    seen.add(k);
    let l = 0;
    for (const f of t.fks) {
      const to = key(f.schema, f.table);
      if (to === k || !here.has(to)) continue;
      const target = tables.find((x) => key(x.schema, x.name) === to)!;
      l = Math.max(l, visit(target, seen) + 1);
    }
    lvl.set(k, l);
    return l;
  };
  for (const t of tables) visit(t, new Set());
  return lvl;
}

/**
 * The schema's tables as boxes, with a line from each foreign key's column to the table it points at. Laid out in
 * columns: tables nothing else needs on the left of those that point at them. Click a table to open it.
 */
export function SchemaDiagram({ tables }: { tables: Table[] }) {
  const [hover, setHover] = useState<string | null>(null);
  const { boxes, width, height } = useMemo(() => {
    const lvl = levels(tables);
    const cols: Table[][] = [];
    for (const t of [...tables].sort((a, b) => a.name.localeCompare(b.name))) {
      const l = lvl.get(`${t.schema}.${t.name}`) ?? 0;
      (cols[l] ??= []).push(t);
    }
    const boxes = new Map<string, Box>();
    let height = 0;
    cols.forEach((col, ci) => {
      let y = 16;
      for (const t of col) {
        const shown = t.columns.slice(0, MAX_ROWS).map((c) => c.name);
        if (t.columns.length > MAX_ROWS) shown.push(`+${t.columns.length - MAX_ROWS} more`);
        const h = HEAD + shown.length * ROW + 8;
        boxes.set(`${t.schema}.${t.name}`, { t, x: 16 + ci * (W + GAP_X), y, h, rows: shown });
        y += h + GAP_Y;
      }
      height = Math.max(height, y);
    });
    return { boxes, width: 32 + cols.length * (W + GAP_X) - GAP_X, height: height + 8 };
  }, [tables]);

  const rowY = (b: Box, col: string) => {
    const i = b.rows.indexOf(col);
    return b.y + HEAD + (i < 0 ? 0 : i) * ROW + ROW / 2 + 4;
  };
  const edges: { id: string; d: string; on: boolean }[] = [];
  for (const b of boxes.values()) {
    for (const f of b.t.fks) {
      const to = boxes.get(`${f.schema}.${f.table}`);
      if (!to) continue;
      const y1 = rowY(b, f.column);
      const y2 = rowY(to, f.ref_column);
      const self = to === b;
      // from the referencing column's left (or right, when the target sits to the right) to the referenced column
      const right = to.x > b.x;
      const x1 = right ? b.x + W : b.x;
      const x2 = self ? b.x + W : right ? to.x : to.x + W;
      const bend = self ? 40 : Math.max(30, Math.abs(x2 - x1) / 2);
      const d = self
        ? `M${b.x + W},${y1} C${b.x + W + bend},${y1} ${b.x + W + bend},${y2} ${x2},${y2}`
        : `M${x1},${y1} C${x1 + (right ? bend : -bend)},${y1} ${x2 + (right ? -bend : bend)},${y2} ${x2},${y2}`;
      const id = `${b.t.name}.${f.column}`;
      edges.push({ id, d, on: hover === `${b.t.schema}.${b.t.name}` || hover === `${to.t.schema}.${to.t.name}` });
    }
  }

  if (!tables.length) return null;
  return (
    <div className="diagram scroll" tabIndex={0} role="region" aria-label="Schema diagram">
      <svg width={width} height={height} role="img" aria-label={`${tables.length} tables and their foreign keys`}>
        <defs>
          <marker id="fk-end" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
            <path d="M0,0 L8,4 L0,8 z" className="dg-arrow" />
          </marker>
        </defs>
        {edges.map((e) => (
          <path key={e.id} d={e.d} className={`dg-edge ${e.on ? "on" : ""}`} markerEnd="url(#fk-end)" />
        ))}
        {[...boxes.entries()].map(([k, b]) => {
          const pks = new Set(b.t.pk);
          const fks = new Set(b.t.fks.map((f) => f.column));
          return (
            <g key={k} onMouseEnter={() => setHover(k)} onMouseLeave={() => setHover(null)} className={`dg-box ${hover === k ? "on" : ""}`}>
              <rect x={b.x} y={b.y} width={W} height={b.h} rx={8} className="dg-card" />
              <path d={`M${b.x},${b.y + HEAD} h${W}`} className="dg-rule" />
              <foreignObject x={b.x} y={b.y} width={W} height={HEAD}>
                <Link href={`/tables/?t=${b.t.schema}.${b.t.name}`} className="dg-name mono" title={`Open ${b.t.schema}.${b.t.name}`}>
                  {b.t.view ? "◇ " : ""}{b.t.name}
                </Link>
              </foreignObject>
              {b.rows.map((c, i) => {
                const col = b.t.columns.find((x) => x.name === c);
                const y = b.y + HEAD + i * ROW + ROW / 2 + 8;
                return (
                  <g key={c}>
                    <text x={b.x + 12} y={y} className={`dg-col ${pks.has(c) ? "pk" : ""} ${col ? "" : "more"}`}>
                      {pks.has(c) ? "◆ " : fks.has(c) ? "→ " : ""}{c}
                    </text>
                    {col && <text x={b.x + W - 12} y={y} textAnchor="end" className="dg-type">{col.type.length > 16 ? col.type.slice(0, 15) + "…" : col.type}</text>}
                  </g>
                );
              })}
            </g>
          );
        })}
      </svg>
    </div>
  );
}
