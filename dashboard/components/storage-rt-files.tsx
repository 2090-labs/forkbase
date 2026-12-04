"use client";

import { useEffect, useState } from "react";
import { Btn, Callout, Empty, Icon, Select, Sheet, Tabs, useToast } from "@/components/ui";
import { KeyList } from "@/components/console";
import { api, apiBase, ApiError, Bucket, call, getKey, StorageItem } from "@/lib/api";
import { ago, bytes, highlightJson, when } from "@/lib/format";

/** Storage helpers shared by the storage page: paths, links, uploads with progress, and a file's preview sheet. */

export const enc = (p: string) => p.split("/").map(encodeURIComponent).join("/");

export const isImage = (it: StorageItem) => (it.metadata?.mimetype ?? "").startsWith("image/");
const TEXTY = /^(text\/|application\/(json|xml|javascript|x-ndjson|x-yaml|yaml|toml|csv|sql|x-sh))/;
const TEXT_EXT = /\.(txt|md|csv|tsv|json|ndjson|jsonl|ya?ml|toml|xml|html?|css|js|mjs|ts|tsx|sql|sh|log|env|ini)$/i;
export const isText = (it: StorageItem) => TEXTY.test(it.metadata?.mimetype ?? "") || TEXT_EXT.test(it.name);
/** The most bytes the preview reads as text. */
const TEXT_MAX = 512 * 1024;

export const ext = (name: string) => {
  const i = name.lastIndexOf(".");
  return i > 0 && i > name.length - 8 ? name.slice(i + 1).toLowerCase() : "";
};

/** The public URL of a file in a public bucket. */
export const publicUrl = (bucket: string, path: string) => `${apiBase()}/storage/v1/object/public/${bucket}/${enc(path)}`;

/** A signed URL as the server returns it (relative to /storage/v1), made absolute. */
export const absSigned = (u: string) => (u.startsWith("http") ? u : `${apiBase()}/storage/v1${u}`);

/** A link anyone can read the file at: the public URL, or a signed one that works for `seconds`. */
export async function linkTo(bucket: Bucket, path: string, seconds = 3600): Promise<string> {
  if (bucket.public) return publicUrl(bucket.id, path);
  const r = await api<{ signedURL: string }>(`/storage/v1/object/sign/${bucket.id}/${enc(path)}`, { method: "POST", body: { expiresIn: seconds } });
  return absSigned(r.signedURL);
}

/** Signed URLs for many files at once (`POST /object/sign/{bucket}` with paths): path to URL. */
export async function signMany(bucket: string, paths: string[], seconds: number): Promise<Map<string, string>> {
  const out = new Map<string, string>();
  for (let i = 0; i < paths.length; i += 1000) {
    const r = await api<{ path: string; signedURL: string | null; error: string | null }[]>(`/storage/v1/object/sign/${bucket}`, {
      method: "POST",
      body: { expiresIn: seconds, paths: paths.slice(i, i + 1000) },
    });
    for (const x of r ?? []) if (x.signedURL) out.set(x.path, absSigned(x.signedURL));
  }
  return out;
}

/** Uploads one file (upsert) with progress, as the dashboard's key. `fetch` can't report upload progress; XHR can. */
export function uploadWithProgress(bucket: string, path: string, f: File, onProgress: (loaded: number, total: number) => void): Promise<void> {
  return new Promise((resolve, reject) => {
    const x = new XMLHttpRequest();
    const key = getKey() ?? "";
    x.open("POST", `${apiBase()}/storage/v1/object/${bucket}/${enc(path)}`);
    x.setRequestHeader("apikey", key);
    x.setRequestHeader("authorization", `Bearer ${key}`);
    x.setRequestHeader("content-type", f.type || "application/octet-stream");
    x.setRequestHeader("x-upsert", "true");
    x.upload.onprogress = (e) => onProgress(e.loaded, e.lengthComputable ? e.total : f.size);
    x.onload = () => {
      if (x.status >= 200 && x.status < 300) return resolve();
      let msg = x.responseText || x.statusText;
      try {
        const b = JSON.parse(x.responseText);
        msg = b.message || b.msg || b.error || msg;
      } catch {}
      reject(new ApiError(x.status, String(msg), null));
    };
    x.onerror = () => reject(new ApiError(0, `Can't reach the server at ${apiBase()}. Is forkbase running?`, null));
    x.send(f);
  });
}

export type Upload = { id: string; name: string; loaded: number; total: number; state: "up" | "done" | "failed"; error?: string };

/** The uploads of this visit: one bar each, until cleared. */
export function UploadTray({ ups, onClear }: { ups: Upload[]; onClear: () => void }) {
  if (!ups.length) return null;
  const doing = ups.filter((u) => u.state === "up");
  const loaded = ups.reduce((a, u) => a + u.loaded, 0);
  const total = ups.reduce((a, u) => a + u.total, 0);
  return (
    <section className="card sr-tray" aria-label="Uploads" aria-live="polite">
      <div className="sr-tray-h">
        <b>{doing.length ? `Uploading ${doing.length} of ${ups.length}` : `${ups.filter((u) => u.state === "done").length} of ${ups.length} uploaded`}</b>
        <span className="muted num">{bytes(loaded)} / {bytes(total)}</span>
        <span className="sp" />
        {!doing.length && <Btn small kind="ghost" onClick={onClear}>Clear</Btn>}
      </div>
      <ul>
        {ups.slice(0, 50).map((u) => (
          <li key={u.id} className={u.state}>
            <span className="ellipsis mono">{u.name}</span>
            <span className="sr-prog" aria-hidden="true"><i style={{ width: `${u.total ? (u.loaded / u.total) * 100 : u.state === "done" ? 100 : 0}%` }} /></span>
            <span className="num muted">{u.state === "failed" ? <span className="sr-bad" title={u.error}>failed</span> : u.state === "done" ? bytes(u.total) : `${u.total ? Math.round((u.loaded / u.total) * 100) : 0}%`}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}

type Info = StorageItem & {
  owner?: string;
  version?: string;
  user_metadata?: unknown;
  metadata: (StorageItem["metadata"] & { eTag?: string; cacheControl?: string; lastModified?: string }) | null;
};

const EXPIRES = [
  { value: "60", label: "1 minute" },
  { value: "3600", label: "1 hour" },
  { value: "86400", label: "1 day" },
  { value: "604800", label: "7 days" },
];

/** A file: its preview (images, text, JSON), facts, links, and move, copy, download, delete. */
export function FileSheet({
  bucket,
  path,
  onClose,
  onDownload,
  onDelete,
  onMoved,
}: {
  bucket: Bucket;
  path: string | null;
  onClose: () => void;
  onDownload: (path: string) => void;
  onDelete: (path: string) => void;
  onMoved: (to: string | null) => void;
}) {
  const toast = useToast();
  const [info, setInfo] = useState<Info | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [img, setImg] = useState<string | null>(null);
  const [text, setText] = useState<string | null>(null);
  const [cut, setCut] = useState(false);
  const [tab, setTab] = useState<"preview" | "details">("preview");
  const [exp, setExp] = useState("3600");
  const [to, setTo] = useState("");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    setInfo(null);
    setErr(null);
    setImg(null);
    setText(null);
    setCut(false);
    setTab("preview");
    if (!path) return;
    setTo(path);
    let live = true;
    let url: string | null = null;
    (async () => {
      try {
        const i = await api<Info>(`/storage/v1/object/info/authenticated/${bucket.id}/${enc(path)}`);
        if (!live) return;
        setInfo(i);
        const size = i.metadata?.size ?? 0;
        if (isImage(i)) {
          const r = await call(`/storage/v1/object/authenticated/${bucket.id}/${enc(path)}`);
          url = URL.createObjectURL(await r.blob());
          if (live) setImg(url);
        } else if (isText({ ...i, name: path }) && size <= 8 * TEXT_MAX) {
          const r = await call(`/storage/v1/object/authenticated/${bucket.id}/${enc(path)}`, size > TEXT_MAX ? { headers: { range: `bytes=0-${TEXT_MAX - 1}` } } : {});
          const blob = await r.blob();
          let t = await blob.slice(0, TEXT_MAX).text();
          const big = size > TEXT_MAX;
          if (!big && /json$/i.test(i.metadata?.mimetype ?? path)) {
            try {
              t = JSON.stringify(JSON.parse(t), null, 2);
            } catch {}
          }
          if (live) {
            setText(t);
            setCut(big);
          }
        }
      } catch (e: any) {
        if (live) setErr(e.message);
      }
    })();
    return () => {
      live = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [bucket.id, path]);
  const copyLink = async () => {
    if (!path) return;
    try {
      const u = await linkTo(bucket, path, Number(exp));
      await navigator.clipboard?.writeText(u);
      toast.ok(bucket.public ? "Copied the public URL" : `Copied a link that works for ${EXPIRES.find((e) => e.value === exp)?.label}`);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const moveOrCopy = async (kind: "move" | "copy") => {
    if (!path) return;
    const dest = to.trim().replace(/^\/+/, "");
    if (!dest || dest === path) return;
    setBusy(true);
    try {
      await api(`/storage/v1/object/${kind}`, { method: "POST", body: { bucketId: bucket.id, sourceKey: path, destinationKey: dest } });
      toast.ok(kind === "move" ? `Moved to ${dest}` : `Copied to ${dest}`);
      onMoved(kind === "move" ? dest : null);
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  const name = path?.split("/").pop() ?? "";
  const json = !!text && /json$/i.test(info?.metadata?.mimetype ?? path ?? "");
  return (
    <Sheet
      open={!!path}
      onClose={onClose}
      wide
      title={name}
      head={<Tabs small label="File" value={tab} onChange={setTab} tabs={[{ id: "preview", label: "Preview" }, { id: "details", label: "Details" }]} />}
      foot={
        path && (
          <>
            <Btn kind="danger" icon="trash" onClick={() => onDelete(path)}>Delete</Btn>
            <span className="sp" />
            {!bucket.public && <Select label="Link works for" value={exp} onChange={setExp} options={EXPIRES} width={130} />}
            <Btn icon="copy" onClick={() => void copyLink()}>{bucket.public ? "Copy public URL" : "Copy signed link"}</Btn>
            <Btn kind="primary" icon="download" onClick={() => onDownload(path)}>Download</Btn>
          </>
        )
      }
    >
      {err && <Callout tone="bad" title="Couldn't read the file">{err}</Callout>}
      {tab === "preview" ? (
        <div className="sr-preview">
          {!info && !err ? (
            <div className="ov-skel" style={{ height: 240 }} />
          ) : img ? (
            <div className="sr-img"><img src={img} alt={name} /></div>
          ) : text !== null ? (
            <>
              {json ? <pre className="code sr-pre sr-text" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlightJson(text) }} /> : <pre className="code sr-pre sr-text" tabIndex={0}>{text}</pre>}
              {cut && <span className="muted sr-small">The first {bytes(TEXT_MAX)} of {bytes(info?.metadata?.size)}.</span>}
            </>
          ) : info ? (
            <Empty icon="file" title="No preview for this type"><span className="mono">{info.metadata?.mimetype ?? "unknown type"}</span> · {bytes(info.metadata?.size)}</Empty>
          ) : null}
        </div>
      ) : (
        info && (
          <KeyList
            rows={[
              { k: "Path", v: path, action: <Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the path" onClick={() => { void navigator.clipboard?.writeText(path ?? ""); toast.ok("Copied the path"); }} /> },
              { k: "Bucket", v: bucket.id },
              { k: "Size", v: `${bytes(info.metadata?.size)} (${(info.metadata?.size ?? 0).toLocaleString("en-US")} bytes)`, plain: true },
              { k: "Type", v: info.metadata?.mimetype ?? "—" },
              { k: "ETag", v: info.metadata?.eTag ?? "—" },
              { k: "Cache-Control", v: info.metadata?.cacheControl ?? "—" },
              { k: "Created", v: `${when(info.created_at)} · ${ago(info.created_at)}`, plain: true },
              { k: "Updated", v: `${when(info.updated_at)} · ${ago(info.updated_at)}`, plain: true },
              { k: "Owner", v: info.owner || <span className="muted">none (service key)</span>, plain: !info.owner },
              { k: "Id", v: info.id ?? "—" },
              ...(info.user_metadata ? [{ k: "Metadata", v: JSON.stringify(info.user_metadata) }] : []),
            ]}
          />
        )
      )}
      {path && (
        <form className="sr-move" onSubmit={(e) => { e.preventDefault(); void moveOrCopy("move"); }}>
          <label className="fl">
            <span>Path in {bucket.name}</span>
            <input className="in mono" value={to} onChange={(e) => setTo(e.target.value)} aria-label="New path" />
          </label>
          <div className="sr-row">
            <Btn type="submit" icon="edit" disabled={busy || !to.trim() || to.trim() === path}>Move or rename</Btn>
            <Btn icon="copy" disabled={busy || !to.trim() || to.trim() === path} onClick={() => void moveOrCopy("copy")}>Copy to it</Btn>
          </div>
        </form>
      )}
    </Sheet>
  );
}

/** A file's icon tile in the grid: its image when there is one, else its extension. */
export function Thumb({ it, url }: { it: StorageItem; url?: string }) {
  const [bad, setBad] = useState(false);
  if (it.id === null) return <span className="sr-thumb dir"><Icon name="folder" size={28} /></span>;
  if (url && !bad) return <span className="sr-thumb"><img src={url} alt="" loading="lazy" onError={() => setBad(true)} /></span>;
  return (
    <span className="sr-thumb">
      <Icon name="file" size={26} />
      {ext(it.name) && <b className="mono">{ext(it.name)}</b>}
    </span>
  );
}
