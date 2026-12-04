"use client";

// The schema as a canvas: every table a card with all its columns, a line from each foreign key to the column it points
// at. Drag the canvas to pan, scroll to pan, pinch or Ctrl/⌘ + scroll to zoom, drag a table by its header to move it.
// Moved tables are remembered per schema in this browser; Auto layout puts them back.
import Link from "next/link";
import { useRouter } from "next/navigation";
import { PointerEvent as RPointerEvent, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Table } from "@/lib/api";
import { num } from "@/lib/format";
import { Btn, Icon, Info, Select, Tip, useToast } from "@/components/ui";

const W = 264;
const HEAD = 38;
const ROW = 26;
const GAP_X = 120;
const GAP_Y = 44;
const PAD = 60;
const MIN_K = 0.2;
const MAX_K = 2;

type P = { x: number; y: number };
type View = { x: number; y: number; k: number };
const key = (t: { schema: string; name: string }) => `${t.schema}.${t.name}`;
const hgt = (t: Table) => HEAD + Math.max(1, t.columns.length) * ROW + 6;
const SHORT: Record<string, string> = {
  "timestamp with time zone": "timestamptz",
  "timestamp without time zone": "timestamp",
  "time with time zone": "timetz",
  "time without time zone": "time",
  "character varying": "varchar",
  character: "char",
  "double precision": "float8",
  real: "float4",
  integer: "int4",
  bigint: "int8",
  smallint: "int2",
  boolean: "bool",
};
/** The short name Postgres tools show: timestamptz, int8, varchar(40), text[]. */
const short = (t: string) => {
  const arr = t.endsWith("[]");
  const base = arr ? t.slice(0, -2) : t;
  const m = base.match(/^([a-z ]+?)(\(.*\))?$/);
  const s = m && SHORT[m[1]] ? SHORT[m[1]] + (m[2] ?? "") : base;
  return arr ? s + "[]" : s;
};

/** Columns of tables, left to right: tables nothing points at need nothing; each table sits right of what it references. */
function autoLayout(tables: Table[]): Map<string, P> {
  const here = new Map(tables.map((t) => [key(t), t]));
  const lvl = new Map<string, number>();
  const visit = (t: Table, seen: Set<string>): number => {
    const k = key(t);
    if (lvl.has(k)) return lvl.get(k)!;
    if (seen.has(k)) return 0;
    seen.add(k);
    let l = 0;
    for (const f of t.fks) {
      const to = here.get(`${f.schema}.${f.table}`);
      if (!to || to === t) continue;
      l = Math.max(l, visit(to, seen) + 1);
    }
    lvl.set(k, l);
    return l;
  };
  for (const t of tables) visit(t, new Set());
  const cols: Table[][] = [];
  for (const t of [...tables].sort((a, b) => a.name.localeCompare(b.name))) (cols[lvl.get(key(t)) ?? 0] ??= []).push(t);
  // very tall columns wrap into a second column beside them, so the canvas stays roughly as wide as it is tall
  const total = tables.reduce((s, t) => s + hgt(t) + GAP_Y, 0);
  const cap = Math.max(900, Math.sqrt(total * (W + GAP_X)) * 1.1);
  const out = new Map<string, P>();
  let x = PAD;
  for (const col of cols.filter(Boolean)) {
    let y = PAD;
    for (const t of col) {
      if (y > PAD && y + hgt(t) > cap) {
        x += W + GAP_X;
        y = PAD;
      }
      out.set(key(t), { x, y });
      y += hgt(t) + GAP_Y;
    }
    x += W + GAP_X;
  }
  return out;
}

/** The schema as SQL: tables, columns, not null, primary keys and foreign keys. Defaults, checks and indexes are left out. */
export function schemaSql(tables: Table[]) {
  const q = (s: string) => (/^[a-z_][a-z0-9_]*$/.test(s) ? s : `"${s.replace(/"/g, '""')}"`);
  const out: string[] = [];
  for (const t of [...tables].filter((x) => !x.view).sort((a, b) => a.name.localeCompare(b.name))) {
    const lines = t.columns.map((c) => `  ${q(c.name)} ${c.type}${c.nullable ? "" : " not null"}`);
    if (t.pk.length) lines.push(`  primary key (${t.pk.map(q).join(", ")})`);
    for (const f of t.fks) lines.push(`  foreign key (${q(f.column)}) references ${q(f.schema)}.${q(f.table)} (${q(f.ref_column)})`);
    out.push(`create table ${q(t.schema)}.${q(t.name)} (\n${lines.join(",\n")}\n);`);
  }
  return out.join("\n\n") + "\n";
}

function Glyph({ kind }: { kind: "pk" | "nn" | "null" | "fk" | "def" }) {
  if (kind === "pk")
    return (
      <svg viewBox="0 0 16 16" className="vz-g pk" aria-hidden="true">
        <circle cx="5.5" cy="8" r="3" fill="none" stroke="currentColor" strokeWidth="1.6" />
        <path d="M8.5 8h6M12.5 8v2.5M14.5 8v2" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
      </svg>
    );
  if (kind === "fk")
    return (
      <svg viewBox="0 0 16 16" className="vz-g fk" aria-hidden="true">
        <path d="M6.5 9.5l3-3M5 7.5L3.8 8.7a2.3 2.3 0 0 0 3.3 3.3L8.3 10.8M11 8.5l1.2-1.2a2.3 2.3 0 0 0-3.3-3.3L7.7 5.2" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
      </svg>
    );
  if (kind === "def")
    return (
      <svg viewBox="0 0 16 16" className="vz-g def" aria-hidden="true">
        <path d="M4 8h8M8 4v8" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
      </svg>
    );
  return (
    <svg viewBox="0 0 16 16" className={`vz-g ${kind}`} aria-hidden="true">
      <path d="M8 3.5L12.5 8 8 12.5 3.5 8z" fill={kind === "nn" ? "currentColor" : "none"} stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" />
    </svg>
  );
}

export function Visualiser({ tables, schema, schemas, onSchema }: { tables: Table[]; schema: string; schemas: string[]; onSchema: (s: string) => void }) {
  const router = useRouter();
  const toast = useToast();
  const box = useRef<HTMLDivElement>(null);
  const store = `fb.vz.${schema}`;
  const auto = useMemo(() => autoLayout(tables), [tables]);
  const [moved, setMoved] = useState<Record<string, P>>({});
  useEffect(() => {
    try {
      setMoved(JSON.parse(localStorage.getItem(store) ?? "{}"));
    } catch {
      setMoved({});
    }
  }, [store]);
  const pos = useCallback((k: string): P => moved[k] ?? auto.get(k) ?? { x: 0, y: 0 }, [moved, auto]);
  const byKey = useMemo(() => new Map(tables.map((t) => [key(t), t])), [tables]);
  const [view, setView] = useState<View>({ x: 0, y: 0, k: 1 });
  const [size, setSize] = useState({ w: 1000, h: 700 });
  const [sel, setSel] = useState<string | null>(null);
  const [hover, setHover] = useState<string | null>(null);
  const [find, setFind] = useState("");
  const [full, setFull] = useState(false);

  // world bounds of every table
  const bounds = useMemo(() => {
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const t of tables) {
      const p = pos(key(t));
      x0 = Math.min(x0, p.x);
      y0 = Math.min(y0, p.y);
      x1 = Math.max(x1, p.x + W);
      y1 = Math.max(y1, p.y + hgt(t));
    }
    return tables.length ? { x0, y0, x1, y1 } : { x0: 0, y0: 0, x1: 1, y1: 1 };
  }, [tables, pos]);

  const fit = useCallback(
    (only?: string) => {
      const b = only
        ? (() => {
            const p = pos(only);
            const t = byKey.get(only)!;
            return { x0: p.x, y0: p.y, x1: p.x + W, y1: p.y + hgt(t) };
          })()
        : bounds;
      const pad = only ? 160 : 48;
      const k = Math.min(only ? 1 : MAX_K, Math.max(MIN_K, Math.min((size.w - pad * 2) / (b.x1 - b.x0), (size.h - pad * 2) / (b.y1 - b.y0))));
      setView({ k, x: size.w / 2 - ((b.x0 + b.x1) / 2) * k, y: size.h / 2 - ((b.y0 + b.y1) / 2) * k });
    },
    [bounds, size, pos, byKey],
  );

  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    setSize({ w: el.clientWidth, h: el.clientHeight });
    return () => ro.disconnect();
  }, []);
  // fit once per schema, after the size is known
  const fitted = useRef<string | null>(null);
  useEffect(() => {
    if (fitted.current === schema || !tables.length || size.w < 50) return;
    fitted.current = schema;
    fit();
  }, [schema, tables.length, size.w, fit]);

  // wheel: pan, or zoom with Ctrl/⌘ (and trackpad pinch, which arrives as ctrl + wheel)
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const on = (e: WheelEvent) => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      if (e.ctrlKey || e.metaKey) {
        const mx = e.clientX - r.left;
        const my = e.clientY - r.top;
        setView((v) => {
          const k = Math.min(MAX_K, Math.max(MIN_K, v.k * Math.exp(-e.deltaY * 0.01)));
          return { k, x: mx - ((mx - v.x) / v.k) * k, y: my - ((my - v.y) / v.k) * k };
        });
      } else setView((v) => ({ ...v, x: v.x - e.deltaX, y: v.y - e.deltaY }));
    };
    el.addEventListener("wheel", on, { passive: false });
    return () => el.removeEventListener("wheel", on);
  }, []);

  useEffect(() => {
    const on = () => setFull(document.fullscreenElement === box.current?.parentElement);
    document.addEventListener("fullscreenchange", on);
    return () => document.removeEventListener("fullscreenchange", on);
  }, []);

  const zoomBy = (f: number) =>
    setView((v) => {
      const k = Math.min(MAX_K, Math.max(MIN_K, v.k * f));
      return { k, x: size.w / 2 - ((size.w / 2 - v.x) / v.k) * k, y: size.h / 2 - ((size.h / 2 - v.y) / v.k) * k };
    });

  // dragging: the canvas pans, a table's header moves the table
  const drag = useRef<{ kind: "pan" | "node"; id?: string; sx: number; sy: number; ox: number; oy: number; moved: boolean } | null>(null);
  const down = (e: RPointerEvent, id?: string) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    const o = id ? pos(id) : { x: view.x, y: view.y };
    drag.current = { kind: id ? "node" : "pan", id, sx: e.clientX, sy: e.clientY, ox: o.x, oy: o.y, moved: false };
  };
  const move = (e: RPointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.sx;
    const dy = e.clientY - d.sy;
    if (Math.abs(dx) + Math.abs(dy) > 3) d.moved = true;
    if (d.kind === "pan") setView((v) => ({ ...v, x: d.ox + dx, y: d.oy + dy }));
    else setMoved((m) => ({ ...m, [d.id!]: { x: Math.round(d.ox + dx / view.k), y: Math.round(d.oy + dy / view.k) } }));
  };
  const up = (e: RPointerEvent) => {
    const d = drag.current;
    drag.current = null;
    if (!d) return;
    if (d.kind === "node" && d.moved) setMoved((m) => (localStorage.setItem(store, JSON.stringify(m)), m));
    if (!d.moved) setSel(d.kind === "node" ? d.id! : null);
    void e;
  };

  const relayout = () => {
    localStorage.removeItem(store);
    setMoved({});
    fitted.current = null;
    setTimeout(() => fit(), 0);
  };
  const copySql = async () => {
    await navigator.clipboard.writeText(schemaSql(tables));
    toast.ok(`${num(tables.filter((t) => !t.view).length)} tables copied as SQL`);
  };
  const fullscreen = () => {
    const el = box.current?.parentElement;
    if (!el) return;
    if (document.fullscreenElement) void document.exitFullscreen();
    else void el.requestFullscreen();
  };

  // find: dim what doesn't match; Enter jumps to the first match
  const f = find.trim().toLowerCase();
  const matches = useMemo(() => (f ? tables.filter((t) => t.name.toLowerCase().includes(f) || t.columns.some((c) => c.name.toLowerCase().includes(f))) : []), [tables, f]);
  const matchSet = new Set(matches.map(key));
  const focus = sel ?? hover;
  const linked = useMemo(() => {
    const s = new Set<string>();
    if (!focus) return s;
    const t = byKey.get(focus);
    for (const fk of t?.fks ?? []) s.add(`${fk.schema}.${fk.table}`);
    for (const o of tables) if (o.fks.some((fk) => `${fk.schema}.${fk.table}` === focus)) s.add(key(o));
    return s;
  }, [focus, byKey, tables]);

  const rowY = (k: string, col: string) => {
    const t = byKey.get(k)!;
    const i = Math.max(0, t.columns.findIndex((c) => c.name === col));
    return pos(k).y + HEAD + i * ROW + ROW / 2;
  };
  const edges = useMemo(() => {
    const out: { id: string; d: string; a: P; b: P; on: boolean }[] = [];
    for (const t of tables) {
      const k = key(t);
      for (const fk of t.fks) {
        const tk = `${fk.schema}.${fk.table}`;
        if (!byKey.has(tk)) continue;
        const p = pos(k);
        const q = pos(tk);
        const y1 = rowY(k, fk.column);
        const y2 = rowY(tk, fk.ref_column);
        let a: P, b: P, d: string;
        if (tk === k || Math.abs(p.x - q.x) < W * 0.6) {
          // side by side vertically, or a link to itself: loop out on the right
          const xr = Math.max(p.x, q.x) + W;
          a = { x: p.x + W, y: y1 };
          b = { x: q.x + W, y: y2 };
          const out2 = xr + 36 + Math.min(80, Math.abs(y2 - y1) / 6);
          d = `M${a.x},${a.y} C${out2},${a.y} ${out2},${b.y} ${b.x},${b.y}`;
        } else {
          const right = q.x > p.x;
          a = { x: right ? p.x + W : p.x, y: y1 };
          b = { x: right ? q.x : q.x + W, y: y2 };
          const bend = Math.max(40, Math.abs(b.x - a.x) / 2);
          d = `M${a.x},${a.y} C${a.x + (right ? bend : -bend)},${a.y} ${b.x + (right ? -bend : bend)},${b.y} ${b.x},${b.y}`;
        }
        out.push({ id: `${k}.${fk.column}`, d, a, b, on: focus === k || focus === tk });
      }
    }
    return out;
  }, [tables, byKey, pos, focus]); // eslint-disable-line react-hooks/exhaustive-deps

  // minimap: the whole schema scaled into a small box, with the visible part outlined
  const MW = 200;
  const MH = 132;
  const span = { w: bounds.x1 - bounds.x0 + PAD * 2, h: bounds.y1 - bounds.y0 + PAD * 2 };
  const ms = Math.min(MW / span.w, MH / span.h);
  const mo = { x: (MW - span.w * ms) / 2 - (bounds.x0 - PAD) * ms, y: (MH - span.h * ms) / 2 - (bounds.y0 - PAD) * ms };
  const miniMove = (e: RPointerEvent<SVGSVGElement>) => {
    if (e.type === "pointermove" && e.buttons !== 1) return;
    const r = e.currentTarget.getBoundingClientRect();
    const wx = (e.clientX - r.left - mo.x) / ms;
    const wy = (e.clientY - r.top - mo.y) / ms;
    setView((v) => ({ ...v, x: size.w / 2 - wx * v.k, y: size.h / 2 - wy * v.k }));
  };

  const nFk = tables.reduce((s, t) => s + t.fks.length, 0);
  const anyNull = tables.some((t) => t.columns.some((c) => c.nullable));
  const anyDef = tables.some((t) => t.columns.some((c) => c.has_default));

  return (
    <div className={`vz ${full ? "is-full" : ""}`}>
      <div className="vz-bar">
        <Select label="Schema" value={schema} onChange={onSchema} options={schemas.map((s) => ({ value: s, label: `schema ${s}` }))} mono width={200} />
        <label className="vz-find">
          <Icon name="search" />
          <input
            value={find}
            onChange={(e) => setFind(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && matches[0]) {
                setSel(key(matches[0]));
                fit(key(matches[0]));
              }
              if (e.key === "Escape") setFind("");
            }}
            placeholder="Find table or column"
            aria-label="Find table or column"
          />
          {f && <span className="vz-n num">{num(matches.length)}</span>}
        </label>
        <span className="vz-count">{num(tables.length)} tables, {num(nFk)} links</span>
        <span className="sp" />
        <Tip label="Tables, columns, not null, primary and foreign keys. Defaults, checks and indexes are left out." side="bottom">
          <Btn icon="copy" onClick={() => void copySql()}>Copy as SQL</Btn>
        </Tip>
        <Btn onClick={relayout}>Auto layout</Btn>
        <Link className="btn" href={sel ? `/tables/?t=${encodeURIComponent(sel)}` : "/tables/"}>{sel ? `Open ${byKey.get(sel)?.name ?? "table"}` : "Table editor"}</Link>
        <Btn iconOnly icon={full ? "collapse" : "expand"} aria-label={full ? "Leave full screen" : "Full screen"} onClick={fullscreen} />
      </div>

      <div
        ref={box}
        className="vz-canvas"
        style={{ backgroundPosition: `${view.x}px ${view.y}px`, backgroundSize: `${20 * view.k}px ${20 * view.k}px` }}
        onPointerDown={(e) => down(e)}
        onPointerMove={move}
        onPointerUp={up}
        onKeyDown={(e) => {
          if (e.key === "Escape") setSel(null);
          if (e.key === "+" || e.key === "=") zoomBy(1.2);
          if (e.key === "-") zoomBy(1 / 1.2);
          if (e.key === "0") fit();
        }}
        tabIndex={0}
        role="application"
        aria-label={`Schema ${schema}: ${tables.length} tables. Drag to pan, Ctrl or Command and scroll to zoom.`}
      >
        <div className="vz-world" style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.k})` }}>
          <svg className="vz-edges" width="1" height="1" overflow="visible" aria-hidden="true">
            {edges.map((e) => (
              <g key={e.id} className={`vz-edge ${e.on && !f ? "on" : ""} ${(focus && !e.on) || f ? "dim" : ""}`}>
                <path d={e.d} />
                <circle cx={e.a.x} cy={e.a.y} r={3} />
                <rect x={e.b.x - 2} y={e.b.y - 5} width={4} height={10} rx={1} />
              </g>
            ))}
          </svg>
          {tables.map((t) => {
            const k = key(t);
            const p = pos(k);
            const pk = new Set(t.pk);
            const fkCols = new Map(t.fks.map((x) => [x.column, x]));
            const dim = f ? !matchSet.has(k) : !!focus && focus !== k && !linked.has(k);
            return (
              <div key={k} className={`vz-node ${sel === k ? "sel" : ""} ${linked.has(k) ? "rel" : ""} ${dim ? "dim" : ""} ${t.view ? "view" : ""}`} style={{ left: p.x, top: p.y, width: W }} onMouseEnter={() => setHover(k)} onMouseLeave={() => setHover(null)}>
                <div className="vz-head" onPointerDown={(e) => down(e, k)} onDoubleClick={() => router.push(`/tables/?t=${encodeURIComponent(k)}`)} title="Drag to move. Double-click to open.">
                  <Icon name={t.view ? "eye" : "table"} />
                  <span className="vz-name mono">{t.name}</span>
                  {t.view && <span className="vz-tag">view</span>}
                  <Link className="vz-open" href={`/tables/?t=${encodeURIComponent(k)}`} aria-label={`Open ${t.name} in the table editor`} onPointerDown={(e) => e.stopPropagation()}>
                    <Icon name="ext" />
                  </Link>
                </div>
                {t.columns.map((c) => {
                  const fk = fkCols.get(c.name);
                  const hit = f && c.name.toLowerCase().includes(f);
                  return (
                    <div key={c.name} className={`vz-row ${pk.has(c.name) ? "pk" : ""} ${hit ? "hit" : ""}`} title={`${c.name} ${c.type}${c.nullable ? "" : " not null"}${c.has_default ? ", has a default" : ""}${fk ? `, references ${fk.table}.${fk.ref_column}` : ""}`}>
                      <span className="vz-ic">{pk.has(c.name) ? <Glyph kind="pk" /> : <Glyph kind={c.nullable ? "null" : "nn"} />}</span>
                      <span className="vz-col mono">{c.name}</span>
                      {fk && <Glyph kind="fk" />}
                      {c.has_default && !pk.has(c.name) && <Glyph kind="def" />}
                      <span className="vz-type mono">{short(c.type)}</span>
                    </div>
                  );
                })}
                {!t.columns.length && <div className="vz-row muted">No columns</div>}
              </div>
            );
          })}
        </div>

        <div className="vz-zoom" onPointerDown={(e) => e.stopPropagation()}>
          <Btn iconOnly small icon="minus" aria-label="Zoom out" onClick={() => zoomBy(1 / 1.2)} />
          <button type="button" className="vz-pct num" onClick={() => fit()} title="Fit every table (0)">{Math.round(view.k * 100)}%</button>
          <Btn iconOnly small icon="plus" aria-label="Zoom in" onClick={() => zoomBy(1.2)} />
          <Info label="Canvas keys">Drag the canvas to pan; scroll pans too. Ctrl or ⌘ and scroll, or pinch, zooms. + and − zoom, 0 fits. Drag a table by its name to move it; double-click opens it.</Info>
        </div>

        <svg className="vz-mini" width={MW} height={MH} onPointerDown={(e) => { e.stopPropagation(); e.currentTarget.setPointerCapture(e.pointerId); miniMove(e); }} onPointerMove={miniMove} aria-label="Overview; click to move there" role="img">
          {tables.map((t) => {
            const p = pos(key(t));
            return <rect key={key(t)} x={mo.x + p.x * ms} y={mo.y + p.y * ms} width={W * ms} height={hgt(t) * ms} className={sel === key(t) ? "sel" : matchSet.has(key(t)) ? "hit" : undefined} />;
          })}
          <rect className="vz-port" x={mo.x + (-view.x / view.k) * ms} y={mo.y + (-view.y / view.k) * ms} width={(size.w / view.k) * ms} height={(size.h / view.k) * ms} />
        </svg>
      </div>

      <div className="vz-legend">
        <span><Glyph kind="pk" />Primary key</span>
        {nFk > 0 && <span><Glyph kind="fk" />Foreign key</span>}
        {anyNull && <span><Glyph kind="null" />Nullable</span>}
        <span><Glyph kind="nn" />Non-nullable</span>
        {anyDef && <span><Glyph kind="def" />Has a default</span>}
      </div>
    </div>
  );
}
