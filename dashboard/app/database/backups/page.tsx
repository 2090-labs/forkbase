"use client";

import "../../data.css";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, LoadingRows, Num, Pill, Sheet, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health, KeyList, Kpi, Kpis } from "@/components/console";
import { api, apiBase, call } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, bytes, num, when } from "@/lib/format";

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
  const d = b.data;
  const latest = d?.mode === "chronos" ? Math.max(0, ...d.backups.map((x) => x.at ?? 0)) : 0;
  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title="Backups"
        facts={
          <>
            <Health ok={project.database.ok} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
            {d?.mode === "chronos" && (
              <>
                <Fact label="Checkpoints">{num(d.checkpoints.length)}</Fact>
                <Fact label="Backups">{num(d.backups.length)}</Fact>
                <Fact label="Last backup" tone={d.backups.length ? undefined : "warn"}>{latest ? ago(latest) : "never"}</Fact>
              </>
            )}
            {d?.mode === "postgres" && <Health ok={d.pg_dump ? true : false} label="pg_dump" detail={d.pg_dump ? d.pg_dump.version ?? d.pg_dump.path : "not installed"} />}
          </>
        }
      />
      <Failed error={b.error} what="backups" />
      {!d ? (
        !b.error && <div className="card"><table><LoadingRows cols={3} /></table></div>
      ) : d.mode === "chronos" ? (
        <ChronosBackups d={d} reload={() => void b.reload()} />
      ) : (
        <PostgresBackups d={d} />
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
  const backups = [...d.backups].sort((a, b) => (b.at ?? 0) - (a.at ?? 0));
  const total = d.backups.reduce((a, x) => a + x.bytes, 0);
  const files = d.backups.reduce((a, x) => a + x.files, 0);
  const biggest = Math.max(1, ...d.backups.map((x) => x.bytes));
  const newest = backups[0];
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
      <Kpis label="Backups">
        <Kpi label="Checkpoints" value={<Num n={checkpoints.length} />} sub={checkpoints[0] ? `latest ${checkpoints[0].name}, ${ago(checkpoints[0].at)}` : "none made"} />
        <Kpi label="Backups" value={<Num n={backups.length} />} sub={newest ? `latest ${newest.at ? ago(newest.at) : newest.name}` : "none in the data folder"} tone={backups.length ? undefined : "warn"} />
        <Kpi label="Backup size" value={bytes(total)} sub={`${num(files)} files in all`} />
        <Kpi label="Newest backup" value={newest ? bytes(newest.bytes) : "—"} sub={newest ? `${num(newest.files)} files` : "back up to see one"} />
      </Kpis>
      <div className="ov-grid">
        <Card
          title="Checkpoints"
          count={num(checkpoints.length)}
          flush
        >
          {admin && (
            <form className="dt-mark" onSubmit={(e) => { e.preventDefault(); void checkpoint(); }}>
              <input className="in mono" value={mark} onChange={(e) => setMark(e.target.value)} placeholder="before-migration" aria-label="Checkpoint name" />
              <Btn type="submit" icon="plus" disabled={!mark.trim()}>Make a checkpoint</Btn>
            </form>
          )}
          {checkpoints.length ? (
            <ol className="dt-tl" aria-label="Checkpoints, newest first">
              {checkpoints.map((c) => (
                <li key={c.name}>
                  <i className="dt-dot" aria-hidden="true" />
                  <span className="ellipsis">
                    <span className="n">{c.name}</span>
                    <span className="w"> · {when(c.at)}</span>
                  </span>
                  <span className="muted num" title={when(c.at)}>{ago(c.at)}</span>
                  <span>{admin && <Btn small onClick={() => setRestore({ checkpoint: c.name })}>Restore main to it</Btn>}</span>
                </li>
              ))}
            </ol>
          ) : (
            <Empty icon="clock" title="No checkpoints yet">Make one before a migration or a big import, to come back to it by name.</Empty>
          )}
        </Card>
        <div className="dt-side">
          <Card title="Point in time">
            <p className="muted">main keeps its history, so it can go back to any moment the engine still keeps, or to a checkpoint. Restoring writes the old rows back as a new change: what it replaced stays in history, and you can restore forward again.</p>
            {admin && <div><Btn icon="undo" onClick={() => setRestore({ at: "" })}>Restore to a time</Btn></div>}
          </Card>
          <Card title="Start from a backup" actions={<Copy text={d.restore_from_backup.split("; ").join("\n")} label="the commands" show="Copy" />}>
            <pre className="code" tabIndex={0}>{d.restore_from_backup.split("; ").join("\n")}</pre>
          </Card>
        </div>
      </div>
      <Card
        title="Backups"
        count={num(backups.length)}
        flush
        actions={admin && <Btn kind="primary" small icon="archive" disabled={busy} onClick={() => void backupNow()}>{busy ? "Backing up…" : "Back up now"}</Btn>}
      >
        <div className="scroll" tabIndex={0} role="region" aria-label="Backups">
          <table className="dt-table ov-table">
            <thead><tr><th>Backup</th><th>Made</th><th className="right">Files</th><th className="right">Size</th></tr></thead>
            <tbody>
              {backups.map((x) => (
                <tr key={x.name}>
                  <td>
                    <div className="t mono">{x.name}</div>
                    <div className="sub mono">{d.folder}</div>
                  </td>
                  <td className="muted num" title={x.at ? when(x.at) : undefined}>{x.at ? ago(x.at) : "—"}</td>
                  <td className="right num">{num(x.files)}</td>
                  <td className="right">
                    <span className="dt-bar">
                      <span className="q-bar" aria-hidden="true"><i style={{ width: `${(x.bytes / biggest) * 100}%`, minWidth: x.bytes ? 3 : 0, background: "var(--violet)" }} /></span>
                      <span className="num">{bytes(x.bytes)}</span>
                    </span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {!backups.length && <Empty icon="archive" title="No backups in the data folder" />}
        </div>
        <div className="dt-foot">
          <span>A full copy of the database folder, made while it serves, into <code className="inline">{d.folder}</code>. Copy that folder off the server too.</span>
        </div>
      </Card>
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
  const restoreCmd = 'pg_restore --clean --if-exists --no-owner -d "$DATABASE_URL" forkbase.dump';
  const curl = `curl -o forkbase.dump ${apiBase()}/platform/v1/backups/dump \\\n  -H "apikey: $FORKBASE_SERVICE_ROLE_KEY"`;
  return (
    <div className="ov-grid">
      <Card title="Dump" actions={<Btn kind="primary" small icon="download" disabled={!admin || !d.pg_dump || busy} onClick={() => void download()}>{busy ? "Dumping…" : "Download a dump"}</Btn>}>
        <KeyList
          rows={[
            { k: "Database", v: d.server_version },
            { k: "pg_dump", v: d.pg_dump ? d.pg_dump.version ?? d.pg_dump.path : <Pill tone="bad-p">not installed</Pill>, plain: !d.pg_dump },
            { k: "Format", v: <span>custom (<code className="inline">pg_restore</code> reads it)</span>, plain: true },
          ]}
        />
        {!d.pg_dump && <Callout tone="warn" title="pg_dump isn't on this server">Install the Postgres client tools (the same major version as the database or newer), or set <code className="inline">FORKBASE_PG_DUMP</code> to its path.</Callout>}
        {!admin && <span className="muted">Admins only.</span>}
        <p className="muted">Postgres mode: your Postgres holds everything. For point-in-time recovery, use your Postgres host&apos;s backups (WAL archiving, your provider&apos;s PITR). Copy the data folder too: it holds the signing secret.</p>
      </Card>
      <div className="dt-side">
        <Card title="From a script" actions={<Copy text={curl} label="the curl command" show="Copy curl" />}>
          <pre className="code" tabIndex={0}>{curl}</pre>
        </Card>
        <Card title="Restore it" actions={<Copy text={restoreCmd} label="the restore command" show="Copy" />}>
          <pre className="code" tabIndex={0}>{restoreCmd}</pre>
        </Card>
      </div>
    </div>
  );
}
