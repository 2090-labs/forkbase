"use client";

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import { api, ApiError } from "./api";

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
