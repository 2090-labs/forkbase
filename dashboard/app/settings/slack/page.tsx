"use client";

import { Branded } from "@/components/logos";
import "../../admin.css";
import "../../agents-core.css";
import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Copy, Empty, Failed, Kv, Num, Pill, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, Summary, useSteps, useWide } from "@/components/inbox";
import { Card, ConsoleHead, Fact, Health, KeyList, Kpi, Kpis, SegBar } from "@/components/console";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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
    <Card title={<Branded name="Your Slack account" brand="slack" size={17} />} info="Approve and Reject in Slack act as you, so link your Slack account to your team member once. Get a code, click Approve or Reject on any message in the approvals channel, and paste the code when Slack asks." actions={me ? <Btn small kind={code ? "default" : "primary"} icon="key" onClick={make} disabled={busy}>{code ? "New code" : "Get my link code"}</Btn> : null}>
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
  const [q, setQ] = useQuery();
  const tab = q.get("tab") === "users" ? "users" : "messages";
  const open = q.get("id");
  const wide = useWide();
  const ids = tab === "users" ? (s?.users ?? []).map((u) => u.slack_user) : msgs.map((m) => m.run);
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(ids, open, go);
  const msgPill = (m: Message) => (m.status === "failed" ? <Pill tone="bad-p">failed</Pill> : m.status === "final" ? <Pill tone="ok-p">decided</Pill> : <Pill tone="held">{m.status === "posted" ? "waiting" : m.status}</Pill>);

  const head = (
    <>
      <ConsoleHead
        title="Slack"
        info="Held runs go to a channel with Approve and Reject. A click decides as the linked team member, with the same checks and audit log as this dashboard. Refreshes every 10s."
        facts={
          admin && s && st ? (
            <>
              <Health ok={st.ok} label={st.label} detail={s.connection ?? undefined} />
              <Fact label="Channel">{s.channel ?? "none"}</Fact>
              <Fact label="Linked">{num(s.users.length)}</Fact>
              {mc.failed > 0 && <Fact label="Failed posts" tone="bad">{num(mc.failed)}</Fact>}
            </>
          ) : undefined
        }
      >
        {admin && <Link className="btn" href="/settings/connections/">Connections</Link>}
      </ConsoleHead>
      {admin && <Failed error={status.error} what="the Slack app" />}
    </>
  );

  if (!admin)
    return (
      <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
        {head}
        <LinkMine />
      </Frame>
    );

  const queue = (
    <Queue
      label={tab === "users" ? "Linked accounts" : "Recent messages"}
      head={
        <div className="rn-tabs">
          <Tabs
            small
            label="Show"
            value={tab}
            onChange={(t) => setQ({ tab: t === "messages" ? null : t, id: null }, false)}
            tabs={[
              { id: "messages", label: "Messages", n: s ? msgs.length : null },
              { id: "users", label: "Linked accounts", n: s ? s.users.length : null },
            ]}
          />
        </div>
      }
      loading={!s && !status.error}
      empty={
        status.error ? (
          <Empty icon="check" title="Nothing to show">This server has no Slack app.</Empty>
        ) : s && tab === "messages" && !msgs.length ? (
          <Empty icon="check" title="Nothing posted yet">A run its merge policy holds is posted here once the app is set up.</Empty>
        ) : s && tab === "users" && !s.users.length ? (
          <Empty icon="users" title="No linked accounts">Each member links their own, from this page.</Empty>
        ) : null
      }
      foot={<><span>{tab === "users" ? `${num(s?.users.length ?? 0)} linked` : `${num(msgs.length)} recent messages`}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move</span></>}
    >
      {tab === "messages"
        ? msgs.map((m) => (
            <Item
              key={m.run}
              on={open === m.run}
              onOpen={() => go(m.run)}
              mono
              title={m.run}
              meta={<>{msgPill(m)}<span className="mono muted">{m.channel}</span>{m.error && <span className="bad ellipsis" title={m.error}>{m.error}</span>}</>}
              aside={<span className="muted num" title={when(m.updated_at)}>{ago(m.updated_at)}</span>}
            />
          ))
        : (s?.users ?? []).map((u) => (
            <Item
              key={u.slack_user}
              on={open === u.slack_user}
              onOpen={() => go(u.slack_user)}
              title={u.email ?? <span className="muted">removed member</span>}
              meta={<><span className="mono muted">{u.slack_user}</span>{u.disabled ? <Pill>turned off</Pill> : u.role && <Pill>{u.role}</Pill>}</>}
              aside={<span className="muted num" title={when(u.linked_at)}>{ago(u.linked_at)}</span>}
            />
          ))}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Slack">
        <Kpi label="Linked accounts" value={s ? <Num n={s.users.length} /> : "—"} sub={s ? `${num(s.users.filter((u) => u.disabled || !u.email).length)} without an active member` : "…"} />
        <Kpi label="Waiting in Slack" tone={mc.waiting ? "warn" : undefined} value={s ? <Num n={mc.waiting} /> : "—"} sub="of recent messages" href="/agents/approvals/" />
        <Kpi label="Decided" value={s ? <Num n={mc.decided} /> : "—"} sub="of recent messages" />
        <Kpi label="Failed to post" tone={mc.failed ? "bad" : undefined} value={s ? <Num n={mc.failed} /> : "—"} sub="of recent messages" />
      </Kpis>
      <Setup s={s} reload={status.reload} />
      <div className="apv-sum-grid">
        <Card title="The app" actions={st?.pill} flush>
          {!s ? (
            status.error ? <p className="muted ag-pad">Not available on this server.</p> : <div className="ov-card-b"><div className="ov-skel" style={{ height: 96 }} /></div>
          ) : (
            <KeyList
              rows={[
                { k: "Connection", v: s.connection ? <Link href={`/settings/connections/?name=${encodeURIComponent(s.connection)}`}>{s.connection}</Link> : <span className="muted">none</span> },
                { k: "Channel", v: s.channel ?? <span className="muted">none</span> },
                { k: "Socket Mode", v: s.socket_mode ? "on" : "off: no app-level token", plain: true },
                { k: "Socket", v: !s.socket_mode ? "not used" : s.connected ? "open" : "connecting", plain: true },
              ]}
            />
          )}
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
      <LinkMine />
    </Summary>
  );

  const msg = tab === "messages" ? msgs.find((m) => m.run === open) ?? null : null;
  const user = tab === "users" ? s?.users.find((u) => u.slack_user === open) ?? null : null;
  const pane = (w: boolean) => (
    <Pane
      open={!!(msg || user)}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title={msg ? "Message" : user ? user.email ?? user.slack_user : ""}
      head={msg ? msgPill(msg) : user?.disabled ? <Pill>turned off</Pill> : null}
      foot={
        msg ? (
          <><span className="sp" /><Link className="btn btn-primary" href={`/agents/runs/?id=${msg.run}`}>Open the run</Link></>
        ) : user ? (
          <><span className="sp" /><Btn kind="danger" onClick={() => void unlink(user)}>Unlink</Btn></>
        ) : undefined
      }
      {...steps}
    >
      {msg && (
        <>
          {msg.error && <Callout tone="bad" title="Not posted">{msg.error}</Callout>}
          <Kv rows={[["Run", <Link key="r" className="mono" href={`/agents/runs/?id=${msg.run}`}>{msg.run}</Link>], ["Channel", <span key="c" className="mono">{msg.channel}</span>], ["Updated", <span key="u" title={when(msg.updated_at)}>{ago(msg.updated_at)}</span>]]} />
        </>
      )}
      {user && (
        <Kv
          rows={[
            ["Slack account", <span key="s" className="mono">{user.slack_user}</span>],
            ["Workspace", <span key="t" className="mono">{user.team_id}</span>],
            ["Team member", user.email ?? <span className="muted">removed member</span>],
            ["Role", user.disabled ? "turned off" : user.role ?? "none"],
            ["Linked", <span key="l" title={when(user.linked_at)}>{ago(user.linked_at)}</span>],
          ]}
        />
      )}
    </Pane>
  );

  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {msg || user ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
    </Frame>
  );
}
