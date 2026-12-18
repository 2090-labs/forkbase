"use client";

import { ReactNode, useEffect, useMemo, useRef, useState } from "react";

/** One series: its name (the legend and tooltip) and its colour, a CSS colour or variable. */
export type Series = { name: string; color: string };

/** Time-bucketed values: `values[i]` belongs to `series[i]`; null is "no data", drawn as a gap. */
export type Point = { at: number; values: (number | null)[] };

const H = 160;
const PAD = { top: 8, right: 8, bottom: 22, left: 44 };

function useWidth() {
  const ref = useRef<HTMLDivElement>(null);
  const [w, setW] = useState(600);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => setW(Math.max(200, Math.round(e.contentRect.width))));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, w] as const;
}

/** A round top for an axis: 1, 2, 5 × 10ⁿ. */
function niceMax(v: number) {
  if (v <= 0) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  for (const m of [1, 2, 5, 10]) if (m * p >= v) return m * p;
  return 10 * p;
}

function tickTime(at: number, stepMs: number) {
  const d = new Date(at);
  if (stepMs >= 3600_000) return d.toLocaleDateString("en-US", { month: "short", day: "numeric" });
  return d.toLocaleTimeString("en-US", { hour: "2-digit", minute: "2-digit", hour12: false });
}

function tipTime(at: number, stepMs: number) {
  const a = new Date(at);
  const b = new Date(at + stepMs);
  const t = (d: Date) => d.toLocaleTimeString("en-US", { hour: "2-digit", minute: "2-digit", hour12: false });
  const day = a.toLocaleDateString("en-US", { month: "short", day: "numeric" });
  return `${day}, ${t(a)}–${t(b)}`;
}

/**
 * A time chart: stacked bars (`kind="bars"`), or lines (`kind="lines"`) for measures that don't add up. One y-axis,
 * a recessive grid, a hover tooltip naming every series, and the numbers as a table for screen readers.
 */
export function TimeChart({
  title,
  points,
  series,
  stepMs,
  kind = "bars",
  fmt = (n) => n.toLocaleString("en-US"),
  empty,
  height = H,
}: {
  height?: number;
  title: string;
  points: Point[];
  series: Series[];
  stepMs: number;
  kind?: "bars" | "lines";
  fmt?: (n: number) => string;
  empty?: ReactNode;
}) {
  const [ref, w] = useWidth();
  const H = height;
  const [hover, setHover] = useState<number | null>(null);
  const iw = w - PAD.left - PAD.right;
  const ih = H - PAD.top - PAD.bottom;
  const n = points.length;
  const max = useMemo(() => {
    const tops = points.map((p) => (kind === "bars" ? p.values.reduce<number>((a, v) => a + (v ?? 0), 0) : Math.max(0, ...p.values.map((v) => v ?? 0))));
    return niceMax(Math.max(0, ...tops));
  }, [points, kind]);
  const has = points.some((p) => p.values.some((v) => (v ?? 0) > 0));
  const slot = n ? iw / n : iw;
  const bw = Math.max(1, Math.min(14, slot - 2));
  const y = (v: number) => PAD.top + ih - (v / max) * ih;
  const x = (i: number) => PAD.left + i * slot + slot / 2;
  const ticks = [0, max / 2, max];
  const every = Math.max(1, Math.ceil(n / Math.max(2, Math.floor(iw / 90))));
  const h = hover !== null ? points[hover] : null;

  return (
    <figure className="chart">
      <figcaption className="chart-head">
        <span className="chart-t">{title}</span>
        {series.length > 1 && (
          <span className="chart-legend">
            {series.map((s) => (
              <span key={s.name}>
                <i style={{ background: s.color }} />
                {s.name}
              </span>
            ))}
          </span>
        )}
      </figcaption>
      <div ref={ref} className="chart-plot" onMouseLeave={() => setHover(null)}>
        <svg width={w} height={H} role="img" aria-label={`${title}, ${n} time buckets`}>
          {ticks.map((t) => (
            <g key={t}>
              <line x1={PAD.left} x2={w - PAD.right} y1={y(t)} y2={y(t)} className="chart-grid" />
              <text x={PAD.left - 6} y={y(t) + 3} className="chart-ax" textAnchor="end">{fmt(t)}</text>
            </g>
          ))}
          {points.map((p, i) =>
            i % every === 0 ? (
              <text key={p.at} x={x(i)} y={H - 4} className="chart-ax" textAnchor="middle">{tickTime(p.at, stepMs)}</text>
            ) : null,
          )}
          {hover !== null && <rect x={PAD.left + hover * slot} y={PAD.top} width={slot} height={ih} className="chart-hl" />}
          {kind === "bars"
            ? points.map((p, i) => {
                let base = 0;
                return (
                  <g key={p.at}>
                    {p.values.map((v, k) => {
                      if (!v) return null;
                      const top = y(base + v);
                      const bottom = y(base);
                      base += v;
                      // a 2px surface gap between stacked segments, rounded only where the stack ends
                      const gap = k > 0 ? 1 : 0;
                      return <rect key={k} x={x(i) - bw / 2} y={top} width={bw} height={Math.max(1, bottom - top - gap)} rx={Math.min(4, bw / 2)} fill={series[k].color} />;
                    })}
                  </g>
                );
              })
            : series.map((s, k) => {
                let d = "";
                points.forEach((p, i) => {
                  const v = p.values[k];
                  if (v === null || v === undefined) return;
                  const prev = i > 0 ? points[i - 1].values[k] : null;
                  d += `${prev === null || prev === undefined || !d ? "M" : "L"}${x(i).toFixed(1)},${y(v).toFixed(1)} `;
                });
                return <path key={s.name} d={d} fill="none" stroke={s.color} strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" />;
              })}
          {kind === "lines" &&
            h &&
            series.map((s, k) =>
              h.values[k] === null || h.values[k] === undefined ? null : <circle key={s.name} cx={x(hover!)} cy={y(h.values[k]!)} r={4} fill={s.color} stroke="var(--bg-surface-100)" strokeWidth={2} />,
            )}
          {/* hit targets: the whole slot, taller than the marks */}
          {points.map((p, i) => (
            <rect key={p.at} x={PAD.left + i * slot} y={PAD.top} width={slot} height={ih} fill="transparent" onMouseEnter={() => setHover(i)} />
          ))}
        </svg>
        {!has && <div className="chart-empty">{empty ?? "Nothing in this range yet."}</div>}
        {h && (
          <div className="chart-tip" style={{ left: Math.min(Math.max(x(hover!) + 10, 0), w - 180), top: 4 }} role="status">
            <div className="chart-tip-t">{tipTime(h.at, stepMs)}</div>
            {series.map((s, k) => (
              <div key={s.name} className="chart-tip-r">
                <i style={{ background: s.color }} />
                <span>{s.name}</span>
                <b>{h.values[k] === null || h.values[k] === undefined ? "—" : fmt(h.values[k]!)}</b>
              </div>
            ))}
          </div>
        )}
      </div>
      <div className="sr"><table>
        <caption>{title}</caption>
        <thead>
          <tr>
            <th>From</th>
            {series.map((s) => <th key={s.name}>{s.name}</th>)}
          </tr>
        </thead>
        <tbody>
          {points.filter((p) => p.values.some((v) => v)).map((p) => (
            <tr key={p.at}>
              <td>{tipTime(p.at, stepMs)}</td>
              {p.values.map((v, k) => <td key={k}>{v === null ? "no data" : fmt(v)}</td>)}
            </tr>
          ))}
        </tbody>
      </table></div>
    </figure>
  );
}

export const ms = (n: number) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 10000 ? 0 : 1)} s` : `${Math.round(n)} ms`);
