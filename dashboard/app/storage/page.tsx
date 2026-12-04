"use client";

import "../platform-a.css";
import { useEffect, useMemo, useRef, useState } from "react";
import { Frame, MenuSec, useCan } from "@/components/shell";
import { Btn, Callout, Cli, Empty, Failed, Icon, LoadingRows, Num, Pill, SearchField, Sheet, useConfirm, useToast, Toggle, Menu } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, SegBar } from "@/components/console";
import { int, useAggregates } from "@/components/platform-a";
import { api, apiBase, Bucket, call, StorageItem } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, bytes, num, when } from "@/lib/format";

const PAGE = 1000;
const enc = (p: string) => p.split("/").map(encodeURIComponent).join("/");

type Usage = { files: number; bytes: number; last: number | null };
/** Files, bytes and the last upload per bucket (admins: read-only SQL over storage.objects; folder markers left out). */
const USAGE_SQL = `select bucket_id, count(*) as files, coalesce(sum(size), 0) as bytes, max(updated_at) as last
  from storage.objects where name not like '%.emptyFolderPlaceholder' group by bucket_id`;

export default function Storage() {
  const buckets = useApi<Bucket[]>("/storage/v1/bucket");
  const [q, setQ] = useQuery();
  const [making, setMaking] = useState(false);
  const list = buckets.data ?? [];
  const cur = list.find((b) => b.id === q.get("b"));
  const { admin } = useCan();
  const [tick, setTick] = useState(0);
  const usage = useAggregates(admin ? USAGE_SQL : null, tick);
  const stats = useApi<{ storage: { objects: number | null; bytes: number | null } }>("/platform/v1/stats?range=1h");
  const use = useMemo(() => {
    if (!usage.data) return null;
    const m = new Map<string, Usage>();
    for (const r of usage.data[0] ?? []) m.set(r.bucket_id ?? "", { files: int(r.files), bytes: int(r.bytes), last: r.last ? int(r.last) : null });
    return m;
  }, [usage.data]);
  const refresh = () => {
    void buckets.reload();
    setTick((t) => t + 1);
  };
  const menu = (
    <>
      <MenuSec>
        <Btn icon="plus" style={{ width: "100%", justifyContent: "center" }} onClick={() => setMaking(true)}>
          New bucket
        </Btn>
      </MenuSec>
      <MenuSec label={`Buckets · ${list.length}`}>
        {buckets.data && !list.length && <div className="menu-empty">No buckets yet.</div>}
        {list.map((b) => (
          <a key={b.id} href={`?b=${b.id}`} aria-current={cur?.id === b.id ? "page" : undefined} onClick={(e) => { e.preventDefault(); setQ({ b: b.id, p: null }); }}>
            <Icon name="folder" size={14} style={{ color: "var(--fg-lighter)" }} />
            <span className="tx mono">{b.name}</span>
            {b.public && <span className="ext" style={{ fontSize: 13 }}>public</span>}
          </a>
        ))}
      </MenuSec>
    </>
  );
  return (
    <Frame section="storage" menuTitle="Storage" menu={menu}>
      {cur ? (
        <BucketView key={cur.id} bucket={cur} usage={use?.get(cur.id) ?? (use ? { files: 0, bytes: 0, last: null } : null)} prefix={q.get("p") || ""} go={(p) => setQ({ p: p || null })} onGone={() => { setQ({ b: null, p: null }); refresh(); }} onChanged={refresh} />
      ) : (
        <Buckets list={list} loading={buckets.loading && !buckets.data} loaded={!!buckets.data} error={buckets.error} use={use} totals={stats.data?.storage ?? null} open={(id) => setQ({ b: id })} make={() => setMaking(true)} refresh={refresh} />
      )}
      <NewBucket open={making} onClose={() => setMaking(false)} onDone={(id) => { setMaking(false); refresh(); setQ({ b: id }); }} />
    </Frame>
  );
}

function Buckets({ list, loading, loaded, error, use, totals, open, make, refresh }: {
  list: Bucket[];
  loading: boolean;
  loaded: boolean;
  error: Error | null;
  use: Map<string, Usage> | null;
  totals: { objects: number | null; bytes: number | null } | null;
  open: (id: string) => void;
  make: () => void;
  refresh: () => void;
}) {
  const nPublic = list.filter((b) => b.public).length;
  const files = use ? [...use.values()].reduce((a, u) => a + u.files, 0) : totals?.objects ?? null;
  const size = use ? [...use.values()].reduce((a, u) => a + u.bytes, 0) : totals?.bytes ?? null;
  const last = use ? Math.max(0, ...[...use.values()].map((u) => u.last ?? 0)) : 0;
  const ranked = use ? [...list].sort((a, b) => (use.get(b.id)?.bytes ?? 0) - (use.get(a.id)?.bytes ?? 0)) : list;
  return (
    <>
      <ConsoleHead
        title="Storage"
        facts={
          loaded ? (
            <>
              <Fact label="Buckets">{num(list.length)}</Fact>
              {nPublic > 0 && <Fact label="Public" tone="warn">{num(nPublic)}</Fact>}
              {files !== null && <Fact label="Files">{num(files)}</Fact>}
              {size !== null && <Fact label="Stored">{bytes(size)}</Fact>}
            </>
          ) : undefined
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={refresh} />
        <Btn kind="primary" icon="plus" onClick={make}>New bucket</Btn>
      </ConsoleHead>
      <p className="pa-lede">Files in buckets, served at <code className="inline">/storage/v1</code>. Row level security on <code className="inline">storage.objects</code> decides who reads and writes them.</p>
      <Failed error={error} what="buckets" />

      <Kpis label="Storage at a glance">
        <Kpi label="Buckets" value={loaded ? <Num n={list.length} /> : "—"} sub={loaded ? `${num(nPublic)} public, ${num(list.length - nPublic)} private` : "…"} />
        <Kpi label="Files" value={files !== null ? <Num n={files} /> : "—"} sub={use ? `in ${num([...use.values()].filter((u) => u.files).length)} buckets` : "all buckets"} />
        <Kpi label="Stored" value={bytes(size)} sub={files ? `${bytes((size ?? 0) / files)} a file on average` : "no files"} />
        {use && <Kpi label="Last upload" value={last ? ago(last) : "—"} sub={last ? when(last) : "nothing uploaded"} />}
      </Kpis>

      <div className="ov-grid">
        <Card title="Buckets" count={loaded ? num(list.length) : undefined} flush>
          <div className="scroll" tabIndex={0} role="region" aria-label="Buckets">
            <table className="ov-table pa-table">
              <thead>
                <tr>
                  <th>Bucket</th>
                  <th>Access</th>
                  {use && <th className="right">Files</th>}
                  {use && <th className="right">Size</th>}
                  <th>Limits</th>
                  <th className="right">{use ? "Last upload" : "Created"}</th>
                </tr>
              </thead>
              {loading ? (
                <LoadingRows cols={use ? 6 : 4} />
              ) : (
                <tbody className="rows">
                  {ranked.map((b) => {
                    const u = use?.get(b.id);
                    return (
                      <tr key={b.id} tabIndex={0} onClick={() => open(b.id)} onKeyDown={(e) => e.key === "Enter" && open(b.id)}>
                        <td>
                          <div className="t mono">{b.name}</div>
                          <div className="sub">created {ago(b.created_at)}</div>
                        </td>
                        <td>{b.public ? <Pill tone="warn-p">public</Pill> : <Pill>private</Pill>}</td>
                        {use && <td className="right num">{num(u?.files ?? 0)}</td>}
                        {use && <td className="right num muted">{bytes(u?.bytes ?? 0)}</td>}
                        <td className="muted">
                          <div className="pa-lim">{b.file_size_limit ? `≤ ${bytes(b.file_size_limit)}` : "server's limit"}</div>
                          <div className="sub mono ellipsis">{b.allowed_mime_types?.join(", ") || "any type"}</div>
                        </td>
                        <td className="right muted num">{use ? (u?.last ? ago(u.last) : "never") : ago(b.created_at)}</td>
                      </tr>
                    );
                  })}
                </tbody>
              )}
            </table>
            {loaded && !list.length && (
              <Empty icon="folder" title="No buckets yet">
                A bucket holds files: avatars, uploads, exports. Make one, then upload from your app with <code className="inline">supabase.storage.from(bucket).upload()</code>.
              </Empty>
            )}
          </div>
        </Card>
        <div className="pa-side">
          <Card title="Access">
            {loaded ? (
              <SegBar
                parts={[
                  { key: "private", label: "Private", n: list.length - nPublic, color: "var(--violet)", extra: use ? bytes(list.filter((b) => !b.public).reduce((a, b) => a + (use.get(b.id)?.bytes ?? 0), 0)) : undefined },
                  { key: "public", label: "Public", n: nPublic, color: "var(--warning)", extra: use ? bytes(list.filter((b) => b.public).reduce((a, b) => a + (use.get(b.id)?.bytes ?? 0), 0)) : undefined },
                ]}
              />
            ) : (
              <div className="ov-skel" style={{ height: 100 }} />
            )}
          </Card>
          {use && (
            <Card title="Files by bucket" flush>
              {list.length ? (
                <BarList labelWidth="12ch" rows={[...list].sort((a, b) => (use.get(b.id)?.files ?? 0) - (use.get(a.id)?.files ?? 0)).slice(0, 8).map((b) => ({ key: b.id, label: <span className="mono">{b.name}</span>, n: use.get(b.id)?.files ?? 0, href: `/storage/?b=${encodeURIComponent(b.id)}` }))} />
              ) : (
                <p className="pa-empty">No buckets yet.</p>
              )}
            </Card>
          )}
        </div>
      </div>
    </>
  );
}

type Sort = "name" | "size" | "updated";

function BucketView({ bucket, usage, prefix, go, onGone, onChanged }: { bucket: Bucket; usage: Usage | null; prefix: string; go: (p: string) => void; onGone: () => void; onChanged: () => void }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [items, setItems] = useState<StorageItem[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [over, setOver] = useState(false);
  const [editing, setEditing] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const [find, setFind] = useState("");
  const [sort, setSort] = useState<{ by: Sort; desc: boolean }>({ by: "name", desc: false });
  // pages of PAGE entries; "Load more" fetches the next until a page comes back short
  const [more, setMore] = useState(false);
  const [loaded, setLoaded] = useState(0);
  const page = async (offset: number) =>
    api<StorageItem[]>(`/storage/v1/object/list/${bucket.id}`, { method: "POST", body: { prefix, limit: PAGE, offset, sortBy: { column: "name", order: "asc" } } });
  // a reload keeps as many pages as were open; a new folder starts at one
  const load = async (want = Math.max(PAGE, loaded)) => {
    setErr(null);
    try {
      let all: StorageItem[] = [];
      for (let off = 0; off < want; off += PAGE) {
        const r = await page(off);
        all = all.concat(r);
        if (r.length < PAGE) break;
      }
      setLoaded(all.length);
      setMore(all.length >= want && all.length % PAGE === 0 && all.length > 0);
      setItems(all.filter((x) => x.name !== ".emptyFolderPlaceholder"));
    } catch (e: any) {
      setErr(e.message);
      setItems([]);
    }
  };
  const loadMore = async () => {
    try {
      const r = await page(loaded);
      setLoaded(loaded + r.length);
      setMore(r.length === PAGE);
      setItems((x) => [...(x ?? []), ...r.filter((y) => y.name !== ".emptyFolderPlaceholder")]);
    } catch (e: any) {
      setErr(e.message);
    }
  };
  useEffect(() => {
    setItems(null);
    void load(PAGE);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prefix]);
  const full = (name: string) => (prefix ? `${prefix.replace(/\/$/, "")}/${name}` : name);
  const upload = async (files: FileList | File[]) => {
    setBusy(true);
    let n = 0;
    for (const f of Array.from(files)) {
      try {
        await call(`/storage/v1/object/${bucket.id}/${enc(full(f.name))}`, { method: "POST", body: f, raw: true, headers: { "content-type": f.type || "application/octet-stream", "x-upsert": "true" } });
        n++;
      } catch (e: any) {
        toast.bad(`${f.name}: ${e.message}`);
      }
    }
    setBusy(false);
    if (n) toast.ok(`Uploaded ${n} ${n === 1 ? "file" : "files"}`);
    void load();
    onChanged();
  };
  const download = async (name: string) => {
    try {
      const r = await call(`/storage/v1/object/authenticated/${bucket.id}/${enc(full(name))}`);
      const url = URL.createObjectURL(await r.blob());
      const a = document.createElement("a");
      a.href = url;
      a.download = name;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 5000);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const share = async (name: string) => {
    try {
      let url: string;
      if (bucket.public) url = `${apiBase()}/storage/v1/object/public/${bucket.id}/${enc(full(name))}`;
      else {
        const r = await api<{ signedURL: string }>(`/storage/v1/object/sign/${bucket.id}/${enc(full(name))}`, { method: "POST", body: { expiresIn: 3600 } });
        url = r.signedURL.startsWith("http") ? r.signedURL : `${apiBase()}/storage/v1${r.signedURL}`;
      }
      await navigator.clipboard?.writeText(url);
      toast.ok(bucket.public ? "Copied the public URL" : "Copied a link that works for an hour");
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (name: string, folder: boolean) => {
    if (folder) return toast.bad("Delete the files inside first.");
    if (!(await confirm({ title: `Delete ${name}?`, body: "The file is gone for good.", ok: "Delete", danger: true }))) return;
    try {
      await api(`/storage/v1/object/${bucket.id}`, { method: "DELETE", body: { prefixes: [full(name)] } });
      toast.ok(`Deleted ${name}`);
      void load();
      onChanged();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const newFolder = async () => {
    const name = prompt("Folder name")?.trim().replace(/\//g, "");
    if (!name) return;
    await call(`/storage/v1/object/${bucket.id}/${enc(full(`${name}/.emptyFolderPlaceholder`))}`, { method: "POST", body: new Blob([]), raw: true, headers: { "content-type": "application/octet-stream" } }).catch((e) => toast.bad(e.message));
    go(full(name));
  };
  const dropBucket = async () => {
    if (!(await confirm({ title: `Delete the bucket ${bucket.name}?`, body: "Every file in it is deleted with it.", ok: "Delete bucket", danger: true, type: bucket.name }))) return;
    try {
      await api(`/storage/v1/bucket/${bucket.id}/empty`, { method: "POST" });
      await api(`/storage/v1/bucket/${bucket.id}`, { method: "DELETE" });
      toast.ok(`Deleted ${bucket.name}`);
      onGone();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const parts = prefix.split("/").filter(Boolean);
  useEffect(() => setFind(""), [prefix]);
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    const xs = (items ?? []).filter((x) => !f || x.name.toLowerCase().includes(f));
    const val = (x: StorageItem) => (sort.by === "size" ? x.metadata?.size ?? -1 : sort.by === "updated" ? Date.parse(x.updated_at ?? "") || 0 : 0);
    // folders first, then by the chosen column
    return [...xs].sort((a, b) => {
      const fa = a.id === null ? 0 : 1;
      const fb = b.id === null ? 0 : 1;
      if (fa !== fb) return fa - fb;
      const d = sort.by === "name" ? a.name.localeCompare(b.name) : val(a) - val(b);
      return sort.desc ? -d : d;
    });
  }, [items, find, sort]);
  const nFolders = (items ?? []).filter((x) => x.id === null).length;
  const nFiles = (items ?? []).length - nFolders;
  const here = (items ?? []).reduce((a, x) => a + (x.id !== null ? x.metadata?.size ?? 0 : 0), 0);
  const th = (by: Sort, label: string, right?: boolean) => (
    <th className={right ? "right" : undefined} aria-sort={sort.by === by ? (sort.desc ? "descending" : "ascending") : "none"}>
      <button type="button" className="pa-sort" onClick={() => setSort((s) => ({ by, desc: s.by === by ? !s.desc : by !== "name" }))}>
        {label}
        {sort.by === by && <Icon name={sort.desc ? "down" : "up"} size={12} />}
      </button>
    </th>
  );
  return (
    <>
      <ConsoleHead
        title={bucket.name}
        facts={
          <>
            <Fact label="Access" tone={bucket.public ? "warn" : undefined}>{bucket.public ? "public" : "private"}</Fact>
            {usage && <Fact label="Files">{num(usage.files)}</Fact>}
            {usage && <Fact label="Stored">{bytes(usage.bytes)}</Fact>}
            <Fact label="Largest file">{bucket.file_size_limit ? bytes(bucket.file_size_limit) : "server's"}</Fact>
            <Fact label="Types"><span className="mono">{bucket.allowed_mime_types?.join(", ") || "any"}</span></Fact>
          </>
        }
      >
        <Btn icon="settings" onClick={() => setEditing(true)}>Settings</Btn>
        <Btn kind="danger" onClick={dropBucket}>Delete</Btn>
      </ConsoleHead>
      <p className="pa-lede">{bucket.public ? "Public: anyone with a file's URL can read it." : "Private: reads need a session or a signed link."}</p>
      {err && <Callout tone="bad" title="Couldn't list the files">{err}</Callout>}
      <div
        className={`card ov-card pa-drop${over ? " over" : ""}`}
        onDragOver={(e) => { e.preventDefault(); setOver(true); }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => { e.preventDefault(); setOver(false); if (e.dataTransfer.files.length) void upload(e.dataTransfer.files); }}
      >
        <div className="ov-card-h pa-fh">
          <nav className="crumbs" aria-label="Folder">
            <button onClick={() => go("")}>{bucket.name}</button>
            {parts.map((p, i) => (
              <span key={i} className="gap2" style={{ gap: 4 }}>
                <span>/</span>
                <button onClick={() => go(parts.slice(0, i + 1).join("/"))}>{p}</button>
              </span>
            ))}
          </nav>
          <span className="sp" />
          <SearchField value={find} onChange={setFind} placeholder="Filter this folder" label="Filter files in this folder" />
          <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => { void load(); onChanged(); }} />
          <Btn icon="plus" onClick={newFolder}>Folder</Btn>
          <Btn kind="primary" icon="upload" disabled={busy} onClick={() => file.current?.click()}>{busy ? "Uploading…" : "Upload"}</Btn>
          <input ref={file} type="file" multiple hidden onChange={(e) => e.target.files && void upload(e.target.files)} />
        </div>
        <div className="scroll" tabIndex={0} role="region" aria-label="Files">
          <table className="ov-table pa-table pa-files">
            <thead><tr>{th("name", "Name")}{th("size", "Size", true)}<th>Type</th>{th("updated", "Updated", true)}<th className="right"><span className="sr">Actions</span></th></tr></thead>
            {!items ? (
              <LoadingRows cols={5} rows={6} />
            ) : (
              <tbody className="rows">
                {shown.map((it) => {
                  const folder = it.id === null;
                  return (
                    <tr key={it.name} tabIndex={0} onClick={() => (folder ? go(full(it.name)) : void download(it.name))} onKeyDown={(e) => e.key === "Enter" && (folder ? go(full(it.name)) : void download(it.name))}>
                      <td>
                        <span className="gap2" style={{ flexWrap: "nowrap" }}>
                          <Icon name={folder ? "folder" : "file"} size={14} style={{ color: "var(--fg-lighter)" }} />
                          <span className="t ellipsis">{it.name}</span>
                        </span>
                      </td>
                      <td className="right muted num">{folder ? "—" : bytes(it.metadata?.size)}</td>
                      <td className="muted mono pa-mime">{folder ? "folder" : it.metadata?.mimetype ?? "—"}</td>
                      <td className="right muted num" title={!folder && it.updated_at ? when(it.updated_at) : undefined}>{folder ? "—" : ago(it.updated_at)}</td>
                      <td className="right">
                        {!folder && (
                          <span className="row-actions" onClick={(e) => e.stopPropagation()}>
                            <Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy a link to ${it.name}`} onClick={() => void share(it.name)} />
                            <Menu
                              label={`Actions for ${it.name}`}
                              trigger={<Btn kind="ghost" iconOnly small icon="more" aria-label={`Actions for ${it.name}`} />}
                              items={[
                                { label: "Download", icon: "download", onSelect: () => void download(it.name) },
                                { label: "Copy a link", icon: "copy", onSelect: () => void share(it.name) },
                                "sep",
                                { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(it.name, folder) },
                              ]}
                            />
                          </span>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            )}
          </table>
          {items && !items.length && !err && (
            <Empty icon="upload" title={prefix ? "This folder is empty" : "No files yet"}>
              Drop files here, or upload from your app: <code className="inline">supabase.storage.from(&apos;{bucket.name}&apos;).upload(path, file)</code>
            </Empty>
          )}
          {items && items.length > 0 && !shown.length && <p className="pa-empty">Nothing here matches “{find}”.</p>}
        </div>
        <div className="tfoot">
          <span>
            {items ? `${num(nFolders)} ${nFolders === 1 ? "folder" : "folders"}, ${num(nFiles)}${more ? "+" : ""} ${nFiles === 1 ? "file" : "files"} · ${bytes(here)}` : "…"}
          </span>
          {more && <Btn small onClick={() => void loadMore()}>Load more</Btn>}
          <span className="sp" />
          <span className="hide-sm">Drop files anywhere on this list to upload</span>
        </div>
      </div>
      <BucketSettings open={editing} bucket={bucket} onClose={() => setEditing(false)} onDone={() => { setEditing(false); onChanged(); }} />
    </>
  );
}

function NewBucket({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: (id: string) => void }) {
  const [name, setName] = useState("");
  const [pub, setPub] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async () => {
    setErr(null);
    try {
      const r = await api<{ name: string }>("/storage/v1/bucket", { method: "POST", body: { name, id: name, public: pub } });
      setName("");
      onDone(r?.name ?? name);
    } catch (e: any) {
      setErr(e.message);
    }
  };
  return (
    <Sheet
      open={open}
      onClose={onClose}
      title="New bucket"
      foot={
        <>
          <Cli cmd={`supabase.storage.createBucket('${name || "avatars"}', { public: ${pub} })`} />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={!name} onClick={submit}>Create bucket</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't create the bucket">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in mono" value={name} onChange={(e) => setName(e.target.value)} placeholder="avatars" required data-autofocus />
          <small>Letters, digits, dashes and underscores. It&apos;s part of every file&apos;s URL.</small>
        </label>
        <Toggle checked={pub} onChange={setPub}>
          Public: anyone with a file&apos;s URL can read it
        </Toggle>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}

function BucketSettings({ open, bucket, onClose, onDone }: { open: boolean; bucket: Bucket; onClose: () => void; onDone: () => void }) {
  const [pub, setPub] = useState(bucket.public);
  const [limit, setLimit] = useState(bucket.file_size_limit ? String(bucket.file_size_limit) : "");
  const [types, setTypes] = useState(bucket.allowed_mime_types?.join(", ") ?? "");
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const submit = async () => {
    setErr(null);
    try {
      await api(`/storage/v1/bucket/${bucket.id}`, {
        method: "PUT",
        body: { public: pub, file_size_limit: limit ? Number(limit) : null, allowed_mime_types: types.trim() ? types.split(",").map((t) => t.trim()).filter(Boolean) : null },
      });
      toast.ok("Bucket saved");
      onDone();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  return (
    <Sheet open={open} onClose={onClose} title={`Settings of ${bucket.name}`} foot={<><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" onClick={submit}>Save</Btn></>}>
      {err && <Callout tone="bad" title="Couldn't save">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <Toggle checked={pub} onChange={setPub}>
          Public
        </Toggle>
        <label className="fl">
          <span>Largest file, in bytes</span>
          <input className="in mono" inputMode="numeric" value={limit} onChange={(e) => setLimit(e.target.value.replace(/\D/g, ""))} placeholder="the server's limit" />
        </label>
        <label className="fl">
          <span>Allowed types</span>
          <input className="in mono" value={types} onChange={(e) => setTypes(e.target.value)} placeholder="image/png, image/*" />
          <small>Comma separated. Empty: any type.</small>
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
