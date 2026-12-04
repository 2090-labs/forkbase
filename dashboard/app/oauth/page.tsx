"use client";

import { brandOf, Logo } from "@/components/logos";
import "../platform-a.css";
import { useSearchParams } from "next/navigation";
import { useEffect, useState } from "react";
import Link from "next/link";
import { Btn, Callout, Copy, Lockup, Select, Check, Tabs } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";

type Role = "viewer" | "operator" | "admin";
type Pending = {
  client: { id: string; name: string };
  redirect_uri: string;
  returns_to: string | null;
  scopes: string[];
  agents: { name: string; policy: string | null }[];
  agents_on: boolean;
  me: { kind: "member" | "service"; role: Role | "owner"; email?: string };
};

const ROLES: Role[] = ["viewer", "operator", "admin"];
const ROLE_WORDS: Record<Role, string> = {
  viewer: "Viewer: reads everything, changes nothing.",
  operator: "Operator: reads, and approves, rejects or undoes agents' changes and runs jobs.",
  admin: "Admin: everything, including tables, SQL, users, storage, rules and the team.",
};
const SCOPE_WORDS: Record<string, string> = {
  agent: "Read the data and propose changes as the agent below. Its merge policy decides what merges; anything else waits for a person.",
  jobs: "See functions and jobs, and start jobs.",
  offline_access: "Stay connected after an hour without asking again (until you disconnect it).",
};

/** The consent page an MCP client's sign-in lands on: who asks, where it goes back to, and as whom it works. */
export default function Consent() {
  const q = useSearchParams();
  const request = q.get("request") ?? "";
  const p = useApi<Pending>(request ? `/oauth/request?request=${encodeURIComponent(request)}` : null);
  const [as, setAs] = useState<"member" | "agent">("member");
  const [role, setRole] = useState<Role>("viewer");
  const [readOnly, setReadOnly] = useState(false);
  const [agent, setAgent] = useState("");
  const [scopes, setScopes] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    document.title = "Connect an app · Forkbase";
  }, []);
  const d = p.data;
  const myRole: Role = !d || d.me.role === "owner" ? "admin" : d.me.role;
  const canAgent = myRole === "admin";
  useEffect(() => {
    if (!d) return;
    setScopes(d.scopes);
    setRole(myRole);
    if (!agent && d.agents.length) setAgent(d.agents[0].name);
  }, [d]); // eslint-disable-line react-hooks/exhaustive-deps
  const decide = async (approve: boolean) => {
    setBusy(true);
    setErr(null);
    try {
      const body = as === "member" ? { request, approve, as, role, read_only: readOnly, scopes } : { request, approve, agent, scopes };
      const r = await api<{ redirect: string }>("/oauth/consent", { method: "POST", body });
      window.location.assign(r.redirect);
    } catch (e: any) {
      setErr(e.message);
      setBusy(false);
    }
  };
  const mode = canAgent ? as : "member";
  const agentReady = d && d.agents_on && d.agents.length > 0 && !!agent;
  return (
    <main className="signin">
      <div className="box pa-consent">
        <Lockup size={26} />
        {!request && <Callout tone="bad" title="Nothing to approve">Open this page from the app that is connecting.</Callout>}
        {p.error && <Callout tone="bad" title="This request can't be approved">{p.error.message}</Callout>}
        {d && (
          <>
            <div>
              <h1 className="branded">{brandOf(d.client.name) && <Logo brand={brandOf(d.client.name)!} size={24} />}<span>{d.client.name} wants to connect</span></h1>
              <p>Only approve an app you started connecting yourself.</p>
            </div>
            <dl className="pa-req">
              <div>
                <dt>Returns to</dt>
                <dd><code className="mono ellipsis" title={d.returns_to ?? d.redirect_uri}>{d.returns_to ?? d.redirect_uri}</code></dd>
              </div>
              <div>
                <dt>Asks for</dt>
                <dd className="pa-scopes">{d.scopes.length ? d.scopes.map((s) => <span key={s} className="mono">{s}</span>) : <span className="muted">no scopes</span>}</dd>
              </div>
              <div>
                <dt>Signed in as</dt>
                <dd>{d.me.email ?? (d.me.kind === "service" ? "the service key" : "the owner")} <span className="muted">· {d.me.role}</span></dd>
              </div>
              <div>
                <dt>Client id</dt>
                <dd><Copy text={d.client.id} label="the client id" /></dd>
              </div>
            </dl>
            {canAgent && (
              <Tabs
                label="Works as"
                small
                value={as}
                onChange={setAs}
                tabs={[
                  { id: "member", label: "As me" },
                  { id: "agent", label: "As an agent" },
                ]}
              />
            )}
            {mode === "member" ? (
              <>
                <label className="fl">
                  <span>Role it works with</span>
                  <Select value={role} onChange={(v) => setRole(v as Role)} options={ROLES.filter((r) => ROLES.indexOf(r) <= ROLES.indexOf(myRole)).map((r) => ({ value: r, label: r[0].toUpperCase() + r.slice(1) }))} />
                </label>
                <p className="pa-small">{ROLE_WORDS[role]}</p>
                <fieldset className="fl" style={{ border: 0, padding: 0, margin: 0 }}>
                  <span>It may</span>
                  <Check checked={readOnly} onChange={setReadOnly}>
                    <span>Only read (no changes, whatever the role)</span>
                  </Check>
                  {d.scopes.includes("offline_access") && (
                    <Check checked={scopes.includes("offline_access")} onChange={() => setScopes(scopes.includes("offline_access") ? scopes.filter((x) => x !== "offline_access") : [...scopes, "offline_access"])}>
                      <span>{SCOPE_WORDS.offline_access}</span>
                    </Check>
                  )}
                </fieldset>
                <p className="pa-small">
                  It acts as {d.me.email ?? "the owner"}, never above your role, and its changes go in the audit log. If your role changes, so does what it can do.
                </p>
              </>
            ) : !d.agents_on ? (
              <Callout tone="bad" title="Agents are off">Working as an agent needs the chronos engine on this server. Connect it as yourself instead.</Callout>
            ) : !d.agents.length ? (
              <Callout title="Make an agent first">
                The app works as one of this project&apos;s agents. <Link href="/agents/agents/" style={{ textDecoration: "underline" }}>Add an agent</Link>, then connect again.
              </Callout>
            ) : (
              <>
                <label className="fl">
                  <span>Works as agent</span>
                  <Select mono value={agent} onChange={setAgent} options={d.agents.map((a) => ({ value: a.name, label: `${a.name} (${a.policy ?? "default policy"})` }))} />
                </label>
                <fieldset className="fl" style={{ border: 0, padding: 0, margin: 0 }}>
                  <span>It may</span>
                  {d.scopes.map((s) => (
                    <Check key={s} checked={scopes.includes(s)} disabled={s === "agent"} onChange={() => setScopes(scopes.includes(s) ? scopes.filter((x) => x !== s) : [...scopes, s])}>
                      <span>{SCOPE_WORDS[s] ?? s}</span>
                    </Check>
                  ))}
                </fieldset>
                <p className="pa-small">
                  It can never approve, reject or undo a change. Disconnect it any time under Agents, Connected apps.
                </p>
              </>
            )}
            {err && <Callout tone="bad" title="Couldn't answer">{err}</Callout>}
            <div className="pa-decide">
              <Btn disabled={busy} onClick={() => void decide(false)}>Deny</Btn>
              <Btn kind="primary" disabled={busy || (mode === "agent" && !agentReady)} onClick={() => void decide(true)}>
                {busy ? "Connecting…" : "Approve"}
              </Btn>
            </div>
          </>
        )}
      </div>
    </main>
  );
}
