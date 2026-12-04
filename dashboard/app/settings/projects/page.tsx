"use client";

import "../../admin.css";
import { useEffect, useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, LoadingRows, Menu, Pill, Select, Sheet, Tip, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api, currentProject, openProject, setProject } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, bytes, num, when } from "@/lib/format";

type Status = "starting" | "running" | "failed" | "stopped";
type Proj = { name: string; database: "chronos" | "postgres"; url: string; status: Status; error?: string | null; restarts?: number; since?: number; created_at?: number; created_by?: string | null; size_bytes?: number | null };
type Body = { enabled: boolean; main: Proj; databases: { chronos: boolean; postgres: boolean }; projects: Proj[] };

const TONE: Record<Status, string> = { running: "ok-p", starting: "info-p", failed: "bad-p", stopped: "" };
const NAME = /^[a-z][a-z0-9-]{0,30}[a-z0-9]$/;

export default function Projects() {
  const { admin } = useCan();
  const st = useApi<Body>("/platform/v1/projects", 5000);
  const [adding, setAdding] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const here = currentProject() ?? "main";
  const list = st.data?.projects ?? [];
  const running = list.filter((p) => p.status === "running").length + (st.data ? 1 : 0);

  // ?new opens the New project sheet (the top bar's switcher links here)
  useEffect(() => {
    if (new URLSearchParams(window.location.search).has("new")) setAdding(true);
  }, []);

  const restart = async (p: Proj) => {
    try {
      await api(`/platform/v1/projects/${p.name}/restart`, { method: "POST" });
      toast.ok(`${p.name} is starting again`);
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (p: Proj) => {
    const ok = await confirm({
      title: `Delete ${p.name}?`,
      body: p.database === "postgres" ? `Its server stops, its folder is deleted and its database is dropped. This can't be undone.` : `Its server stops and its folder, with its database, is deleted. This can't be undone.`,
      ok: "Delete project",
      danger: true,
      type: p.name,
    });
    if (!ok) return;
    try {
      await api(`/platform/v1/projects/${p.name}`, { method: "DELETE" });
      if (here === p.name) setProject(null);
      toast.ok(`${p.name} deleted`);
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const row = (p: Proj, main: boolean) => (
    <tr key={p.name} aria-current={here === p.name ? "true" : undefined}>
      <td>
        <button type="button" className="link" onClick={() => openProject(p.name)} disabled={!main && p.status !== "running"}>
          <b>{p.name}</b>
        </button>
        {here === p.name && <span className="muted"> (shown)</span>}
        {p.error && p.status === "failed" && <div className="sub bad">{p.error}</div>}
      </td>
      <td><Pill>{p.database}</Pill></td>
      <td>
        <Pill tone={TONE[p.status]}>{p.status}</Pill>
        {!!p.restarts && <div className="sub muted">{num(p.restarts)} {p.restarts === 1 ? "restart" : "restarts"}</div>}
      </td>
      <td className="num">{p.size_bytes != null ? bytes(p.size_bytes) : <span className="muted">unknown</span>}</td>
      <td className="sv-v">
        <Copy text={p.url} label={`${p.name}'s URL`} />
      </td>
      <td className="muted num" title={p.created_at ? when(p.created_at) : undefined}>{main ? "with the server" : p.created_at ? ago(p.created_at) : ""}</td>
      <td className="ad-acts">
        {!main && admin && (
          <Tip label="Delete project" side="top">
            <Btn kind="ghost" iconOnly icon="trash" aria-label={`Delete the project ${p.name}`} onClick={() => void remove(p)} />
          </Tip>
        )}
        <Menu
          label={`${p.name} actions`}
          trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for ${p.name}`} />}
          items={[
            { label: "Open", icon: "right", onSelect: () => openProject(p.name), disabled: !main && p.status !== "running" },
            ...(main || !admin
              ? []
              : [
                  { label: "Restart", icon: "refresh", onSelect: () => void restart(p) },
                  "sep" as const,
                  { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(p) },
                ]),
          ]}
        />
      </td>
    </tr>
  );

  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Projects"
        info={
          <>
            Each project is a server of its own with its own database, keys, users and agents, run by this install. Apps reach a
            project at its URL. The team and the audit log are shared by every project.
          </>
        }
        facts={
          st.data && (
            <>
              <Fact label="Projects">{num(list.length + 1)}</Fact>
              <Fact label="Running">{num(running)}</Fact>
            </>
          )
        }
      >
        {admin && st.data?.enabled && <Btn kind="primary" icon="plus" onClick={() => setAdding(true)}>New project</Btn>}
      </ConsoleHead>
      <Failed error={st.error} what="the projects" />
      {st.data && !st.data.enabled && (
        <Callout tone="info" title="Projects are made on the main server">This server is a project itself. Open the main server&apos;s dashboard to make or delete projects.</Callout>
      )}
      <Card title="All projects" count={st.data ? num(list.length + 1) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="Projects">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Name</th><th>Database</th><th>Status</th><th>Size</th><th>URL</th><th>Made</th><th><span className="sr">Actions</span></th></tr>
            </thead>
            {!st.data && !st.error ? (
              <LoadingRows cols={7} rows={2} />
            ) : (
              st.data && (
                <tbody>
                  {row(st.data.main, true)}
                  {list.map((p) => row(p, false))}
                </tbody>
              )
            )}
          </table>
        </div>
        {st.data && !list.length && (
          <Empty icon="db" title="Only the main project">
            {admin ? "Make another project to keep an app's data apart, with its own database." : "An admin can make more projects."}
          </Empty>
        )}
      </Card>
      {st.data && <NewProject open={adding} onClose={() => setAdding(false)} body={st.data} onMade={(p) => { setAdding(false); void st.reload(); toast.ok(`${p.name} is starting`); }} />}
    </Frame>
  );
}

function NewProject({ open, onClose, body, onMade }: { open: boolean; onClose: () => void; body: Body; onMade: (p: Proj) => void }) {
  const [name, setName] = useState("");
  const options = (["chronos", "postgres"] as const).filter((d) => body.databases[d]);
  const [database, setDatabase] = useState<string>(body.main.database);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const valid = NAME.test(name) && name !== "main";
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setErr(null);
    try {
      const p = await api<Proj>("/platform/v1/projects", { method: "POST", body: { name, database } });
      setName("");
      onMade(p);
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
      title="New project"
      foot={<><Cli cmd="POST /platform/v1/projects" /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !valid} onClick={() => void submit()}>{busy ? "Making it" : "Make project"}</Btn></>}
    >
      {err && <Callout tone="bad" title="Couldn't make it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in mono" value={name} onChange={(e) => setName(e.target.value.toLowerCase())} placeholder="shop" required data-autofocus maxLength={32} aria-invalid={!!name && !valid} />
          <small>Lowercase letters, digits and dashes. It is part of the project&apos;s URL and can&apos;t be changed.</small>
        </label>
        <div className="fl">
          <span>Database</span>
          <Select label="Database" value={database} onChange={setDatabase} options={options.map((d) => ({ value: d, label: d === "chronos" ? "Chronos engine of its own" : "Postgres database on this server's Postgres" }))} width={320} />
        </div>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
