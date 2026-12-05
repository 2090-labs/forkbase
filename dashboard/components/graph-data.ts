"use client";

// The version graph's data: main's history as the API records it (dev branches, deleted ones too, agent runs, app
// migrations, backups), turned into one time-ordered model. Nothing is inferred: a run's held, merged and undone times,
// a branch's merges and a migration's branch all come from the server, and a time it doesn't give is left out.

import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, currentProject, getKey, Run, serverBase, apiBase } from "@/lib/api";
import { changedOf, Changed } from "./agents-adv";

export type Mig = { version: string; name: string; checksum?: string; applied_at: number; applied_by?: string | null; ms?: number; merged_from?: string | null };
type BranchRaw = {
  name: string;
  from?: string | null;
  status: string;
  url?: string;
  created_at?: number;
  created_by?: string | null;
  error?: string | null;
  merged_at?: number | null;
  merges?: number;
  deleted_at?: number | null;
  deleted_by?: string | null;
};
type Branches = { enabled: boolean; branches: BranchRaw[]; deleted?: BranchRaw[] };
type Backups =
  | { mode: "postgres"; backups: BackupRaw[] }
  | { mode: "chronos"; backups: BackupRaw[]; checkpoints: { name: string; at: number }[] };
type BackupRaw = { name: string; kind: string; at: number | null; files: number | null; bytes: number; location: string };

export type RunNode = {
  kind: "run";
  id: string;
  run: Run;
  agentId: string | null;
  status: string;
  /** live, or a trial's mode (dry, eval, replay) */
  mode: string;
  start: number;
  /** when the lane ends: the merge, the rejection, the discard; for a live run, null (it runs to now) */
  end: number | null;
  heldAt: number | null;
  mergedAt: number | null;
  undoneAt: number | null;
  /** the server has no merge time for this run (undone before its events were kept) */
  mergeUnknown: boolean;
  changed: Changed | null;
};
export type BranchMerge = { version: string; name: string; onBranch: number | null; onMain: number };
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
  /** its last merge into main */
  mergedAt: number | null;
  deletedAt: number | null;
  deletedBy: string | null;
  /** migrations made on the branch after it was made (a deleted branch's can't be read) */
  own: Mig[];
  /** main's migrations merged from it */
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
  /** when the shown project's database was set up */
  created: number | null;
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


export function useHistory(agentsOn: boolean, every = 15000) {
  const [data, setData] = useState<History | null>(null);
  const [errors, setErrors] = useState<SourceErr[]>([]);
  const [loading, setLoading] = useState(true);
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
    const [branches, runs, migs, backups, project] = await Promise.all([
      inProject ? Promise.resolve(null) : safe("branches", () => get<Branches>(root, "/platform/v1/branches")),
      agentsOn ? safe("agent runs", () => get<{ runs: Run[] }>(root, "/agents/v1/runs?limit=500")) : Promise.resolve(null),
      safe("migrations", () => get<{ migrations: Mig[] }>(root, "/platform/v1/migrations")),
      safe("backups", () => get<Backups>(root, "/platform/v1/backups")),
      safe("project", () => get<{ created_at?: number | null }>(root, "/platform/v1/project")),
    ]);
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
    setData(build({ now, runs: runs?.runs ?? null, branches: branches ?? null, migs: migs?.migrations ?? null, backups, own, created: project?.created_at ?? null, agentsOn }));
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
  branches: Branches | null;
  migs: Mig[] | null;
  backups: Backups | null;
  own: Map<string, Mig[]>;
  created: number | null;
  agentsOn: boolean;
}): History {
  const { now } = o;

  const runs: RunNode[] = (o.runs ?? []).map((r) => {
    const s = r.status;
    // the server's times, from the run's events; a run that ended without one ended at its last change
    const heldAt = r.held_at ?? null;
    let mergedAt = r.merged_at ?? (s === "merged" ? r.updated_at : null);
    const undoneAt = r.undone_at ?? (s === "undone" ? r.updated_at : null);
    const mergeUnknown = s === "undone" && mergedAt === null;
    if (mergedAt !== null && mergedAt < r.created_at) mergedAt = r.created_at;
    const end = s === "open" || s === "merging" || s === "held" ? null : s === "merged" || s === "undone" ? (mergedAt ?? undoneAt ?? r.updated_at) : r.updated_at;
    return {
      kind: "run",
      id: r.id,
      run: r,
      agentId: r.agent_id,
      status: s,
      mode: r.mode ?? "live",
      start: r.created_at,
      end: end === null ? null : Math.max(end, r.created_at),
      heldAt,
      mergedAt,
      undoneAt,
      mergeUnknown,
      changed: changedOf(r),
    };
  });

  const mainMigs = o.migs ?? [];
  const live = o.branches?.enabled ? o.branches.branches : [];
  const gone = o.branches?.enabled ? (o.branches.deleted ?? []) : [];
  const node = (b: BranchRaw, deleted: boolean): BranchNode => {
    const start = b.created_at ?? null;
    // a name can be used again: a branch's merges are those made while it was there
    const end = b.deleted_at ?? Infinity;
    // its own: made after it was, and not one of main's it was given (main's migrations seed a branch)
    const fromMain = (m: Mig) => mainMigs.some((x) => x.version === m.version && x.checksum === m.checksum && (start === null || x.applied_at <= start));
    const mine = deleted ? [] : (o.own.get(b.name) ?? []).filter((m) => (start === null || m.applied_at > start) && !fromMain(m));
    const merges: BranchMerge[] = mainMigs
      .filter((m) => m.merged_from === b.name && (start === null || m.applied_at >= start) && m.applied_at <= end)
      .map((m) => ({ version: m.version, name: m.name, onBranch: mine.find((x) => x.version === m.version)?.applied_at ?? null, onMain: m.applied_at }));
    return {
      kind: "branch",
      id: deleted ? `branch:${b.name}:${b.deleted_at}` : `branch:${b.name}`,
      name: b.name,
      from: b.from ?? null,
      status: deleted ? "deleted" : b.status,
      url: deleted ? null : (b.url ?? null),
      start,
      createdBy: b.created_by ?? null,
      error: b.error ?? null,
      mergedAt: b.merged_at ?? null,
      deletedAt: b.deleted_at ?? null,
      deletedBy: b.deleted_by ?? null,
      own: mine,
      merges,
    };
  };
  const branches: BranchNode[] = [...live.map((b) => node(b, false)), ...gone.map((b) => node(b, true))];

  const marks: MarkNode[] = [];
  for (const m of mainMigs) marks.push({ kind: "migration", id: `mig:${m.version}`, t: m.applied_at, mig: m, fromBranch: m.merged_from ?? null });
  if (o.backups) {
    for (const b of o.backups.backups) if (b.at) marks.push({ kind: "backup", id: `backup:${b.name}`, t: b.at, name: b.name, type: b.kind, bytes: b.bytes, files: b.files, location: b.location });
    if (o.backups.mode === "chronos") for (const c of o.backups.checkpoints) marks.push({ kind: "checkpoint", id: `cp:${c.name}`, t: c.at, name: c.name });
  }
  marks.sort((a, b) => a.t - b.t);
  runs.sort((a, b) => a.start - b.start);

  const times = [...runs.map((r) => r.start), ...branches.flatMap((b) => (b.start ? [b.start] : [])), ...marks.map((m) => m.t), ...(o.created ? [o.created] : [])];
  return {
    runs,
    branches,
    marks,
    first: times.length ? Math.min(...times) : null,
    created: o.created,
    now,
    branchesOn: !!o.branches?.enabled,
    agentsOn: o.agentsOn,
  };
}
