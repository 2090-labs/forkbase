"use client";

import { Frame, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Copy, Failed, Kv, LoadingRows, PageHead, Pill, Secret, useConfirm, useToast } from "@/components/ui";
import { api, apiBase } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

export default function Settings() {
  const [q] = useQuery();
  const tab = q.get("tab") || "general";
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      {tab === "keys" ? <ApiKeys /> : tab === "signing" ? <Signing /> : <General />}
    </Frame>
  );
}

function General() {
  const { project } = useProject();
  const health = useApi<any>("/health", 10000);
  return (
    <>
      <PageHead title="General" sub="This server, as it runs now. Change it in forkbase.toml or FORKBASE_* variables, then restart." />
      <Kv
        rows={[
          ["Instance", <Copy key="i" text={project.instance} label="instance id" />],
          ["URL", <span key="u" className="mono">{apiBase()}</span>],
          ["Version", <span key="v" className="mono">{project.version}</span>],
          ["Mode", <Pill key="m">{project.mode}</Pill>],
          ["Database", <span key="d" className="mono">{project.database.version}</span>],
          ["Engine", <span key="e" className="mono">{project.engine?.version ?? (project.agents ? "attached for agents' worlds" : "not installed")}</span>],
          ["Served schemas", <span key="s" className="mono">{project.schemas.join(", ")}</span>],
          ["Up", <span key="up" className="num">{Math.floor(project.uptime_s / 60)} min</span>],
        ]}
      />
      <div className="stack">
        <div className="sec-head">
          <h2 className="sec">Health</h2>
          {health.data && (health.data.status === "ok" ? <Pill tone="ok-p">ok</Pill> : <Pill tone="bad-p">{health.data.status}</Pill>)}
        </div>
        <Failed error={health.error} what="health" />
        <pre className="code" tabIndex={0}>{health.data ? JSON.stringify(health.data, null, 2) : "…"}</pre>
        <p className="muted">
          The same at <code className="inline">GET /health</code> (200 or 503) and Prometheus metrics at <code className="inline">GET /metrics</code>.
        </p>
      </div>
    </>
  );
}

function ApiKeys() {
  const { project } = useProject();
  return (
    <>
      <PageHead title="API keys" sub="Every request carries one in the apikey header. Both are signed by the current signing key." />
      <div className="panel">
        <div className="gap2"><h2>anon</h2><Pill>public</Pill></div>
        <p>For browsers and phones. Requests run as <code className="inline">anon</code>, or <code className="inline">authenticated</code> with a user&apos;s session, so row level security decides what they see.</p>
        <Secret value={project.keys.anon} label="the anon key" />
      </div>
      <div className="panel">
        <div className="gap2"><h2>service_role</h2><Pill tone="bad-p">secret</Pill></div>
        <p>For your servers and this dashboard. Bypasses row level security and manages users, buckets and agents.</p>
        {project.keys.service_role ? <Secret value={project.keys.service_role} label="the service_role key" /> : <span className="muted">Admins only: ask an admin, or read it on the server with <code className="inline">forkbase keys</code>.</span>}
      </div>
      <Callout title="Leaked a key?">Rotate the signing key, then retire the old one: every key and session it signed stops working.</Callout>
    </>
  );
}

type Key = { kid: string; state: "signing" | "verifying" | "retired"; created: string };

function Signing() {
  const keys = useApi<{ keys: Key[] }>("/auth/v1/admin/keys");
  const { reload, signOut } = useProject();
  const toast = useToast();
  const confirm = useConfirm();
  const list = keys.data?.keys ?? [];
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
      <PageHead title="Signing keys" sub="The Ed25519 keys that sign sessions and API keys. Their public halves are at /auth/v1/jwks.">
        <Btn kind="primary" icon="refresh" onClick={rotate}>Rotate</Btn>
      </PageHead>
      <Failed error={keys.error} what="signing keys" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Signing keys">
          <table>
            <thead><tr><th>Key id</th><th>State</th><th>Created</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
            {!keys.data ? (
              <LoadingRows cols={4} rows={2} />
            ) : (
              <tbody>
                {list.map((k) => (
                  <tr key={k.kid}>
                    <td className="mono">{k.kid}</td>
                    <td>{k.state === "signing" ? <Pill tone="ok-p">signing</Pill> : k.state === "verifying" ? <Pill tone="info-p">verifying</Pill> : <Pill>retired</Pill>}</td>
                    <td className="muted num">{when(k.created)} · {ago(k.created)}</td>
                    <td className="right">{k.state === "verifying" && <Btn kind="danger" small onClick={() => void retire(k)}>Retire</Btn>}</td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
      </div>
    </>
  );
}
