"use client";

import { useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, PageHead, Secret, Sheet, useConfirm, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago } from "@/lib/format";

type Hook = { id: string; url: string; events: string[]; created_at: number };

const VERIFY = `// header chronobase-signature: t=<unix seconds>,v1=<hex>
// v1 = HMAC-SHA256(secret, \`\${t}.\${rawBody}\`)
import { createHmac, timingSafeEqual } from 'node:crypto'

const [t, v1] = req.headers['chronobase-signature'].split(',').map((p) => p.split('=')[1])
const want = createHmac('sha256', process.env.WEBHOOK_SECRET).update(\`\${t}.\${rawBody}\`).digest('hex')
const ok = timingSafeEqual(Buffer.from(want), Buffer.from(v1)) && Math.abs(Date.now() / 1000 - Number(t)) < 300`;

export default function Webhooks() {
  const { project } = useProject();
  const hooks = useApi<{ webhooks: Hook[] }>(project.agents ? "/agents/v1/webhooks" : null);
  const [making, setMaking] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const list = hooks.data?.webhooks ?? [];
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
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Webhooks" sub="Every agent event, signed and retried with backoff: run.created, run.held, run.merged, run.undone, and the side effects merges send (effect.*).">
        {project.agents && <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New webhook</Btn>}
      </PageHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={hooks.error} what="webhooks" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Webhooks">
              <table>
                <thead><tr><th>Endpoint</th><th>Events</th><th>Created</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                {!hooks.data ? (
                  <LoadingRows cols={4} rows={2} />
                ) : (
                  <tbody>
                    {list.map((h) => (
                      <tr key={h.id}>
                        <td>
                          <div className="t mono">{h.url}</div>
                          <div className="sub"><span className="mono">{h.id}</span></div>
                        </td>
                        <td className="mono muted">{h.events.join(", ")}</td>
                        <td className="muted num">{ago(h.created_at)}</td>
                        <td className="right"><Btn kind="danger" small onClick={() => void remove(h)}>Delete</Btn></td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {hooks.data && !list.length && <Empty icon="hook" title="No webhooks yet">Send run.held to your own service, or effect.* to whatever acts on merges.</Empty>}
            </div>
          </div>
          <div className="stack">
            <h2 className="sec">Check the signature</h2>
            <pre className="code" tabIndex={0}>{VERIFY}</pre>
          </div>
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
              <input className="in mono" type="url" value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://your.app/hooks/chronobase" required data-autofocus />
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
