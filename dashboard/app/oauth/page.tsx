"use client";

import { useSearchParams } from "next/navigation";
import { useEffect, useState } from "react";
import Link from "next/link";
import { Btn, Callout, Icon } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";

type Pending = {
  client: { id: string; name: string };
  redirect_uri: string;
  returns_to: string | null;
  scopes: string[];
  agents: { name: string; policy: string | null }[];
  agents_on: boolean;
};

const SCOPE_WORDS: Record<string, string> = {
  agent: "Read the data and propose changes as the agent below. Its merge policy decides what merges; anything else waits for a person.",
  jobs: "See functions and jobs, and start jobs.",
  offline_access: "Stay connected after an hour without asking again (until you disconnect it).",
};

/** The consent page an MCP client's sign-in lands on: who asks, where it goes back to, as which agent. */
export default function Consent() {
  const q = useSearchParams();
  const request = q.get("request") ?? "";
  const p = useApi<Pending>(request ? `/oauth/request?request=${encodeURIComponent(request)}` : null);
  const [agent, setAgent] = useState("");
  const [scopes, setScopes] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    document.title = "Connect an app · Chronobase";
  }, []);
  useEffect(() => {
    if (!p.data) return;
    setScopes(p.data.scopes);
    if (!agent && p.data.agents.length) setAgent(p.data.agents[0].name);
  }, [p.data]); // eslint-disable-line react-hooks/exhaustive-deps
  const decide = async (approve: boolean) => {
    setBusy(true);
    setErr(null);
    try {
      const r = await api<{ redirect: string }>("/oauth/consent", { method: "POST", body: { request, approve, agent, scopes } });
      window.location.assign(r.redirect);
    } catch (e: any) {
      setErr(e.message);
      setBusy(false);
    }
  };
  const d = p.data;
  return (
    <main className="signin">
      <div className="box">
        <span className="logo" role="img" aria-label="Chronobase">
          <Icon name="logo" />
        </span>
        {!request && <Callout tone="bad" title="Nothing to approve">Open this page from the app that is connecting.</Callout>}
        {p.error && <Callout tone="bad" title="This request can't be approved">{p.error.message}</Callout>}
        {d && (
          <>
            <div>
              <h1>{d.client.name} wants to connect</h1>
              <p>
                It returns to <code className="inline">{d.returns_to ?? d.redirect_uri}</code>. Only approve an app you started connecting yourself.
              </p>
            </div>
            {!d.agents_on ? (
              <Callout tone="bad" title="Agents are off">MCP clients work as an agent, and agents need the chronos engine on this server.</Callout>
            ) : !d.agents.length ? (
              <Callout title="Make an agent first">
                The app works as one of this project&apos;s agents. <Link href="/agents/agents/" style={{ textDecoration: "underline" }}>Add an agent</Link>, then connect again.
              </Callout>
            ) : (
              <>
                <label className="fl">
                  <span>Works as agent</span>
                  <select className="in mono" value={agent} onChange={(e) => setAgent(e.target.value)}>
                    {d.agents.map((a) => (
                      <option key={a.name} value={a.name}>
                        {a.name} ({a.policy ?? "default policy"})
                      </option>
                    ))}
                  </select>
                </label>
                <fieldset className="fl" style={{ border: 0, padding: 0, margin: 0 }}>
                  <span>It may</span>
                  {d.scopes.map((s) => (
                    <label key={s} className="check" style={{ alignItems: "flex-start" }}>
                      <input
                        type="checkbox"
                        checked={scopes.includes(s)}
                        disabled={s === "agent"}
                        onChange={() => setScopes(scopes.includes(s) ? scopes.filter((x) => x !== s) : [...scopes, s])}
                      />
                      <span>{SCOPE_WORDS[s] ?? s}</span>
                    </label>
                  ))}
                </fieldset>
                <p className="muted" style={{ fontSize: "var(--text-sm)" }}>
                  It can never approve, reject or undo a change. Disconnect it any time under Agents, Connected apps.
                </p>
              </>
            )}
            {err && <Callout tone="bad" title="Couldn't answer">{err}</Callout>}
            <div className="gap2" style={{ justifyContent: "flex-end" }}>
              <Btn disabled={busy} onClick={() => void decide(false)}>Deny</Btn>
              <Btn kind="primary" disabled={busy || !agent || !d.agents_on} onClick={() => void decide(true)}>
                {busy ? "Connecting…" : "Approve"}
              </Btn>
            </div>
          </>
        )}
      </div>
    </main>
  );
}
