"use client";

import Link from "next/link";
import { ReactNode } from "react";
import { Btn, useToast } from "@/components/ui";
import { useKey } from "@/lib/hooks";
import { num } from "@/lib/format";

/**
 * Small parts the agents platform pages (policies, tools, models, evals) share.
 * Every value comes from the server; nothing here makes up data.
 */

/** A copy button for an id or URL. */
export function CopyBtn({ text, what }: { text: string; what: string }) {
  const toast = useToast();
  return (
    <Btn
      kind="ghost"
      iconOnly
      small
      icon="copy"
      aria-label={`Copy ${what}`}
      onClick={(e) => {
        e.stopPropagation();
        void navigator.clipboard?.writeText(text);
        toast.ok(`Copied ${text}`);
      }}
    />
  );
}

/** A thin bar of one run's cases: passed, failed, skipped, the rest still to go. */
export function PassBar({ passed, failed, skipped, total }: { passed: number; failed: number; skipped: number; total: number }) {
  const rest = Math.max(0, total - passed - failed - skipped);
  const t = Math.max(1, total);
  return (
    <span className="ap-pass" role="img" aria-label={`${passed} passed, ${failed} failed, ${skipped} skipped of ${total}`}>
      {passed > 0 && <i className="ok" style={{ width: `${(passed / t) * 100}%` }} />}
      {failed > 0 && <i className="bad" style={{ width: `${(failed / t) * 100}%` }} />}
      {skipped > 0 && <i className="skip" style={{ width: `${(skipped / t) * 100}%` }} />}
      {rest > 0 && <i className="rest" style={{ width: `${(rest / t) * 100}%` }} />}
    </span>
  );
}

/** Rows of a label, a proportional bar and a formatted value. A row may link or act. */
export function Bars({ rows, labelWidth = "12ch", empty }: { rows: { key: string; label: ReactNode; n: number; shown?: ReactNode; color?: string; href?: string; onClick?: () => void; title?: string }[]; labelWidth?: string; empty?: ReactNode }) {
  if (!rows.length) return <p className="ap-none muted">{empty ?? "Nothing yet."}</p>;
  const max = Math.max(1e-9, ...rows.map((r) => r.n));
  return (
    <ul className="ap-bars" style={{ ["--aplw" as string]: labelWidth }}>
      {rows.map((r) => {
        const inner = (
          <>
            <span className="ap-bl ellipsis" title={r.title}>{r.label}</span>
            <span className="q-bar"><i style={{ width: `${(r.n / max) * 100}%`, minWidth: r.n ? 3 : 0, background: r.color ?? "var(--violet)" }} /></span>
            <b className="num">{r.shown ?? num(r.n)}</b>
          </>
        );
        return (
          <li key={r.key}>
            {r.href ? <Link href={r.href}>{inner}</Link> : r.onClick ? <button type="button" onClick={r.onClick}>{inner}</button> : <div>{inner}</div>}
          </li>
        );
      })}
    </ul>
  );
}

/** A search field with "/" to focus it. */
export function useSlashFocus(selector: string) {
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(`${selector} input`);
    if (el) {
      e.preventDefault();
      el.focus();
    }
  });
}

/** A sortable column head: click to sort by it, again to flip. */
export function SortTh<K extends string>({ k, sort, onSort, children, right }: { k: K; sort: { k: K; desc: boolean }; onSort: (s: { k: K; desc: boolean }) => void; children: ReactNode; right?: boolean }) {
  const on = sort.k === k;
  return (
    <th className={right ? "right" : ""} aria-sort={on ? (sort.desc ? "descending" : "ascending") : "none"}>
      <button type="button" className={`ap-sort ${on ? "on" : ""}`} onClick={() => onSort({ k, desc: on ? !sort.desc : k !== "name" && k !== "model" })}>
        {children}
        <span aria-hidden="true" className="ap-sort-i">{on ? (sort.desc ? "▾" : "▴") : ""}</span>
      </button>
    </th>
  );
}

/** The median of a list, or null. */
export function median(xs: number[]): number | null {
  if (!xs.length) return null;
  const s = [...xs].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}
