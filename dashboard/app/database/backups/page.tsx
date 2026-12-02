"use client";

import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, Kv, LoadingRows, PageHead, Pill, Sheet, useToast } from "@/components/ui";
import { api, apiBase, call } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, bytes, when } from "@/lib/format";

type Chronos = {
  mode: "chronos";
  checkpoints: { name: string; at: number }[];
  backups: { name: string; at: number | null; files: number; bytes: number }[];
  folder: string;
  restore_from_backup: string;
};
type Postgres = { mode: "postgres"; pg_dump: { path: string; version: string | null } | null; server_version: string };

export default function Backups() {
  const { project } = useProject();
  const b = useApi<Chronos | Postgres>("/platform/v1/backups");
  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <PageHead
        title="Backups"
        sub={
          project.mode === "chronos"
            ? "Checkpoints mark main as it is, to restore later; a backup copies the engine's folder while it runs. Restoring to a time needs neither."
            : "Postgres mode: your Postgres holds everything. Download a dump here, and keep backing it up the way you do now."
        }
      />
      <Failed error={b.error} what="backups" />
      {!b.data ? (
        <div className="card"><table><LoadingRows cols={3} /></table></div>
      ) : b.data.mode === "chronos" ? (
        <ChronosBackups d={b.data} reload={() => void b.reload()} />
      ) : (
        <PostgresBackups d={b.data} />
      )}
    </Frame>
  );
}

function ChronosBackups({ d, reload }: { d: Chronos; reload: () => void }) {
  const { admin } = useCan();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [mark, setMark] = useState("");
  const [restore, setRestore] = useState<{ checkpoint?: string; at?: string } | null>(null);
  const checkpoints = [...d.checkpoints].sort((a, b) => b.at - a.at);
  const backupNow = async () => {
    setBusy(true);
    try {
      const r = await api<{ name: string; bytes: number }>("/platform/v1/backups", { method: "POST" });
      toast.ok(`Backed up to ${r.name} (${bytes(r.bytes)})`);
      reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  const checkpoint = async () => {
    try {
      await api("/platform/v1/backups/checkpoints", { method: "POST", body: { name: mark.trim() } });
      toast.ok(`Checkpoint ${mark.trim()} made`);
      setMark("");
      reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <>
      {!admin && <Callout tone="info" title="Admins make and restore backups">You can see them here.</Callout>}
      <section className="stack">
        <div className="sec-head">
          <h2 className="sec">Point in time</h2>
          <span className="sp" />
          {admin && <Btn icon="undo" onClick={() => setRestore({ at: "" })}>Restore to a time</Btn>}
        </div>
        <p className="muted">main keeps its history, so it can go back to any moment the engine still keeps, or to a checkpoint. Restoring writes the old rows back as a new change: what it replaced stays in history, and you can restore forward again.</p>
        <div className="card">
          {admin && (
            <form className="toolbar" style={{ padding: "10px 12px", borderBottom: "1px solid var(--border-muted)" }} onSubmit={(e) => { e.preventDefault(); void checkpoint(); }}>
              <input className="in mono" value={mark} onChange={(e) => setMark(e.target.value)} placeholder="before-migration" aria-label="Checkpoint name" style={{ maxWidth: 280 }} />
              <Btn type="submit" icon="plus" disabled={!mark.trim()}>Make a checkpoint</Btn>
            </form>
          )}
          <div className="scroll" tabIndex={0} role="region" aria-label="Checkpoints">
            <table>
              <thead><tr><th>Checkpoint</th><th>Made</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
              <tbody>
                {checkpoints.map((c) => (
                  <tr key={c.name}>
                    <td className="t mono">{c.name}</td>
                    <td className="muted num" title={when(c.at)}>{ago(c.at)}</td>
                    <td className="right">{admin && <Btn small onClick={() => setRestore({ checkpoint: c.name })}>Restore main to it</Btn>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!checkpoints.length && <Empty icon="clock" title="No checkpoints yet">Make one before a migration or a big import, to come back to it by name.</Empty>}
          </div>
        </div>
      </section>
      <section className="stack">
        <div className="sec-head">
          <h2 className="sec">Backups</h2>
          <span className="sp" />
          {admin && <Btn kind="primary" icon="archive" disabled={busy} onClick={() => void backupNow()}>{busy ? "Backing up…" : "Back up now"}</Btn>}
        </div>
        <p className="muted">A full copy of the database folder, made while it serves, into <code className="inline">{d.folder}</code>. Copy that folder off the server too.</p>
        <div className="card">
          <div className="scroll" tabIndex={0} role="region" aria-label="Backups">
            <table>
              <thead><tr><th>Backup</th><th>Made</th><th className="right">Files</th><th className="right">Size</th></tr></thead>
              <tbody>
                {d.backups.map((x) => (
                  <tr key={x.name}>
                    <td className="t mono">{x.name}</td>
                    <td className="muted num" title={x.at ? when(x.at) : undefined}>{x.at ? ago(x.at) : "—"}</td>
                    <td className="right num">{x.files.toLocaleString("en-US")}</td>
                    <td className="right num">{bytes(x.bytes)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!d.backups.length && <Empty icon="archive" title="No backups in the data folder" />}
          </div>
        </div>
        <span className="label">Start from a backup</span>
        <pre className="code" tabIndex={0}>{d.restore_from_backup.split("; ").join("\n")}</pre>
      </section>
      <RestoreSheet target={restore} onClose={() => setRestore(null)} onDone={reload} />
    </>
  );
}

function RestoreSheet({ target, onClose, onDone }: { target: { checkpoint?: string; at?: string } | null; onClose: () => void; onDone: () => void }) {
  const toast = useToast();
  const [at, setAt] = useState("");
  const [typed, setTyped] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const byTime = target?.checkpoint === undefined;
  const go = async () => {
    setBusy(true);
    setErr(null);
    try {
      const body = byTime ? { at: at.trim(), confirm: true } : { checkpoint: target!.checkpoint, confirm: true };
      const r = await api<{ restored: number }>("/platform/v1/backups/restore", { method: "POST", body });
      toast.ok(`main restored: ${r.restored.toLocaleString("en-US")} rows written back`);
      setAt("");
      setTyped("");
      onDone();
      onClose();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={!!target}
      onClose={onClose}
      title={byTime ? "Restore main to a time" : `Restore main to ${target?.checkpoint}`}
      foot={
        <>
          <Cli cmd="POST /platform/v1/backups/restore" />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="danger" disabled={busy || typed !== "restore main" || (byTime && !at.trim())} onClick={() => void go()}>{busy ? "Restoring…" : "Restore main"}</Btn>
        </>
      }
    >
      <Callout tone="bad" title="Everything on main goes back">
        Your tables and Forkbase&apos;s own (users, sessions, agents&apos; runs, jobs, members) return to how they were. The rows written since stay in history, so you can restore forward to a time after this.
      </Callout>
      {err && <Callout tone="bad" title="Couldn't restore">{err}</Callout>}
      {byTime && (
        <label className="fl">
          <span>When</span>
          <input className="in mono" value={at} onChange={(e) => setAt(e.target.value)} placeholder="10 minutes ago, or 2026-12-02 09:00:00" data-autofocus />
          <small>A time (UTC) or a time ago. The engine keeps history as far back as its settings allow.</small>
        </label>
      )}
      <label className="fl">
        <span>Type <b className="mono">restore main</b> to confirm</span>
        <input className="in mono" value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" />
      </label>
    </Sheet>
  );
}

function PostgresBackups({ d }: { d: Postgres }) {
  const { admin } = useCan();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const download = async () => {
    setBusy(true);
    try {
      const res = await call("/platform/v1/backups/dump");
      const name = res.headers.get("content-disposition")?.match(/filename="([^"]+)"/)?.[1] ?? "forkbase.dump";
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = name;
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      toast.ok(`Downloaded ${name} (${bytes(blob.size)})`);
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  const curl = `curl -o forkbase.dump ${apiBase()}/platform/v1/backups/dump \\\n  -H "apikey: $FORKBASE_SERVICE_ROLE_KEY"`;
  return (
    <>
      <Kv
        rows={[
          ["Database", <span key="v" className="mono">{d.server_version}</span>],
          ["pg_dump", d.pg_dump ? <span key="p" className="mono">{d.pg_dump.version ?? d.pg_dump.path}</span> : <Pill key="p" tone="bad-p">not installed</Pill>],
          ["Format", <span key="f">custom (<code className="inline">pg_restore</code> reads it)</span>],
        ]}
      />
      {!d.pg_dump && <Callout tone="warn" title="pg_dump isn't on this server">Install the Postgres client tools (the same major version as the database or newer), or set <code className="inline">FORKBASE_PG_DUMP</code> to its path.</Callout>}
      <div className="gap2">
        <Btn kind="primary" icon="download" disabled={!admin || !d.pg_dump || busy} onClick={() => void download()}>{busy ? "Dumping…" : "Download a dump"}</Btn>
        {!admin && <span className="muted">Admins only.</span>}
      </div>
      <div className="stack">
        <span className="label">From a script</span>
        <pre className="code" tabIndex={0}>{curl}</pre>
        <span className="label">Restore it</span>
        <pre className="code" tabIndex={0}>{"pg_restore --clean --if-exists --no-owner -d \"$DATABASE_URL\" forkbase.dump"}</pre>
        <p className="muted">For point-in-time recovery, use your Postgres host&apos;s backups (WAL archiving, your provider&apos;s PITR). Copy the data folder too: it holds the signing secret.</p>
        <Copy text={curl} label="the curl command" show="Copy curl" />
      </div>
    </>
  );
}
