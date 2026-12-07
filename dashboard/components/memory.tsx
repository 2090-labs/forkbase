"use client";

import "../app/memory.css";
import { useState } from "react";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";
import { Btn, Callout, Pill, useConfirm, useToast } from "./ui";

/** Whom or what a memory is about. */
export type MemoryScope = { user_id?: string; thread?: string; agent?: string; app?: string };

export type MemoryItem = {
  id: string;
  content: string;
  scope: MemoryScope;
  kind: string | null;
  source: string | null;
  tags: string[];
  entities: string[];
  importance: number;
  status: "active" | "forgotten";
  reason?: string;
  created_at: number;
  updated_at: number;
  score?: number;
  signals?: Record<string, number | boolean>;
};

export type MemoryVersion = { version: number; op: string; memory: MemoryItem | null; run: string | null; actor: string | null; at: number };

/** One staged change of a run (`GET /memory/v1/runs/{run}`). */
export type MemoryOp = {
  seq: number;
  op: "add" | "update" | "forget";
  memory: string | null;
  before: MemoryItem | null;
  after: MemoryItem | null;
  hard: boolean;
  reason: string | null;
  created_at: number;
  applied_at: number | null;
};

export const SCOPE_KEYS: (keyof MemoryScope)[] = ["user_id", "thread", "agent", "app"];
const SCOPE_LABEL: Record<keyof MemoryScope, string> = { user_id: "person", thread: "thread", agent: "agent", app: "app" };

/** The scope's keys as small labelled chips. */
export function ScopeChips({ scope }: { scope: MemoryScope }) {
  return (
    <span className="mem-scope">
      {SCOPE_KEYS.filter((k) => scope[k]).map((k) => (
        <span key={k} className="mem-chip" title={`${k}: ${scope[k]}`}>
          <span className="muted">{SCOPE_LABEL[k]}</span> <span className="mono">{scope[k]}</span>
        </span>
      ))}
    </span>
  );
}

/** A memory's importance, 0 to 1, as a short bar. */
export function Importance({ v }: { v: number }) {
  const pct = Math.round(Math.max(0, Math.min(1, v)) * 100);
  return (
    <span className="mem-imp" title={`Importance ${v.toFixed(2)}`}>
      <span className="mem-imp-bar" aria-hidden="true"><span style={{ width: `${pct}%` }} /></span>
      <span className="num muted">{v.toFixed(2)}</span>
    </span>
  );
}

const OP_TONE: Record<string, string> = { add: "ok-p", added: "ok-p", update: "", updated: "", forget: "held", forgotten: "held", restored: "ok-p", deleted: "bad-p" };

/** A run's memory changes: what merging it applies (or applied) to memory. */
export function MemoryOps({ ops }: { ops: MemoryOp[] }) {
  return (
    <ol className="mem-ops">
      {ops.map((o) => {
        const m = o.after ?? o.before;
        return (
          <li key={o.seq}>
            <div className="mem-op-h">
              <Pill tone={OP_TONE[o.op]}>{o.op === "forget" && o.hard ? "delete" : o.op}</Pill>
              {m && <ScopeChips scope={m.scope} />}
              {m?.kind && <span className="muted">{m.kind}</span>}
              <span className="sp" />
              {o.applied_at ? <span className="muted num" title={when(o.applied_at)}>applied {ago(o.applied_at)}</span> : <span className="muted">waiting for the merge</span>}
            </div>
            {o.op === "update" && o.before && o.after && o.before.content !== o.after.content ? (
              <div className="mem-diff">
                <del>{o.before.content}</del>
                <ins>{o.after.content}</ins>
              </div>
            ) : (
              <div className={o.op === "forget" ? "mem-text mem-gone" : "mem-text"}>{m?.content ?? <span className="muted">{o.memory}</span>}</div>
            )}
            {o.op === "update" && o.before && o.after && <FieldChanges a={o.before} b={o.after} />}
            {o.reason && <div className="muted">Reason: {o.reason}</div>}
          </li>
        );
      })}
    </ol>
  );
}

/** The fields an update changed besides the text. */
function FieldChanges({ a, b }: { a: MemoryItem; b: MemoryItem }) {
  const out: string[] = [];
  if (a.kind !== b.kind) out.push(`kind ${a.kind ?? "none"} to ${b.kind ?? "none"}`);
  if (a.importance !== b.importance) out.push(`importance ${a.importance.toFixed(2)} to ${b.importance.toFixed(2)}`);
  if (a.tags.join(",") !== b.tags.join(",")) out.push(`tags ${a.tags.join(", ") || "none"} to ${b.tags.join(", ") || "none"}`);
  if (a.entities.join(",") !== b.entities.join(",")) out.push(`entities ${a.entities.join(", ") || "none"} to ${b.entities.join(", ") || "none"}`);
  if (!out.length) return null;
  return <div className="muted">{out.join("; ")}</div>;
}

/** A run's memory changes, read for the review views. Null while there are none (or memory isn't served). */
export function useRunMemory(run: string | null, live: boolean) {
  const r = useApi<{ ops: MemoryOp[] }>(run ? `/memory/v1/runs/${encodeURIComponent(run)}` : null, live ? 5000 : undefined);
  return { ops: r.data?.ops ?? [], error: r.error && r.error.status !== 404 ? r.error : null };
}

/** A memory's versions, newest first, each restorable. */
export function MemoryHistory({ id, canRestore, onRestored }: { id: string; canRestore: boolean; onRestored: () => void }) {
  const h = useApi<{ versions: MemoryVersion[] }>(`/memory/v1/memories/${encodeURIComponent(id)}/history`);
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState<number | null>(null);
  const restore = async (v: MemoryVersion) => {
    const ok = await confirm({ title: `Restore version ${v.version}?`, body: "Its content and fields come back as a new version; the history keeps every version.", ok: "Restore" });
    if (!ok) return;
    setBusy(v.version);
    try {
      await api(`/memory/v1/memories/${encodeURIComponent(id)}/restore`, { method: "POST", body: { version: v.version } });
      toast.ok(`Version ${v.version} restored`);
      void h.reload();
      onRestored();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(null);
    }
  };
  if (h.error) return <Callout tone="bad" title="Couldn't load the history">{h.error.message}</Callout>;
  if (!h.data) return <div className="skel" />;
  const latest = h.data.versions[0]?.version;
  return (
    <ol className="ledger">
      {h.data.versions.map((v) => (
        <li key={v.version} className={v.op === "deleted" ? "bad" : undefined}>
          <span className="mono muted num when" title={when(v.at)}>{ago(v.at)}</span>
          <span className="what">
            <span className="line">
              <Pill tone={OP_TONE[v.op]}>{v.op}</Pill>
              <span className="mono muted">v{v.version}</span>
              {v.memory && <span className={v.memory.status === "forgotten" ? "mem-gone" : undefined}>{v.memory.content}</span>}
            </span>
            <span className="muted mono meta">
              {v.actor ?? "unknown"}
              {v.run ? ` · run ${v.run}` : ""}
              {v.memory?.reason ? ` · ${v.memory.reason}` : ""}
            </span>
            {canRestore && v.memory && v.version !== latest && v.op !== "deleted" && (
              <span>
                <Btn small icon="undo" disabled={busy !== null} onClick={() => void restore(v)}>{busy === v.version ? "Restoring" : "Restore this version"}</Btn>
              </span>
            )}
          </span>
        </li>
      ))}
    </ol>
  );
}

