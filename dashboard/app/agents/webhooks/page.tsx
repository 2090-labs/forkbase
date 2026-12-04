"use client";

import "../../agents-core.css";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Num, Pill, Secret, Sheet, useConfirm, useToast } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, Spark } from "@/components/console";
import { countBy, perDay } from "@/components/agents-core-kit";
import { AgentEvent, api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Hook = { id: string; url: string; events: string[]; created_at: number };

const VERIFY = `// header forkbase-signature: t=<unix seconds>,v1=<hex>
// v1 = HMAC-SHA256(secret, \`\${t}.\${rawBody}\`)
import { createHmac, timingSafeEqual } from 'node:crypto'

const [t, v1] = req.headers['forkbase-signature'].split(',').map((p) => p.split('=')[1])
const want = createHmac('sha256', process.env.WEBHOOK_SECRET).update(\`\${t}.\${rawBody}\`).digest('hex')
const ok = timingSafeEqual(Buffer.from(want), Buffer.from(v1)) && Math.abs(Date.now() / 1000 - Number(t)) < 300`;

/** The server's rule: `*`, the exact type, or `prefix.*`. */
const matches = (filter: string, type: string) => filter === "*" || filter === type || (filter.endsWith(".*") && type.startsWith(filter.slice(0, -1)));

const WEEK = 7 * 86_400_000;
const EVENTS = 1000;

export default function Webhooks() {
  const { project } = useProject();
  const hooks = useApi<{ webhooks: Hook[] }>(project.agents ? "/agents/v1/webhooks" : null);
  // agent events of the last 7 days (the server lists them oldest first, at most 1000)
  const [since] = useState(() => Date.now() - WEEK);
  const ev = useApi<{ events: AgentEvent[] }>(project.agents ? `/agents/v1/events?after=${since}&limit=${EVENTS}` : null, 30000);
  const [making, setMaking] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const list = hooks.data?.webhooks ?? [];
  const events = ev.data?.events ?? [];
  const capped = events.length >= EVENTS;
  const types = useMemo(() => countBy(events, (e) => e.type), [events]);
  const days = useMemo(() => perDay(events.map((e) => e.created_at), 7), [events]);
  const unheard = types.filter(([t]) => !list.some((h) => h.events.some((f) => matches(f, t))));
  const remove = async (h: Hook) => {
    if (!(await confirm({ title: "Delete this webhook?", body: <>Nothing more is sent to <code className="inline">{h.url}</code>.</>, ok: "Delete", danger: true }))) return;
    try {
      await api(`/agents/v1/webhooks/${h.id}`, { method: "DELETE" });
      toast.ok("Webhook deleted");
      void hooks.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const copy = (text: string, what: string) => {
    void navigator.clipboard?.writeText(text);
    toast.ok(`Copied ${what}`);
  };
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <ConsoleHead
        title="Webhooks"
        facts={
          project.agents && hooks.data ? (
            <>
              <Fact label="Endpoints">{num(list.length)}</Fact>
              {ev.data && <Fact label={capped ? "Events, 7d (first 1,000)" : "Events, 7d"}>{num(events.length)}</Fact>}
              <span className="ov-meta">Signed with HMAC-SHA256, retried with backoff</span>
            </>
          ) : undefined
        }
      >
        {project.agents && <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New webhook</Btn>}
      </ConsoleHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={hooks.error} what="webhooks" />
          <Kpis label="Webhooks">
            <Kpi label="Endpoints" value={hooks.data ? <Num n={list.length} /> : "—"} sub={hooks.data ? `${num(list.filter((h) => h.events.includes("*")).length)} take every event` : "…"} />
            <Kpi label="Agent events, 7 days" value={ev.data ? <Num n={events.length} /> : "—"} sub={ev.data ? `${num(days[days.length - 1])} today${capped ? ", first 1,000 shown" : ""}` : "…"} spark={<Spark values={days} />} href="/logs/?src=agents" />
            <Kpi label="Event types seen" value={ev.data ? <Num n={types.length} /> : "—"} sub={ev.data && hooks.data ? (unheard.length ? `${num(unheard.length)} with no endpoint` : "every one has an endpoint") : "…"} tone={ev.data && hooks.data && list.length && unheard.length ? "warn" : undefined} />
          </Kpis>
          <div className="ov-grid">
            <Card title="Endpoints" count={hooks.data ? num(list.length) : undefined} flush>
              <div className="scroll" tabIndex={0} role="region" aria-label="Webhooks">
                <table className="ag-table">
                  <thead><tr><th>Endpoint</th><th>Events</th><th className="right">Matched, 7d</th><th className="right">Created</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                  {!hooks.data ? (
                    <LoadingRows cols={5} rows={2} />
                  ) : (
                    <tbody>
                      {list.map((h) => {
                        const hit = ev.data ? events.filter((e) => h.events.some((f) => matches(f, e.type))).length : null;
                        return (
                          <tr key={h.id}>
                            <td>
                              <div className="t mono ellipsis ag-intent" title={h.url}>{h.url}</div>
                              <div className="sub"><span className="mono">{h.id}</span></div>
                            </td>
                            <td><span className="gap2">{h.events.map((e) => <Pill key={e}><span className="mono">{e}</span></Pill>)}</span></td>
                            <td className="right num muted">{hit === null ? "…" : num(hit)}</td>
                            <td className="right muted num" title={when(h.created_at)}>{ago(h.created_at)}</td>
                            <td className="right">
                              <span className="ag-acts">
                                <Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy ${h.url}`} onClick={() => copy(h.url, h.url)} />
                                <Btn kind="danger" small onClick={() => void remove(h)}>Delete</Btn>
                              </span>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  )}
                </table>
                {hooks.data && !list.length && <Empty icon="hook" title="No webhooks yet">Send run.held to your own service, or effect.* to whatever acts on merges.</Empty>}
              </div>
              <div className="tfoot">
                <span>Matched counts events of the last 7 days each endpoint&apos;s filters take</span>
              </div>
            </Card>
            <div className="ag-side">
              <Card title="Events by type, 7 days" count={ev.data ? num(types.length) : undefined} flush>
                {ev.error ? (
                  <div className="ag-pad"><Failed error={ev.error} what="the events" /></div>
                ) : ev.data ? (
                  types.length ? (
                    <BarList labelWidth="15ch" rows={types.slice(0, 10).map(([t, k]) => ({ key: t, label: <span className="mono" title={unheard.some(([u]) => u === t) ? "No endpoint takes it" : undefined}>{t}</span>, n: k, color: unheard.some(([u]) => u === t) ? "var(--fg-muted)" : "var(--violet)" }))} />
                  ) : (
                    <p className="muted ag-pad">No agent events in the last 7 days.</p>
                  )
                ) : (
                  <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
                )}
              </Card>
            </div>
          </div>
          <Card title="Check the signature" flush actions={<Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the check" onClick={() => copy(VERIFY, "the check")} />}>
            <pre className="code ag-code" tabIndex={0}>{VERIFY}</pre>
          </Card>
          <NewHook open={making} onClose={() => setMaking(false)} onDone={() => void hooks.reload()} />
        </>
      )}
    </Frame>
  );
}

function NewHook({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: () => void }) {
  const [url, setUrl] = useState("");
  const [events, setEvents] = useState("*");
  const [err, setErr] = useState<string | null>(null);
  const [made, setMade] = useState<{ secret: string } | null>(null);
  const close = () => {
    setMade(null);
    setUrl("");
    setErr(null);
    onClose();
  };
  const submit = async () => {
    setErr(null);
    try {
      const r = await api<{ secret: string }>("/agents/v1/webhooks", { method: "POST", body: { url, events: events.split(",").map((e) => e.trim()).filter(Boolean) } });
      setMade(r);
      onDone();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  return (
    <Sheet
      open={open}
      onClose={close}
      title={made ? "Webhook added" : "New webhook"}
      foot={
        made ? (
          <><span className="sp" /><Btn kind="primary" onClick={close}>Done</Btn></>
        ) : (
          <>
            <Cli cmd="POST /agents/v1/webhooks" />
            <span className="sp" />
            <Btn onClick={close}>Cancel</Btn>
            <Btn kind="primary" disabled={!url} onClick={submit}>Add webhook</Btn>
          </>
        )
      }
    >
      {made ? (
        <>
          <Callout title="Copy the signing secret now">It is shown once.</Callout>
          <Secret value={made.secret} label="the signing secret" />
        </>
      ) : (
        <>
          {err && <Callout tone="bad" title="Couldn't add the webhook">{err}</Callout>}
          <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
            <label className="fl">
              <span>URL</span>
              <input className="in mono" type="url" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://your.app/hooks/forkbase" required data-autofocus />
            </label>
            <label className="fl">
              <span>Events</span>
              <input className="in mono" value={events} onChange={(e) => setEvents(e.target.value)} />
              <small>Comma separated: <code className="inline">*</code>, <code className="inline">run.held</code>, <code className="inline">effect.*</code></small>
            </label>
            <button type="submit" hidden />
          </form>
        </>
      )}
    </Sheet>
  );
}
