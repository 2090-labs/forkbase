"use client";

import "../platform-a.css";
import "../storage-rt.css";
import Link from "next/link";
import { useEffect, useMemo, useRef, useState } from "react";
import { Frame, MenuSec, useCan } from "@/components/shell";
import { Btn, Callout, Check, Cli, Empty, Failed, Icon, LoadingRows, Num, Pill, SearchField, Sheet, Tabs, useConfirm, useToast, Toggle, Menu } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, SegBar } from "@/components/console";
import { int, useAggregates } from "@/components/platform-a";
import { enc, FileSheet, isImage, linkTo, publicUrl, signMany, Thumb, Upload, uploadWithProgress, UploadTray } from "@/components/storage-rt-files";
import { api, apiBase, Bucket, call, StorageItem } from "@/lib/api";
import { useApi, useKey, useQuery, useStored } from "@/lib/hooks";
import { latest } from "@/lib/paging";
import { ago, bytes, num, when } from "@/lib/format";

const PAGE = 1000;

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

type Access = "all" | "public" | "private";
type BSort = "name" | "files" | "bytes" | "last";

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
  const toast = useToast();
  const [find, setFind] = useState("");
  const [access, setAccess] = useState<Access>("all");
  const [sort, setSort] = useState<{ by: BSort; desc: boolean } | null>(null);
  const nPublic = list.filter((b) => b.public).length;
  const files = use ? [...use.values()].reduce((a, u) => a + u.files, 0) : totals?.objects ?? null;
  const size = use ? [...use.values()].reduce((a, u) => a + u.bytes, 0) : totals?.bytes ?? null;
  const last = use ? Math.max(0, ...[...use.values()].map((u) => u.last ?? 0)) : 0;
  const by = sort ?? (use ? { by: "bytes" as BSort, desc: true } : { by: "name" as BSort, desc: false });
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    const v = (b: Bucket) => {
      const u = use?.get(b.id);
      return by.by === "files" ? u?.files ?? 0 : by.by === "bytes" ? u?.bytes ?? 0 : by.by === "last" ? u?.last ?? Date.parse(b.created_at) ?? 0 : 0;
    };
    return list
      .filter((b) => (access === "all" || (access === "public") === b.public) && (!f || b.name.toLowerCase().includes(f) || b.id.toLowerCase().includes(f)))
      .sort((a, b) => {
        const r = by.by === "name" ? a.name.localeCompare(b.name) : v(a) - v(b);
        return by.desc ? -r : r;
      });
  }, [list, find, access, by.by, by.desc, use]);
  const biggest = use ? Math.max(1, ...[...use.values()].map((u) => u.bytes)) : 1;
  const th = (k: BSort, label: string, right?: boolean) => (
    <th className={right ? "right" : undefined} aria-sort={by.by === k ? (by.desc ? "descending" : "ascending") : "none"}>
      <button type="button" className="pa-sort" onClick={() => setSort({ by: k, desc: by.by === k ? !by.desc : k !== "name" })}>
        {label}
        {by.by === k && <Icon name={by.desc ? "down" : "up"} size={12} />}
      </button>
    </th>
  );
  return (
    <>
      <ConsoleHead
        title="Storage"
        info={<>Files in buckets, served at /storage/v1. Row level security on storage.objects decides who reads and writes them.</>}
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
        <Link className="btn" href="/auth/policies/?t=storage.objects">Policies</Link>
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={refresh} />
        <Btn kind="primary" icon="plus" onClick={make}>New bucket</Btn>
      </ConsoleHead>
      <Failed error={error} what="buckets" />

      <Kpis label="Storage at a glance">
        <Kpi label="Buckets" value={loaded ? <Num n={list.length} /> : "—"} sub={loaded ? `${num(nPublic)} public, ${num(list.length - nPublic)} private` : "…"} />
        <Kpi label="Files" value={files !== null ? <Num n={files} /> : "—"} sub={use ? `in ${num([...use.values()].filter((u) => u.files).length)} buckets` : "all buckets"} />
        <Kpi label="Stored" value={bytes(size)} sub={files ? `${bytes((size ?? 0) / files)} a file on average` : "no files"} />
        {use && <Kpi label="Last upload" value={last ? ago(last) : "—"} sub={last ? when(last) : "nothing uploaded"} />}
      </Kpis>

      <div className="ov-grid">
        <Card
          title="Buckets"
          count={loaded ? (shown.length === list.length ? num(list.length) : `${num(shown.length)} of ${num(list.length)}`) : undefined}
          flush
          actions={<SearchField value={find} onChange={setFind} placeholder="Find a bucket" label="Find a bucket" />}
        >
          <div className="sr-bar">
            <Tabs small label="Access" value={access} onChange={setAccess} tabs={[
              { id: "all", label: "All", n: list.length },
              { id: "public", label: "Public", n: nPublic },
              { id: "private", label: "Private", n: list.length - nPublic },
            ]} />
          </div>
          <div className="scroll" tabIndex={0} role="region" aria-label="Buckets">
            <table className="ov-table pa-table">
              <thead>
                <tr>
                  {th("name", "Bucket")}
                  <th>Access</th>
                  {use && th("files", "Files", true)}
                  {use && th("bytes", "Size", true)}
                  <th>Limits</th>
                  {th("last", use ? "Last upload" : "Created", true)}
                  <th className="right"><span className="sr">Actions</span></th>
                </tr>
              </thead>
              {loading ? (
                <LoadingRows cols={use ? 7 : 5} />
              ) : (
                <tbody className="rows">
                  {shown.map((b) => {
                    const u = use?.get(b.id);
                    return (
                      <tr key={b.id} tabIndex={0} onClick={() => open(b.id)} onKeyDown={(e) => e.key === "Enter" && open(b.id)}>
                        <td>
                          <div className="t mono">{b.name}</div>
                          <div className="sub">created {ago(b.created_at)}</div>
                        </td>
                        <td>{b.public ? <Pill tone="warn-p">public</Pill> : <Pill>private</Pill>}</td>
                        {use && <td className="right num">{num(u?.files ?? 0)}</td>}
                        {use && (
                          <td className="right">
                            <span className="dt-bar sr-szbar">
                              <span className="q-bar" aria-hidden="true"><i style={{ width: `${((u?.bytes ?? 0) / biggest) * 100}%`, minWidth: u?.bytes ? 3 : 0, background: "var(--violet)" }} /></span>
                              <span className="num muted">{bytes(u?.bytes ?? 0)}</span>
                            </span>
                          </td>
                        )}
                        <td className="muted">
                          <div className="pa-lim">{b.file_size_limit ? `≤ ${bytes(b.file_size_limit)}` : "server's limit"}</div>
                          <div className="sub mono ellipsis">{b.allowed_mime_types?.join(", ") || "any type"}</div>
                        </td>
                        <td className="right muted num">{use ? (u?.last ? ago(u.last) : "never") : ago(b.created_at)}</td>
                        <td className="right" onClick={(e) => e.stopPropagation()}>
                          <Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy the bucket id ${b.id}`} onClick={() => { void navigator.clipboard?.writeText(b.id); toast.ok(`Copied ${b.id}`); }} />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              )}
            </table>
            {loaded && !list.length && (
              <Empty icon="folder" title="No buckets yet">
                Make one, then upload from your app with <code className="inline">supabase.storage.from(bucket).upload()</code>.
              </Empty>
            )}
            {loaded && list.length > 0 && !shown.length && <p className="pa-empty">No bucket matches.</p>}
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
          <S3Keys />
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
type View = "list" | "grid";

function BucketView({ bucket, usage, prefix, go, onGone, onChanged }: { bucket: Bucket; usage: Usage | null; prefix: string; go: (p: string) => void; onGone: () => void; onChanged: () => void }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [items, setItems] = useState<StorageItem[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [over, setOver] = useState(false);
  const [editing, setEditing] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const [find, setFind] = useState("");
  const [sort, setSort] = useState<{ by: Sort; desc: boolean }>({ by: "name", desc: false });
  const [view, setView] = useStored<View>("fb.storage.view", "list");
  const [sel, setSel] = useState<Set<string>>(new Set());
  const [open, setOpen] = useState<string | null>(null);
  const [ups, setUps] = useState<Upload[]>([]);
  const [thumbs, setThumbs] = useState<Map<string, string>>(new Map());
  const busy = ups.some((u) => u.state === "up");
  // pages of PAGE entries; "Load more" fetches the next until a page comes back short
  const [more, setMore] = useState(false);
  const [loaded, setLoaded] = useState(0);
  // every listing is keyed by bucket and folder: one that answers after another folder opened is dropped, so a slow
  // listing of the folder left behind never replaces the one open now
  const openKey = useRef("");
  openKey.current = `${bucket.id}\u0000${prefix}`;
  const req = useRef(latest(() => openKey.current));
  const page = async (offset: number) =>
    api<StorageItem[]>(`/storage/v1/object/list/${bucket.id}`, { method: "POST", body: { prefix, limit: PAGE, offset, sortBy: { column: "name", order: "asc" } } });
  // a reload keeps as many pages as were open; a new folder starts at one
  const load = async (want = Math.max(PAGE, loaded)) => {
    const t = req.current.begin(`${bucket.id}\u0000${prefix}`);
    setErr(null);
    try {
      let all: StorageItem[] = [];
      for (let off = 0; off < want; off += PAGE) {
        const r = await page(off);
        if (!req.current.current(t)) return;
        all = all.concat(r);
        if (r.length < PAGE) break;
      }
      if (!req.current.current(t)) return;
      setLoaded(all.length);
      setMore(all.length >= want && all.length % PAGE === 0 && all.length > 0);
      setItems(all.filter((x) => x.name !== ".emptyFolderPlaceholder"));
    } catch (e: any) {
      if (!req.current.current(t)) return;
      setErr(e.message);
      setItems([]);
    }
  };
  const loadMore = async () => {
    const t = req.current.begin(`${bucket.id}\u0000${prefix}`);
    try {
      const r = await page(loaded);
      if (!req.current.current(t)) return;
      setLoaded(loaded + r.length);
      setMore(r.length === PAGE);
      setItems((x) => [...(x ?? []), ...r.filter((y) => y.name !== ".emptyFolderPlaceholder")]);
    } catch (e: any) {
      if (!req.current.current(t)) return;
      setErr(e.message);
    }
  };
  useEffect(() => {
    setItems(null);
    setSel(new Set());
    void load(PAGE);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prefix]);
  const full = (name: string) => (prefix ? `${prefix.replace(/\/$/, "")}/${name}` : name);
  const upload = async (files: FileList | File[]) => {
    const list = Array.from(files).map((f, i) => ({ f, id: `${Date.now()}-${i}-${f.name}` }));
    setUps((u) => [...list.map(({ f, id }) => ({ id, name: full(f.name), loaded: 0, total: f.size, state: "up" as const })), ...u.filter((x) => x.state !== "done")]);
    const patch = (id: string, p: Partial<Upload>) => setUps((u) => u.map((x) => (x.id === id ? { ...x, ...p } : x)));
    let n = 0;
    for (const { f, id } of list) {
      try {
        await uploadWithProgress(bucket.id, full(f.name), f, (l, t) => patch(id, { loaded: l, total: t }));
        patch(id, { state: "done", loaded: f.size, total: f.size });
        n++;
      } catch (e: any) {
        patch(id, { state: "failed", error: e.message });
        toast.bad(`${f.name}: ${e.message}`);
      }
    }
    if (n) toast.ok(`Uploaded ${n} ${n === 1 ? "file" : "files"}`);
    void load();
    onChanged();
  };
  const download = async (path: string) => {
    try {
      const r = await call(`/storage/v1/object/authenticated/${bucket.id}/${enc(path)}`);
      const url = URL.createObjectURL(await r.blob());
      const a = document.createElement("a");
      a.href = url;
      a.download = path.split("/").pop() ?? path;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 5000);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const share = async (name: string) => {
    try {
      const url = await linkTo(bucket, full(name));
      await navigator.clipboard?.writeText(url);
      toast.ok(bucket.public ? "Copied the public URL" : "Copied a link that works for an hour");
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const removePaths = async (paths: string[]) => {
    const one = paths.length === 1;
    if (!(await confirm({ title: one ? `Delete ${paths[0].split("/").pop()}?` : `Delete ${paths.length} files?`, body: one ? "The file is gone for good." : "The files are gone for good.", ok: "Delete", danger: true }))) return false;
    try {
      for (let i = 0; i < paths.length; i += 1000) await api(`/storage/v1/object/${bucket.id}`, { method: "DELETE", body: { prefixes: paths.slice(i, i + 1000) } });
      toast.ok(one ? `Deleted ${paths[0].split("/").pop()}` : `Deleted ${paths.length} files`);
      setSel(new Set());
      void load();
      onChanged();
      return true;
    } catch (e: any) {
      toast.bad(e.message);
      return false;
    }
  };
  const remove = async (name: string, folder: boolean) => {
    if (folder) return toast.bad("Delete the files inside first.");
    await removePaths([full(name)]);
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
  const filesHere = (items ?? []).filter((x) => x.id !== null);
  const nFolders = (items ?? []).length - filesHere.length;
  const nFiles = filesHere.length;
  const here = filesHere.reduce((a, x) => a + (x.metadata?.size ?? 0), 0);
  const largest = filesHere.reduce<StorageItem | null>((a, x) => ((x.metadata?.size ?? 0) > (a?.metadata?.size ?? -1) ? x : a), null);
  const types = useMemo(() => {
    const m = new Map<string, number>();
    for (const x of filesHere) {
      const t = (x.metadata?.mimetype ?? "other").split("/")[0] || "other";
      m.set(t, (m.get(t) ?? 0) + 1);
    }
    return [...m.entries()].sort((a, b) => b[1] - a[1]);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [items]);
  const shownFiles = shown.filter((x) => x.id !== null);
  const selected = shownFiles.filter((x) => sel.has(x.name));
  const allOn = shownFiles.length > 0 && selected.length === shownFiles.length;
  const toggle = (name: string) => setSel((s) => {
    const n = new Set(s);
    if (n.has(name)) n.delete(name);
    else n.add(name);
    return n;
  });
  // thumbnails in the grid: public URLs, or signed ones for a private bucket, for the images in view
  useEffect(() => {
    if (view !== "grid" || !items) return;
    const imgs = items.filter((x) => x.id !== null && isImage(x)).map((x) => full(x.name));
    if (!imgs.length) return setThumbs(new Map());
    if (bucket.public) return setThumbs(new Map(imgs.map((p) => [p, publicUrl(bucket.id, p)])));
    let live = true;
    signMany(bucket.id, imgs, 600).then((m) => live && setThumbs(m)).catch(() => live && setThumbs(new Map()));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, items, bucket.id, bucket.public]);
  useKey("Backspace", () => {
    if (parts.length && !open && !editing && !document.querySelector("[role=dialog],[role=alertdialog]")) go(parts.slice(0, -1).join("/"));
  });
  const copyLinks = async () => {
    try {
      const paths = selected.map((x) => full(x.name));
      const urls = bucket.public ? paths.map((p) => publicUrl(bucket.id, p)) : [...(await signMany(bucket.id, paths, 3600)).values()];
      await navigator.clipboard?.writeText(urls.join("\n"));
      toast.ok(bucket.public ? `Copied ${urls.length} public URLs` : `Copied ${urls.length} links that work for an hour`);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const activate = (it: StorageItem) => (it.id === null ? go(full(it.name)) : setOpen(full(it.name)));
  const rowKey = (e: React.KeyboardEvent, it: StorageItem) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter") activate(it);
    else if (e.key === " " && it.id !== null) {
      e.preventDefault();
      toggle(it.name);
    }
  };
  const th = (by: Sort, label: string, right?: boolean) => (
    <th className={right ? "right" : undefined} aria-sort={sort.by === by ? (sort.desc ? "descending" : "ascending") : "none"}>
      <button type="button" className="pa-sort" onClick={() => setSort((s) => ({ by, desc: s.by === by ? !s.desc : by !== "name" }))}>
        {label}
        {sort.by === by && <Icon name={sort.desc ? "down" : "up"} size={12} />}
      </button>
    </th>
  );
  const rowMenu = (it: StorageItem) => (
    <Menu
      label={`Actions for ${it.name}`}
      trigger={<Btn kind="ghost" iconOnly small icon="more" aria-label={`Actions for ${it.name}`} />}
      items={[
        { label: "Open", icon: "eye", onSelect: () => setOpen(full(it.name)) },
        { label: "Download", icon: "download", onSelect: () => void download(full(it.name)) },
        { label: "Copy a link", icon: "copy", onSelect: () => void share(it.name) },
        { label: "Copy the path", icon: "copy", onSelect: () => { void navigator.clipboard?.writeText(full(it.name)); toast.ok("Copied the path"); } },
        "sep",
        { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(it.name, false) },
      ]}
    />
  );
  return (
    <>
      <ConsoleHead
        title={bucket.name}
        info={bucket.public ? "Public: anyone with a file's URL can read it." : "Private: reads need a session or a signed link."}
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
        <Link className="btn" href="/auth/policies/?t=storage.objects">Policies</Link>
        <Btn icon="settings" onClick={() => setEditing(true)}>Settings</Btn>
        <Btn kind="danger" onClick={dropBucket}>Delete</Btn>
      </ConsoleHead>
      {err && <Callout tone="bad" title="Couldn't list the files">{err}</Callout>}
      <Kpis label="This folder">
        <Kpi label="Files here" value={items ? <Num n={nFiles} /> : "—"} sub={items ? `${num(nFolders)} ${nFolders === 1 ? "folder" : "folders"}${more ? ", more to load" : ""}` : "…"} />
        <Kpi label="Size here" value={items ? bytes(here) : "—"} sub={nFiles ? `${bytes(here / nFiles)} a file on average` : "no files"} />
        <Kpi label="Largest here" value={largest ? bytes(largest.metadata?.size) : "—"} sub={largest ? <span className="mono">{largest.name}</span> : "no files"} />
        <Kpi label="Types here" value={items ? <Num n={types.length} /> : "—"} sub={types.length ? types.slice(0, 3).map(([t, n]) => `${num(n)} ${t}`).join(", ") : "no files"} />
        {usage && <Kpi label="Whole bucket" value={bytes(usage.bytes)} sub={`${num(usage.files)} files${usage.last ? `, last ${ago(usage.last)}` : ""}`} />}
      </Kpis>
      <div
        className={`card ov-card pa-drop${over ? " over" : ""}`}
        onDragOver={(e) => { e.preventDefault(); setOver(true); }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => { e.preventDefault(); setOver(false); if (e.dataTransfer.files.length) void upload(e.dataTransfer.files); }}
      >
        <div className="ov-card-h pa-fh">
          {parts.length > 0 && <Btn kind="ghost" iconOnly small icon="left" aria-label="Up a folder (Backspace)" onClick={() => go(parts.slice(0, -1).join("/"))} />}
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
          <span className="sr-seg" role="group" aria-label="View">
            <Btn kind="ghost" iconOnly small icon="logs" aria-label="List view" aria-pressed={view === "list"} className={view === "list" ? "on" : ""} onClick={() => setView("list")} />
            <Btn kind="ghost" iconOnly small icon="table" aria-label="Grid view" aria-pressed={view === "grid"} className={view === "grid" ? "on" : ""} onClick={() => setView("grid")} />
          </span>
          <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => { void load(); onChanged(); }} />
          <Btn icon="plus" onClick={newFolder}>Folder</Btn>
          <Btn kind="primary" icon="upload" disabled={busy} onClick={() => file.current?.click()}>{busy ? "Uploading…" : "Upload"}</Btn>
          <input ref={file} type="file" multiple hidden onChange={(e) => { if (e.target.files) void upload(e.target.files); e.target.value = ""; }} />
        </div>
        {selected.length > 0 && (
          <div className="sr-selbar" role="region" aria-label="Selection">
            <b className="num">{num(selected.length)} selected</b>
            <span className="muted num">{bytes(selected.reduce((a, x) => a + (x.metadata?.size ?? 0), 0))}</span>
            <span className="sp" />
            <Btn small icon="download" onClick={() => void (async () => { for (const x of selected) await download(full(x.name)); })()}>Download</Btn>
            <Btn small icon="copy" onClick={() => void copyLinks()}>Copy links</Btn>
            <Btn small kind="danger" icon="trash" onClick={() => void removePaths(selected.map((x) => full(x.name)))}>Delete</Btn>
            <Btn small kind="ghost" onClick={() => setSel(new Set())}>Clear</Btn>
          </div>
        )}
        <div className="scroll" tabIndex={0} role="region" aria-label="Files">
          {view === "list" ? (
            <table className="ov-table pa-table pa-files sr-files">
              <thead>
                <tr>
                  <th className="sr-cb"><Check checked={allOn} onChange={(v) => setSel(v ? new Set(shownFiles.map((x) => x.name)) : new Set())} label="Select every file shown" disabled={!shownFiles.length} /></th>
                  {th("name", "Name")}{th("size", "Size", true)}<th>Type</th>{th("updated", "Updated", true)}<th className="right"><span className="sr">Actions</span></th>
                </tr>
              </thead>
              {!items ? (
                <LoadingRows cols={6} rows={6} />
              ) : (
                <tbody className="rows">
                  {shown.map((it) => {
                    const folder = it.id === null;
                    const on = sel.has(it.name);
                    return (
                      <tr key={it.name} tabIndex={0} aria-selected={folder ? undefined : on} className={on ? "sel" : undefined} onClick={() => activate(it)} onKeyDown={(e) => rowKey(e, it)}>
                        <td className="sr-cb" onClick={(e) => e.stopPropagation()}>{!folder && <Check checked={on} onChange={() => toggle(it.name)} label={`Select ${it.name}`} />}</td>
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
                              {rowMenu(it)}
                            </span>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              )}
            </table>
          ) : !items ? (
            <div className="ov-skel" style={{ height: 220, margin: "var(--space-4)" }} />
          ) : (
            <ul className="sr-grid" aria-label="Files">
              {shown.map((it) => {
                const folder = it.id === null;
                const on = sel.has(it.name);
                return (
                  <li key={it.name} className={on ? "sel" : undefined}>
                    <button type="button" className="sr-tile" onClick={() => activate(it)} onKeyDown={(e) => { if (e.key === " " && !folder) { e.preventDefault(); toggle(it.name); } }} title={folder ? it.name : `${it.name} · ${bytes(it.metadata?.size)} · ${when(it.updated_at)}`}>
                      <Thumb it={it} url={thumbs.get(full(it.name))} />
                      <span className="ellipsis sr-tname">{it.name}</span>
                      <span className="muted num sr-tsub">{folder ? "folder" : bytes(it.metadata?.size)}</span>
                    </button>
                    {!folder && <span className="sr-tcb"><Check checked={on} onChange={() => toggle(it.name)} label={`Select ${it.name}`} /></span>}
                    {!folder && <span className="sr-tmenu">{rowMenu(it)}</span>}
                  </li>
                );
              })}
            </ul>
          )}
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
          <span className="hide-sm sr-keys"><kbd>Enter</kbd> open <kbd>Space</kbd> select <kbd>⌫</kbd> up · drop files to upload</span>
        </div>
      </div>
      <UploadTray ups={ups} onClear={() => setUps([])} />
      <FileSheet
        bucket={bucket}
        path={open}
        onClose={() => setOpen(null)}
        onDownload={(p) => void download(p)}
        onDelete={(p) => void removePaths([p]).then((ok) => ok && setOpen(null))}
        onMoved={(to) => {
          void load();
          onChanged();
          if (to) setOpen(null);
        }}
      />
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
          {limit && <small>{bytes(Number(limit))}</small>}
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

type S3Key = { id: string; access_key: string; description: string; created_at: string; created_by: string | null };

/** S3 access keys (admins): requests signed with one act with the service role, so they bypass policies. */
function S3Keys() {
  const { admin } = useCan();
  const keys = useApi<{ data: S3Key[] }>(admin ? "/storage/v1/s3-credentials" : null);
  const [making, setMaking] = useState(false);
  const [desc, setDesc] = useState("");
  const [made, setMade] = useState<(S3Key & { secret_key: string }) | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  if (!admin) return null;
  const endpoint = `${apiBase()}/storage/v1/s3`;
  const list = keys.data?.data ?? [];
  const copy = (text: string, what: string) => {
    void navigator.clipboard?.writeText(text);
    toast.ok(`Copied ${what}`);
  };
  const make = async () => {
    setErr(null);
    try {
      const k = await api<S3Key & { secret_key: string }>("/storage/v1/s3-credentials", { method: "POST", body: { description: desc.trim() } });
      setMade(k);
      setDesc("");
      void keys.reload();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  const revoke = async (k: S3Key) => {
    if (!(await confirm({ title: `Revoke ${k.access_key.slice(0, 8)}…?`, body: `Requests signed with “${k.description}” stop working now.`, ok: "Revoke", danger: true }))) return;
    try {
      await api(`/storage/v1/s3-credentials/${k.id}`, { method: "DELETE" });
      toast.ok("Key revoked");
      void keys.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const close = () => {
    setMaking(false);
    setMade(null);
    setErr(null);
  };
  return (
    <Card title="S3 access keys" count={keys.data ? num(list.length) : undefined} actions={<Btn small icon="plus" onClick={() => setMaking(true)}>New key</Btn>}>
      <Failed error={keys.error} what="S3 access keys" />
      <div className="sub mono ellipsis" title={endpoint}>{endpoint}</div>
      {keys.data && !list.length && <p className="pa-empty">No keys. A key signs S3 requests with the service role.</p>}
      {list.map((k) => (
        <div key={k.id} className="sr-bar" style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div className="t ellipsis">{k.description}</div>
            <div className="sub mono">{k.access_key.slice(0, 12)}… · {ago(k.created_at)}{k.created_by ? ` · ${k.created_by}` : ""}</div>
          </div>
          <Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the access key id" onClick={() => copy(k.access_key, "the access key id")} />
          <Btn kind="ghost" iconOnly small icon="trash" aria-label={`Revoke ${k.description}`} onClick={() => void revoke(k)} />
        </div>
      ))}
      <Sheet
        open={making}
        onClose={close}
        title={made ? "Key made" : "New S3 access key"}
        foot={
          made ? (
            <><span className="sp" /><Btn kind="primary" onClick={close}>Done</Btn></>
          ) : (
            <><span className="sp" /><Btn onClick={close}>Cancel</Btn><Btn kind="primary" disabled={!desc.trim()} onClick={make}>Make key</Btn></>
          )
        }
      >
        {err && <Callout tone="bad" title="Couldn't make the key">{err}</Callout>}
        {made ? (
          <div className="form">
            <Callout tone="warn" title="Copy the secret now">It is shown once. Requests signed with this key bypass row level security.</Callout>
            <label className="fl">
              <span>Endpoint</span>
              <input className="in mono" readOnly value={endpoint} onFocus={(e) => e.target.select()} />
            </label>
            <label className="fl">
              <span>Access key id</span>
              <input className="in mono" readOnly value={made.access_key} onFocus={(e) => e.target.select()} />
            </label>
            <label className="fl">
              <span>Secret access key</span>
              <input className="in mono" readOnly value={made.secret_key} onFocus={(e) => e.target.select()} />
            </label>
            <Btn icon="copy" onClick={() => copy(made.secret_key, "the secret")}>Copy the secret</Btn>
            <small>Use any region, and path-style requests (forcePathStyle: true).</small>
          </div>
        ) : (
          <form className="form" onSubmit={(e) => { e.preventDefault(); void make(); }}>
            <label className="fl">
              <span>What it&apos;s for</span>
              <input className="in" value={desc} maxLength={200} onChange={(e) => setDesc(e.target.value)} placeholder="nightly backups" required data-autofocus />
            </label>
            <button type="submit" hidden />
          </form>
        )}
      </Sheet>
    </Card>
  );
}
