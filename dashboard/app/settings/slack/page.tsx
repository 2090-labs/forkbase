"use client";

import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Copy, Empty, Failed, Kv, LoadingRows, PageHead, Pill, useConfirm, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

type LinkedUser = { slack_user: string; team_id: string; linked_at: number; email: string | null; role: string | null; disabled: boolean | null };
type Message = { run: string; channel: string; status: string; error: string | null; updated_at: number };
type Status = { connection: string | null; channel: string | null; socket_mode: boolean; connected: boolean; users: LinkedUser[]; messages: Message[] };
type Code = { code: string; expires_at: number; role: string; decides: boolean };

/** The member's own link code: what a Slack account is linked with, once. */
function LinkMine() {
  const { project } = useProject();
  const toast = useToast();
  const [code, setCode] = useState<Code | null>(null);
  const [busy, setBusy] = useState(false);
  const me = project.me;
  const make = async () => {
    setBusy(true);
    try {
      setCode(await api<Code>("/gateway/v1/slack/link", { method: "POST" }));
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="panel" style={{ marginBottom: 16 }}>
      <h2>Link your Slack account</h2>
      <p className="muted">
        Approve and Reject in Slack act as you, so your Slack account is linked to your team member once. Press the button,
        then click Approve or Reject on any message in the approvals channel and paste the code when Slack asks.
      </p>
      {!me ? (
        <Callout tone="info" title="You are signed in with the service key">Sign in with your own member key to link your Slack account: a decision in Slack is recorded as a person.</Callout>
      ) : (
        <>
          <Btn kind="primary" icon="key" onClick={make} disabled={busy}>{code ? "Get a new code" : "Get my link code"}</Btn>
          {code && (
            <div style={{ marginTop: 12 }}>
              <Copy text={code.code} show={code.code} label="Copy the link code" />
              <p className="muted">Works once, until {when(code.expires_at)}. {code.decides ? "" : "Your role (viewer) links but can't approve or reject."}</p>
            </div>
          )}
        </>
      )}
    </section>
  );
}

function Setup({ s, reload }: { s: Status | undefined; reload: () => Promise<void> }) {
  const toast = useToast();
  const [name, setName] = useState("Forkbase");
  const manifest = async () => {
    try {
      const m = await api(`/gateway/v1/slack/manifest?name=${encodeURIComponent(name.trim() || "Forkbase")}`);
      const url = URL.createObjectURL(new Blob([JSON.stringify(m, null, 2)], { type: "application/json" }));
      const a = Object.assign(document.createElement("a"), { href: url, download: "slack-app-manifest.json" });
      a.click();
      URL.revokeObjectURL(url);
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const test = async () => {
    try {
      const r = await api<{ channel: string }>("/gateway/v1/slack/test", { method: "POST" });
      toast.ok(`Sent to ${r.channel}`);
      void reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const state = !s ? null : !s.connection ? (
    <Pill>not set up</Pill>
  ) : !s.socket_mode ? (
    <Pill tone="held">posting only: no app-level token</Pill>
  ) : s.connected ? (
    <Pill tone="ok-p">connected</Pill>
  ) : (
    <Pill tone="held">connecting</Pill>
  );
  return (
    <section className="panel" style={{ marginBottom: 16 }}>
      <h2>The app</h2>
      <Kv
        rows={[
          ["State", state ?? "…"],
          ["Connection", s?.connection ? <Link href="/settings/connections/">{s.connection}</Link> : "none"],
          ["Approvals channel", s?.channel ? <span className="mono">{s.channel}</span> : "none"],
        ]}
      />
      <ol style={{ paddingLeft: 20, display: "grid", gap: 10, listStyle: "decimal" }}>
        <li>
          Make your own Slack app from a manifest: it uses Socket Mode, so this server needs no public URL.{" "}
          <input className="in" style={{ width: 180 }} value={name} onChange={(e) => setName(e.target.value)} aria-label="The app's name in Slack" maxLength={35} />{" "}
          <Btn small icon="download" onClick={manifest}>Download the manifest</Btn>
          <div className="muted">At api.slack.com/apps: Create New App ▸ From a manifest, then Install to Workspace.</div>
        </li>
        <li>Copy the <b>Bot User OAuth Token</b> (xoxb-…), and under Basic Information make an <b>App-Level Token</b> with <code className="inline">connections:write</code> (xapp-…).</li>
        <li>
          Add a <Link href="/settings/connections/">connection</Link> of kind Slack with both tokens and an <b>Approvals channel</b>. Invite the app to that
          channel if it is private.
        </li>
        <li>
          <Btn small onClick={test} disabled={!s?.connection}>Send a test message</Btn>
        </li>
      </ol>
    </section>
  );
}

export default function SlackSettings() {
  const { admin } = useCan();
  const status = useApi<Status>(admin ? "/gateway/v1/slack" : null, 10000);
  const toast = useToast();
  const confirm = useConfirm();
  const s = status.data;
  const unlink = async (u: LinkedUser) => {
    if (!(await confirm({ title: `Unlink ${u.email ?? u.slack_user}?`, body: "Their clicks in Slack stop deciding runs until they link again.", ok: "Unlink", danger: true }))) return;
    try {
      await api(`/gateway/v1/slack/users/${encodeURIComponent(u.slack_user)}`, { method: "DELETE" });
      toast.ok("Unlinked");
      void status.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <PageHead
        title="Slack"
        sub="Held runs posted to a channel with Approve and Reject. A click decides as the team member the Slack account is linked to, with the same checks and audit log as this dashboard."
      />
      <LinkMine />
      {admin && (
        <>
          <Failed error={status.error} what="the Slack app" />
          <Setup s={s} reload={status.reload} />
          <h2 className="sec" style={{ margin: "24px 0 8px" }}>Linked accounts</h2>
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Linked Slack accounts">
              <table>
                <thead><tr><th>Slack account</th><th>Team member</th><th>Linked</th><th className="right" /></tr></thead>
                {!s ? <LoadingRows cols={4} /> : (
                  <tbody>
                    {s.users.map((u) => (
                      <tr key={u.slack_user}>
                        <td className="mono">{u.slack_user}<div className="sub">{u.team_id}</div></td>
                        <td>
                          <div className="t">{u.email ?? "removed member"}</div>
                          <div className="sub">{u.disabled ? "disabled" : u.role}</div>
                        </td>
                        <td className="muted num" title={when(u.linked_at)}>{ago(u.linked_at)}</td>
                        <td className="right"><Btn small kind="ghost" onClick={() => unlink(u)}>Unlink</Btn></td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {s && !s.users.length && <Empty icon="users" title="No linked accounts">Each member links their own, from this page.</Empty>}
            </div>
          </div>
          <h2 className="sec" style={{ margin: "24px 0 8px" }}>Recent messages</h2>
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Recent Slack messages">
              <table>
                <thead><tr><th>Run</th><th>Channel</th><th>When</th><th className="right">State</th></tr></thead>
                {!s ? <LoadingRows cols={4} /> : (
                  <tbody>
                    {s.messages.map((m) => (
                      <tr key={m.run}>
                        <td><Link className="mono" href={`/agents/runs/?id=${m.run}`}>{m.run}</Link></td>
                        <td className="mono">{m.channel}</td>
                        <td className="muted num" title={when(m.updated_at)}>{ago(m.updated_at)}</td>
                        <td className="right">
                          {m.status === "failed" ? <span title={m.error ?? ""}><Pill tone="bad-p">failed</Pill></span> : m.status === "final" ? <Pill tone="ok-p">decided</Pill> : <Pill tone="held">{m.status === "posted" ? "waiting" : m.status}</Pill>}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {s && !s.messages.length && <Empty icon="check" title="Nothing posted yet">A run its merge policy holds is posted here once the app is set up.</Empty>}
            </div>
          </div>
        </>
      )}
    </Frame>
  );
}
