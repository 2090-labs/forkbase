"use client";

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import { api, ApiError } from "./api";
import { collect } from "./paging";

export type Load<T> = { data: T | undefined; error: ApiError | null; loading: boolean; reload: () => Promise<void> };

/** GETs `path` (null: nothing yet), again when it changes or on `reload`. */
export function useApi<T = any>(path: string | null, every?: number): Load<T> {
  const [data, setData] = useState<T>();
  const [error, setError] = useState<ApiError | null>(null);
  const [loading, setLoading] = useState(!!path);
  const seq = useRef(0);
  const reload = useCallback(async () => {
    if (!path) return;
    const me = ++seq.current;
    setLoading(true);
    try {
      const d = await api<T>(path);
      if (me === seq.current) {
        setData(d);
        setError(null);
      }
    } catch (e) {
      if (me === seq.current) setError(e as ApiError);
    } finally {
      if (me === seq.current) setLoading(false);
    }
  }, [path]);
  useEffect(() => {
    setData(undefined);
    void reload();
  }, [reload]);
  useEffect(() => {
    if (!every || !path) return;
    const t = setInterval(() => {
      if (document.visibilityState === "visible") void reload();
    }, every);
    return () => clearInterval(t);
  }, [every, path, reload]);
  return { data, error, loading, reload };
}

export type Paged<T> = Load<T[]> & { more: (() => Promise<void>) | null };

/**
 * A list the server pages newest first (`?before=<cursor>`, each page answering `next`): the first page, again every
 * `every` ms, and `more` (null when there is nothing more) to load the page after the last one. A reload loads as many
 * pages as are shown, from the top, so new items push in and none are skipped. `all`: every page, up to `cap`.
 */
export function usePaged<T>(path: string | null, key: string, opts: { every?: number; limit?: number; all?: boolean; cap?: number } = {}): Paged<T> {
  const { every, limit = 500, all = false, cap = 40 } = opts;
  const [data, setData] = useState<T[]>();
  const [next, setNext] = useState<string | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const [loading, setLoading] = useState(!!path);
  const pages = useRef(1);
  const seq = useRef(0);
  const load = useCallback(async () => {
    if (!path) return;
    const me = ++seq.current;
    setLoading(true);
    const sep = path.includes("?") ? "&" : "?";
    try {
      const got = await collect<T>(async (before) => {
        const r = await api<Record<string, any>>(`${path}${sep}limit=${limit}${before ? `&before=${encodeURIComponent(before)}` : ""}`);
        return { items: (r?.[key] ?? []) as T[], next: (r?.next as string | null | undefined) ?? null };
      }, all ? cap : pages.current);
      if (me === seq.current) {
        setData(got.items);
        setNext(got.next);
        setError(null);
      }
    } catch (e) {
      if (me === seq.current) setError(e as ApiError);
    } finally {
      if (me === seq.current) setLoading(false);
    }
  }, [path, key, limit, all, cap]);
  useEffect(() => {
    pages.current = 1;
    setData(undefined);
    setNext(null);
    void load();
  }, [load]);
  useEffect(() => {
    if (!every || !path) return;
    const t = setInterval(() => {
      if (document.visibilityState === "visible") void load();
    }, every);
    return () => clearInterval(t);
  }, [every, path, load]);
  const more = useCallback(async () => {
    pages.current++;
    await load();
  }, [load]);
  return { data, error, loading, reload: load, more: next && !all ? more : null };
}

/** The page's query string (a static export has no server to read it), and a setter that keeps history. Next
 * follows `history.pushState`, so `useSearchParams` sees the change. */
export function useQuery(): [URLSearchParams, (next: Record<string, string | null>, push?: boolean) => void] {
  const sp = useSearchParams();
  const q = useMemo(() => new URLSearchParams(sp?.toString() ?? ""), [sp]);
  const set = useCallback((next: Record<string, string | null>, push = true) => {
    const u = new URL(window.location.href);
    for (const [k, v] of Object.entries(next)) {
      if (v === null || v === "") u.searchParams.delete(k);
      else u.searchParams.set(k, v);
    }
    if (push) history.pushState(null, "", u);
    else history.replaceState(null, "", u);
  }, []);
  return [q, set];
}

/** A value kept in localStorage. */
export function useStored<T>(name: string, initial: T): [T, (v: T) => void] {
  const [v, setV] = useState<T>(initial);
  useEffect(() => {
    try {
      const s = localStorage.getItem(name);
      if (s !== null) setV(JSON.parse(s));
    } catch {}
  }, [name]);
  const set = useCallback(
    (x: T) => {
      setV(x);
      localStorage.setItem(name, JSON.stringify(x));
    },
    [name],
  );
  return [v, set];
}

/** Runs `f` on a key, unless typing in a field. */
export function useKey(key: string, f: (e: KeyboardEvent) => void, on = true) {
  const ref = useRef(f);
  ref.current = f;
  useEffect(() => {
    if (!on) return;
    const h = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      const typing = t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable);
      if (typing && key !== "Escape") return;
      if (e.key === key) ref.current(e);
    };
    document.addEventListener("keydown", h);
    return () => document.removeEventListener("keydown", h);
  }, [key, on]);
}
