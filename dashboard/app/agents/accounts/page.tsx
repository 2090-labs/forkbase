"use client";

import { Branded } from "@/components/logos";
import "../../agents-core.css";
import Link from "next/link";
import { useMemo, useState } from "react";
import { Frame } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { Btn, Callout, Copy, Empty, Failed, Kv, Pill, SearchField, Select, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact } from "@/components/console";
import { countBy, Find, useSlashFind } from "@/components/agents-core-kit";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Account = { id: string; user_id: string; provider: string; kind: string | null; account: string; scopes: string[]; status: string; linked_at: number; last_used_at: number | null };
type Conn = { name: string; kind: string };
type Tested = { ok: boolean; detail: string; account?: string; at: number };

const KIND_LABEL: Record<string, string> = { oauth_google: "Google", oauth_microsoft: "Microsoft", oauth_github: "GitHub", oauth_slack: "Slack", oauth2: "OAuth 2" };
const label = (a: { provider: string; kind: string | null }) => (a.kind && KIND_LABEL[a.kind] && KIND_LABEL[a.kind].toLowerCase() !== a.provider ? `${a.provider} (${KIND_LABEL[a.kind]})` : KIND_LABEL[a.kind ?? ""] ?? a.provider);

/** People's own linked accounts: who linked what, with which scopes, whether it still works; test, unlink. */
export default function Accounts() {
  const list = useApi<{ accounts: Account[] }>("/gateway/v1/accounts", 15000);
  const conns = useApi<{ connections: Conn[] }>("/gateway/v1/connections", 60000);
  const toast = useToast();
  const confirm = useConfirm();
  const [find, setFind] = useState("");
  const [status, setStatus] = useState<"all" | "active" | "needs_relink">("all");
  const [linking, setLinking] = useState(false);
  const [tested, setTested] = useState<Record<string, Tested>>({});
  const [testing, setTesting] = useState<string | null>(null);
  useSlashFind();
  const [q, setQ] = useQuery();
  const provider = q.get("provider");
  const all = list.data?.accounts ?? [];
  const oauth = (conns.data?.connections ?? []).filter((c) => c.kind.startsWith("oauth"));
  const relink = all.filter((a) => a.status !== "ok").length;
  const people = new Set(all.map((a) => a.user_id)).size;
  const shown = useMemo(() => {
    const f = find.trim().toLowerCase();
    return all
      .filter((a) => !provider || a.provider === provider)
      .filter((a) => status === "all" || (status === "active" ? a.status === "ok" : a.status !== "ok"))
      .filter((a) => !f || a.account.toLowerCase().includes(f) || a.user_id.toLowerCase().includes(f) || a.provider.includes(f) || a.scopes.some((s) => s.toLowerCase().includes(f)))
      .sort((a, b) => (b.last_used_at ?? 0) - (a.last_used_at ?? 0) || b.linked_at - a.linked_at);
  }, [all, provider, status, find]);
  const byProvider = useMemo(() => countBy(all, (a) => a.provider), [all]);
  const open = q.get("id");
  const wide = useWide();
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => shown.map((a) => a.id), [shown]), open, go);

  const test = async (a: Account) => {
    setTesting(a.id);
    try {
      const r = await api<{ ok: boolean; detail: string; account?: string }>(`/gateway/v1/accounts/${a.id}/test`, { method: "POST" });
      setTested({ ...tested, [a.id]: { ...r, at: Date.now() } });
      if (r.ok) toast.ok(`${a.account} works`);
      else toast.bad(r.detail);
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setTesting(null);
    }
  };
  const unlink = async (a: Account) => {
    if (!(await confirm({ title: `Unlink ${a.account}?`, body: "Forkbase revokes its token at the provider where it can and forgets it. Runs can't use it any more; the person can link it again.", ok: "Unlink", danger: true }))) return;
    try {
      const r = await api<{ revoked: boolean }>(`/gateway/v1/accounts/${a.id}`, { method: "DELETE" });
      toast.ok(r.revoked ? "Unlinked and revoked" : "Unlinked (the provider wasn't asked to revoke)");
      setQ({ id: null }, false);
      void list.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  const head = (
    <>
      <ConsoleHead
        title="Accounts"
        info="Accounts people linked through an OAuth connection. A run that acts for a person may use theirs, under its policy's [forkbase.accounts]: reads at once, writes after the merge."
        facts={
          list.data ? (
            <>
              <Fact label="Accounts">{num(all.length)}</Fact>
              <Fact label="People">{num(people)}</Fact>
              <Fact label="Providers">{num(byProvider.length)}</Fact>
              <Fact label="Need linking again">{num(relink)}</Fact>
            </>
          ) : undefined
        }
      >
        <Btn icon="plus" disabled={!oauth.length} title={oauth.length ? undefined : "Add an OAuth connection first"} onClick={() => setLinking(true)}>Link for a person</Btn>
      </ConsoleHead>
      <Failed error={list.error} what="accounts" />
    </>
  );

  const queue = (
    <Queue
      label="Accounts"
      head={
        <>
          <div className="rn-tabs">
            <Tabs
              small
              label="Status"
              value={status}
              onChange={setStatus}
              tabs={[
                { id: "all", label: "All", n: list.data ? all.length : null },
                { id: "active", label: "Active", n: list.data ? all.length - relink : null },
                { id: "needs_relink", label: "Link again", n: list.data ? relink : null },
              ]}
            />
          </div>
          <QueueTools>
            {provider && <Btn kind="ghost" small icon="x" onClick={() => setQ({ provider: null }, false)}>{provider}</Btn>}
            <span className="apv-find"><Find><SearchField value={find} onChange={setFind} placeholder="Search account, person, scope" label="Search accounts" /></Find></span>
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void list.reload()} />
          </QueueTools>
        </>
      }
      loading={!list.data && !list.error}
      empty={
        list.data && !shown.length ? (
          all.length ? (
            <Empty icon="search" title="No accounts match">Change the filter or the search.</Empty>
          ) : oauth.length ? (
            <Empty icon="user" title="No accounts linked">People link theirs from your app (<code className="inline">fb.accounts.link</code>), or send one a link from <b>Link for a person</b>.</Empty>
          ) : (
            <Empty icon="user" title="No OAuth connection yet">
              Add a Google, Microsoft, GitHub or Slack app in <Link href="/settings/connections/">Settings ▸ Connections</Link>, then people link their accounts through it.
            </Empty>
          )
        ) : null
      }
      foot={<><span>{num(shown.length)} {shown.length === 1 ? "account" : "accounts"}, last used first</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span></>}
    >
      {shown.map((a) => (
        <Item
          key={a.id}
          on={open === a.id}
          onOpen={() => go(a.id)}
          title={<span className="gap2"><Branded name={label(a)} size={13} /><span>{a.account}</span></span>}
          meta={
            <>
              <span className="mono muted">{a.user_id}</span>
              {a.status !== "ok" && <Pill tone="bad-p">link again</Pill>}
              <span className="muted">{num(a.scopes.length)} {a.scopes.length === 1 ? "scope" : "scopes"}</span>
            </>
          }
          aside={<span className="num muted" title={a.last_used_at ? when(a.last_used_at) : undefined}>{a.last_used_at ? ago(a.last_used_at) : "never"}</span>}
        />
      ))}
    </Queue>
  );

  const summary = (
    <Summary>
      <div className="apv-sum-grid">
        <Card title="By provider" count={list.data ? num(byProvider.length) : undefined} flush>
          {list.data ? (
            byProvider.length ? (
              <BarList labelWidth="16ch" rows={byProvider.map(([p, n]) => ({ key: p, label: <Branded name={p} size={13} />, n, href: `/agents/accounts/?provider=${p}` }))} />
            ) : (
              <p className="muted ag-pad">No accounts linked.</p>
            )
          ) : (
            <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
          )}
        </Card>
        <Card title="Need linking again" count={list.data ? num(relink) : undefined} flush>
          {list.data && relink > 0 ? (
            <ul className="ag-mini">
              {all.filter((a) => a.status !== "ok").slice(0, 5).map((a) => (
                <li key={a.id}><Link className="ellipsis" href={`/agents/accounts/?id=${a.id}`} onClick={(e) => { e.preventDefault(); go(a.id); }}>{a.account}</Link><span className="muted">{a.provider}</span></li>
              ))}
            </ul>
          ) : (
            <p className="muted ag-pad">{list.data ? "Every account works." : "…"}</p>
          )}
        </Card>
      </div>
    </Summary>
  );

  const sel = all.find((a) => a.id === open) ?? null;
  const t = sel ? tested[sel.id] : undefined;
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title={sel?.account ?? ""}
      head={sel && <Copy text={sel.id} label="account id" />}
      foot={
        sel && (
          <>
            <Btn kind="danger" onClick={() => void unlink(sel)}>Unlink</Btn>
            <span className="sp" />
            <Btn kind="primary" disabled={testing === sel.id} onClick={() => void test(sel)}>{testing === sel.id ? "Testing…" : "Test"}</Btn>
          </>
        )
      }
      {...steps}
    >
      {sel && (
        <>
          {sel.status !== "ok" && (
            <Callout tone="bad" title="This account needs linking again">The provider refused its refresh token (revoked, expired, or the app changed). Runs that need it are held until the person links it again.</Callout>
          )}
          {t && <Callout tone={t.ok ? "ok" : "bad"} title={t.ok ? "It works" : "It didn't work"}>{t.detail} <span className="muted">({ago(t.at)})</span></Callout>}
          <Kv
            rows={[
              ["Provider", <span key="p" className="gap2"><Branded name={label(sel)} size={13} /><Link href="/settings/connections/" className="muted">connection {sel.provider}</Link></span>],
              ["Person", <span key="u" className="mono">{sel.user_id}</span>],
              ["Account", sel.account],
              ["Status", <Pill key="s" tone={sel.status === "ok" ? "ok-p" : "bad-p"}>{sel.status === "ok" ? "active" : "link again"}</Pill>],
              ["Scopes", <span key="sc" className="gap2" style={{ flexWrap: "wrap" }}>{sel.scopes.length ? sel.scopes.map((x) => <Pill key={x}>{x}</Pill>) : <span className="muted">none</span>}</span>],
              ["Linked", <span key="l" title={when(sel.linked_at)}>{ago(sel.linked_at)}</span>],
              ["Last used", sel.last_used_at ? <span key="lu" title={when(sel.last_used_at)}>{ago(sel.last_used_at)}</span> : "never"],
            ]}
          />
          <p className="muted ag-pad">Its tokens are sealed and never shown. A run's use of it is on that run's ledger (<code className="inline">account.request</code>) and its actions.</p>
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
      <LinkFor open={linking} providers={oauth} onClose={() => setLinking(false)} />
    </Frame>
  );
}

/** A link a person opens to connect their account: made with the service key for their user id. */
function LinkFor({ open, providers, onClose }: { open: boolean; providers: Conn[]; onClose: () => void }) {
  const [provider, setProvider] = useState("");
  const [user, setUser] = useState("");
  const [back, setBack] = useState("");
  const [url, setUrl] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setUrl(null);
    setErr(null);
    setUser("");
    onClose();
  };
  const make = async () => {
    setErr(null);
    setBusy(true);
    try {
      const r = await api<{ url: string }>("/gateway/v1/accounts/link", { method: "POST", body: { provider: provider || providers[0]?.name, user_id: user.trim(), ...(back.trim() ? { redirect_to: back.trim() } : {}) } });
      setUrl(r.url);
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={open}
      onClose={close}
      title="Link an account for a person"
      foot={
        <>
          <span className="sp" />
          <Btn onClick={close}>{url ? "Done" : "Cancel"}</Btn>
          {!url && <Btn kind="primary" disabled={busy || !user.trim()} onClick={() => void make()}>{busy ? "Making…" : "Make the link"}</Btn>}
        </>
      }
    >
      {err && <Callout tone="bad" title="Couldn't make the link">{err}</Callout>}
      {url ? (
        <>
          <Callout tone="ok" title="Send this link to the person">It works once, for about ten minutes. They sign in at the provider and consent; the account is theirs, not yours.</Callout>
          <div className="gap2"><code className="inline ellipsis">{url}</code><Copy text={url} label="the link" /></div>
        </>
      ) : (
        <form className="form" onSubmit={(e) => { e.preventDefault(); void make(); }}>
          <label className="fl">
            <span>Provider</span>
            <Select value={provider || providers[0]?.name || ""} onChange={setProvider} options={providers.map((c) => ({ value: c.name, label: <Branded name={`${c.name}`} size={13} /> }))} label="Provider" />
          </label>
          <label className="fl">
            <span>Person</span>
            <input className="in mono" value={user} onChange={(e) => setUser(e.target.value)} placeholder="usr_…" required data-autofocus />
            <small>Their user id (Auth ▸ Users).</small>
          </label>
          <label className="fl">
            <span>Back to (optional)</span>
            <input className="in mono" value={back} onChange={(e) => setBack(e.target.value)} placeholder="https://yourapp.com/settings" />
            <small>Where the browser lands afterwards: on the sign-in redirect allowlist (default: auth.site_url).</small>
          </label>
          <button type="submit" hidden />
        </form>
      )}
    </Sheet>
  );
}
