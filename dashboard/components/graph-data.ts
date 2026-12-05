"use client";

// The version graph's data: main's history as the API records it (dev branches, agent runs, app migrations, backups),
// turned into one time-ordered model. Nothing is made up: a time the API doesn't give is left out, and the gaps are
// named in `missing` so the page can say what it couldn't show.

import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, currentProject, getKey, Run, serverBase, apiBase } from "@/lib/api";
import { changedOf, Changed } from "./agents-adv";

export type Mig = { version: string; name: string; checksum?: string; applied_at: number; applied_by?: string | null; ms?: number };
type BranchRaw = { name: string; from?: string | null; status: string; url?: string; created_at?: number; created_by?: string | null; error?: string | null };
type Backups =
  | { mode: "postgres"; backups: BackupRaw[] }
  | { mode: "chronos"; backups: BackupRaw[]; checkpoints: { name: string; at: number }[] };
type BackupRaw = { name: string; kind: string; at: number | null; files: number | null; bytes: number; location: string };
type Ev = { id: string; type: string; run: string | null; data: any; created_at: number };

export type RunNode = {
  kind: "run";
  id: string;
  run: Run;
  agentId: string | null;
  status: string;
  start: number;
  /** when the lane ends: the merge, the rejection, the discard; for a live run, null (it runs to now) */
  end: number | null;
  heldAt: number | null;
  mergedAt: number | null;
  undoneAt: number | null;
  /** the merge time isn't in the API for this run (undone before events were kept) */
  mergeUnknown: boolean;
  changed: Changed | null;
};
export type BranchMerge = { version: string; name: string; onBranch: number; onMain: number };
export type BranchNode = {
  kind: "branch";
  id: string;
  name: string;
  from: string | null;
  status: string;
  url: string | null;
  start: number | null;
  createdBy: string | null;
  error: string | null;
  /** migrations made on the branch after it was made */
  own: Mig[];
  /** those later applied on main: the branch's merges, matched by version and checksum */
  merges: BranchMerge[];
};
export type MarkNode =
  | { kind: "migration"; id: string; t: number; mig: Mig; fromBranch: string | null }
  | { kind: "backup"; id: string; t: number; name: string; type: string; bytes: number; files: number | null; location: string }
  | { kind: "checkpoint"; id: string; t: number; name: string };

export type History = {
  runs: RunNode[];
  branches: BranchNode[];
  marks: MarkNode[];
  /** the earliest time anything happened, or null on a fresh install */
  first: number | null;
  now: number;
  branchesOn: boolean;
  agentsOn: boolean;
};

export type SourceErr = { what: string; error: ApiError };

/** GET with the signed-in key against a base of our choice: the graph reads main even while a branch is shown. */
async function get<T>(base: string, path: string): Promise<T> {
  const key = getKey() ?? "";
  let r: Response;
  try {
    r = await fetch(base + path, { headers: { apikey: key, authorization: `Bearer ${key}` } });
  } catch {
    throw new ApiError(0, `Can't reach the server at ${base}.`, null);
  }
  if (!r.ok) {
    let b: any = null;
    try {
      b = await r.json();
    } catch {}
    throw new ApiError(r.status, (b && (b.message || b.error)) || r.statusText || `HTTP ${r.status}`, b);
  }
  return r.json() as Promise<T>;
}

const RUN_EVENTS = new Set(["run.created", "run.held", "run.merged", "run.rejected", "run.undone", "run.discarded", "run.expired"]);
const EVENT_PAGES = 20;

export function useHistory(agentsOn: boolean, every = 15000) {
  const [data, setData] = useState<History | null>(null);
  const [errors, setErrors] = useState<SourceErr[]>([]);
  const [loading, setLoading] = useState(true);
  // run events, kept between refreshes and read onward from the last one seen
  const events = useRef(new Map<string, Record<string, number[]>>());
  const after = useRef(0);
  const busy = useRef(false);

  const load = useCallback(async () => {
    if (busy.current) return;
    busy.current = true;
    const inProject = !!currentProject();
    // main of the shown project: the server's main, or the project's own API inside a project
    const root = inProject ? apiBase() : serverBase();
    const errs: SourceErr[] = [];
    const safe = async <T,>(what: string, f: () => Promise<T>): Promise<T | null> => {
      try {
        return await f();
      } catch (e) {
        errs.push({ what, error: e as ApiError });
        return null;
      }
    };
    const [branches, runs, migs, backups] = await Promise.all([
      inProject ? Promise.resolve(null) : safe("branches", () => get<{ enabled: boolean; branches: BranchRaw[] }>(root, "/platform/v1/branches")),
      agentsOn ? safe("agent runs", () => get<{ runs: Run[] }>(root, "/agents/v1/runs?limit=500")) : Promise.resolve(null),
      safe("migrations", () => get<{ migrations: Mig[] }>(root, "/platform/v1/migrations")),
      safe("backups", () => get<Backups>(root, "/platform/v1/backups")),
    ]);
    if (agentsOn && runs)
      await safe("run events", async () => {
        for (let page = 0; page < EVENT_PAGES; page++) {
          const r = await get<{ events: Ev[] }>(root, `/agents/v1/events?after=${after.current}&limit=1000`);
          for (const e of r.events) {
            after.current = Math.max(after.current, e.created_at);
            if (!e.run || !RUN_EVENTS.has(e.type)) continue;
            const m = events.current.get(e.run) ?? {};
            (m[e.type] ??= []).push(e.created_at);
            events.current.set(e.run, m);
          }
          if (r.events.length < 1000) break;
        }
      });
    // each running branch's own migrations, to find which reached main
    const own = new Map<string, Mig[]>();
    if (branches?.enabled)
      await Promise.all(
        branches.branches
          .filter((b) => b.status === "running")
          .map((b) =>
            safe(`${b.name}'s migrations`, () => get<{ migrations: Mig[] }>(`${root}/b/${encodeURIComponent(b.name)}`, "/platform/v1/migrations")).then((m) => {
              if (m) own.set(b.name, m.migrations);
            }),
          ),
      );
    const now = Date.now();
    setData(build({ now, runs: runs?.runs ?? null, branches: branches ?? null, migs: migs?.migrations ?? null, backups, own, events: events.current, agentsOn }));
    setErrors(errs);
    setLoading(false);
    busy.current = false;
  }, [agentsOn]);

  useEffect(() => {
    void load();
    const t = setInterval(() => document.visibilityState === "visible" && void load(), every);
    return () => clearInterval(t);
  }, [load, every]);

  return { data, errors, loading, reload: load };
}

function build(o: {
  now: number;
  runs: Run[] | null;
  branches: { enabled: boolean; branches: BranchRaw[] } | null;
  migs: Mig[] | null;
  backups: Backups | null;
  own: Map<string, Mig[]>;
  events: Map<string, Record<string, number[]>>;
  agentsOn: boolean;
}): History {
  const { now } = o;
  const last = (m: Record<string, number[]> | undefined, t: string) => (m?.[t]?.length ? m[t][m[t].length - 1] : null);
  const first = (m: Record<string, number[]> | undefined, t: string) => (m?.[t]?.length ? m[t][0] : null);

  const runs: RunNode[] = (o.runs ?? []).map((r) => {
    const ev = o.events.get(r.id);
    const s = r.status;
    const heldAt = first(ev, "run.held") ?? (s === "held" ? r.updated_at : null);
    let mergedAt = last(ev, "run.merged") ?? (s === "merged" ? r.updated_at : null);
    const undoneAt = last(ev, "run.undone") ?? (s === "undone" ? r.updated_at : null);
    const mergeUnknown = s === "undone" && mergedAt === null;
    if (mergedAt !== null && mergedAt < r.created_at) mergedAt = r.created_at;
    const end =
      s === "open" || s === "merging" || s === "held"
        ? null
        : s === "merged" || s === "undone"
          ? (mergedAt ?? undoneAt ?? r.updated_at)
          : s === "rejected"
            ? (last(ev, "run.rejected") ?? r.updated_at)
            : (last(ev, `run.${s}`) ?? r.updated_at);
    return { kind: "run", id: r.id, run: r, agentId: r.agent_id, status: s, start: r.created_at, end: end === null ? null : Math.max(end, r.created_at), heldAt, mergedAt, undoneAt, mergeUnknown, changed: changedOf(r) };
  });

  const mainMigs = o.migs ?? [];
  const byVersion = new Map(mainMigs.map((m) => [m.version, m]));
  const fromBranch = new Map<string, string>();
  const branches: BranchNode[] = (o.branches?.enabled ? o.branches.branches : []).map((b) => {
    const start = b.created_at ?? null;
    const mine = (o.own.get(b.name) ?? []).filter((m) => start === null || m.applied_at > start);
    const merges: BranchMerge[] = [];
    for (const m of mine) {
      const on = byVersion.get(m.version);
      if (on && (!m.checksum || !on.checksum || on.checksum === m.checksum) && on.applied_at >= m.applied_at) {
        merges.push({ version: m.version, name: m.name, onBranch: m.applied_at, onMain: on.applied_at });
        fromBranch.set(m.version, b.name);
      }
    }
    return { kind: "branch", id: `branch:${b.name}`, name: b.name, from: b.from ?? null, status: b.status, url: b.url ?? null, start, createdBy: b.created_by ?? null, error: b.error ?? null, own: mine, merges };
  });

  const marks: MarkNode[] = [];
  for (const m of mainMigs) marks.push({ kind: "migration", id: `mig:${m.version}`, t: m.applied_at, mig: m, fromBranch: fromBranch.get(m.version) ?? null });
  if (o.backups) {
    for (const b of o.backups.backups) if (b.at) marks.push({ kind: "backup", id: `backup:${b.name}`, t: b.at, name: b.name, type: b.kind, bytes: b.bytes, files: b.files, location: b.location });
    if (o.backups.mode === "chronos") for (const c of o.backups.checkpoints) marks.push({ kind: "checkpoint", id: `cp:${c.name}`, t: c.at, name: c.name });
  }
  marks.sort((a, b) => a.t - b.t);
  runs.sort((a, b) => a.start - b.start);

  const times = [...runs.map((r) => r.start), ...branches.flatMap((b) => (b.start ? [b.start] : [])), ...marks.map((m) => m.t)];
  return {
    runs,
    branches,
    marks,
    first: times.length ? Math.min(...times) : null,
    now,
    branchesOn: !!o.branches?.enabled,
    agentsOn: o.agentsOn,
  };
}
