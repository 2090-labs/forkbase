"use client";

import "../../admin.css";
import { useEffect, useMemo, useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { Btn, Callout, Check, Cli, Copy, Empty, Failed, Kv, LoadingRows, Menu, Pill, Sheet, Tip, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { download } from "@/components/grid";
import { Importance, MemoryHistory, MemoryItem, MemoryScope, SCOPE_KEYS, ScopeChips } from "@/components/memory";
import { api } from "@/lib/api";
import { useApi, usePaged, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Settings = { model: string | null; dimension: number | null };

const FIELDS: { k: keyof MemoryScope; label: string; ph: string }[] = [
  { k: "user_id", label: "Person", ph: "user id" },
  { k: "thread", label: "Thread", ph: "thread" },
  { k: "agent", label: "Agent", ph: "agent" },
  { k: "app", label: "App", ph: "app" },
];

export default function Memory() {
  const { admin, operate } = useCan();
  const [q, setQ] = useQuery();
  const toast = useToast();
  const confirm = useConfirm();
  const scope: MemoryScope = useMemo(() => Object.fromEntries(SCOPE_KEYS.filter((k) => q.get(k)).map((k) => [k, q.get(k)!])), [q]);
  const kind = q.get("kind") ?? "";
  const forgotten = q.get("forgotten") === "1";
  const asked = q.get("q") ?? "";
  const scoped = Object.keys(scope).length > 0;

  // the filter boxes, applied on Enter or "Apply"
  const [draft, setDraft] = useState<Record<string, string>>({});
  useEffect(() => setDraft({ ...scope, kind, q: asked }), [q]); // eslint-disable-line react-hooks/exhaustive-deps
  const apply = () => setQ({ ...Object.fromEntries([...SCOPE_KEYS, "kind", "q"].map((k) => [k, draft[k]?.trim() || null])), id: null });

  const listPath = useMemo(() => {
    const p = new URLSearchParams();
    for (const k of SCOPE_KEYS) if (scope[k]) p.set(k, scope[k]!);
    if (kind) p.set("kind", kind);
    if (forgotten) p.set("include_forgotten", "true");
    return `/memory/v1/memories${p.size ? `?${p}` : ""}`;
  }, [scope, kind, forgotten]);
  const list = usePaged<MemoryItem>(asked ? null : listPath, "memories", { every: 15000, limit: 200 });

  // a search needs a scope: with words and no scope, say so
  const [found, setFound] = useState<{ q: string; items: MemoryItem[] } | null>(null);
  const [searchErr, setSearchErr] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  useEffect(() => {
    setFound(null);
    setSearchErr(null);
    if (!asked || !scoped) return;
    let live = true;
    api<{ memories: MemoryItem[] }>("/memory/v1/search", { method: "POST", body: { query: asked, scope, k: 50, kind: kind || undefined, include_forgotten: forgotten || undefined } })
      .then((r) => live && setFound({ q: asked, items: r.memories }))
      .catch((e) => live && setSearchErr(e.message));
    return () => {
      live = false;
    };
  }, [asked, scope, kind, forgotten, scoped, nonce]);

  const settings = useApi<Settings>("/memory/v1/settings");
  const [editing, setEditing] = useState(false);
  const rows = asked ? found?.items : list.data;
  const openId = q.get("id");
  const [openItem, setOpenItem] = useState<MemoryItem | null>(null);
  useEffect(() => {
    if (!openId) return setOpenItem(null);
    const m = rows?.find((r) => r.id === openId);
    if (m) setOpenItem(m);
    else void api<MemoryItem>(`/memory/v1/memories/${encodeURIComponent(openId)}`).then(setOpenItem).catch(() => setOpenItem(null));
  }, [openId, rows]);

  const reload = () => {
    void list.reload();
    setNonce((n) => n + 1);
  };

  const forget = async (m: MemoryItem, hard = false) => {
    const ok = await confirm(
      hard
        ? { title: "Delete this memory for good?", body: "It is deleted, and only its history keeps what it said. It can't be restored.", ok: "Delete", danger: true }
        : { title: "Forget this memory?", body: "Searches, lists and profiles stop showing it. Its history keeps it, and it can be restored.", ok: "Forget" },
    );
    if (!ok) return;
    try {
      await api(`/memory/v1/memories/${encodeURIComponent(m.id)}/forget`, { method: "POST", body: { reason: "forgotten in the dashboard", hard } });
      toast.ok(hard ? "Deleted" : "Forgotten", hard ? undefined : { label: "Restore", run: () => void restore(m) });
      if (hard) setQ({ id: null });
      reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const restore = async (m: MemoryItem) => {
    try {
      await api(`/memory/v1/memories/${encodeURIComponent(m.id)}/restore`, { method: "POST", body: {} });
      toast.ok("Restored");
      reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const erase = async () => {
    const user = scope.user_id;
    if (!user) return;
    const ok = await confirm({
      title: `Erase everything about ${user}?`,
      body: "Every memory about this person and every version in their history is deleted. This can't be undone.",
      ok: "Erase",
      danger: true,
      type: user,
    });
    if (!ok) return;
    try {
      const r = await api<{ memories: number; versions: number }>(`/memory/v1/users/${encodeURIComponent(user)}`, { method: "DELETE" });
      toast.ok(`Erased ${num(r.memories)} ${r.memories === 1 ? "memory" : "memories"} and ${num(r.versions)} versions`);
      setQ({ user_id: null, id: null });
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const exportJson = () => {
    const items = rows ?? [];
    const name = `memory-${Object.values(scope).join("-") || "all"}-${new Date().toISOString().slice(0, 10)}.json`;
    download(name, JSON.stringify({ scope, exported_at: Date.now(), memories: items }, null, 2), "application/json");
  };

  const error = asked ? null : list.error;
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Memory"
        info={<>Facts agents learn about people and work, kept with every version. A run&apos;s changes to memory merge with it and can be undone with it.</>}
        facts={
          <>
            <Fact label="Shown">{rows ? num(rows.length) : "…"}{list.more && !asked ? "+" : ""}</Fact>
            <Fact label="Embedding model" tone={settings.data && !settings.data.model ? "warn" : undefined}>
              {settings.data ? settings.data.model ?? "none: words only" : "…"}
            </Fact>
          </>
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={reload} />
        <Btn icon="download" disabled={!rows?.length} onClick={exportJson}>Export</Btn>
        {admin && <Btn icon="settings" onClick={() => setEditing(true)}>Embedding model</Btn>}
      </ConsoleHead>

      <form className="mem-filters" onSubmit={(e) => { e.preventDefault(); apply(); }} aria-label="Filter memories">
        {FIELDS.map((f) => (
          <label key={f.k} className="fl">
            <span>{f.label}</span>
            <input className="in mono" value={draft[f.k] ?? ""} placeholder={f.ph} onChange={(e) => setDraft({ ...draft, [f.k]: e.target.value })} />
          </label>
        ))}
        <label className="fl">
          <span>Kind</span>
          <input className="in mono" value={draft.kind ?? ""} placeholder="any" onChange={(e) => setDraft({ ...draft, kind: e.target.value })} />
        </label>
        <label className="fl mem-q">
          <span>Search</span>
          <input className="in" value={draft.q ?? ""} placeholder="what does she eat?" onChange={(e) => setDraft({ ...draft, q: e.target.value })} />
        </label>
        <div className="mem-acts">
          <Check checked={forgotten} onChange={(v) => setQ({ forgotten: v ? "1" : null })}>Forgotten too</Check>
          <Btn type="submit" kind="primary" icon="search">Apply</Btn>
          {(scoped || kind || asked) && <Btn kind="ghost" onClick={() => setQ({ user_id: null, thread: null, agent: null, app: null, kind: null, q: null, id: null })}>Clear</Btn>}
        </div>
      </form>

      {asked && !scoped && <Callout tone="info" title="Search needs a scope">Give a person, thread, agent or app to search within. Without one, the list shows every memory, newest first.</Callout>}
      {searchErr && <Callout tone="bad" title="Search failed">{searchErr}</Callout>}
      <Failed error={error} what="memory" />

      <Card
        title={asked && scoped ? <>Best matches for <q>{asked}</q></> : "Memories"}
        count={rows ? num(rows.length) : undefined}
        actions={admin && scope.user_id ? <Btn kind="danger" small icon="trash" onClick={() => void erase()}>Erase {scope.user_id}</Btn> : undefined}
        flush
      >
        <div className="scroll" tabIndex={0} role="region" aria-label="Memories">
          <table className="ov-table ad-table mem-table">
            <thead>
              <tr>
                <th>Memory</th>
                <th>Scope</th>
                <th>Kind</th>
                <th>Importance</th>
                {asked && scoped ? <th className="num">Score</th> : <th>Changed</th>}
                <th><span className="sr">Actions</span></th>
              </tr>
            </thead>
            {!rows && !error && !(asked && (!scoped || searchErr)) ? (
              <LoadingRows cols={6} rows={4} />
            ) : (
              <tbody>
                {(rows ?? []).map((m) => (
                  <tr key={m.id} className={m.status === "forgotten" ? "mem-forgotten" : undefined}>
                    <td className="mem-content">
                      <button type="button" className="link" onClick={() => setQ({ id: m.id })}>{m.content}</button>
                      <div className="sub">
                        {m.status === "forgotten" && <Pill tone="held">forgotten</Pill>}
                        {m.tags.map((t) => <span key={t} className="mem-tag">#{t}</span>)}
                        {m.signals?.staged ? <Pill tone="info-p">staged</Pill> : null}
                      </div>
                    </td>
                    <td><ScopeChips scope={m.scope} /></td>
                    <td className="mono">{m.kind ?? <span className="muted">none</span>}</td>
                    <td><Importance v={m.importance} /></td>
                    {asked && scoped ? (
                      <td className="num mono">{m.score?.toFixed(4) ?? ""}</td>
                    ) : (
                      <td className="muted" title={when(m.updated_at)}>{ago(m.updated_at)}</td>
                    )}
                    <td className="ad-acts" style={{ whiteSpace: "nowrap" }}>
                      {operate && m.status === "active" && (
                        <Tip label="Forget" side="top">
                          <Btn kind="ghost" iconOnly icon="archive" aria-label={`Forget: ${m.content}`} onClick={() => void forget(m)} />
                        </Tip>
                      )}
                      {operate && m.status === "forgotten" && (
                        <Tip label="Restore" side="top">
                          <Btn kind="ghost" iconOnly icon="undo" aria-label={`Restore: ${m.content}`} onClick={() => void restore(m)} />
                        </Tip>
                      )}
                      <Menu
                        label="Memory actions"
                        trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for: ${m.content}`} />}
                        items={[
                          { label: "History", icon: "clock", onSelect: () => setQ({ id: m.id }) },
                          ...(m.scope.user_id ? [{ label: `Show ${m.scope.user_id}'s memories`, icon: "users", onSelect: () => setQ({ user_id: m.scope.user_id!, thread: null, agent: null, app: null, q: null, id: null }) }] : []),
                          ...(admin ? ["sep" as const, { label: "Delete for good", icon: "trash", danger: true, onSelect: () => void forget(m, true) }] : []),
                        ]}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
        {rows && !rows.length && (
          <Empty icon="archive" title={asked ? "Nothing matched" : scoped ? "No memories in this scope" : "No memories yet"}>
            {asked ? "Try other words, or a wider scope." : <>Agents add them inside runs (<code>memory_add</code>, or <code>run.memory.add</code> in the SDKs); the service key adds them with <code>POST /memory/v1/memories</code>.</>}
          </Empty>
        )}
        {!asked && list.more && (
          <div className="mem-more"><Btn small disabled={list.loading} onClick={() => void list.more?.()}>{list.loading ? "Loading…" : "Load more"}</Btn></div>
        )}
      </Card>

      <MemorySheet m={openItem} onClose={() => setQ({ id: null })} canRestore={operate} canDelete={admin} onForget={(m, hard) => void forget(m, hard)} onRestore={(m) => void restore(m)} onChanged={reload} />
      <ModelSheet open={editing} onClose={() => setEditing(false)} now={settings.data} onSaved={() => { setEditing(false); void settings.reload(); toast.ok("Embedding model saved"); }} />
    </Frame>
  );
}

function MemorySheet({
  m,
  onClose,
  canRestore,
  canDelete,
  onForget,
  onRestore,
  onChanged,
}: {
  m: MemoryItem | null;
  onClose: () => void;
  canRestore: boolean;
  canDelete: boolean;
  onForget: (m: MemoryItem, hard: boolean) => void;
  onRestore: (m: MemoryItem) => void;
  onChanged: () => void;
}) {
  const [tick, setTick] = useState(0);
  if (!m) return <Sheet open={false} onClose={onClose} title="Memory">{null}</Sheet>;
  return (
    <Sheet
      open
      wide
      onClose={onClose}
      title="Memory"
      head={<><Copy text={m.id} label="memory id" /><Pill tone={m.status === "forgotten" ? "held" : "ok-p"}>{m.status}</Pill></>}
      foot={
        <>
          <Cli cmd={`GET /memory/v1/memories/${m.id}/history`} />
          <span className="sp" />
          {canDelete && <Btn kind="danger" icon="trash" onClick={() => onForget(m, true)}>Delete for good</Btn>}
          {canRestore && m.status === "active" && <Btn icon="archive" onClick={() => onForget(m, false)}>Forget</Btn>}
          {canRestore && m.status === "forgotten" && <Btn kind="primary" icon="undo" onClick={() => onRestore(m)}>Restore</Btn>}
        </>
      }
    >
      <div className="sh-title mem-big">{m.content}</div>
      {m.status === "forgotten" && <Callout tone="info" title="Forgotten">{m.reason ?? "No reason given."} Searches, lists and profiles don&apos;t show it.</Callout>}
      <Kv
        rows={[
          ["Scope", <ScopeChips key="s" scope={m.scope} />],
          ["Kind", <span key="k" className="mono">{m.kind ?? "none"}</span>],
          ["Source", <span key="so" className="mono">{m.source ?? "none"}</span>],
          ["Tags", m.tags.length ? <span key="t">{m.tags.map((t) => <span key={t} className="mem-tag">#{t}</span>)}</span> : <span key="t" className="muted">none</span>],
          ["Entities", m.entities.length ? <span key="e" className="mono">{m.entities.join(", ")}</span> : <span key="e" className="muted">none</span>],
          ["Importance", <Importance key="i" v={m.importance} />],
          ["Made", <span key="c" className="num">{when(m.created_at)} · {ago(m.created_at)}</span>],
          ["Changed", <span key="u" className="num">{when(m.updated_at)} · {ago(m.updated_at)}</span>],
        ]}
      />
      <div className="stack">
        <div className="sec-head"><span className="label">History</span></div>
        <MemoryHistory key={`${m.id}-${m.updated_at}-${tick}`} id={m.id} canRestore={canRestore} onRestored={() => { setTick(tick + 1); onChanged(); }} />
      </div>
    </Sheet>
  );
}

function ModelSheet({ open, onClose, now, onSaved }: { open: boolean; onClose: () => void; now?: Settings; onSaved: () => void }) {
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    if (open) {
      setModel(now?.model ?? "");
      setErr(null);
    }
  }, [open, now]);
  const valid = !model.trim() || model.includes("/");
  const save = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setErr(null);
    try {
      await api("/memory/v1/settings", { method: "PUT", body: { model: model.trim() || null } });
      onSaved();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={open}
      onClose={onClose}
      title="Embedding model"
      foot={<><Cli cmd="PUT /memory/v1/settings" /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !valid} onClick={() => void save()}>{busy ? "Saving" : "Save"}</Btn></>}
    >
      {err && <Callout tone="bad" title="Couldn't save it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <label className="fl">
          <span>Model</span>
          <input className="in mono" value={model} onChange={(e) => setModel(e.target.value)} placeholder="openai/text-embedding-3-small" data-autofocus aria-invalid={!valid} />
          <small>A connection and model (Settings, Connections) that embeds memory text and search words. Empty: memory finds facts by their words only.</small>
        </label>
        {now?.dimension != null && <p className="muted">Embeddings kept: {num(now.dimension)} numbers each. A model of another length needs the memories erased first.</p>}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
