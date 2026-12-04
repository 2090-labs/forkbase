"use client";

import { Branded } from "@/components/logos";
import "../../admin.css";
import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Copy, Empty, Failed, LoadingRows, Num, Pill, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Health, KeyList, Kpi, Kpis, SegBar } from "@/components/console";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type LinkedUser = { slack_user: string; team_id: string; linked_at: number; email: string | null; role: string | null; disabled: boolean | null };
type Message = { run: string; channel: string; status: string; error: string | null; updated_at: number };
type Status = { connection: string | null; channel: string | null; socket_mode: boolean; connected: boolean; users: LinkedUser[]; messages: Message[] };
type Code = { code: string; expires_at: number; role: string; decides: boolean };

/** The app's state as words, from what the server reported. */
function appState(s: Status | undefined) {
  if (!s) return null;
  if (!s.connection) return { ok: null, label: "Not set up", pill: <Pill>not set up</Pill> };
  if (!s.socket_mode) return { ok: null, label: "Posting only", pill: <Pill tone="held">posting only: no app-level token</Pill> };
  if (s.connected) return { ok: true, label: "Connected", pill: <Pill tone="ok-p">connected</Pill> };
  return { ok: false, label: "Connecting", pill: <Pill tone="held">connecting</Pill> };
}

const msgKind = (m: Message) => (m.status === "failed" ? "failed" : m.status === "final" ? "decided" : "waiting");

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
    <Card title={<Branded name="Your Slack account" brand="slack" size={17} />} actions={me ? <Btn small kind={code ? "default" : "primary"} icon="key" onClick={make} disabled={busy}>{code ? "New code" : "Get my link code"}</Btn> : null}>
      <p className="ad-note">
        Approve and Reject in Slack act as you, so your Slack account is linked to your team member once. Get a code, click Approve or
        Reject on any message in the approvals channel, and paste the code when Slack asks.
      </p>
      {!me ? (
        <Callout tone="info" title="You are signed in with the service key">Sign in with your own member key to link your Slack account: a decision in Slack is recorded as a person.</Callout>
      ) : code ? (
        <div className="ad-code">
          <Copy text={code.code} show={code.code} label="Copy the link code" />
          <span className="ad-note">Works once, until {when(code.expires_at)}. {code.decides ? "" : "Your role (viewer) links but can't approve or reject."}</span>
        </div>
      ) : null}
    </Card>
  );
}

function Setup({ s, reload }: { s: Status | undefined; reload: () => Promise<void> }) {
  const toast = useToast();
  const [name, setName] = useState("Forkbase");
  const [sending, setSending] = useState(false);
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
    setSending(true);
    try {
      const r = await api<{ channel: string }>("/gateway/v1/slack/test", { method: "POST" });
      toast.ok(`Sent to ${r.channel}`);
      void reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setSending(false);
    }
  };
  return (
    <Card title="Set up" flush>
      <ol className="ad-steps">
        <li className={s?.connection ? "done" : undefined}>
          <div className="ad-st">
            <b>Make your own Slack app</b> from a manifest. It uses Socket Mode, so this server needs no public URL.
            <div className="ad-row">
              <input className="in" value={name} onChange={(e) => setName(e.target.value)} aria-label="The app's name in Slack" maxLength={35} />
              <Btn small icon="download" onClick={manifest}>Download the manifest</Btn>
            </div>
            <div className="ad-note">At api.slack.com/apps: Create New App ▸ From a manifest, then Install to Workspace.</div>
          </div>
        </li>
        <li className={s?.socket_mode ? "done" : undefined}>
          <div className="ad-st">Copy the <b>Bot User OAuth Token</b> (xoxb-…), and under Basic Information make an <b>App-Level Token</b> with <code className="inline">connections:write</code> (xapp-…).</div>
        </li>
        <li className={s?.connection && s.channel ? "done" : undefined}>
          <div className="ad-st">
            Add a <Link href="/settings/connections/" style={{ textDecoration: "underline" }}>connection</Link> of kind Slack with both tokens and an <b>Approvals channel</b>. Invite the app to that channel if it is private.
          </div>
        </li>
        <li className={s?.messages.length ? "done" : undefined}>
          <div className="ad-st">
            <b>Send a test message</b> to the approvals channel.
            <div className="ad-row"><Btn small onClick={() => void test()} disabled={!s?.connection || sending}>{sending ? "Sending…" : "Send a test message"}</Btn></div>
          </div>
        </li>
      </ol>
    </Card>
  );
}

export default function SlackSettings() {
  const { admin } = useCan();
  const status = useApi<Status>(admin ? "/gateway/v1/slack" : null, 10000);
  const toast = useToast();
  const confirm = useConfirm();
  const s = status.data;
  const st = appState(s);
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
  const msgs = s?.messages ?? [];
  const mc = { waiting: 0, decided: 0, failed: 0 };
  for (const m of msgs) mc[msgKind(m)]++;
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Slack"
        facts={
          admin && s && st ? (
            <>
              <Health ok={st.ok} label={st.label} detail={s.connection ?? undefined} />
              <Fact label="Channel">{s.channel ?? "none"}</Fact>
              <Fact label="Linked">{num(s.users.length)}</Fact>
              {mc.failed > 0 && <Fact label="Failed posts" tone="bad">{num(mc.failed)}</Fact>}
              <span className="ov-meta">refreshes every 10s</span>
            </>
          ) : undefined
        }
      >
        {admin && <Link className="btn" href="/settings/connections/">Connections</Link>}
      </ConsoleHead>
      <p className="ad-note">Held runs posted to a channel with Approve and Reject. A click decides as the team member the Slack account is linked to, with the same checks and audit log as this dashboard.</p>
      {!admin ? (
        <LinkMine />
      ) : (
        <>
          <Failed error={status.error} what="the Slack app" />
          <Kpis label="Slack">
            <Kpi label="Linked accounts" value={s ? <Num n={s.users.length} /> : "—"} sub={s ? `${num(s.users.filter((u) => u.disabled || !u.email).length)} without an active member` : "…"} />
            <Kpi label="Waiting in Slack" tone={mc.waiting ? "warn" : undefined} value={s ? <Num n={mc.waiting} /> : "—"} sub="of recent messages" href="/agents/approvals/" />
            <Kpi label="Decided" value={s ? <Num n={mc.decided} /> : "—"} sub="of recent messages" />
            <Kpi label="Failed to post" tone={mc.failed ? "bad" : undefined} value={s ? <Num n={mc.failed} /> : "—"} sub="of recent messages" />
          </Kpis>
          <div className="ov-grid">
            <Setup s={s} reload={status.reload} />
            <div className="ad-side">
              <Card title="The app" actions={st?.pill} flush>
                {!s ? (
                  <div className="ov-card-b"><div className="ov-skel" style={{ height: 96 }} /></div>
                ) : (
                  <KeyList
                    rows={[
                      { k: "Connection", v: s.connection ? <Link href="/settings/connections/">{s.connection}</Link> : <span className="muted">none</span> },
                      { k: "Channel", v: s.channel ?? <span className="muted">none</span> },
                      { k: "Socket Mode", v: s.socket_mode ? "on" : "off: no app-level token", plain: true },
                      { k: "Socket", v: !s.socket_mode ? "not used" : s.connected ? "open" : "connecting", plain: true },
                    ]}
                  />
                )}
              </Card>
              <LinkMine />
            </div>
          </div>
          <div className="ov-grid">
            <Card title="Recent messages" count={s ? num(msgs.length) : undefined} flush>
              <div className="scroll" tabIndex={0} role="region" aria-label="Recent Slack messages">
                <table className="ov-table ad-table">
                  <thead><tr><th>Run</th><th>Channel</th><th className="right">Updated</th><th className="right">State</th></tr></thead>
                  {!s ? <LoadingRows cols={4} /> : (
                    <tbody>
                      {msgs.map((m) => (
                        <tr key={m.run}>
                          <td>
                            <Link className="mono" href={`/agents/runs/?id=${m.run}`}>{m.run}</Link>
                            {m.error && <div className="sub" title={m.error}>{m.error}</div>}
                          </td>
                          <td className="mono muted">{m.channel}</td>
                          <td className="right muted num" title={when(m.updated_at)}>{ago(m.updated_at)}</td>
                          <td className="right">
                            {m.status === "failed" ? <span title={m.error ?? ""}><Pill tone="bad-p">failed</Pill></span> : m.status === "final" ? <Pill tone="ok-p">decided</Pill> : <Pill tone="held">{m.status === "posted" ? "waiting" : m.status}</Pill>}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  )}
                </table>
                {s && !msgs.length && <Empty icon="check" title="Nothing posted yet">A run its merge policy holds is posted here once the app is set up.</Empty>}
              </div>
            </Card>
            <Card title="Messages by state" count={s ? num(msgs.length) : undefined}>
              <SegBar
                parts={[
                  { key: "waiting", label: "Waiting", n: mc.waiting, color: "var(--warning)" },
                  { key: "decided", label: "Decided", n: mc.decided, color: "var(--success)" },
                  { key: "failed", label: "Failed", n: mc.failed, color: "var(--destructive)" },
                ]}
              />
            </Card>
          </div>
          <Card title="Linked accounts" count={s ? num(s.users.length) : undefined} flush>
            <div className="scroll" tabIndex={0} role="region" aria-label="Linked Slack accounts">
              <table className="ov-table ad-table">
                <thead><tr><th>Slack account</th><th>Team member</th><th className="right">Linked</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                {!s ? <LoadingRows cols={4} /> : (
                  <tbody>
                    {s.users.map((u) => (
                      <tr key={u.slack_user}>
                        <td><div className="t mono">{u.slack_user}</div><div className="sub mono">{u.team_id}</div></td>
                        <td>
                          <div className="t">{u.email ?? <span className="muted">removed member</span>}</div>
                          <div className="sub">{u.disabled ? "turned off" : u.role}</div>
                        </td>
                        <td className="right muted num" title={when(u.linked_at)}>{ago(u.linked_at)}</td>
                        <td className="right"><Btn small kind="ghost" onClick={() => unlink(u)}>Unlink</Btn></td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {s && !s.users.length && <Empty icon="users" title="No linked accounts">Each member links their own, from this page.</Empty>}
            </div>
          </Card>
        </>
      )}
    </Frame>
  );
}
