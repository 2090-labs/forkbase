"use client";

import { Branded } from "@/components/logos";
import "../../admin.css";
import Link from "next/link";
import React, { useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, Kv, Num, Pill, SearchField, Select, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis } from "@/components/console";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Conn = {
  id: string;
  name: string;
  kind: string;
  meta: Record<string, unknown>;
  secret_hint: Record<string, string>;
  created_at: number;
  last_used_at: number | null;
  used_by: string[];
};

type Field = { name: string; label: string; secret?: boolean; required?: boolean; type?: "number" | "flag" | "list"; hint?: string };

/** An OAuth app's fields: people link their own accounts through it (Agents ▸ Accounts). */
const oauth = (scopes: string, extra: Field[] = [], endpoints: Field[] = []): Field[] => [
  { name: "client_id", label: "Client ID", required: true },
  { name: "client_secret", label: "Client secret", secret: true, required: true },
  ...extra,
  { name: scopes, label: scopes === "user_scopes" ? "User scopes" : "Scopes", type: "list", hint: "space-separated: the most a person may grant" },
  ...endpoints,
];
const endpoint = (name: string, label: string, required = false): Field => ({ name, label, required, hint: required ? undefined : "the provider's own, unless set" });

/** Each kind's fields, as the server takes them: secrets are sealed and never shown again. */
const KINDS: Record<string, { label: string; fields: Field[] }> = {
  slack: {
    label: "Slack",
    fields: [
      { name: "bot_token", label: "Bot token", secret: true, required: true, hint: "xoxb-…, with chat:write" },
      { name: "app_token", label: "App-level token", secret: true, hint: "xapp-…, with connections:write: Approve and Reject in Slack (Settings ▸ Slack)" },
      { name: "default_channel", label: "Default channel", hint: "#claims" },
      { name: "approvals_channel", label: "Approvals channel", hint: "#approvals: held runs are posted here" },
      { name: "team_id", label: "Team ID" },
    ],
  },
  smtp: {
    label: "SMTP (email)",
    fields: [
      { name: "host", label: "Host", required: true },
      { name: "port", label: "Port", required: true, type: "number", hint: "587 with STARTTLS, 465 with TLS" },
      { name: "username", label: "Username" },
      { name: "password", label: "Password", secret: true },
      { name: "from", label: "From", required: true, hint: "Ops <ops@yourco.com>" },
    ],
  },
  http: {
    label: "HTTP API",
    fields: [
      { name: "base_url", label: "Base URL", required: true, hint: "Actions reach paths under it only" },
      { name: "header_name", label: "Header", hint: "Authorization (the default)" },
      { name: "header_value", label: "Header value", secret: true, required: true, hint: "Bearer …" },
      { name: "allow_private", label: "Allow a private address", type: "flag" },
    ],
  },
  anthropic: { label: "Anthropic", fields: [{ name: "api_key", label: "API key", secret: true, required: true }, { name: "base_url", label: "Base URL", hint: "https://api.anthropic.com" }] },
  openai: {
    label: "OpenAI",
    fields: [{ name: "api_key", label: "API key", secret: true, required: true }, { name: "base_url", label: "Base URL", hint: "https://api.openai.com" }, { name: "organization", label: "Organization" }],
  },
  openai_compatible: {
    label: "OpenAI-compatible",
    fields: [
      { name: "base_url", label: "Base URL", required: true, hint: "OpenRouter, Ollama, vLLM, Groq…" },
      { name: "api_key", label: "API key", secret: true },
      { name: "allow_private", label: "Allow a private address", type: "flag", hint: "a local Ollama" },
    ],
  },
  oauth_google: { label: "Google (people's accounts)", fields: oauth("scopes") },
  oauth_microsoft: { label: "Microsoft (people's accounts)", fields: oauth("scopes", [{ name: "tenant", label: "Tenant", hint: "common (the default), organizations, or your tenant id" }]) },
  oauth_github: { label: "GitHub (people's accounts)", fields: oauth("scopes", [], [endpoint("api_base_url", "API base URL")]) },
  oauth_slack: { label: "Slack (people's accounts)", fields: oauth("user_scopes") },
  oauth2: {
    label: "OAuth 2 (people's accounts)",
    fields: oauth("scopes", [], [
      endpoint("auth_url", "Authorization URL", true),
      endpoint("token_url", "Token URL", true),
      endpoint("api_base_url", "API base URL", true),
      endpoint("userinfo_url", "User info URL"),
      endpoint("revoke_url", "Revoke URL"),
      { name: "pkce", label: "PKCE", type: "flag" },
    ]),
  },
  mcp: {
    label: "MCP server",
    fields: [{ name: "url", label: "URL", required: true }, { name: "bearer_token", label: "Bearer token", secret: true }, { name: "allow_private", label: "Allow a private address", type: "flag" }],
  },
};

/** The address-like fact of a connection, from its non-secret settings. */
function where(c: Conn): string | null {
  for (const k of ["base_url", "url", "host", "approvals_channel", "default_channel"]) if (typeof c.meta[k] === "string" && c.meta[k]) return c.meta[k] as string;
  return null;
}

const DAY = 86_400_000;
type Tested = { ok: boolean; detail: string; at: number };

export default function Connections() {
  const { admin } = useCan();
  const conns = useApi<{ connections: Conn[] }>(admin ? "/gateway/v1/connections" : null, 30000);
  const [editing, setEditing] = useState<Conn | "new" | null>(null);
  const [testing, setTesting] = useState<string | null>(null);
  const [tested, setTested] = useState<Record<string, Tested>>({});
  const [kind, setKind] = useState("all");
  const [find, setFind] = useState("");
  const toast = useToast();
  const confirm = useConfirm();
  const list = conns.data?.connections ?? [];
  const now = Date.now();
  const inUse = list.filter((c) => c.used_by.length).length;
  const never = list.filter((c) => !c.last_used_at).length;
  const day = list.filter((c) => c.last_used_at && now - c.last_used_at < DAY).length;
  const failing = Object.values(tested).filter((t) => !t.ok).length;
  const kinds = [...new Set(list.map((c) => c.kind))];
  const f = find.trim().toLowerCase();
  const shown = list.filter((c) => (kind === "all" || c.kind === kind) && (!f || c.name.includes(f) || (where(c) ?? "").toLowerCase().includes(f) || c.used_by.some((u) => u.toLowerCase().includes(f))));
  const test = async (c: Conn) => {
    setTesting(c.name);
    try {
      const r = await api<{ ok: boolean; detail: string }>(`/gateway/v1/connections/${c.name}/test`, { method: "POST" });
      setTested((t) => ({ ...t, [c.name]: { ok: r.ok, detail: r.detail, at: Date.now() } }));
      if (r.ok) toast.ok(`${c.name}: ${r.detail}`);
      else toast.bad(`${c.name}: ${r.detail}`);
      void conns.reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setTesting(null);
    }
  };
  const remove = async (c: Conn) => {
    const used = c.used_by.length > 0;
    const ok = await confirm({
      title: `Delete ${c.name}?`,
      body: used ? <>It is used by <code className="inline">{c.used_by.join(", ")}</code>: their actions fail and functions lose it.</> : <>Its secret is deleted with it.</>,
      ok: "Delete",
      danger: true,
    });
    if (!ok) return;
    try {
      await api(`/gateway/v1/connections/${c.name}${used ? "?force=true" : ""}`, { method: "DELETE" });
      toast.ok("Connection deleted");
      void conns.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const [q, setQ] = useQuery();
  const open = q.get("name");
  const wide = useWide();
  const go = (n: string) => setQ({ name: n }, false);
  const steps = useSteps(shown.map((c) => c.name), open, go);

  const head = (
    <>
      <ConsoleHead
        title="Connections"
        info="Credentials agents use through Forkbase: Slack, email, HTTP APIs, model providers and MCP servers. Secrets are sealed and never shown again. Test results last for this page visit; the server keeps none."
        facts={
          admin && conns.data ? (
            <>
              <Fact label="Connections">{num(list.length)}</Fact>
              <Fact label="In use">{num(inUse)}</Fact>
              {failing > 0 && <Fact label="Failed a test" tone="bad">{num(failing)}</Fact>}
            </>
          ) : undefined
        }
      >
        {admin && <Btn kind="primary" icon="plus" onClick={() => setEditing("new")}>New connection</Btn>}
      </ConsoleHead>
      <Failed error={conns.error} what="connections" />
    </>
  );

  if (!admin)
    return (
      <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
        {head}
        <Callout tone="info" title="Connections are for admins">Ask an admin to add or change one.</Callout>
      </Frame>
    );

  const queue = (
    <Queue
      label="Connections"
      head={
        <>
          {kinds.length > 1 && (
            <div className="rn-tabs">
              <Tabs small label="Kind" value={kind} onChange={setKind} tabs={[{ id: "all", label: "All", n: list.length }, ...kinds.map((k) => ({ id: k, label: KINDS[k]?.label ?? k, n: list.filter((c) => c.kind === k).length }))]} />
            </div>
          )}
          <QueueTools>
            <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search by name, address or user" label="Search connections" /></span>
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void conns.reload()} />
          </QueueTools>
        </>
      }
      loading={!conns.data && !conns.error}
      empty={
        conns.data && !list.length ? (
          <Empty icon="plug" title="No connections yet">Add Slack, SMTP or an HTTP API, then queue an action from a world.</Empty>
        ) : conns.data && !shown.length ? (
          <Empty icon="search" title="No connection matches">Try another kind or search.</Empty>
        ) : null
      }
      foot={<><span>{num(shown.length)} {shown.length === 1 ? "connection" : "connections"}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move</span></>}
    >
      {shown.map((c) => {
        const t = tested[c.name];
        const w = where(c);
        return (
          <Item
            key={c.id}
            on={open === c.name}
            onOpen={() => go(c.name)}
            title={<span className="gap2"><span className="mono">{c.name}</span>{t && <Pill tone={t.ok ? "ok-p" : "bad-p"}>{t.ok ? "passed" : "failed"}</Pill>}</span>}
            meta={
              <>
                <Branded name={KINDS[c.kind]?.label ?? c.kind} size={13} />
                {w && <span className="mono muted ellipsis">{w}</span>}
                {c.used_by.length > 0 && <span className="muted">{num(c.used_by.length)} {c.used_by.length === 1 ? "user" : "users"}</span>}
              </>
            }
            aside={<span className="muted num" title={c.last_used_at ? when(c.last_used_at) : undefined}>{c.last_used_at ? ago(c.last_used_at) : "never"}</span>}
          />
        );
      })}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Connections">
        <Kpi label="Connections" value={conns.data ? <Num n={list.length} /> : "—"} sub={conns.data ? `${num(kinds.length)} ${kinds.length === 1 ? "kind" : "kinds"}` : "…"} />
        <Kpi label="In use" value={conns.data ? <Num n={inUse} /> : "—"} sub="something names it" />
        <Kpi label="Used in 24h" value={conns.data ? <Num n={day} /> : "—"} sub="by their last use" />
        <Kpi label="Never used" tone={never ? "warn" : undefined} value={conns.data ? <Num n={never} /> : "—"} sub="no call through them yet" />
      </Kpis>
      <div className="apv-sum-grid">
        <Card title="By kind" count={conns.data ? num(kinds.length) : undefined} flush>
          {conns.data && !list.length ? (
            <div className="ad-empty">None yet.</div>
          ) : (
            <BarList labelWidth="16ch" rows={Object.keys(KINDS).filter((k) => kinds.includes(k)).concat(kinds.filter((k) => !KINDS[k])).map((k) => ({ key: k, label: <Branded name={KINDS[k]?.label ?? k} size={13} />, n: list.filter((c) => c.kind === k).length }))} />
          )}
        </Card>
        <Card title="Most used by" flush>
          {conns.data && !inUse ? (
            <div className="ad-empty">Nothing names a connection yet.</div>
          ) : (
            <BarList labelWidth="14ch" rows={[...list].filter((c) => c.used_by.length).sort((x, y) => y.used_by.length - x.used_by.length).slice(0, 6).map((c) => ({ key: c.id, label: <span className="mono">{c.name}</span>, n: c.used_by.length }))} />
          )}
        </Card>
      </div>
    </Summary>
  );

  const sel = list.find((c) => c.name === open) ?? null;
  const t = sel ? tested[sel.name] : undefined;
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ name: null }, false)}
      title={sel?.name ?? ""}
      head={sel && <Branded name={KINDS[sel.kind]?.label ?? sel.kind} size={13} />}
      foot={
        sel && (
          <>
            <Btn kind="danger" onClick={() => void remove(sel)}>Delete</Btn>
            <span className="sp" />
            <Btn onClick={() => setEditing(sel)}>Edit</Btn>
            <Btn kind="primary" disabled={testing === sel.name} onClick={() => void test(sel)}>{testing === sel.name ? "Testing…" : "Test"}</Btn>
          </>
        )
      }
      {...steps}
    >
      {sel && (
        <>
          {t && <Callout tone={t.ok ? "ok" : "bad"} title={t.ok ? "Test passed" : "Test failed"}>{t.detail}</Callout>}
          <Kv
            rows={[
              ...Object.entries(sel.meta).filter(([, v]) => v !== null && v !== "" && v !== undefined).map(([k, v]) => [KINDS[sel.kind]?.fields.find((f) => f.name === k)?.label ?? k, <span key={k} className="mono">{String(v)}</span>] as [string, React.ReactNode]),
              ["Secret", Object.keys(sel.secret_hint).length ? <span className="mono">{Object.entries(sel.secret_hint).map(([k, v]) => `${k} ${v}`).join(", ")}</span> : <span className="muted">none</span>],
              ["Used by", sel.used_by.length ? <span className="gap2">{sel.used_by.map((u) => <Pill key={u}>{u}</Pill>)}</span> : <span className="muted">nothing yet</span>],
              ["Last used", sel.last_used_at ? <span title={when(sel.last_used_at)}>{ago(sel.last_used_at)}</span> : "never"],
              ["Created", <span key="c" title={when(sel.created_at)}>{ago(sel.created_at)}</span>],
            ]}
          />
          {sel.kind === "slack" && <Link className="btn" href="/settings/slack/">Slack approvals</Link>}
          {sel.kind === "mcp" && <Link className="btn" href="/agents/tools/">Its tools</Link>}
          {sel.kind.startsWith("oauth") && <Link className="btn" href={`/agents/accounts/?provider=${sel.name}`}>Its accounts</Link>}
        </>
      )}
    </Pane>
  );

  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {sel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
      <Edit conn={editing} onClose={() => setEditing(null)} onDone={() => void conns.reload()} />
    </Frame>
  );
}

function Edit({ conn, onClose, onDone }: { conn: Conn | "new" | null; onClose: () => void; onDone: () => void }) {
  const isNew = conn === "new";
  const cur = conn && conn !== "new" ? conn : null;
  const [name, setName] = useState("");
  const [kind, setKind] = useState("slack");
  const [vals, setVals] = useState<Record<string, string | boolean>>({});
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const k = cur?.kind ?? kind;
  const fields = KINDS[k]?.fields ?? [];
  const close = () => {
    setName("");
    setVals({});
    setErr(null);
    onClose();
  };
  const value = (f: Field) => {
    if (f.name in vals) return vals[f.name];
    if (cur && !f.secret && f.type === "list") return Array.isArray(cur.meta[f.name]) ? (cur.meta[f.name] as string[]).join(" ") : "";
    if (cur && !f.secret) return (cur.meta[f.name] as string | boolean | undefined) ?? (f.type === "flag" ? false : "");
    return f.type === "flag" ? false : "";
  };
  const submit = async () => {
    setErr(null);
    setBusy(true);
    const meta: Record<string, unknown> = {};
    const secret: Record<string, unknown> = {};
    let secretTouched = false;
    for (const f of fields) {
      const v = value(f);
      if (f.secret) {
        if (typeof v === "string" && v !== "") {
          secret[f.name] = v;
          secretTouched = true;
        }
      } else if (f.type === "flag") {
        if (v === true || cur) meta[f.name] = v === true ? true : null;
      } else if (f.type === "list" && typeof v === "string" && v.trim() !== "") {
        meta[f.name] = v.trim().split(/[\s,]+/);
      } else if (typeof v === "string" && v !== "") {
        meta[f.name] = f.type === "number" ? Number(v) : v;
      } else if (cur) {
        meta[f.name] = null;
      }
    }
    try {
      if (isNew) {
        await api("/gateway/v1/connections", { method: "POST", body: { name, kind, meta, secret } });
      } else if (cur) {
        await api(`/gateway/v1/connections/${cur.name}`, { method: "PATCH", body: secretTouched ? { meta, secret } : { meta } });
      }
      onDone();
      close();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={conn !== null}
      onClose={close}
      title={isNew ? "New connection" : `Edit ${cur?.name ?? ""}`}
      foot={
        <>
          <Cli cmd={isNew ? "POST /gateway/v1/connections" : `PATCH /gateway/v1/connections/${cur?.name ?? ""}`} />
          <span className="sp" />
          <Btn onClick={close}>Cancel</Btn>
          <Btn kind="primary" disabled={busy || (isNew && !name)} onClick={() => void submit()}>{isNew ? "Add connection" : "Save"}</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't save the connection">{err}</Callout>}
      {cur && <Callout tone="info" title="Secrets aren't shown">Leave a secret empty to keep it; type one to replace all of them.</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        {isNew && (
          <>
            <label className="fl">
              <span>Name</span>
              <input className="in mono" value={name} onChange={(e) => setName(e.target.value)} placeholder="slack" pattern="[a-z][a-z0-9_]{1,40}" required data-autofocus />
              <small>Lowercase letters, digits and _. Payloads and functions use it.</small>
            </label>
            <label className="fl">
              <span>Kind</span>
              <Select value={kind} onChange={(v) => { setKind(v); setVals({}); }} options={Object.entries(KINDS).map(([id, x]) => ({ value: id, label: <Branded name={x.label} size={13} /> }))} label="Kind" />
            </label>
          </>
        )}
        {fields.map((f) =>
          f.type === "flag" ? (
            <label className="fl row" key={f.name}>
              <input type="checkbox" checked={value(f) === true} onChange={(e) => setVals({ ...vals, [f.name]: e.target.checked })} />
              <span>{f.label}</span>
              {f.hint && <small>{f.hint}</small>}
            </label>
          ) : (
            <label className="fl" key={f.name}>
              <span>{f.label}{f.required && isNew ? "" : " (optional)"}</span>
              <input
                className="in mono"
                type={f.secret ? "password" : f.type === "number" ? "number" : "text"}
                autoComplete="off"
                value={String(value(f))}
                onChange={(e) => setVals({ ...vals, [f.name]: e.target.value })}
                placeholder={f.secret && cur ? cur.secret_hint[f.name] ?? "" : f.hint ?? ""}
                required={!!f.required && isNew}
              />
              {f.hint && !f.secret && <small>{f.hint}</small>}
            </label>
          ),
        )}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
