"use client";

import "../../agents-core.css";
import { useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Cli, Copy, Empty, Failed, Kv, Num, Pill, SearchField, Secret, Sheet, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, Spark } from "@/components/console";
import { countBy, perDay } from "@/components/agents-core-kit";
import { AgentEvent, api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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
    if (!(await confirm({ title: "Delete this webhook?", body: <>Nothing more is sent to <code className="inline">{h.url}</code>.</>, ok: "Delete", danger: true }))) return false;
    try {
      await api(`/agents/v1/webhooks/${h.id}`, { method: "DELETE" });
      toast.ok("Webhook deleted");
      void hooks.reload();
      return true;
    } catch (e: any) {
      toast.bad(e.message);
      return false;
    }
  };
  const copy = (text: string, what: string) => {
    void navigator.clipboard?.writeText(text);
    toast.ok(`Copied ${what}`);
  };
  const [q, setQ] = useQuery();
  const open = q.get("id");
  const [find, setFind] = useState("");
  const wide = useWide();
  const f = find.trim().toLowerCase();
  const shown = list.filter((h) => !f || h.url.toLowerCase().includes(f) || h.events.some((e) => e.toLowerCase().includes(f)) || h.id.includes(f));
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => shown.map((h) => h.id), [shown]), open, go);
  const hitsOf = (h: Hook) => events.filter((e) => h.events.some((x) => matches(x, e.type)));

  if (!project.agents)
    return (
      <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
        <ConsoleHead title="Webhooks" />
        <div className="card"><AgentsOff /></div>
      </Frame>
    );

  const head = (
    <>
      <ConsoleHead
        title="Webhooks"
        info="Agent events sent to your endpoints. Each delivery is signed with HMAC-SHA256 and retried with backoff."
        facts={
          hooks.data ? (
            <>
              <Fact label="Endpoints">{num(list.length)}</Fact>
              {ev.data && <Fact label={capped ? "Events, 7d (first 1,000)" : "Events, 7d"}>{num(events.length)}</Fact>}
            </>
          ) : undefined
        }
      >
        <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New webhook</Btn>
      </ConsoleHead>
      <Failed error={hooks.error} what="webhooks" />
    </>
  );

  const queue = (
    <Queue
      label="Webhooks"
      head={
        <QueueTools>
          <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search URL or event" label="Search webhooks" /></span>
          <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => { void hooks.reload(); void ev.reload(); }} />
        </QueueTools>
      }
      loading={!hooks.data && !hooks.error}
      empty={
        hooks.data && !list.length ? (
          <Empty icon="hook" title="No webhooks yet">Send run.held to your own service, or effect.* to whatever acts on merges.</Empty>
        ) : hooks.data && !shown.length ? (
          <Empty icon="search" title="No webhooks match">Try another search.</Empty>
        ) : null
      }
      foot={<><span>{num(shown.length)} {shown.length === 1 ? "endpoint" : "endpoints"}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move</span></>}
    >
      {shown.map((h) => (
        <Item
          key={h.id}
          on={open === h.id}
          onOpen={() => go(h.id)}
          mono
          title={<span className="ellipsis" title={h.url}>{h.url}</span>}
          meta={<span className="gap2">{h.events.map((e) => <Pill key={e}><span className="mono">{e}</span></Pill>)}</span>}
          aside={<span className="muted num" title="Events of the last 7 days its filters take">{ev.data ? `${num(hitsOf(h).length)} in 7d` : "…"}</span>}
        />
      ))}
    </Queue>
  );

  const check = (
    <Card title="Check the signature" flush actions={<Btn kind="ghost" iconOnly small icon="copy" aria-label="Copy the check" onClick={() => copy(VERIFY, "the check")} />}>
      <pre className="code ag-code" tabIndex={0}>{VERIFY}</pre>
    </Card>
  );

  const summary = (
    <Summary>
      <Kpis label="Webhooks">
        <Kpi label="Endpoints" value={hooks.data ? <Num n={list.length} /> : "—"} sub={hooks.data ? `${num(list.filter((h) => h.events.includes("*")).length)} take every event` : "…"} />
        <Kpi label="Agent events, 7 days" value={ev.data ? <Num n={events.length} /> : "—"} sub={ev.data ? `${num(days[days.length - 1])} today${capped ? ", first 1,000 shown" : ""}` : "…"} spark={<Spark values={days} />} href="/logs/?src=agents" />
        <Kpi label="Event types seen" value={ev.data ? <Num n={types.length} /> : "—"} sub={ev.data && hooks.data ? (unheard.length ? `${num(unheard.length)} with no endpoint` : "every one has an endpoint") : "…"} tone={ev.data && hooks.data && list.length && unheard.length ? "warn" : undefined} />
      </Kpis>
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
      {check}
    </Summary>
  );

  const sel = list.find((h) => h.id === open) ?? null;
  const hits = sel ? hitsOf(sel) : [];
  const hitTypes = countBy(hits, (e) => e.type);
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title="Webhook"
      head={sel && <Copy text={sel.id} label="webhook id" />}
      foot={sel && <><span className="sp" /><Btn kind="danger" onClick={() => void remove(sel).then((ok) => ok && setQ({ id: null }, false))}>Delete</Btn></>}
      {...steps}
    >
      {sel && (
        <>
          <Kv
            rows={[
              ["URL", <span key="u" className="gap2"><span className="mono">{sel.url}</span><Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy ${sel.url}`} onClick={() => copy(sel.url, "the URL")} /></span>],
              ["Events", <span key="e" className="gap2">{sel.events.map((e) => <Pill key={e}><span className="mono">{e}</span></Pill>)}</span>],
              ["Matched, 7 days", ev.data ? num(hits.length) : "…"],
              ["Created", <span key="c" title={when(sel.created_at)}>{ago(sel.created_at)}</span>],
            ]}
          />
          <Card title="Events it took, 7 days" count={ev.data ? num(hitTypes.length) : undefined} flush>
            {ev.data ? (
              hitTypes.length ? (
                <BarList labelWidth="15ch" rows={hitTypes.slice(0, 10).map(([t, k]) => ({ key: t, label: <span className="mono">{t}</span>, n: k, color: "var(--violet)" }))} />
              ) : (
                <p className="muted ag-pad">None of the last 7 days&apos; events match its filters.</p>
              )
            ) : (
              <div className="ag-pad stack"><div className="skel" /></div>
            )}
          </Card>
          {check}
        </>
      )}
    </Pane>
  );

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {sel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
      <NewHook open={making} onClose={() => setMaking(false)} onDone={() => void hooks.reload()} />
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
