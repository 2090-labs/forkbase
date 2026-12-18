"use client";

// The inbox layout shared by the list pages: the list on the left (tabs, search, filters, bulk actions), the item
// picked open on the right. With nothing picked the right side shows the page's summary. Under 1100px the list
// takes the width and the item opens in a sheet.
import "../app/inbox.css";
import { ReactNode, useEffect, useState } from "react";
import { Btn, Empty, Sheet } from "./ui";
import { useKey } from "@/lib/hooks";
import { num } from "@/lib/format";
import { SelBox } from "./agents-adv";

export function useWide(px = 1100) {
  // measured at once: a first guess would open the other layout, then close it in front of the reader
  const [wide, setWide] = useState(() => typeof window === "undefined" || window.matchMedia(`(min-width: ${px}px)`).matches);
  useEffect(() => {
    const m = window.matchMedia(`(min-width: ${px}px)`);
    const on = () => setWide(m.matches);
    on();
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, [px]);
  return wide;
}

/** The page: its head on top, then the list beside the open item. */
export function Inbox({ head, queue, wide, children }: { head: ReactNode; queue: ReactNode; wide: boolean; children?: ReactNode }) {
  return (
    <div className="apv-page">
      <div className="apv-top">{head}</div>
      <div className={`apv ${wide ? "" : "narrow"}`}>
        {queue}
        {wide && children}
      </div>
    </div>
  );
}

/** The list column. `head` holds tabs, search and chips; `bulk` shows while rows are selected. */
export function Queue({ label, head, bulk, loading, empty, foot, children }: { label: string; head?: ReactNode; bulk?: ReactNode; loading?: boolean; empty?: ReactNode; foot?: ReactNode; children?: ReactNode }) {
  return (
    <section className="apv-q" aria-label={label}>
      {head && <div className="apv-qhead">{head}</div>}
      {bulk}
      <div className="apv-list" role="listbox" aria-label={label} tabIndex={-1}>
        {loading ? (
          <div className="ag-pad stack"><div className="skel" /><div className="skel" /><div className="skel" /></div>
        ) : empty ? (
          empty
        ) : (
          children
        )}
      </div>
      {foot && <div className="apv-foot">{foot}</div>}
    </section>
  );
}

/** Search and tools in one row under the tabs. */
export function QueueTools({ children }: { children: ReactNode }) {
  return <div className="apv-tools">{children}</div>;
}

/** One row of the list. Enter opens it; Space ticks it when it can be selected. */
export function Item({ on, picked, onOpen, onPick, pickLabel, title, meta, aside, mono }: { on: boolean; picked?: boolean; onOpen: () => void; onPick?: () => void; pickLabel?: string; title: ReactNode; meta?: ReactNode; aside?: ReactNode; mono?: boolean }) {
  return (
    <div
      role="option"
      aria-selected={on}
      tabIndex={0}
      className={`apv-item ${on ? "on" : ""} ${picked ? "picked" : ""}`}
      onClick={onOpen}
      onKeyDown={(e) => {
        if (e.key === "Enter") onOpen();
        if (e.key === " " && onPick) {
          e.preventDefault();
          onPick();
        }
      }}
    >
      {onPick && <SelBox checked={!!picked} onChange={onPick} label={pickLabel ?? "Select"} />}
      <div className="apv-main">
        <div className={`apv-intent ${mono ? "mono" : ""}`}>{title}</div>
        {meta && <div className="apv-meta">{meta}</div>}
      </div>
      {aside && <div className="apv-when">{aside}</div>}
    </div>
  );
}

/** The bar shown above the list while rows are selected. */
export function Bulk({ n, onClear, children }: { n: number; onClear: () => void; children: ReactNode }) {
  if (!n) return null;
  return (
    <div className="apv-bulk" role="region" aria-label="Selection">
      <div className="apv-bulk-top">
        <b className="num">{num(n)}</b> selected
        <span className="sp" />
        <button type="button" className="av-x" onClick={onClear}>Clear</button>
      </div>
      <div className="apv-bulk-acts">{children}</div>
    </div>
  );
}

/** The right side with nothing open: the page's summary, or a prompt to pick. */
export function Summary({ children }: { children: ReactNode }) {
  return <section className="apv-sum" aria-label="Summary">{children}</section>;
}

export function Idle({ icon = "check", title, children }: { icon?: string; title: string; children?: ReactNode }) {
  return (
    <section className="apv-idle">
      <Empty icon={icon} title={title}>{children}</Empty>
    </section>
  );
}

/**
 * One item opened: inline on the right on wide screens, a sheet on narrow ones. Same props as Sheet.
 * J and K move through the list when `prev`/`next` are given.
 */
export function Pane({ open, wide, onClose, title, head, foot, children, prev, next, sheetWide }: { open: boolean; wide: boolean; onClose: () => void; title: string; head?: ReactNode; foot?: ReactNode; children: ReactNode; prev?: () => void; next?: () => void; sheetWide?: boolean }) {
  useKey("j", () => next?.(), open);
  useKey("k", () => prev?.(), open);
  useKey("Escape", () => onClose(), open && wide);
  if (!wide)
    return (
      <Sheet open={open} onClose={onClose} title={title} head={head} foot={foot} wide={sheetWide}>
        {children}
      </Sheet>
    );
  if (!open) return null;
  return (
    <section className="review" aria-label={title}>
      <header className="review-head">
        <h2>{title}</h2>
        {head}
        <span className="sp" />
        {(prev || next) && (
          <>
            <Btn kind="ghost" iconOnly icon="up" aria-label="Previous (K)" disabled={!prev} onClick={prev} />
            <Btn kind="ghost" iconOnly icon="down" aria-label="Next (J)" disabled={!next} onClick={next} />
          </>
        )}
        <Btn kind="ghost" iconOnly icon="x" aria-label="Close (Esc)" onClick={onClose} />
      </header>
      <div className="review-body">{children}</div>
      {foot && <footer className="review-foot">{foot}</footer>}
    </section>
  );
}

/** Where `id` sits in `ids`, and functions to step to its neighbours. */
export function useSteps(ids: string[], id: string | null, go: (id: string) => void) {
  const i = id ? ids.indexOf(id) : -1;
  return {
    prev: i > 0 ? () => go(ids[i - 1]) : undefined,
    next: i >= 0 && i < ids.length - 1 ? () => go(ids[i + 1]) : undefined,
  };
}
