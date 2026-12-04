"use client";

import "../../admin.css";
import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Menu, Pill, Select, Sheet, Tip, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Coll = {
  name: string;
  dimension: number;
  metric: "cosine" | "l2" | "inner_product";
  model: string | null;
  storage: "vector" | "array";
  indexed: boolean;
  table: string;
  items: number | null;
  created_at: number;
  created_by: string | null;
};
type Body = { collections: Coll[]; pgvector: boolean };
type Hit = { id: string; content: string | null; metadata: Record<string, unknown>; distance: number; similarity?: number };

const NAME = /^[a-z][a-z0-9_]{0,62}$/;
const METRICS = [
  { value: "cosine", label: "Cosine" },
  { value: "l2", label: "Euclidean (L2)" },
  { value: "inner_product", label: "Inner product" },
];

export default function Vectors() {
  const { admin } = useCan();
  const st = useApi<Body>("/vectors/v1/collections", 10000);
  const toast = useToast();
  const confirm = useConfirm();
  const [adding, setAdding] = useState(false);
  const [search, setSearch] = useState<Coll | null>(null);
  const list = st.data?.collections ?? [];
  const items = list.reduce((a, c) => a + (c.items ?? 0), 0);

  const remove = async (c: Coll) => {
    const ok = await confirm({
      title: `Delete ${c.name}?`,
      body: `Its table ${c.table} and all ${num(c.items ?? 0)} items are deleted. This can't be undone.`,
      ok: "Delete collection",
      danger: true,
      type: c.name,
    });
    if (!ok) return;
    try {
      await api(`/vectors/v1/collections/${encodeURIComponent(c.name)}`, { method: "DELETE" });
      toast.ok(`${c.name} deleted`);
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title="Vectors"
        info={<>Collections of embedded items, searched by nearness. Each is the table <code>vectors.&lt;name&gt;</code>.</>}
        facts={
          st.data && (
            <>
              <Fact label="Collections">{num(list.length)}</Fact>
              <Fact label="Items">{num(items)}</Fact>
              <Fact label="Index" tone={st.data.pgvector ? undefined : "warn"}>{st.data.pgvector ? "pgvector HNSW" : "none: exact search"}</Fact>
            </>
          )
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void st.reload()} />
        {admin && <Btn kind="primary" icon="plus" onClick={() => setAdding(true)}>New collection</Btn>}
      </ConsoleHead>
      <Failed error={st.error} what="the collections" />
      {st.data && !st.data.pgvector && (
        <Callout tone="info" title="This Postgres has no pgvector">
          Collections keep embeddings as <code>real[]</code> and each search reads the whole collection. Install pgvector for an index; collections made after that use it.
        </Callout>
      )}
      <Card title="Collections" count={st.data ? num(list.length) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="Collections">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Name</th><th className="num">Items</th><th className="num">Dimension</th><th>Metric</th><th>Model</th><th>Index</th><th>Made</th><th><span className="sr">Actions</span></th></tr>
            </thead>
            {!st.data && !st.error ? (
              <LoadingRows cols={8} rows={2} />
            ) : (
              <tbody>
                {list.map((c) => (
                  <tr key={c.name}>
                    <td>
                      <button type="button" className="link" onClick={() => setSearch(c)}><b>{c.name}</b></button>
                      <div className="sub muted mono">{c.table}</div>
                    </td>
                    <td className="num">{c.items == null ? <span className="muted">unknown</span> : num(c.items)}</td>
                    <td className="num">{num(c.dimension)}</td>
                    <td><Pill>{c.metric.replace("_", " ")}</Pill></td>
                    <td className="mono">{c.model ?? <span className="muted">none</span>}</td>
                    <td>{c.indexed ? <Pill tone="ok-p">HNSW</Pill> : <Pill>exact</Pill>}</td>
                    <td className="muted" title={when(c.created_at)}>{ago(c.created_at)}</td>
                    <td className="ad-acts" style={{ whiteSpace: "nowrap" }}>
                      {admin && (
                        <Tip label="Delete collection" side="top">
                          <Btn kind="ghost" iconOnly icon="trash" aria-label={`Delete the collection ${c.name}`} onClick={() => void remove(c)} />
                        </Tip>
                      )}
                      <Menu
                        label={`${c.name} actions`}
                        trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for ${c.name}`} />}
                        items={[
                          { label: "Search", icon: "search", onSelect: () => setSearch(c) },
                          ...(admin ? ["sep" as const, { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(c) }] : []),
                        ]}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
        {st.data && !list.length && (
          <Empty icon="db" title="No collections yet">
            {admin ? "Make one, then add items over the API: POST /vectors/v1/collections/<name>/items." : "An admin can make one."}
          </Empty>
        )}
      </Card>
      <NewCollection open={adding} onClose={() => setAdding(false)} onMade={(c) => { setAdding(false); void st.reload(); toast.ok(`${c.name} made`); }} />
      {search && <Search c={search} onClose={() => setSearch(null)} />}
    </Frame>
  );
}

function NewCollection({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (c: Coll) => void }) {
  const [name, setName] = useState("");
  const [dimension, setDimension] = useState("1536");
  const [metric, setMetric] = useState("cosine");
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const dim = Number(dimension);
  const valid = NAME.test(name) && Number.isInteger(dim) && dim >= 1 && dim <= 16000;
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setErr(null);
    try {
      const c = await api<Coll>("/vectors/v1/collections", { method: "POST", body: { name, dimension: dim, metric, model: model.trim() || null } });
      setName("");
      setModel("");
      onMade(c);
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
      title="New collection"
      foot={<><Cli cmd="POST /vectors/v1/collections" /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !valid} onClick={() => void submit()}>{busy ? "Making it" : "Make collection"}</Btn></>}
    >
      {err && <Callout tone="bad" title="Couldn't make it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in mono" value={name} onChange={(e) => setName(e.target.value.toLowerCase())} placeholder="docs" required data-autofocus maxLength={63} aria-invalid={!!name && !NAME.test(name)} />
          <small>Lowercase letters, digits and _. Its table is vectors.{name || "<name>"}.</small>
        </label>
        <label className="fl">
          <span>Dimension</span>
          <input className="in mono" inputMode="numeric" value={dimension} onChange={(e) => setDimension(e.target.value.replace(/\D/g, ""))} required aria-invalid={!!dimension && !valid && NAME.test(name)} />
          <small>The length of each embedding: 1536 for text-embedding-3-small.</small>
        </label>
        <div className="fl">
          <span>Metric</span>
          <Select label="Metric" value={metric} onChange={setMetric} options={METRICS} width={240} />
        </div>
        <label className="fl">
          <span>Embedding model</span>
          <input className="in mono" value={model} onChange={(e) => setModel(e.target.value)} placeholder="openai/text-embedding-3-small" />
          <small>Optional. A connection and model that embeds text sent without an embedding.</small>
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}

function Search({ c, onClose }: { c: Coll; onClose: () => void }) {
  const [text, setText] = useState("");
  const [k, setK] = useState("10");
  const [filter, setFilter] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [hits, setHits] = useState<Hit[] | null>(null);
  const run = async () => {
    setBusy(true);
    setErr(null);
    try {
      const q = text.trim();
      const body: Record<string, unknown> = { k: Number(k) || 10 };
      if (q.startsWith("[")) body.embedding = JSON.parse(q);
      else body.text = q;
      if (filter.trim()) body.filter = JSON.parse(filter);
      const r = await api<{ items: Hit[] }>(`/vectors/v1/collections/${encodeURIComponent(c.name)}/query`, { method: "POST", body });
      setHits(r.items);
    } catch (e: any) {
      setErr(e instanceof SyntaxError ? `Not JSON: ${e.message}` : e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open
      wide
      onClose={onClose}
      title={`Search ${c.name}`}
      foot={<><Cli cmd={`POST /vectors/v1/collections/${c.name}/query`} /><span className="sp" /><Btn onClick={onClose}>Close</Btn><Btn kind="primary" icon="search" disabled={busy || !text.trim()} onClick={() => void run()}>{busy ? "Searching" : "Search"}</Btn></>}
    >
      {!c.model && <Callout tone="info" title="No model">This collection embeds nothing itself: search with an embedding, a JSON array of {num(c.dimension)} numbers.</Callout>}
      {err && <Callout tone="bad" title="Search failed">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void run(); }}>
        <label className="fl">
          <span>{c.model ? "Text or embedding" : "Embedding"}</span>
          <textarea className="in mono" rows={3} value={text} onChange={(e) => setText(e.target.value)} placeholder={c.model ? "how long do refunds take?" : "[0.12, -0.03, ...]"} data-autofocus />
        </label>
        <div style={{ display: "flex", gap: 16 }}>
          <label className="fl" style={{ width: 120 }}>
            <span>Results</span>
            <input className="in mono" inputMode="numeric" value={k} onChange={(e) => setK(e.target.value.replace(/\D/g, ""))} />
          </label>
          <label className="fl" style={{ flex: 1 }}>
            <span>Metadata filter</span>
            <input className="in mono" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder='{"team": "billing"}' />
          </label>
        </div>
        <button type="submit" hidden />
      </form>
      {hits && (
        hits.length ? (
          <table className="ov-table ad-table">
            <thead><tr><th>Item</th><th>Content</th><th className="num">{c.metric === "l2" ? "Distance" : "Similarity"}</th></tr></thead>
            <tbody>
              {hits.map((h) => (
                <tr key={h.id}>
                  <td className="mono">{h.id}{Object.keys(h.metadata ?? {}).length > 0 && <div className="sub muted">{JSON.stringify(h.metadata)}</div>}</td>
                  <td>{h.content ?? <span className="muted">none</span>}</td>
                  <td className="num mono">{(c.metric === "l2" ? h.distance : h.similarity ?? -h.distance).toFixed(4)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <Empty icon="search" title="Nothing matched">No items, or none whose metadata contains the filter.</Empty>
        )
      )}
    </Sheet>
  );
}
