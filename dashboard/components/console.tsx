"use client";

import Link from "next/link";
import { ReactNode, useEffect, useId } from "react";
import { num } from "@/lib/format";
import { Info } from "@/components/ui";
export { Info };

/**
 * The console kit: the parts every page is built from, first used on the project overview.
 * Every number they show comes from the server; nothing here makes up data.
 *
 *  ConsoleHead  page title, a strip of live facts under it, actions on the right
 *  Health       a fact with a dot bound to real state (up / down / off)
 *  Fact         a plain fact in the strip (label + value)
 *  Kpis + Kpi   one card split into measures, each with an optional sparkline
 *  Spark        a tiny area chart of a series
 *  Card         a card with a 52px header (title, count, actions) and a body
 *  SegBar       one bar split by parts, with a legend table under it
 *  BarList      rows of label, proportional bar, number (counts by status etc.)
 *  KeyList      rows of key, mono value, optional action (endpoints, settings)
 *  Info         an (i) button whose tooltip holds what a page or card is for, so the screen itself stays bare
 */

export function ConsoleHead({ title, facts, info, children }: { title: string; facts?: ReactNode; info?: ReactNode; children?: ReactNode }) {
  useEffect(() => {
    document.title = `${title} · Forkbase`;
  }, [title]);
  return (
    <header className="ov-head">
      <div className="ov-title">
        <div className="ov-h1">
          <h1>{title}</h1>
          {info && <Info label={`About ${title}`}>{info}</Info>}
        </div>
        {facts && <div className="ov-health">{facts}</div>}
      </div>
      {children && <div className="ov-actions">{children}</div>}
    </header>
  );
}

/** A health fact: the dot is bound to what the server reported. `ok` null means not in use. */
export function Health({ ok, label, detail, logo }: { ok: boolean | null; label: string; detail?: ReactNode; logo?: ReactNode }) {
  const state = ok === null ? "off" : ok ? "up" : "down";
  return (
    <span className={`hl ${state}`} title={`${label}: ${state === "off" ? "not in use" : state}`}>
      <i aria-hidden="true" />
      {logo}
      <span>{label}</span>
      {detail != null && <span className="mono hl-d">{detail}</span>}
    </span>
  );
}

/** A plain fact in the head strip, no dot. `tone` colours the value for a real warning or error. */
export function Fact({ label, children, tone }: { label: string; children: ReactNode; tone?: "warn" | "bad" | "ok" }) {
  return (
    <span className={`hl fact ${tone ?? ""}`}>
      <span>{label}</span>
      <b className="num">{children}</b>
    </span>
  );
}

/** A tiny area chart of one series. Values may be null (no data): drawn as 0. */
export function Spark({ values, color = "var(--violet)" }: { values: (number | null | undefined)[]; color?: string }) {
  const id = useId().replace(/:/g, "");
  const vs = values.map((v) => v ?? 0);
  const max = Math.max(1e-9, ...vs);
  if (!vs.some((v) => v > 0))
    return (
      <svg className="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true">
        <line x1="0" x2="100" y1="27" y2="27" stroke="var(--border-control)" vectorEffect="non-scaling-stroke" />
      </svg>
    );
  const n = vs.length;
  const pts = vs.map((v, i) => [n === 1 ? 50 : (i / (n - 1)) * 100, 26 - (v / max) * 23] as const);
  const line = pts.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(2)},${y.toFixed(2)}`).join(" ");
  return (
    <svg className="spark" viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true">
      <defs>
        <linearGradient id={`g${id}`} x1="0" x2="0" y1="0" y2="1">
          <stop offset="0" stopColor={color} stopOpacity=".28" />
          <stop offset="1" stopColor={color} stopOpacity="0" />
        </linearGradient>
      </defs>
      <path d={`${line} L100,28 L0,28 Z`} fill={`url(#g${id})`} />
      <path d={line} fill="none" stroke={color} strokeWidth="1.5" strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

export function Kpis({ label, children }: { label: string; children: ReactNode }) {
  return (
    <section className="kpis card" aria-label={label}>
      {children}
    </section>
  );
}

/** One measure. `href` makes the whole cell a link; `tone` colours the value for a real problem. */
export function Kpi({ label, value, sub, spark, tone, href }: { label: string; value: ReactNode; sub?: ReactNode; spark?: ReactNode; tone?: "bad" | "warn" | "ok"; href?: string }) {
  const body = (
    <>
      <span className="kpi-l">{label}</span>
      <span className={`kpi-v ${tone ?? ""}`}>{value}</span>
      {sub != null && <span className="kpi-s">{sub}</span>}
      {spark}
    </>
  );
  return href ? (
    <Link className="kpi kpi-link" href={href}>
      {body}
    </Link>
  ) : (
    <div className="kpi">{body}</div>
  );
}

/** A card with a header. `flush` drops the body padding (tables, lists). */
export function Card({ title, count, info, actions, children, flush, className = "", id }: { title: ReactNode; count?: ReactNode; info?: ReactNode; actions?: ReactNode; children: ReactNode; flush?: boolean; className?: string; id?: string }) {
  const hid = useId();
  return (
    <section className={`card ov-card ${className}`} aria-labelledby={hid} id={id}>
      <div className="ov-card-h">
        <h2 id={hid}>{title}</h2>
        {count != null && <span className="ov-n num">{count}</span>}
        {info && <Info label={`About ${typeof title === "string" ? title : "this card"}`}>{info}</Info>}
        <span className="sp" />
        {actions}
      </div>
      {flush ? children : <div className="ov-card-b">{children}</div>}
    </section>
  );
}

export type Part = { key: string; label: string; n: number; color: string; extra?: ReactNode };

export function pct(n: number | null) {
  return n === null ? "—" : n === 0 ? "0%" : n > 0 && n < 0.1 ? "<0.1%" : `${n.toFixed(n >= 10 ? 0 : 1)}%`;
}

/** One bar split into parts, and a legend table: count, share, an optional extra column. */
export function SegBar({ parts, legend = true }: { parts: Part[]; legend?: boolean }) {
  const all = parts.reduce((a, p) => a + p.n, 0);
  return (
    <>
      <div className="seg" role="img" aria-label={parts.map((p) => `${p.n} ${p.label.toLowerCase()}`).join(", ")}>
        {all ? parts.map((p) => (p.n ? <span key={p.key} style={{ flexGrow: p.n, background: p.color }} title={`${p.label}: ${num(p.n)}`} /> : null)) : <span className="seg-empty" />}
      </div>
      {legend && (
        <dl className="seg-legend">
          {parts.map((p) => (
            <div key={p.key}>
              <dt><i style={{ background: p.color }} />{p.label}</dt>
              <dd className="num">{num(p.n)}</dd>
              <dd className="num muted">{all ? pct((p.n / all) * 100) : "—"}</dd>
              <dd className="num muted">{p.extra ?? ""}</dd>
            </div>
          ))}
        </dl>
      )}
    </>
  );
}

/** Rows of a label, a bar sized against the largest row, and the number. Each row may link. */
export function BarList({ rows, labelWidth = "9ch", fmt = num }: { rows: { key: string; label: ReactNode; n: number; color?: string; href?: string }[]; labelWidth?: string; fmt?: (n: number) => ReactNode }) {
  const max = Math.max(1, ...rows.map((r) => r.n));
  return (
    <ul className="qbars" style={{ ["--qlw" as string]: labelWidth }}>
      {rows.map((r) => {
        const inner = (
          <>
            <span className="q-l ellipsis">{r.label}</span>
            <span className="q-bar"><i style={{ width: `${(r.n / max) * 100}%`, minWidth: r.n ? 3 : 0, background: r.color ?? "var(--violet)" }} /></span>
            <b className="num">{fmt(r.n)}</b>
          </>
        );
        return <li key={r.key}>{r.href ? <Link href={r.href}>{inner}</Link> : <div className="q-row">{inner}</div>}</li>;
      })}
    </ul>
  );
}

/** Rows of a key, a value (mono by default) and an optional action at the end. */
export function KeyList({ rows }: { rows: { k: ReactNode; v: ReactNode; action?: ReactNode; plain?: boolean }[] }) {
  return (
    <ul className="eps">
      {rows.map((r, i) => (
        <li key={i}>
          <span className="muted">{r.k}</span>
          <span className={`${r.plain ? "" : "mono"} ellipsis`}>{r.v}</span>
          <span>{r.action}</span>
        </li>
      ))}
    </ul>
  );
}
