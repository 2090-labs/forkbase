"use client";

import "../../admin.css";
import { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Check, Cli, Empty, Failed, LoadingRows, Menu, Pill, Select, Sheet, Tip, Toggle, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact } from "@/components/console";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Kind = "http" | "datadog" | "loki" | "syslog";
type State = "paused" | "failing" | "delivering" | "waiting";
type Drain = {
  id: string;
  name: string;
  kind: Kind;
  url?: string | null;
  site?: string | null;
  username?: string | null;
  tls: boolean;
  gzip: boolean;
  batch_size: number;
  headers: string[];
  api_key_set: boolean;
  password_set: boolean;
  sources: string[];
  paused: boolean;
  created_at: number;
  status: { sent: number; failed: number; dropped: number; queued: number; last_sent_at?: number | null; last_error?: string | null; last_error_at?: number | null; state: State };
};
type Body = { drains: Drain[]; sources: string[]; kinds: Kind[] };

const KINDS: Record<Kind, string> = { http: "HTTP (JSON webhook)", datadog: "Datadog", loki: "Grafana Loki", syslog: "Syslog (TCP)" };
const TONE: Record<State, string> = { delivering: "ok-p", waiting: "info-p", failing: "bad-p", paused: "" };
const SOURCE: Record<string, string> = { api: "API requests", auth: "Auth", functions: "Functions and jobs", database: "Database errors", agents: "Agents" };

export default function LogDrains() {
  const { admin } = useCan();
  const st = useApi<Body>("/platform/v1/log-drains", 5000);
  const [editing, setEditing] = useState<Drain | "new" | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const list = st.data?.drains ?? [];

  const act = async (what: () => Promise<unknown>, ok: string) => {
    try {
      await what();
      toast.ok(ok);
      void st.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const test = (d: Drain) => act(() => api(`/platform/v1/log-drains/${d.id}/test`, { method: "POST" }), `Test event delivered to ${d.name}`);
  const pause = (d: Drain) => act(() => api(`/platform/v1/log-drains/${d.id}`, { method: "PATCH", body: { paused: !d.paused } }), d.paused ? `${d.name} resumed` : `${d.name} paused`);
  const remove = async (d: Drain) => {
    const yes = await confirm({ title: `Delete ${d.name}?`, body: "Logs stop going there. Its saved keys and headers are deleted.", ok: "Delete drain", danger: true });
    if (yes) await act(() => api(`/platform/v1/log-drains/${d.id}`, { method: "DELETE" }), `${d.name} deleted`);
  };

  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Log drains"
        info={<>Send this project&apos;s logs to your own tools as they happen: API requests, auth, functions and jobs, database errors and agents.</>}
        facts={
          st.data && (
            <>
              <Fact label="Drains">{num(list.length)}</Fact>
              <Fact label="Failing" tone={list.some((d) => d.status.state === "failing") ? "bad" : undefined}>{num(list.filter((d) => d.status.state === "failing").length)}</Fact>
            </>
          )
        }
      >
        {admin && <Btn kind="primary" icon="plus" onClick={() => setEditing("new")}>Add drain</Btn>}
      </ConsoleHead>
      <Failed error={st.error} what="the log drains" />
      <Card title="Drains" count={st.data ? num(list.length) : undefined} flush>
        <div className="scroll" tabIndex={0} role="region" aria-label="Log drains">
          <table className="ov-table ad-table">
            <thead>
              <tr><th>Name</th><th>Kind</th><th>Sources</th><th>Status</th><th className="num">Sent</th><th className="num">Failed</th><th>Last delivery</th><th><span className="sr">Actions</span></th></tr>
            </thead>
            {!st.data && !st.error ? (
              <LoadingRows cols={8} rows={2} />
            ) : (
              <tbody>
                {list.map((d) => (
                  <tr key={d.id}>
                    <td>
                      <b>{d.name}</b>
                      <div className="sub muted mono">{d.kind === "datadog" ? d.site || "datadoghq.com" : d.url}</div>
                      {d.status.last_error && d.status.state === "failing" && <div className="sub bad">{d.status.last_error}</div>}
                    </td>
                    <td><Pill>{d.kind}</Pill></td>
                    <td className="muted">{d.sources.length === st.data!.sources.length ? "All" : d.sources.map((s) => SOURCE[s] ?? s).join(", ")}</td>
                    <td><Pill tone={TONE[d.status.state]}>{d.status.state}</Pill></td>
                    <td className="num">{num(d.status.sent)}</td>
                    <td className="num">{num(d.status.failed)}{d.status.dropped > 0 && <div className="sub bad">{num(d.status.dropped)} dropped</div>}</td>
                    <td className="muted" title={d.status.last_sent_at ? when(d.status.last_sent_at) : undefined}>{d.status.last_sent_at ? ago(d.status.last_sent_at) : "never"}</td>
                    <td className="ad-acts">
                      {admin && (
                        <Tip label="Send a test event" side="top">
                          <Btn kind="ghost" iconOnly icon="zap" aria-label={`Send a test event to ${d.name}`} onClick={() => void test(d)} />
                        </Tip>
                      )}
                      {admin && (
                        <Menu
                          label={`${d.name} actions`}
                          trigger={<Btn kind="ghost" iconOnly icon="more" aria-label={`Actions for ${d.name}`} />}
                          items={[
                            { label: "Edit", icon: "edit", onSelect: () => setEditing(d) },
                            { label: d.paused ? "Resume" : "Pause", icon: d.paused ? "play" : "clock", onSelect: () => void pause(d) },
                            "sep" as const,
                            { label: "Delete", icon: "trash", danger: true, onSelect: () => void remove(d) },
                          ]}
                        />
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            )}
          </table>
        </div>
        {st.data && !list.length && (
          <Empty icon="logs" title="No log drains">
            {admin ? "Add one to send logs to a webhook, Datadog, Loki or syslog." : "An admin can add log drains."}
          </Empty>
        )}
      </Card>
      {st.data && editing && (
        <EditDrain
          drain={editing === "new" ? null : editing}
          sources={st.data.sources}
          onClose={() => setEditing(null)}
          onSaved={(name) => { setEditing(null); void st.reload(); toast.ok(`${name} saved`); }}
        />
      )}
    </Frame>
  );
}

function EditDrain({ drain, sources, onClose, onSaved }: { drain: Drain | null; sources: string[]; onClose: () => void; onSaved: (name: string) => void }) {
  const [name, setName] = useState(drain?.name ?? "");
  const [kind, setKind] = useState<Kind>(drain?.kind ?? "http");
  const [url, setUrl] = useState(drain?.url ?? "");
  const [site, setSite] = useState(drain?.site ?? "datadoghq.com");
  const [apiKey, setApiKey] = useState("");
  const [username, setUsername] = useState(drain?.username ?? "");
  const [password, setPassword] = useState("");
  const [headers, setHeaders] = useState("");
  const [tls, setTls] = useState(drain?.tls ?? false);
  const [gzip, setGzip] = useState(drain?.gzip ?? false);
  const [batch, setBatch] = useState(String(drain?.batch_size ?? 100));
  const [picked, setPicked] = useState<string[]>(drain?.sources ?? sources);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setErr(null);
    const body: Record<string, unknown> = { name: name.trim(), sources: picked, gzip, batch_size: Number(batch) || 100 };
    if (!drain) body.kind = kind;
    if (kind === "datadog") body.site = site.trim();
    else body.url = url.trim();
    if (kind === "syslog") body.tls = tls;
    if (kind === "loki" && username.trim()) body.username = username.trim();
    if (apiKey) body.api_key = apiKey;
    if (password) body.password = password;
    if (headers.trim()) {
      const h: Record<string, string> = {};
      for (const line of headers.split("\n")) {
        const i = line.indexOf(":");
        if (i > 0) h[line.slice(0, i).trim()] = line.slice(i + 1).trim();
      }
      body.headers = h;
    }
    try {
      if (drain) await api(`/platform/v1/log-drains/${drain.id}`, { method: "PATCH", body });
      else await api("/platform/v1/log-drains", { method: "POST", body });
      onSaved(name.trim());
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Sheet
      open
      onClose={onClose}
      title={drain ? `Edit ${drain.name}` : "Add log drain"}
      foot={<><Cli cmd={drain ? `PATCH /platform/v1/log-drains/${drain.id}` : "POST /platform/v1/log-drains"} /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !name.trim() || !picked.length} onClick={() => void submit()}>{busy ? "Saving" : "Save"}</Btn></>}
    >
      {err && <Callout tone="bad" title="Couldn't save it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in" value={name} onChange={(e) => setName(e.target.value)} placeholder="datadog-prod" required data-autofocus maxLength={60} />
        </label>
        <div className="fl">
          <span>Kind</span>
          <Select label="Kind" value={kind} onChange={(v) => setKind(v as Kind)} disabled={!!drain} options={Object.entries(KINDS).map(([value, label]) => ({ value, label }))} width={320} />
        </div>
        {kind === "datadog" ? (
          <>
            <label className="fl">
              <span>Site</span>
              <input className="in mono" value={site} onChange={(e) => setSite(e.target.value)} placeholder="datadoghq.com" />
              <small>datadoghq.com, datadoghq.eu, us3.datadoghq.com, ...</small>
            </label>
            <label className="fl">
              <span>API key</span>
              <input className="in mono" type="password" autoComplete="off" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder={drain?.api_key_set ? "Saved. Type to replace it" : ""} required={!drain} />
            </label>
          </>
        ) : (
          <label className="fl">
            <span>{kind === "syslog" ? "Host and port" : "URL"}</span>
            <input className="in mono" value={url} onChange={(e) => setUrl(e.target.value)} placeholder={kind === "syslog" ? "logs.example.com:6514" : kind === "loki" ? "https://logs-prod.grafana.net" : "https://example.com/logs"} required />
            {kind === "loki" && <small>The server. Logs go to its /loki/api/v1/push.</small>}
          </label>
        )}
        {kind === "loki" && (
          <>
            <label className="fl">
              <span>User</span>
              <input className="in mono" value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" />
            </label>
            <label className="fl">
              <span>Password or token</span>
              <input className="in mono" type="password" autoComplete="off" value={password} onChange={(e) => setPassword(e.target.value)} placeholder={drain?.password_set ? "Saved. Type to replace it" : ""} />
            </label>
          </>
        )}
        {kind === "syslog" && <Toggle checked={tls} onChange={setTls}>Use TLS</Toggle>}
        {kind !== "syslog" && (
          <>
            <label className="fl">
              <span>Headers</span>
              <textarea className="in mono" rows={3} value={headers} onChange={(e) => setHeaders(e.target.value)} placeholder={drain?.headers.length ? `Saved: ${drain.headers.join(", ")}. Type to replace them` : "Authorization: Bearer ..."} />
              <small>One per line. Kept sealed; only their names are shown again.</small>
            </label>
            <Toggle checked={gzip} onChange={setGzip}>Compress with gzip</Toggle>
          </>
        )}
        <label className="fl">
          <span>Batch size</span>
          <input className="in mono" inputMode="numeric" value={batch} onChange={(e) => setBatch(e.target.value.replace(/\D/g, ""))} style={{ width: 120 }} />
          <small>Events sent together, at most once a second.</small>
        </label>
        <div className="fl">
          <span>Sources</span>
          {sources.map((s) => (
            <Check key={s} checked={picked.includes(s)} onChange={(on) => setPicked(on ? [...picked, s] : picked.filter((x) => x !== s))}>{SOURCE[s] ?? s}</Check>
          ))}
        </div>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
