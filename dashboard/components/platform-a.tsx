"use client";

import { useEffect, useState } from "react";
import { objects, runSql } from "@/lib/api";

type Rows = Record<string, string | null>[];

/**
 * Read-only aggregates for the auth and storage pages, through /platform/v1/sql (admins only). `null` query: skip.
 * Returns each statement's rows as objects; `data` stays null when the query is skipped or refused, so pages fall back
 * to what their own list endpoints return.
 */
export function useAggregates(query: string | null, key: unknown = 0) {
  const [data, setData] = useState<Rows[] | null>(null);
  const [error, setError] = useState<Error | null>(null);
  useEffect(() => {
    if (!query) {
      setData(null);
      return;
    }
    let live = true;
    runSql(query)
      .then((r) => live && (setData(r.map((x) => objects(x))), setError(null)))
      .catch((e) => live && (setData(null), setError(e)));
    return () => {
      live = false;
    };
  }, [query, key]);
  return { data, error };
}

export const int = (v: string | null | undefined) => (v == null || v === "" ? 0 : Number(v) || 0);
export const truthy = (v: string | null | undefined) => v === "t" || v === "true";

/** Counts per day for the last `days` days (oldest first), from day indexes (unix days) and counts. */
export function perDay(days: number, rows: { day: number; n: number }[]): number[] {
  const today = Math.floor(Date.now() / 86_400_000);
  const out = new Array(days).fill(0);
  for (const r of rows) {
    const i = days - 1 - (today - r.day);
    if (i >= 0 && i < days) out[i] += r.n;
  }
  return out;
}
