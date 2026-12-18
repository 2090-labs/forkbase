"use client";

import "../../data.css";
import "../../storage-rt.css";
import { useMemo, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { DatabaseMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, Icon, LoadingRows, Menu, Num, Pill, SearchField, Sheet, Tip, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health, KeyList, Kpi, Kpis, Spark } from "@/components/console";
import { api, apiBase, call, onCloud } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, bytes, num, when } from "@/lib/format";

type Item = { name: string; kind: "manual" | "scheduled" | "pre-restore"; at: number | null; files: number | null; bytes: number; location: "local" | "s3" };
type Schedule = {
  schedule: string | null;
  retain: number;
  destination: "local" | "s3";
  bucket?: string | null;
  prefix?: string | null;
  next_at?: number | null;
  last_scheduled?: { ok: boolean; name?: string; error?: string; at: number; ms: number } | null;
};
type Tool = { path: string; version: string } | { error: string };
type Chronos = {
  mode: "chronos";
  checkpoints: { name: string; at: number }[];
  backups: Item[];
  folder: string;
  schedule: Schedule;
  restore_from_backup: string;
};
type Postgres = { mode: "postgres"; backups: Item[]; folder: string; schedule: Schedule; pg_dump: Tool; pg_restore: Tool; server_version: string };

const found = (t: Tool): t is { path: string; version: string } => "path" in t;

/** Saves a backup's bytes from `/backups/<name>/download` as a file. */
async function saveBackup(name: string) {
  const res = await call(`/platform/v1/backups/${encodeURIComponent(name)}/download`);
  const file = res.headers.get("content-disposition")?.match(/filename="([^"]+)"/)?.[1] ?? `forkbase-${name}`;
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = file;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  return blob.size;
}

/** A span of milliseconds as a short duration. */
const span = (ms: number) => {
  const s = Math.round(ms / 1000);
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)}s`;
  return s < 120 ? `${s}s` : s < 7200 ? `${Math.round(s / 60)}m` : s < 172800 ? `${Math.round(s / 3600)}h` : `${Math.round(s / 86400)}d`;
};

export default function Backups() {
  const { project } = useProject();
  const b = useApi<Chronos | Postgres>("/platform/v1/backups");
  const d = b.data;
  const latest = d ? Math.max(0, ...d.backups.map((x) => x.at ?? 0)) : 0;
  return (
    <Frame section="database" menuTitle="Database" menu={<DatabaseMenu />}>
      <ConsoleHead
        title="Backups"
        info={d?.mode === "postgres" ? "Postgres mode: pg_dump backups, by hand or on a schedule, restored in place. Point-in-time recovery is your Postgres host's job." : "Checkpoints name a moment of main to restore to; backups are full copies of the engine's folder."}
        facts={
          <>
            {d?.mode === "chronos" && (
              <>
                <Fact label="Checkpoints">{num(d.checkpoints.length)}</Fact>
                <Fact label="Backups">{num(d.backups.length)}</Fact>
                <Fact label="Last backup" tone={d.backups.length ? undefined : "warn"}>{latest ? ago(latest) : "never"}</Fact>
              </>
            )}
            {d?.mode === "postgres" && (
              <>
                <Fact label="Backups">{num(d.backups.length)}</Fact>
                <Fact label="Last backup" tone={d.backups.length ? undefined : "warn"}>{latest ? ago(latest) : "never"}</Fact>
                <Health ok={found(d.pg_dump)} label="pg_dump" detail={found(d.pg_dump) ? d.pg_dump.version : "not usable"} />
              </>
            )}
          </>
        }
      >
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void b.reload()} />
      </ConsoleHead>
      <Failed error={b.error} what="backups" />
      {!d ? (
        !b.error && <div className="card"><table><LoadingRows cols={3} /></table></div>
      ) : d.mode === "chronos" ? (
        <ChronosBackups d={d} reload={() => void b.reload()} />
      ) : (
        <PostgresBackups d={d} reload={() => void b.reload()} />
      )}
    </Frame>
  );
}

type BSort = "name" | "at" | "files" | "bytes";

function ChronosBackups({ d, reload }: { d: Chronos; reload: () => void }) {
  const { admin } = useCan();
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState(false);
  const [mark, setMark] = useState("");
  const [find, setFind] = useState("");
  const [sort, setSort] = useState<{ by: BSort; desc: boolean }>({ by: "at", desc: true });
  const [restore, setRestore] = useState<{ checkpoint?: string; at?: string } | null>(null);
  const checkpoints = [...d.checkpoints].sort((a, b) => b.at - a.at);
  const shownCps = checkpoints.filter((c) => !find.trim() || c.name.toLowerCase().includes(find.trim().toLowerCase()));
  const byTime = [...d.backups].filter((x) => x.at).sort((a, b) => (a.at ?? 0) - (b.at ?? 0));
  const backups = useMemo(() => {
    const v = (x: Item) => (sort.by === "at" ? x.at ?? 0 : sort.by === "files" ? x.files ?? 0 : sort.by === "bytes" ? x.bytes : 0);
    return [...d.backups].sort((a, b) => {
      const r = sort.by === "name" ? a.name.localeCompare(b.name) : v(a) - v(b);
      return sort.desc ? -r : r;
    });
  }, [d.backups, sort]);
  const total = d.backups.reduce((a, x) => a + x.bytes, 0);
  const files = d.backups.reduce((a, x) => a + (x.files ?? 0), 0);
  const biggest = Math.max(1, ...d.backups.map((x) => x.bytes));
  const newest = byTime[byTime.length - 1] ?? [...d.backups].sort((a, b) => b.name.localeCompare(a.name))[0];
  const prev = byTime.length > 1 ? byTime[byTime.length - 2] : null;
  const gaps = byTime.slice(1).map((x, i) => (x.at ?? 0) - (byTime[i].at ?? 0)).sort((a, b) => a - b);
  const medianGap = gaps.length ? gaps[Math.floor(gaps.length / 2)] : null;
  const path = (name: string) => `${d.folder.replace(/\/$/, "")}/${name}`;
  const restoreCmds = (name?: string) => d.restore_from_backup.split("; ").map((l) => (name ? l.replace("<name>", name) : l)).join("\n");
  const copyText = (v: string, what: string) => {
    void navigator.clipboard?.writeText(v);
    toast.ok(`Copied ${what}`);
  };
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
  const remove = async (name: string) => {
    if (!(await confirm({ title: `Delete the backup ${name}?`, body: onCloud() ? "This can't be undone." : <>Its folder is deleted from {d.folder}. Copies kept elsewhere stay. This can&apos;t be undone.</>, ok: "Delete backup", danger: true }))) return;
    try {
      await api(`/platform/v1/backups/${encodeURIComponent(name)}`, { method: "DELETE" });
      toast.ok(`Deleted ${name}`);
      reload();
    } catch (e: any) {
      toast.bad(e.message);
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
  const th = (by: BSort, label: string, right?: boolean) => (
    <th className={right ? "right" : undefined} aria-sort={sort.by === by ? (sort.desc ? "descending" : "ascending") : "none"}>
      <button type="button" className="sr-sort" onClick={() => setSort((s) => ({ by, desc: s.by === by ? !s.desc : by !== "name" }))}>
        {label}
        {sort.by === by && <Icon name={sort.desc ? "down" : "up"} size={12} />}
      </button>
    </th>
  );
  return (
    <>
      {!admin && <Callout tone="info" title="Admins make and restore backups">You can see them here.</Callout>}
      <Card
        title="Backups"
        count={num(d.backups.length)}
        info={onCloud() ? "A full copy of the database, made while it serves and kept with this project. To go back in time yourself, restore to a checkpoint." : <>A full copy of the database folder, made while it serves, into {d.folder}. Copy that folder off the server too.</>}
        flush
        actions={
          <>
            {!onCloud() && (
              <>
                <span className="mono muted sr-file ellipsis" title={d.folder}>{d.folder}</span>
                <Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the backups folder" onClick={() => copyText(d.folder, "the backups folder")} />
              </>
            )}
            {admin && <Btn kind="primary" small icon="archive" disabled={busy} onClick={() => void backupNow()}>{busy ? "Backing up…" : "Back up now"}</Btn>}
          </>
        }
      >
        <div className="scroll" tabIndex={0} role="region" aria-label="Backups">
          <table className="dt-table ov-table sr-table">
            <thead><tr>{th("name", "Backup")}{th("at", "Made")}{th("files", "Files", true)}{th("bytes", "Size", true)}<th className="right">Share</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
            <tbody>
              {backups.map((x) => (
                <tr key={x.name}>
                  <td><div className="t mono">{x.name}</div>{x.location === "s3" && <Pill>S3</Pill>}</td>
                  <td className="muted num" title={x.at ? when(x.at) : undefined}>{x.at ? <>{when(x.at)} <span className="sr-dim">· {ago(x.at)}</span></> : "—"}</td>
                  <td className="right num">{x.files != null ? num(x.files) : "—"}</td>
                  <td className="right">
                    <span className="dt-bar">
                      <span className="q-bar" aria-hidden="true"><i style={{ width: `${(x.bytes / biggest) * 100}%`, minWidth: x.bytes ? 3 : 0, background: "var(--chart-2)" }} /></span>
                      <span className="num">{bytes(x.bytes)}</span>
                    </span>
                  </td>
                  <td className="right num muted">{total ? `${((x.bytes / total) * 100).toFixed(x.bytes / total < 0.1 ? 1 : 0)}%` : "—"}</td>
                  <td className="right" style={{ whiteSpace: "nowrap" }}>
                    {admin && (
                      <Tip label="Delete backup" side="top">
                        <Btn kind="ghost" iconOnly small icon="trash" aria-label={`Delete the backup ${x.name}`} onClick={() => void remove(x.name)} />
                      </Tip>
                    )}
                    <Menu
                      label={`Actions for ${x.name}`}
                      trigger={<Btn kind="ghost" iconOnly small icon="more" aria-label={`Actions for ${x.name}`} />}
                      items={[
                        ...(admin ? [{ label: "Download (.tar.gz)", icon: "download", onSelect: () => void saveBackup(x.name).then((n) => toast.ok(`Downloaded ${x.name} (${bytes(n)})`), (e: any) => toast.bad(e.message)) }] : []),
                        ...(onCloud() ? [] : [{ label: "Copy its path", icon: "copy", onSelect: () => copyText(path(x.name), "the backup's path") }, { label: "Copy the restore commands", icon: "term", onSelect: () => copyText(restoreCmds(x.name), `the commands to start from ${x.name}`) }]),
                        { label: "Copy its name", icon: "copy", onSelect: () => copyText(x.name, "the name") },
                        ...(admin ? ["sep" as const, { label: "Delete backup", icon: "trash", danger: true, onSelect: () => void remove(x.name) }] : []),
                      ]}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {!backups.length && <Empty icon="archive" title="No backups yet">{admin ? "Back up now to make the first one." : "An admin can make one."}</Empty>}
        </div>
        {backups.length > 0 && (
          <div className="dt-foot">
            <span className="num">{num(backups.length)} {backups.length === 1 ? "backup" : "backups"} · {num(files)} files · {bytes(total)}</span>
            <span className="sp" />
            {byTime.length > 0 && <span className="muted">since {when(byTime[0].at)}</span>}
          </div>
        )}
      </Card>
      <Kpis label="Backups">
        <Kpi label="Checkpoints" value={<Num n={checkpoints.length} />} sub={checkpoints[0] ? `latest ${checkpoints[0].name}, ${ago(checkpoints[0].at)}` : "none made"} />
        <Kpi label="Backups" value={<Num n={d.backups.length} />} sub={newest ? `latest ${newest.at ? ago(newest.at) : newest.name}` : "none yet"} tone={d.backups.length ? undefined : "warn"} />
        <Kpi label="Backup size" value={bytes(total)} sub={`${num(files)} files in all`} spark={byTime.length > 1 ? <Spark values={byTime.map((x) => x.bytes)} /> : undefined} />
        <Kpi
          label="Newest backup"
          value={newest ? bytes(newest.bytes) : "—"}
          sub={newest ? (prev ? `${newest.bytes >= prev.bytes ? "+" : "−"}${bytes(Math.abs(newest.bytes - prev.bytes))} on the one before` : `${num(newest.files)} files`) : "back up to see one"}
        />
        <Kpi label="Schedule" value={d.schedule.schedule ? <span className="mono">{d.schedule.schedule}</span> : "off"} sub={d.schedule.next_at ? `next ${when(d.schedule.next_at)}, keeps ${num(d.schedule.retain)}` : onCloud() ? "back up by hand" : "set backups.schedule"} />
        <Kpi label="Typical gap" value={medianGap !== null ? span(medianGap) : "—"} sub={medianGap !== null ? `median of ${num(gaps.length)} between backups` : "needs two backups"} />
      </Kpis>

      <Card
        title="Timeline"
        count={num(checkpoints.length + byTime.length)}
        info="Checkpoints and backups by when they were made. A checkpoint's mark restores main to it (admins)."
        actions={
          <span className="sr-legend">
            <span><i className="sr-k cp" />Checkpoint</span>
            <span><i className="sr-k bk" />Backup</span>
          </span>
        }
      >
        <Timeline
          checkpoints={checkpoints}
          backups={byTime.map((x) => ({ name: x.name, at: x.at ?? 0, bytes: x.bytes }))}
          onCheckpoint={admin ? (name) => setRestore({ checkpoint: name }) : undefined}
        />
      </Card>

      <div className="ov-grid">
        <Card
          title="Checkpoints"
          count={num(checkpoints.length)}
          flush
          actions={checkpoints.length > 6 && <SearchField value={find} onChange={setFind} placeholder="Find a checkpoint" label="Find a checkpoint" />}
        >
          {admin && (
            <form className="dt-mark sr-mark" onSubmit={(e) => { e.preventDefault(); void checkpoint(); }}>
              <input className="in mono" value={mark} onChange={(e) => setMark(e.target.value)} placeholder="before-migration" aria-label="Checkpoint name" maxLength={80} />
              <Btn type="submit" icon="plus" disabled={!mark.trim()}>Make a checkpoint</Btn>
            </form>
          )}
          {shownCps.length ? (
            <div className="scroll" tabIndex={0} role="region" aria-label="Checkpoints, newest first">
              <table className="ov-table sr-table">
                <thead><tr><th>Name</th><th>Made</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                <tbody>
                  {shownCps.map((c, i) => (
                    <tr key={c.name}>
                      <td>
                        <span className="sr-cpname">
                          <i className={`sr-k cp${i === 0 && !find ? " on" : ""}`} aria-hidden="true" />
                          <span className="t mono ellipsis">{c.name}</span>
                          {i === 0 && !find && <Pill tone="info-p">latest</Pill>}
                        </span>
                      </td>
                      <td className="muted num" title={when(c.at)}>{when(c.at)} <span className="sr-dim">· {ago(c.at)}</span></td>
                      <td className="right">
                        <span className="sr-acts">
                          <Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy the name ${c.name}`} onClick={() => copyText(c.name, `the name ${c.name}`)} />
                          {admin && <Btn small icon="undo" onClick={() => setRestore({ checkpoint: c.name })}>Restore</Btn>}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : checkpoints.length ? (
            <p className="pa-empty sr-empty">No checkpoint matches “{find}”.</p>
          ) : (
            <Empty icon="clock" title="No checkpoints yet">Make one before a migration or a big import, to come back to it by name.</Empty>
          )}
        </Card>
        <div className="dt-side">
          <Card title="Point in time" info="Restoring writes the old rows back as a new change. What it replaced stays in history, so you can restore forward again.">
            <KeyList
              rows={[
                { k: "Branch", v: "main" },
                { k: "Oldest checkpoint", v: checkpoints.length ? when(checkpoints[checkpoints.length - 1].at) : "—", plain: true },
                { k: "Accepts", v: <span className="muted">a time (UTC), a time ago, or a checkpoint</span>, plain: true },
              ]}
            />
            {admin && <div className="sr-row"><Btn icon="undo" onClick={() => setRestore({ at: "" })}>Restore to a time</Btn></div>}
          </Card>
          {!onCloud() && (
            <Card title="Start from a backup" info="Run on the server, with Forkbase stopped. Each backup's menu copies these with its name filled in." actions={<Copy text={restoreCmds()} label="the commands" show="Copy" />}>
              <pre className="code sr-pre" tabIndex={0}>{restoreCmds()}</pre>
            </Card>
          )}
        </div>
      </div>

      <RestoreSheet target={restore} checkpoints={checkpoints} onClose={() => setRestore(null)} onDone={reload} />
    </>
  );
}

/** Checkpoints and backups on one time axis, from the first to now. */
function Timeline({ checkpoints, backups, onCheckpoint }: { checkpoints: { name: string; at: number }[]; backups: { name: string; at: number; bytes: number }[]; onCheckpoint?: (name: string) => void }) {
  const [now] = useState(() => Date.now());
  const all = [...checkpoints.map((c) => c.at), ...backups.map((b) => b.at)].filter(Boolean);
  if (!all.length) return <p className="sr-empty muted">Nothing yet: make a checkpoint or a backup.</p>;
  const start = Math.min(...all);
  const end = Math.max(now, ...all);
  const w = Math.max(1, end - start);
  const x = (t: number) => `${(((t - start) / w) * 100).toFixed(2)}%`;
  const ticks = [0, 0.25, 0.5, 0.75, 1].map((f) => start + f * w);
  return (
    <div className="sr-tl">
      <div className="sr-tl-lane" aria-label="Checkpoints">
        <span className="sr-tl-l">Checkpoints</span>
        <div className="sr-tl-track">
          {checkpoints.map((c) =>
            onCheckpoint ? (
              <button key={c.name} type="button" className="sr-tl-m cp" style={{ left: x(c.at) }} aria-label={`Restore main to ${c.name}, made ${when(c.at)}`} title={`${c.name} · ${when(c.at)}`} onClick={() => onCheckpoint(c.name)} />
            ) : (
              <span key={c.name} className="sr-tl-m cp" style={{ left: x(c.at) }} title={`${c.name} · ${when(c.at)}`} />
            ),
          )}
        </div>
      </div>
      <div className="sr-tl-lane" aria-label="Backups">
        <span className="sr-tl-l">Backups</span>
        <div className="sr-tl-track">
          {backups.map((b) => (
            <span key={b.name} className="sr-tl-m bk" style={{ left: x(b.at) }} title={`${b.name} · ${when(b.at)} · ${bytes(b.bytes)}`} />
          ))}
        </div>
      </div>
      <div className="sr-tl-axis" aria-hidden="true">
        <span className="sr-tl-l" />
        <div className="sr-tl-track">
          {ticks.map((t, i) => (
            <span key={i} className="sr-tl-t num" style={{ left: `${i * 25}%` }}>{i === 4 ? "now" : when(t).slice(5, 16)}</span>
          ))}
        </div>
      </div>
    </div>
  );
}

const AGO = ["5 minutes ago", "1 hour ago", "1 day ago"];

function RestoreSheet({ target, checkpoints, onClose, onDone }: { target: { checkpoint?: string; at?: string } | null; checkpoints: { name: string; at: number }[]; onClose: () => void; onDone: () => void }) {
  const toast = useToast();
  const [at, setAt] = useState("");
  const [typed, setTyped] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const byTime = target?.checkpoint === undefined;
  const cp = checkpoints.find((c) => c.name === target?.checkpoint);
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
      {!byTime && cp && (
        <KeyList rows={[{ k: "Checkpoint", v: cp.name }, { k: "Made", v: `${when(cp.at)} · ${ago(cp.at)}`, plain: true }]} />
      )}
      {byTime && (
        <label className="fl">
          <span>When</span>
          <input className="in mono" value={at} onChange={(e) => setAt(e.target.value)} placeholder="10 minutes ago, or 2026-12-02 09:00:00" data-autofocus />
          <span className="sr-chips">
            {AGO.map((a) => (
              <button key={a} type="button" className={`sr-chip${at === a ? " on" : ""}`} onClick={() => setAt(a)}>{a}</button>
            ))}
          </span>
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


function ScheduleCard({ s }: { s: Schedule }) {
  const last = s.last_scheduled;
  return (
    <Card title="Schedule" info={onCloud() ? "Retention deletes the oldest scheduled backups only." : <>Set in <code className="inline">[backups]</code> of forkbase.toml (or FORKBASE_BACKUP_*). Retention deletes the oldest scheduled backups only.</>}>
      <KeyList
        rows={[
          { k: "Cron", v: s.schedule ?? <span className="muted">off</span>, plain: !s.schedule },
          { k: "Next", v: s.next_at ? when(s.next_at) : "—", plain: true },
          { k: "Keeps", v: `${num(s.retain)} scheduled`, plain: true },
          { k: "Kept in", v: s.destination === "s3" ? `s3://${s.bucket ?? ""}/${s.prefix ?? ""}` : onCloud() ? "this project" : "the data folder" },
          {
            k: "Last run",
            v: last ? (last.ok ? <span>{last.name} <span className="sr-dim">· {ago(last.at)}</span></span> : <Pill tone="bad-p">failed {ago(last.at)}</Pill>) : <span className="muted">not yet</span>,
            plain: true,
          },
        ]}
      />
      {last && !last.ok && <Callout tone="bad" title="The last scheduled backup failed">{last.error}</Callout>}
    </Card>
  );
}

const KIND_TONE: Record<Item["kind"], string> = { manual: "", scheduled: "info-p", "pre-restore": "warn-p" };

function PostgresBackups({ d, reload }: { d: Postgres; reload: () => void }) {
  const { admin } = useCan();
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState<string | null>(null);
  const ok = found(d.pg_dump);
  const run = async (what: string, f: () => Promise<string>) => {
    setBusy(what);
    try {
      toast.ok(await f());
      reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(null);
    }
  };
  const backupNow = () =>
    run("new", async () => {
      const r = await api<Item>("/platform/v1/backups", { method: "POST" });
      return `Backed up to ${r.name} (${bytes(r.bytes)})`;
    });
  const download = (x: Item) => run(x.name, async () => `Downloaded ${x.name} (${bytes(await saveBackup(x.name))})`);
  const remove = async (x: Item) => {
    if (!(await confirm({ title: `Delete the backup ${x.name}?`, body: "This can't be undone.", ok: "Delete backup", danger: true }))) return;
    await run(x.name, async () => {
      await api(`/platform/v1/backups/${encodeURIComponent(x.name)}`, { method: "DELETE" });
      return `Deleted ${x.name}`;
    });
  };
  const restore = async (x: Item) => {
    const yes = await confirm({
      title: `Restore the database from ${x.name}?`,
      body: <>Every table goes back as this backup holds it, users, keys and jobs included. A <b>pre-restore</b> backup of the database as it is now is made first. Apps may see errors while it runs.</>,
      ok: "Restore database",
      danger: true,
      type: x.name,
    });
    if (!yes) return;
    await run(x.name, async () => {
      const r = await api<{ restored: string; safety_backup: string }>("/platform/v1/backups/restore", { method: "POST", body: { backup: x.name, confirm: true } });
      return `Restored from ${r.restored}; the database before it is in ${r.safety_backup}`;
    });
  };
  const total = d.backups.reduce((a, x) => a + x.bytes, 0);
  const curl = `curl -X POST ${apiBase()}/platform/v1/backups \\\n  -H "apikey: $FORKBASE_SERVICE_ROLE_KEY"`;
  return (
    <>
      {!ok && "error" in d.pg_dump && <Callout tone="warn" title="pg_dump can't be used here">{d.pg_dump.error}</Callout>}
      <Card
        title="Backups"
        count={num(d.backups.length)}
        info={onCloud() ? "A copy of the whole database, kept with this project. To go back in time yourself, restore to a checkpoint." : <>pg_dump of the whole database (custom format), kept {d.schedule.destination === "s3" ? "in the S3 bucket" : <>in {d.folder}</>}. Copy the data folder too: it holds the signing secret.</>}
        flush
        actions={admin && <Btn kind="primary" small icon="archive" disabled={!ok || !!busy} onClick={() => void backupNow()}>{busy === "new" ? "Backing up…" : "Back up now"}</Btn>}
      >
        <div className="scroll" tabIndex={0} role="region" aria-label="Backups">
          <table className="dt-table ov-table sr-table">
            <thead><tr><th>Backup</th><th>Kind</th><th>Made</th><th className="right">Size</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
            <tbody>
              {d.backups.map((x) => (
                <tr key={x.name}>
                  <td><div className="t mono">{x.name}</div>{x.location === "s3" && <Pill>S3</Pill>}</td>
                  <td><Pill tone={KIND_TONE[x.kind]}>{x.kind}</Pill></td>
                  <td className="muted num" title={x.at ? when(x.at) : undefined}>{x.at ? <>{when(x.at)} <span className="sr-dim">· {ago(x.at)}</span></> : "—"}</td>
                  <td className="right num">{bytes(x.bytes)}</td>
                  <td className="right" style={{ whiteSpace: "nowrap" }}>
                    {admin && (
                      <Tip label="Download" side="top">
                        <Btn kind="ghost" iconOnly small icon="download" aria-label={`Download ${x.name}`} disabled={!!busy} onClick={() => void download(x)} />
                      </Tip>
                    )}
                    {admin && (
                      <Menu
                        label={`Actions for ${x.name}`}
                        trigger={<Btn kind="ghost" iconOnly small icon="more" aria-label={`Actions for ${x.name}`} />}
                        items={[
                          { label: "Restore the database from it", icon: "undo", disabled: !found(d.pg_restore) || !!busy, onSelect: () => void restore(x) },
                          { label: "Download", icon: "download", onSelect: () => void download(x) },
                          "sep" as const,
                          { label: "Delete backup", icon: "trash", danger: true, onSelect: () => void remove(x) },
                        ]}
                      />
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {!d.backups.length && <Empty icon="archive" title="No backups yet">{admin ? "Back up now, or set a schedule." : "An admin can make one."}</Empty>}
        </div>
        {d.backups.length > 0 && (
          <div className="dt-foot">
            <span className="num">{num(d.backups.length)} {d.backups.length === 1 ? "backup" : "backups"} · {bytes(total)}</span>
          </div>
        )}
      </Card>
      <div className="ov-grid">
        <ScheduleCard s={d.schedule} />
        <div className="dt-side">
          <Card title="Tools">
            <KeyList
              rows={[
                { k: "Database", v: d.server_version },
                { k: "pg_dump", v: found(d.pg_dump) ? d.pg_dump.version : <Pill tone="bad-p">not usable</Pill>, plain: !found(d.pg_dump) },
                { k: "pg_restore", v: found(d.pg_restore) ? d.pg_restore.version : <Pill tone="bad-p">not usable</Pill>, plain: !found(d.pg_restore) },
              ]}
            />
          </Card>
          <Card title="From a script" actions={<Copy text={curl} label="the curl command" show="Copy curl" />}>
            <pre className="code sr-pre" tabIndex={0}>{curl}</pre>
          </Card>
        </div>
      </div>
    </>
  );
}
