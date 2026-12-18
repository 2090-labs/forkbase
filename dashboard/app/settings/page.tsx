"use client";

import "../admin.css";
import Link from "next/link";
import { useEffect, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Failed, LoadingRows, Num, Pill, Secret, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health, KeyList, Kpi, Kpis } from "@/components/console";
import { api, apiBase, currentProject, setProject, onCloud } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type HealthBody = {
  status: string;
  version: string;
  mode: string;
  instance: string;
  uptime_s: number;
  database: { ok: boolean; kind: string; version: string; pool: { size: number; available: number }; error?: string };
  engine: { ok: boolean; version: string | null } | null;
};

const uptime = (s: number) => (s < 3600 ? `${Math.floor(s / 60)}m` : s < 86400 ? `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m` : `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`);

export default function Settings() {
  const [q] = useQuery();
  const tab = q.get("tab") || "general";
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      {tab === "keys" ? <ApiKeys /> : tab === "signing" ? <Signing /> : <General />}
    </Frame>
  );
}

/** A copy button for one value, named in its label. */
function CopyBtn({ text, what }: { text: string; what: string }) {
  const toast = useToast();
  return (
    <Btn
      kind="ghost"
      iconOnly
      small
      icon="copy"
      aria-label={`Copy ${what}`}
      onClick={() => {
        void navigator.clipboard?.writeText(text);
        toast.ok(`Copied ${what}`);
      }}
    />
  );
}

function General() {
  const { project } = useProject();
  const health = useApi<HealthBody>("/health", 10000);
  const h = health.data;
  const [url, setUrl] = useState("");
  useEffect(() => setUrl(apiBase()), []);
  const pool = h?.database.pool;
  const dbOk = h ? h.database.ok : project.database.ok;
  const engine = h ? h.engine : project.engine;
  return (
    <>
      <ConsoleHead
        title="General"
        info={onCloud() ? "Forkbase Cloud runs and updates this project's server. Rename, pause or delete the project in the console." : <>Change it in <code>forkbase.toml</code> or <code>FORKBASE_*</code> variables, then restart.</>}
        facts={
          <>
            {h ? <Health ok={h.status === "ok"} label={h.status === "ok" ? "Healthy" : "Degraded"} detail="GET /health" /> : <Health ok={null} label="Checking" />}
            <Health ok={dbOk} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
            {project.mode === "postgres" && <Health ok={engine ? engine.ok : null} label="Agent engine" detail={engine?.version ?? "not installed"} />}
            <Fact label="Mode">{project.mode}</Fact>
            <Fact label="Version">v{project.version}</Fact>
          </>
        }
      />
      <Failed error={health.error} what="health" />

      <Kpis label="Server">
        <Kpi label="Up for" value={uptime(h?.uptime_s ?? project.uptime_s)} sub={`since ${when(Date.now() - (h?.uptime_s ?? project.uptime_s) * 1000)}`} />
        <Kpi
          label="Pool in use"
          value={pool ? <><Num n={pool.size - pool.available} /><span className="muted"> / {num(pool.size)}</span></> : "—"}
          sub={pool ? `${num(pool.available)} free connections` : "…"}
          tone={pool && pool.size > 0 && pool.available === 0 ? "warn" : undefined}
        />
        <Kpi label="Tables" value={<Num n={project.counts.tables} />} sub={`in ${project.schemas.length} served ${project.schemas.length === 1 ? "schema" : "schemas"}`} href="/tables/" />
        <Kpi label="Users" value={<Num n={project.counts.users} />} sub="signed up through auth" href="/auth/" />
        {project.agents && <Kpi label="Agents" value={<Num n={project.counts.agents} />} sub={project.counts.held ? `${num(project.counts.held)} runs held` : "no runs held"} href="/agents/agents/" />}
      </Kpis>

      <div className="ov-grid">
        <Card title="Project" className="ad-kl" flush>
          <KeyList
            rows={[
              { k: "URL", v: url || "…", action: url ? <CopyBtn text={url} what="the project URL" /> : null },
              { k: "Anon key", v: <Secret value={project.keys.anon} label="the anon key" />, plain: true },
              { k: "Instance", v: project.instance, action: <CopyBtn text={project.instance} what="the instance id" /> },
              { k: "Version", v: project.version, action: <CopyBtn text={project.version} what="the version" /> },
              { k: "Mode", v: <Pill>{project.mode}</Pill>, plain: true },
              { k: "Database", v: project.database.version },
              { k: "Engine", v: project.engine?.version ?? (project.agents ? "attached for agents' worlds" : "not installed") },
              { k: "Served schemas", v: project.schemas.join(", ") },
            ]}
          />
        </Card>
        <div className="ad-side">
          <Card title="Health" actions={h ? (h.status === "ok" ? <Pill tone="ok-p">ok</Pill> : <Pill tone="bad-p">{h.status}</Pill>) : null} flush>
            {!h && !health.error ? (
              <div className="ov-card-b"><div className="ov-skel" style={{ height: 120 }} /></div>
            ) : h ? (
              <KeyList
                rows={[
                  { k: "Database", v: h.database.ok ? `${h.database.kind} answers` : h.database.error ?? "not answering", plain: true },
                  { k: "Pool", v: `${num(h.database.pool.available)} of ${num(h.database.pool.size)} free`, plain: true },
                  { k: "Engine", v: h.engine ? (h.engine.ok ? `answers${h.engine.version ? `, ${h.engine.version}` : ""}` : "not answering") : "none", plain: true },
                ]}
              />
            ) : null}
            {h && (
              <details className="ad-raw">
                <summary>Raw response</summary>
                <pre className="code" tabIndex={0}>{JSON.stringify(h, null, 2)}</pre>
              </details>
            )}
          </Card>
          <Card title="Probes" flush info="Health answers 200 or 503. Metrics are in Prometheus format.">
            <KeyList
              rows={[
                { k: "Health", v: "/health", action: <CopyBtn text={`${url}/health`} what="the health URL" /> },
                { k: "Metrics", v: "/metrics", action: <CopyBtn text={`${url}/metrics`} what="the metrics URL" /> },
                { k: "Public keys", v: "/auth/v1/jwks", action: <CopyBtn text={`${url}/auth/v1/jwks`} what="the JWKS URL" /> },
              ]}
            />
          </Card>
        </div>
      </div>
      <DeleteProject />
    </>
  );
}

/** Only on a project other than main, for admins: deletes the project shown. */
function DeleteProject() {
  const { admin } = useCan();
  const confirm = useConfirm();
  const toast = useToast();
  const [name, setName] = useState<string | null>(null);
  useEffect(() => setName(currentProject()), []);
  if (!admin || !name || name === "main") return null;
  const remove = async () => {
    const ok = await confirm({
      title: `Delete ${name}?`,
      body: "Its server stops and its folder, with its database, is deleted. This can't be undone.",
      ok: "Delete project",
      danger: true,
      type: name,
    });
    if (!ok) return;
    try {
      setProject(null);
      await api(`/platform/v1/projects/${encodeURIComponent(name)}`, { method: "DELETE" });
      toast.ok(`${name} deleted`);
      window.location.assign("/settings/projects/");
    } catch (e: any) {
      setProject(name);
      toast.bad(e.message);
    }
  };
  return (
    <Card title="Delete this project" flush>
      <div className="ov-card-b" style={{ display: "flex", alignItems: "center", gap: 16 }}>
        <span className="muted" style={{ flex: 1 }}>Stops {name}&apos;s server and deletes its database, users, files and agents.</span>
        <Btn kind="danger" icon="trash" onClick={() => void remove()}>Delete project</Btn>
      </div>
    </Card>
  );
}

function ApiKeys() {
  const { project } = useProject();
  const { admin } = useCan();
  return (
    <>
      <ConsoleHead
        title="API keys"
        info={<>Every request sends one in the <code>apikey</code> header. The current signing key signs both.</>}
        facts={
          <>
            <Fact label="Header">apikey</Fact>
            <Fact label="Service key">{project.keys.service_role ? "visible to you" : "admins only"}</Fact>
          </>
        }
      >
        {admin && <Link className="btn" href="/settings/?tab=signing">Signing keys</Link>}
      </ConsoleHead>
      <div className="ad-keys">
        <Card title="anon" actions={<Pill>public</Pill>}>
          <p>For browsers and phones. Requests run as <code className="inline">anon</code>, or <code className="inline">authenticated</code> with a user&apos;s session, so row level security decides what they see.</p>
          <Secret value={project.keys.anon} label="the anon key" />
        </Card>
        <Card title="service_role" actions={<Pill tone="bad-p">secret</Pill>}>
          <p>For your servers and this dashboard. Bypasses row level security and manages users, buckets and agents.</p>
          {project.keys.service_role ? <Secret value={project.keys.service_role} label="the service_role key" /> : <span className="muted">{onCloud() ? "Admins only: ask an admin of this organization." : <>Admins only: ask an admin, or read it on the server with <code className="inline">forkbase keys</code>.</>}</span>}
        </Card>
      </div>
      <Callout title="Leaked a key?">
        <Link href="/settings/?tab=signing" style={{ textDecoration: "underline" }}>Rotate the signing key</Link>, then retire the old one: every key and session it signed stops working.
      </Callout>
    </>
  );
}

type Key = { kid: string; state: "signing" | "verifying" | "retired"; created: string };

function Signing() {
  const keys = useApi<{ keys: Key[] }>("/auth/v1/admin/keys");
  const { reload, signOut } = useProject();
  const toast = useToast();
  const confirm = useConfirm();
  const [url, setUrl] = useState("");
  useEffect(() => setUrl(apiBase()), []);
  const list = keys.data?.keys ?? [];
  const n = (s: Key["state"]) => list.filter((k) => k.state === s).length;
  const current = list.find((k) => k.state === "signing");
  const rotate = async () => {
    if (!(await confirm({ title: "Rotate the signing key?", body: "A new key signs from now on, with new API keys. The old one keeps verifying until you retire it, so nothing breaks yet.", ok: "Rotate" }))) return;
    try {
      const r = await api<{ kid: string }>("/auth/v1/admin/keys/rotate", { method: "POST" });
      toast.ok(<>New signing key <code>{r.kid}</code>. Copy the new API keys.</>);
      void keys.reload();
      void reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const retire = async (k: Key) => {
    if (!(await confirm({ title: `Retire ${k.kid}?`, body: "Every API key and session it signed stops working now, including the key you signed in here with if it is one of them.", ok: "Retire", danger: true, type: k.kid }))) return;
    try {
      await api(`/auth/v1/admin/keys/${k.kid}/retire`, { method: "POST" });
      toast.ok(`Retired ${k.kid}`);
      void keys.reload().catch(() => signOut());
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <>
      <ConsoleHead
        title="Signing keys"
        info={<>Ed25519 keys that sign sessions and API keys. Public halves at <code>/auth/v1/jwks</code>.</>}
        facts={
          keys.data ? (
            <>
              <Fact label="Signing" tone="ok">{n("signing")}</Fact>
              <Fact label="Verifying" tone={n("verifying") ? "warn" : undefined}>{n("verifying")}</Fact>
              <Fact label="Retired">{n("retired")}</Fact>
              {current && <span className="ov-meta">current <span className="mono">{current.kid}</span> · {ago(current.created)}</span>}
            </>
          ) : undefined
        }
      >
        <Btn kind="primary" icon="refresh" onClick={rotate}>Rotate</Btn>
      </ConsoleHead>
      <Failed error={keys.error} what="signing keys" />
      {n("verifying") > 0 && (
        <Callout tone="info" title={`${n("verifying")} old ${n("verifying") === 1 ? "key still verifies" : "keys still verify"}`}>
          Keys and sessions it signed keep working until you retire it. Retire once your apps use the new API keys.
        </Callout>
      )}
      <div className="ov-grid">
        <Card title="Keys" count={keys.data ? num(list.length) : undefined} flush>
          <div className="scroll" tabIndex={0} role="region" aria-label="Signing keys">
            <table className="ov-table ad-table">
              <thead><tr><th>Key id</th><th>State</th><th>Created</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
              {!keys.data ? (
                <LoadingRows cols={4} rows={2} />
              ) : (
                <tbody>
                  {list.map((k) => (
                    <tr key={k.kid}>
                      <td>
                        <span className="ad-idc">
                          <span className="mono">{k.kid}</span>
                          <CopyBtn text={k.kid} what={`the key id ${k.kid}`} />
                        </span>
                      </td>
                      <td>{k.state === "signing" ? <Pill tone="ok-p">signing</Pill> : k.state === "verifying" ? <Pill tone="info-p">verifying</Pill> : <Pill>retired</Pill>}</td>
                      <td className="muted num" title={when(k.created)}>{ago(k.created)}</td>
                      <td className="right">{k.state === "verifying" && <Btn kind="danger" small onClick={() => void retire(k)}>Retire</Btn>}</td>
                    </tr>
                  ))}
                  {!list.length && <tr><td colSpan={4} className="muted">No keys reported.</td></tr>}
                </tbody>
              )}
            </table>
          </div>
        </Card>
        <Card title="Rotation" flush>
          <ol className="ad-steps">
            <li><div className="ad-st"><b>Rotate.</b> A new key signs new API keys and sessions.</div></li>
            <li><div className="ad-st"><b>Update your apps</b> with the new keys from <Link href="/settings/?tab=keys" style={{ textDecoration: "underline" }}>API keys</Link>.</div></li>
            <li><div className="ad-st"><b>Retire the old one.</b> What it signed stops working.</div></li>
          </ol>
          <KeyList rows={[{ k: "JWKS", v: "/auth/v1/jwks", action: <CopyBtn text={`${url}/auth/v1/jwks`} what="the JWKS URL" /> }]} />
        </Card>
      </div>
    </>
  );
}
