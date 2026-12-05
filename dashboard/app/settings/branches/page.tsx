"use client";

import "../../admin.css";
import { useEffect, useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, LoadingRows, Menu, Pill, Secret, Select, Sheet, Tip, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api, currentBranch, currentProject, openBranch } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Status = "starting" | "running" | "failed" | "stopped";
type Branch = { name: string; from?: "copy" | "migrations" | null; url: string; status: Status; error?: string | null; restarts?: number; created_at?: number; created_by?: string | null };
type Body = { enabled: boolean; main: { name: string; url: string; database: string }; branches: Branch[] };
type Merged = { merged: { version: string; name: string; status: string }[]; already_on_main: string[]; main_only: string[]; dry_run: boolean };
type Keys = { url: string; anon: string; service_role: string };

const TONE: Record<Status, string> = { running: "ok-p", starting: "info-p", failed: "bad-p", stopped: "" };
const NAME = /^[a-z][a-z0-9-]{0,30}[a-z0-9]$/;
const FROM = { copy: "Copy of main's data", migrations: "Empty, with main's migrations" };

export default function Branches() {
  const { admin } = useCan();
  const st = useApi<Body>(currentProject() ? null : "/platform/v1/branches", 5000);
  const [adding, setAdding] = useState(false);
  const [merging, setMerging] = useState<{ name: string; result: Merged } | null>(null);
  const [keys, setKeys] = useState<(Keys & { name: string }) | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const here = currentBranch() ?? "main";
  const list = st.data?.branches ?? [];

  useEffect(() => {
    if (new URLSearchParams(window.location.search).has("new")) setAdding(true);
  }, []);

  const act = async (what: () => Promise<unknown>, ok: string) => {
    try {
      await what();
      toast.ok(ok);
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (b: Branch) => {
    const yes = await confirm({ title: `Delete ${b.name}?`, body: "Its server stops and its database, files and keys are deleted. This can't be undone.", ok: "Delete branch", danger: true, type: b.name });
    if (!yes) return;
    await act(() => api(`/platform/v1/branches/${b.name}`, { method: "DELETE" }), `${b.name} deleted`);
    if (here === b.name) openBranch(null);
  };
  const reset = async (b: Branch) => {
    const yes = await confirm({ title: `Reset ${b.name} from main?`, body: "Its data and users are replaced by a new copy, and its API keys change.", ok: "Reset branch", danger: true, type: b.name });
    if (yes) await act(() => api(`/platform/v1/branches/${b.name}/reset`, { method: "POST", body: { confirm: true } }), `${b.name} is being made again`);
  };
  const merge = async (b: Branch, dry: boolean) => {
    if (!dry) {
      const yes = await confirm({ title: `Merge ${b.name} into main?`, body: "The branch's migrations that main doesn't have run on main, in order. Data doesn't move.", ok: "Merge migrations" });
      if (!yes) return;
    }
    try {
      const result = await api<Merged>(`/platform/v1/branches/${b.name}/merge`, { method: "POST", body: { dry_run: dry } });
      setMerging({ name: b.name, result });
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const showKeys = async (b: Branch) => {
    try {
      setKeys({ name: b.name, ...(await api<Keys>(`/platform/v1/branches/${b.name}/keys`)) });
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const row = (b: Branch) => (
    <tr key={b.name} aria-current={here === b.name ? "true" : undefined}>
      <td>
        <button type="button" className="link" onClick={() => openBranch(b.name)} disabled={b.status !== "running"}>
          <b>{b.name}</b>
        </button>
        {here === b.name && <span className="muted"> (shown)</span>}
        {b.error && b.status === "failed" && <div className="sub bad">{b.error}</div>}
      </td>
      <td>{b.from ? FROM[b.from] : <span className="muted">unknown</span>}</td>
      <td><Pill tone={TONE[b.status]}>{b.status}</Pill></td>
      <td className="sv-v"><Copy text={b.url} label={`${b.name}'s URL`} /></td>
      <td className="muted num" title={b.created_at ? when(b.created_at) : undefined}>
        {b.created_at ? ago(b.created_at) : ""}
        {b.created_by && <div className="sub">{b.created_by}</div>}
      </td>
      <td className="ad-acts">
        {admin && (
          <Tip label="Merge into main" side="top">
            <Btn kind="ghost" iconOnly icon="branch" aria-label={`Merge ${b.name} into main`} disabled={b.status !== "running"} onClick={() => void merge(b, false)} />
          </Tip>
        )}
        <Menu
          label={`${b.name} actions`}
          trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for ${b.name}`} />}
          items={[
            { label: "Open", icon: "right", onSelect: () => openBranch(b.name), disabled: b.status !== "running" },
            ...(admin
              ? [
                  { label: "API keys", icon: "key", onSelect: () => void showKeys(b) },
                  { label: "Try the merge", icon: "play", onSelect: () => void merge(b, true), disabled: b.status !== "running" },
                  { label: "Reset from main", icon: "refresh", onSelect: () => void reset(b) },
                  "sep" as const,
                  { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(b) },
                ]
              : []),
          ]}
        />
      </td>
    </tr>
  );

  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Branches"
        info={
          <>
            A branch is a copy of this project to try changes on: its own database, API keys and URL. Merging runs the branch&apos;s new
            migrations on main; data stays where it is.
          </>
        }
        facts={st.data && <Fact label="Branches">{num(list.length)}</Fact>}
      >
        {admin && st.data?.enabled && <Btn kind="primary" icon="plus" onClick={() => setAdding(true)}>New branch</Btn>}
      </ConsoleHead>
      {currentProject() && <Callout tone="info" title="Branches are made on the main project">Switch to main to see and make its branches.</Callout>}
      <Failed error={st.error} what="the branches" />
      {st.data && !st.data.enabled && <Callout tone="info" title="Branches are made on the main server">This server is itself a project or a branch.</Callout>}
      {here !== "main" && (
        <Callout tone="info" title={`You are looking at the branch ${here}`}>
          <Btn small onClick={() => openBranch(null)}>Back to main</Btn>
        </Callout>
      )}
      <Card title="All branches" count={st.data ? num(list.length) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="Branches">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Name</th><th>Started as</th><th>Status</th><th>URL</th><th>Made</th><th><span className="sr">Actions</span></th></tr>
            </thead>
            {!st.data && !st.error ? <LoadingRows cols={6} rows={2} /> : st.data && <tbody>{list.map(row)}</tbody>}
          </table>
        </div>
        {st.data && !list.length && (
          <Empty icon="branch" title="No branches">
            {admin ? "Make one to try a migration or a feature on a copy of your data." : "An admin can make branches."}
          </Empty>
        )}
      </Card>
      <NewBranch open={adding} onClose={() => setAdding(false)} onMade={(b) => { setAdding(false); void st.reload(); toast.ok(`${b.name} is starting`); }} />
      <Sheet open={!!merging} onClose={() => setMerging(null)} title={merging?.result.dry_run ? `Trying ${merging?.name}'s merge` : `${merging?.name} merged`}>
        {merging && (
          <>
            {merging.result.merged.length ? (
              <table className="ov-table ad-table">
                <thead><tr><th>Migration</th><th>Result</th></tr></thead>
                <tbody>
                  {merging.result.merged.map((m) => (
                    <tr key={m.version}><td className="mono">{m.version}_{m.name}</td><td><Pill tone="ok-p">{m.status}</Pill></td></tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <Empty icon="check" title="Nothing to merge">Main has every migration of this branch.</Empty>
            )}
            {merging.result.main_only.length > 0 && (
              <Callout tone="info" title={`Main has ${num(merging.result.main_only.length)} migration(s) the branch doesn't`}>Reset the branch to take them.</Callout>
            )}
          </>
        )}
      </Sheet>
      <Sheet open={!!keys} onClose={() => setKeys(null)} title={`${keys?.name ?? ""} API keys`}>
        {keys && (
          <div className="form">
            <Callout tone="info" title="These keys work on this branch only">Main&apos;s keys are refused here, and these are refused on main.</Callout>
            <div className="fl"><span>URL</span><Copy text={keys.url} label="the branch URL" /></div>
            <div className="fl"><span>anon</span><Secret value={keys.anon} label="the anon key" /></div>
            <div className="fl"><span>service_role</span><Secret value={keys.service_role} label="the service_role key" /></div>
          </div>
        )}
      </Sheet>
    </Frame>
  );
}

function NewBranch({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (b: Branch) => void }) {
  const [name, setName] = useState("");
  const [from, setFrom] = useState<string>("copy");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const valid = NAME.test(name) && name !== "main";
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setErr(null);
    try {
      const b = await api<Branch>("/platform/v1/branches", { method: "POST", body: { name, from } });
      setName("");
      onMade(b);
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
      title="New branch"
      foot={<><Cli cmd={`forkbase branch create ${name || "<name>"} --from ${from}`} /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !valid} onClick={() => void submit()}>{busy ? "Making it" : "Make branch"}</Btn></>}
    >
      {err && <Callout tone="bad" title="Couldn't make it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in mono" value={name} onChange={(e) => setName(e.target.value.toLowerCase())} placeholder="dev" required data-autofocus maxLength={32} aria-invalid={!!name && !valid} />
          <small>Lowercase letters, digits and dashes. It is part of the branch&apos;s URL.</small>
        </label>
        <div className="fl">
          <span>Start from</span>
          <Select label="Start from" value={from} onChange={setFrom} options={Object.entries(FROM).map(([value, label]) => ({ value, label }))} width={320} />
          <small>{from === "copy" ? "Main's data, users and storage records as they are now. Sessions and schedules don't carry over." : "An empty database with main's migrations applied in order."}</small>
        </div>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
