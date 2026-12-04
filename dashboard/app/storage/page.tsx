"use client";

import { useEffect, useRef, useState } from "react";
import { Frame, MenuSec } from "@/components/shell";
import { Btn, Callout, Cli, Empty, Failed, Icon, LoadingRows, PageHead, Pill, Sheet, useConfirm, useToast, Toggle, Menu } from "@/components/ui";
import { api, apiBase, Bucket, call, StorageItem } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, bytes } from "@/lib/format";

const PAGE = 1000;
const enc = (p: string) => p.split("/").map(encodeURIComponent).join("/");

export default function Storage() {
  const buckets = useApi<Bucket[]>("/storage/v1/bucket");
  const [q, setQ] = useQuery();
  const [making, setMaking] = useState(false);
  const list = buckets.data ?? [];
  const cur = list.find((b) => b.id === q.get("b"));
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
        <BucketView key={cur.id} bucket={cur} prefix={q.get("p") || ""} go={(p) => setQ({ p: p || null })} onGone={() => { setQ({ b: null, p: null }); void buckets.reload(); }} onChanged={() => void buckets.reload()} />
      ) : (
        <>
          <PageHead title="Storage" sub="Files in buckets, served at /storage/v1. Row level security on storage.objects decides who reads and writes them.">
            <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New bucket</Btn>
          </PageHead>
          <Failed error={buckets.error} what="buckets" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Buckets">
              <table>
                <thead><tr><th>Bucket</th><th>Access</th><th>Size limit</th><th>Types</th><th className="right">Created</th></tr></thead>
                {buckets.loading && !buckets.data ? (
                  <LoadingRows cols={5} />
                ) : (
                  <tbody className="rows">
                    {list.map((b) => (
                      <tr key={b.id} tabIndex={0} onClick={() => setQ({ b: b.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ b: b.id })}>
                        <td><div className="t mono">{b.name}</div></td>
                        <td>{b.public ? <Pill tone="warn-p">public</Pill> : <Pill>private</Pill>}</td>
                        <td className="muted">{b.file_size_limit ? bytes(b.file_size_limit) : "server's"}</td>
                        <td className="muted mono">{b.allowed_mime_types?.join(", ") || "any"}</td>
                        <td className="right muted num">{ago(b.created_at)}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {buckets.data && !list.length && (
                <Empty icon="folder" title="No buckets yet">
                  A bucket holds files: avatars, uploads, exports. Make one, then upload from your app with <code className="inline">supabase.storage.from(bucket).upload()</code>.
                </Empty>
              )}
            </div>
          </div>
        </>
      )}
      <NewBucket open={making} onClose={() => setMaking(false)} onDone={(id) => { setMaking(false); void buckets.reload(); setQ({ b: id }); }} />
    </Frame>
  );
}

function BucketView({ bucket, prefix, go, onGone, onChanged }: { bucket: Bucket; prefix: string; go: (p: string) => void; onGone: () => void; onChanged: () => void }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [items, setItems] = useState<StorageItem[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [over, setOver] = useState(false);
  const [editing, setEditing] = useState(false);
  const file = useRef<HTMLInputElement>(null);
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
  return (
    <>
      <PageHead title={bucket.name} sub={bucket.public ? "Public: anyone with a file's URL can read it." : "Private: reads need a session or a signed link."}>
        <Btn icon="settings" onClick={() => setEditing(true)}>Settings</Btn>
        <Btn kind="danger" onClick={dropBucket}>Delete</Btn>
      </PageHead>
      <div className="toolbar">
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
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void load()} />
        <Btn icon="plus" onClick={newFolder}>Folder</Btn>
        <Btn kind="primary" icon="upload" disabled={busy} onClick={() => file.current?.click()}>{busy ? "Uploading…" : "Upload"}</Btn>
        <input ref={file} type="file" multiple hidden onChange={(e) => e.target.files && void upload(e.target.files)} />
      </div>
      {err && <Callout tone="bad" title="Couldn't list the files">{err}</Callout>}
      <div
        className="card"
        onDragOver={(e) => { e.preventDefault(); setOver(true); }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => { e.preventDefault(); setOver(false); if (e.dataTransfer.files.length) void upload(e.dataTransfer.files); }}
        style={over ? { borderColor: "var(--brand)" } : undefined}
      >
        <div className="scroll" tabIndex={0} role="region" aria-label="Files">
          <table>
            <thead><tr><th>Name</th><th>Size</th><th>Type</th><th>Updated</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
            {!items ? (
              <LoadingRows cols={5} />
            ) : (
              <tbody className="rows">
                {items.map((it) => {
                  const folder = it.id === null;
                  return (
                    <tr key={it.name} tabIndex={0} onClick={() => (folder ? go(full(it.name)) : void download(it.name))} onKeyDown={(e) => e.key === "Enter" && (folder ? go(full(it.name)) : void download(it.name))}>
                      <td>
                        <span className="gap2" style={{ flexWrap: "nowrap" }}>
                          <Icon name={folder ? "folder" : "file"} size={14} style={{ color: "var(--fg-lighter)" }} />
                          <span className="t">{it.name}</span>
                        </span>
                      </td>
                      <td className="muted num">{folder ? "—" : bytes(it.metadata?.size)}</td>
                      <td className="muted mono">{folder ? "folder" : it.metadata?.mimetype ?? "—"}</td>
                      <td className="muted num">{folder ? "—" : ago(it.updated_at)}</td>
                      <td className="right">
                        {!folder && (
                          <span className="row-actions" onClick={(e) => e.stopPropagation()}>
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
        </div>
        <div className="tfoot">
          <span>{items ? `${items.length}${more ? "+" : ""} ${items.length === 1 ? "item" : "items"}` : "…"}</span>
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
