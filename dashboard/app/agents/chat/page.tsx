"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Empty, Failed, PageHead, Pill, useConfirm, useToast } from "@/components/ui";
import { ApiError, api, call } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago } from "@/lib/format";

type Fn = { name: string; runtime: string; disabled: boolean };
type Thread = { id: string; agent: string; user_id: string; title: string | null; updated_at: number; messages?: Message[] };
type Message = {
  id: string;
  role: "user" | "assistant";
  content: string;
  status: string;
  run_id: string | null;
  error: string | null;
  created_at: number;
};
type Step = { kind: "text" | "tool"; label: string; bad?: boolean };

const TONE: Record<string, string> = { working: "info-p", done: "ok-p", held: "held", rejected: "bad-p", failed: "bad-p", expired: "" };
const q = (s: string) => encodeURIComponent(s);

/** Reads an SSE response, calling `on(name, data)` for each event. */
async function readEvents(res: Response, on: (name: string, data: any) => void) {
  const reader = res.body!.getReader();
  const dec = new TextDecoder();
  let buf = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (value) buf += dec.decode(value, { stream: true });
    let i;
    while ((i = buf.indexOf("\n\n")) >= 0) {
      const block = buf.slice(0, i);
      buf = buf.slice(i + 2);
      let name = "message";
      let data = "";
      for (const line of block.split("\n")) {
        if (line.startsWith("event:")) name = line.slice(6).trim();
        else if (line.startsWith("data:")) data += line.slice(5).trimStart();
      }
      if (!data) continue;
      try {
        on(name, JSON.parse(data));
      } catch {
        on(name, data);
      }
    }
    if (done) return;
  }
}

function Conversation({ thread, user, onChanged }: { thread: string; user: string; onChanged: () => void }) {
  const { admin } = useCan();
  const t = useApi<Thread>(`/chat/v1/threads/${q(thread)}?user_id=${q(user)}`, 4000);
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [steps, setSteps] = useState<Step[]>([]);
  const toast = useToast();
  const end = useRef<HTMLDivElement>(null);
  const messages = t.data?.messages ?? [];
  useEffect(() => end.current?.scrollIntoView({ block: "end" }), [messages.length, steps.length]);
  const working = messages.some((m) => m.status === "working");
  const send = async () => {
    const content = text.trim();
    if (!content) return;
    setSending(true);
    setSteps([]);
    try {
      const res = await call(`/chat/v1/threads/${q(thread)}/messages`, {
        method: "POST",
        body: { content, user_id: user },
        headers: { accept: "text/event-stream" },
      });
      setText("");
      await readEvents(res, (name, d) => {
        if (name === "message") void t.reload();
        if (name === "text") setSteps((s) => [...s, { kind: "text", label: d.text }]);
        if (name === "tool") setSteps((s) => [...s, { kind: "tool", label: d.name, bad: !!d.is_error }]);
        if (name === "error") toast.bad(d.message || "The stream stopped");
      });
    } catch (e) {
      toast.bad((e as ApiError).message);
    } finally {
      setSending(false);
      setSteps([]);
      await t.reload();
      onChanged();
    }
  };
  return (
    <div className="card" style={{ display: "flex", flexDirection: "column", minHeight: 420 }}>
      <Failed error={t.error} what="the thread" />
      <div style={{ flex: 1, overflow: "auto", padding: "var(--space-4)", display: "flex", flexDirection: "column", gap: "var(--space-3)" }}>
        {t.data && !messages.length && <Empty icon="bot" title="No messages yet">Say something to {t.data.agent}.</Empty>}
        {messages.map((m) => (
          <div key={m.id} style={{ alignSelf: m.role === "user" ? "flex-end" : "flex-start", maxWidth: "78%" }}>
            <div className="muted" style={{ fontSize: "var(--text-xs)", marginBottom: 4, display: "flex", gap: 8, alignItems: "center" }}>
              <span>{m.role === "user" ? user : t.data?.agent}</span>
              {m.role === "assistant" && <Pill tone={TONE[m.status]}>{m.status}</Pill>}
              {m.run_id && <Link className="mono" href={`/agents/runs/?id=${q(m.run_id)}`}>{m.run_id}</Link>}
              <span title={new Date(m.created_at).toLocaleString()}>{ago(m.created_at)}</span>
            </div>
            <div
              className="panel"
              style={{ padding: "var(--space-3)", whiteSpace: "pre-wrap", background: m.role === "user" ? "var(--bg-surface-200)" : undefined }}
            >
              {m.content || (m.status === "working" ? <span className="muted">Working…</span> : <span className="muted">(no text)</span>)}
              {m.status === "held" && <div className="muted">Its changes wait for review in <Link href="/agents/approvals/">Approvals</Link>.</div>}
              {m.error && <div className="err">{m.error}</div>}
            </div>
          </div>
        ))}
        {sending && steps.length > 0 && (
          <div className="muted" style={{ fontSize: "var(--text-sm)" }} aria-live="polite">
            {steps.map((s, i) => (
              <div key={i}>{s.kind === "tool" ? <>Tool <code className="inline">{s.label}</code>{s.bad ? " failed" : ""}</> : s.label}</div>
            ))}
          </div>
        )}
        <div ref={end} />
      </div>
      {admin ? (
        <form
          className="toolbar"
          style={{ borderTop: "1px solid var(--border)", padding: "var(--space-3)" }}
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
        >
          <input
            className="in"
            style={{ flex: 1 }}
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder={working ? "Waiting for the reply…" : "Message"}
            aria-label="Message"
            disabled={sending || working}
          />
          <Btn kind="primary" icon="play" type="submit" disabled={sending || working || !text.trim()}>Send</Btn>
        </form>
      ) : (
        <div className="muted" style={{ padding: "var(--space-3)" }}>Admins can send messages here.</div>
      )}
    </div>
  );
}

export default function ChatPage() {
  const { project } = useProject();
  const { admin } = useCan();
  const [query, setQuery] = useQuery();
  const fns = useApi<{ functions: Fn[] }>(project.agents ? "/jobs/v1/functions" : null);
  const agents = (fns.data?.functions ?? []).filter((f) => f.runtime === "agent" && !f.disabled);
  const agent = query.get("agent") ?? agents[0]?.name ?? "";
  const user = query.get("user") ?? "";
  const thread = query.get("thread");
  const [userDraft, setUserDraft] = useState(user);
  useEffect(() => setUserDraft(user), [user]);
  const threads = useApi<{ threads: Thread[] }>(agent && user ? `/chat/v1/threads?agent=${q(agent)}&user_id=${q(user)}` : null, 8000);
  const toast = useToast();
  const confirm = useConfirm();
  const go = (next: Record<string, string | null>) => setQuery({ agent, user: user || null, thread, ...next });
  const start = async () => {
    try {
      const t = await api<Thread>("/chat/v1/threads", { method: "POST", body: { agent, user_id: user } });
      await threads.reload();
      go({ thread: t.id });
    } catch (e) {
      toast.bad((e as ApiError).message);
    }
  };
  const remove = async (id: string) => {
    if (!(await confirm({ title: "Delete this thread?", body: "Its messages go; its runs and jobs stay.", ok: "Delete", danger: true }))) return;
    try {
      await api(`/chat/v1/threads/${q(id)}?user_id=${q(user)}`, { method: "DELETE" });
      go({ thread: null });
      await threads.reload();
    } catch (e) {
      toast.bad((e as ApiError).message);
    }
  };
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead
        title="Chat"
        sub="Talk to a declared agent as one of your people. Each turn runs as that person, held to their rows, under the agent's merge policy."
      />
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={fns.error} what="declared agents" />
          {fns.data && !agents.length && (
            <Callout tone="info" title="No declared agents">
              Add <code className="inline">chat: true</code> to a <Link href="/agents/declared/">declared agent</Link>&apos;s file to chat with it.
            </Callout>
          )}
          {agents.length > 0 && (
            <form
              className="toolbar"
              onSubmit={(e) => {
                e.preventDefault();
                go({ user: userDraft.trim() || null, thread: null });
              }}
            >
              <select className="in mono" value={agent} onChange={(e) => go({ agent: e.target.value, thread: null })} aria-label="Agent" style={{ width: 220 }}>
                {agents.map((a) => <option key={a.name} value={a.name}>{a.name}</option>)}
              </select>
              <input className="in mono" style={{ width: 320 }} value={userDraft} onChange={(e) => setUserDraft(e.target.value)} placeholder="a person's user id" aria-label="User id" />
              <Btn type="submit" icon="users">As this person</Btn>
              <span className="sp" />
              {admin && user && <Btn kind="primary" icon="plus" onClick={() => void start()}>New thread</Btn>}
            </form>
          )}
          {agents.length > 0 && !user && (
            <Empty icon="users" title="Pick a person">
              Chat runs as one of your people: enter their user id (from <Link href="/auth/users/">Users</Link>). The agent sees only rows whose owner column holds it.
            </Empty>
          )}
          {user && (
            <div style={{ display: "grid", gridTemplateColumns: "260px 1fr", gap: "var(--space-4)", marginTop: "var(--space-4)" }}>
              <div className="card" style={{ alignSelf: "start" }}>
                <Failed error={threads.error} what="threads" />
                {(threads.data?.threads ?? []).map((t) => (
                  <div
                    key={t.id}
                    className="click"
                    role="button"
                    tabIndex={0}
                    onClick={() => go({ thread: t.id })}
                    onKeyDown={(e) => e.key === "Enter" && go({ thread: t.id })}
                    style={{ padding: "var(--space-3)", borderBottom: "1px solid var(--border)", display: "flex", gap: 8, alignItems: "center", background: t.id === thread ? "var(--bg-surface-200)" : undefined }}
                  >
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <div style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{t.title || "New thread"}</div>
                      <div className="muted" style={{ fontSize: "var(--text-xs)" }}>{ago(t.updated_at)}</div>
                    </div>
                    {admin && <Btn small iconOnly icon="trash" aria-label="Delete thread" onClick={(e) => { e.stopPropagation(); void remove(t.id); }} />}
                  </div>
                ))}
                {threads.data && !threads.data.threads.length && <div className="muted" style={{ padding: "var(--space-3)" }}>No threads with {agent} yet.</div>}
              </div>
              {thread ? (
                <Conversation thread={thread} user={user} onChanged={() => void threads.reload()} />
              ) : (
                <div className="card"><Empty icon="bot" title="Pick a thread">Or start a new one.</Empty></div>
              )}
            </div>
          )}
        </>
      )}
    </Frame>
  );
}
