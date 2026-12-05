"use client";

import { Logo } from "@/components/logos";
import "../../platform-a.css";
import { useEffect, useMemo, useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { AuthMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, Kv, Num, Pill, SearchField, Sheet, Tabs, useConfirm, useToast, Check } from "@/components/ui";
import { Bulk, Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { downloadCsv, eachOf, SelBox, useSelection } from "@/components/agents-adv";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { int, perDay, useAggregates } from "@/components/platform-a";
import { api, AuthSettings, User } from "@/lib/api";
import { useApi, useKey, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const PER = 50;
const DAYS = 30;

type Agg = {
  exact: boolean;
  total: number;
  verified: number;
  unverified: number;
  disabled: number;
  password: number;
  active7: number;
  never: number;
  new7: number;
  days: number[];
  providers: { provider: string; n: number }[];
};

/** Exact counts over auth.users for admins (read-only SQL); `secs` keeps the windows stable between renders. */
function usersSql(secs: number) {
  const d7 = secs - 7 * 86400;
  const d30 = secs - DAYS * 86400;
  return `select count(*) as total,
       sum(case when disabled then 1 else 0 end) as disabled,
       sum(case when not disabled and email_verified is not null then 1 else 0 end) as verified,
       sum(case when not disabled and email_verified is null then 1 else 0 end) as unverified,
       sum(case when password_hash is not null then 1 else 0 end) as password,
       sum(case when last_sign_in >= ${d7} then 1 else 0 end) as active7,
       sum(case when last_sign_in is null then 1 else 0 end) as never,
       sum(case when created >= ${d7} then 1 else 0 end) as new7
  from auth.users;
select created / 86400 as day, count(*) as n from auth.users where created >= ${d30} group by 1;
select provider, count(distinct user_id) as n from auth.identities group by provider order by 2 desc;`;
}

/** The same measures from the page of users already loaded, when SQL isn't open to this member. */
function fromList(list: User[]): Agg {
  const t7 = Date.now() - 7 * 86_400_000;
  const ts = (s: string | null) => (s ? Date.parse(s) : 0);
  return {
    exact: false,
    total: list.length,
    disabled: list.filter((u) => u.disabled).length,
    verified: list.filter((u) => !u.disabled && u.email_verified).length,
    unverified: list.filter((u) => !u.disabled && !u.email_verified).length,
    password: list.filter((u) => u.has_password).length,
    active7: list.filter((u) => ts(u.last_sign_in_at) >= t7).length,
    never: list.filter((u) => !u.last_sign_in_at).length,
    new7: list.filter((u) => ts(u.created_at) >= t7).length,
    days: perDay(DAYS, list.map((u) => ({ day: Math.floor(ts(u.created_at) / 86_400_000), n: 1 }))),
    providers: [],
  };
}

const TABS = ["all", "verified", "unverified", "disabled", "never"] as const;
type Tab = (typeof TABS)[number];
const TAB_LABEL: Record<Tab, string> = { all: "All", verified: "Verified", unverified: "Not verified", disabled: "Disabled", never: "Never signed in" };
const inTab = (u: User, t: Tab) =>
  t === "all" || (t === "verified" ? !u.disabled && !!u.email_verified : t === "unverified" ? !u.disabled && !u.email_verified : t === "disabled" ? u.disabled : !u.last_sign_in_at);

export default function Users() {
  const [q, setQ] = useQuery();
  const { admin } = useCan();
  const wide = useWide();
  const confirm = useConfirm();
  const toast = useToast();
  const [find, setFind] = useState("");
  const [term, setTerm] = useState("");
  const [page, setPage] = useState(1);
  const [adding, setAdding] = useState<"create" | "invite" | null>(null);
  const [tick, setTick] = useState(0);
  const tab = (q.get("tab") as Tab) || "all";
  useEffect(() => {
    const t = setTimeout(() => {
      setTerm(find.trim());
      setPage(1);
    }, 250);
    return () => clearTimeout(t);
  }, [find]);
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(".apv-find input");
    if (el) {
      e.preventDefault();
      el.focus();
    }
  });
  const users = useApi<{ users: User[]; total: number }>(`/auth/v1/admin/users?page=${page}&per_page=${PER}${term ? `&q=${encodeURIComponent(term)}` : ""}`);
  const settings = useApi<AuthSettings>(admin ? "/auth/v1/admin/settings" : null);
  const secs = useMemo(() => Math.floor(Date.now() / 1000), [tick]); // eslint-disable-line react-hooks/exhaustive-deps
  const sql = useAggregates(admin ? usersSql(secs) : null, tick);
  const open = q.get("id");
  const all = useMemo(() => users.data?.users ?? [], [users.data]);
  const list = useMemo(() => all.filter((u) => inTab(u, tab)), [all, tab]);
  const total = users.data?.total ?? 0;
  const reload = () => {
    void users.reload();
    setTick((t) => t + 1);
  };
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(useMemo(() => list.map((u) => u.id), [list]), open, go);
  const pick = useSelection(useMemo(() => list.map((u) => u.id), [list]));
  const picked = list.filter((u) => pick.has(u.id));

  const agg: Agg | null = useMemo(() => {
    if (sql.data) {
      const [a, d, p] = sql.data;
      const r = a?.[0] ?? {};
      return {
        exact: true,
        total: int(r.total),
        disabled: int(r.disabled),
        verified: int(r.verified),
        unverified: int(r.unverified),
        password: int(r.password),
        active7: int(r.active7),
        never: int(r.never),
        new7: int(r.new7),
        days: perDay(DAYS, (d ?? []).map((x) => ({ day: int(x.day), n: int(x.n) }))),
        providers: (p ?? []).map((x) => ({ provider: x.provider ?? "?", n: int(x.n) })),
      };
    }
    return users.data && !term && page === 1 ? fromList(all) : null;
  }, [sql.data, users.data, term, page]); // eslint-disable-line react-hooks/exhaustive-deps

  const s = settings.data;
  const sv = (k: string) => s?.settings[k]?.value;
  const scope = agg && !agg.exact ? (total > all.length ? `of the ${num(all.length)} newest` : undefined) : undefined;
  const methods = agg
    ? [
        { key: "password", label: "Password", n: agg.password, color: "var(--violet)" },
        ...agg.providers.map((p, i) => ({ key: p.provider, label: p.provider[0].toUpperCase() + p.provider.slice(1), n: p.n, color: i % 2 ? "var(--chart-2)" : "var(--chart-3)" })),
        { key: "nopw", label: "No password", n: agg.total - agg.password, color: "var(--fg-lighter)" },
      ]
    : [];

  const bulk = async (what: string, step: (u: User) => Promise<unknown>, opts?: { danger?: boolean; body?: string }) => {
    const n = picked.length;
    const ok = await confirm({ title: `${what} ${num(n)} ${n === 1 ? "user" : "users"}?`, body: opts?.body ?? "", ok: what, danger: opts?.danger });
    if (!ok) return;
    const { ok: k, err } = await eachOf(picked.map((u) => u.id), (id) => step(all.find((u) => u.id === id)!));
    if (err) toast.bad(`${num(k)} done; ${err}`);
    else toast.ok(`${what}: ${num(k)} ${k === 1 ? "user" : "users"}`);
    pick.clear();
    reload();
  };
  const csv = (rs: User[]) =>
    downloadCsv(
      `users-${new Date().toISOString().slice(0, 10)}.csv`,
      ["id", "email", "name", "status", "verified", "password", "created", "last_sign_in"],
      rs.map((u) => [u.id, u.email ?? "", u.name ?? "", u.disabled ? "disabled" : "active", u.email_verified ? "yes" : "no", u.has_password ? "yes" : "no", u.created_at ?? "", u.last_sign_in_at ?? ""]),
    );

  const head = (
    <ConsoleHead
      title="Users"
      facts={
        <>
          <Fact label="Users">{users.data ? num(total) : "…"}</Fact>
          {agg && <Fact label="New, 7 days">{num(agg.new7)}</Fact>}
          {agg && <Fact label="Signed in, 7 days">{num(agg.active7)}</Fact>}
          {s && <Fact label="Sign-ups" tone={sv("signups") ? undefined : "warn"}>{sv("signups") ? "open" : "closed"}</Fact>}
          {s && <Health ok={s.email_on} label="Email" detail={String(sv("email.mode") ?? (s.email_on ? "on" : "off"))} />}
          {s && <Health ok={s.google_on ? true : null} label="Google" logo={<Logo brand="google" size={13} />} />}
          {s && <Health ok={s.github_on ? true : null} label="GitHub" logo={<Logo brand="github" size={13} />} />}
        </>
      }
    >
      <Btn onClick={() => setAdding("invite")}>Invite</Btn>
      <Btn kind="primary" icon="plus" onClick={() => setAdding("create")}>Add user</Btn>
    </ConsoleHead>
  );

  const queue = (
    <Queue
      label="Users"
      head={
        <>
          <div className="rn-tabs">
            <Tabs small label="Status" value={tab} onChange={(t) => { pick.clear(); setQ({ tab: t === "all" ? null : t, id: null }); }} tabs={TABS.map((t) => ({ id: t, label: TAB_LABEL[t], n: users.data ? all.filter((u) => inTab(u, t)).length : null }))} />
          </div>
          <QueueTools>
            {list.length > 0 && <SelBox checked={pick.all} mixed={pick.some} onChange={pick.toggleAll} label="Select every user listed" />}
            <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search by email or name" label="Search users" /></span>
            <Btn kind="ghost" iconOnly icon="download" aria-label="Export these users as CSV" disabled={!list.length} onClick={() => csv(list)} />
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={reload} />
          </QueueTools>
          <Failed error={users.error} what="users" />
        </>
      }
      bulk={
        <Bulk n={pick.sel.size} onClear={pick.clear}>
          <Btn onClick={() => void bulk("Sign out", (u) => api(`/auth/v1/admin/users/${u.id}/logout`, { method: "POST" }), { body: "Every session of theirs ends; they sign in again." })}>Sign out</Btn>
          {picked.some((u) => !u.disabled) ? (
            <Btn kind="danger" onClick={() => void bulk("Disable", (u) => (u.disabled ? Promise.resolve() : api(`/auth/v1/admin/users/${u.id}`, { method: "PUT", body: { disabled: true } })), { danger: true, body: "Their sessions end and sign-in is refused until you enable them." })}>Disable</Btn>
          ) : (
            <Btn onClick={() => void bulk("Enable", (u) => api(`/auth/v1/admin/users/${u.id}`, { method: "PUT", body: { disabled: false } }))}>Enable</Btn>
          )}
          <Btn kind="danger" icon="trash" aria-label="Delete the selected users" onClick={() => void bulk("Delete", (u) => api(`/auth/v1/admin/users/${u.id}`, { method: "DELETE" }), { danger: true, body: "Their sessions end and their rows in auth.users are removed. Rows of yours that point at them stay." })} />
        </Bulk>
      }
      loading={users.loading && !users.data}
      empty={
        users.data && !list.length ? (
          <Empty icon="lock" title={term ? `No user matches “${term}”` : tab !== "all" ? `No ${TAB_LABEL[tab].toLowerCase()} users` : "No users yet"}>
            {term ? "Try part of the email." : tab !== "all" ? "Pick another tab." : "They appear here when they sign up through /auth/v1/signup, or when you add one."}
          </Empty>
        ) : null
      }
      foot={
        <>
          <span>{users.data ? `${num(total)} ${total === 1 ? "user" : "users"}${term ? " match" : ""}` : "…"}</span>
          <span className="sp" />
          {total > PER ? (
            <>
              <Btn small kind="ghost" iconOnly icon="left" aria-label="Previous page" disabled={page === 1} onClick={() => setPage(page - 1)} />
              <span className="num">{page} / {Math.ceil(total / PER)}</span>
              <Btn small kind="ghost" iconOnly icon="right" aria-label="Next page" disabled={page * PER >= total} onClick={() => setPage(page + 1)} />
            </>
          ) : (
            <span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span>
          )}
        </>
      }
    >
      {list.map((u) => (
        <Item
          key={u.id}
          on={open === u.id}
          picked={pick.has(u.id)}
          onOpen={() => go(u.id)}
          onPick={() => pick.toggle(u.id)}
          pickLabel={`Select ${u.email || u.id}`}
          title={<>{u.email || <span className="muted">Anonymous</span>}{u.name && <span className="muted"> · {u.name}</span>}</>}
          meta={
            <>
              {u.is_anonymous && <Pill>anonymous</Pill>}
              {u.disabled ? <Pill tone="bad-p">disabled</Pill> : u.email_verified ? <Pill tone="ok-p">verified</Pill> : <Pill>unverified</Pill>}
              <span>{u.has_password ? "password" : "link or social"}</span>
              <span title={u.last_sign_in_at ? when(u.last_sign_in_at) : undefined}>{u.last_sign_in_at ? `signed in ${ago(u.last_sign_in_at)}` : "never signed in"}</span>
            </>
          }
          aside={<span className="num muted" title={when(u.created_at)}>{ago(u.created_at).replace(" ago", "")}</span>}
        />
      ))}
    </Queue>
  );

  const summary = (
    <Summary>
      <Kpis label="Users at a glance">
        <Kpi label="Users" value={agg ? <Num n={agg.total} /> : "—"} sub={agg ? `${num(agg.new7)} new in 7 days${scope ? ` ${scope}` : ""}` : "…"} spark={<Spark values={agg?.days ?? []} />} />
        <Kpi label="Verified" value={agg ? pct(agg.total ? (agg.verified / agg.total) * 100 : null) : "—"} sub={agg ? `${num(agg.unverified)} not verified` : "…"} tone={agg && agg.unverified && s?.settings.require_verified?.value ? "warn" : undefined} />
        <Kpi label="Signed in, 7 days" value={agg ? <Num n={agg.active7} /> : "—"} sub={agg ? `${num(agg.never)} never signed in` : "…"} />
        <Kpi label="Disabled" value={agg ? <Num n={agg.disabled} /> : "—"} sub={agg ? (agg.disabled ? "sessions ended, sign-in refused" : "none") : "…"} tone={agg?.disabled ? "bad" : undefined} />
      </Kpis>
      {agg && !agg.exact && total > all.length && <p className="pa-note">Counts cover the {num(all.length)} newest users. Admins see every user.</p>}
      <div className="apv-sum-grid">
        <Card title="Status" count={agg ? num(agg.total) : undefined}>
          {agg ? (
            <SegBar
              parts={[
                { key: "verified", label: "Verified", n: agg.verified, color: "var(--success)" },
                { key: "unverified", label: "Not verified", n: agg.unverified, color: "var(--fg-lighter)" },
                { key: "disabled", label: "Disabled", n: agg.disabled, color: "var(--destructive)" },
              ]}
            />
          ) : (
            <div className="ov-skel" style={{ height: 120 }} />
          )}
        </Card>
        <Card title="Sign-in methods" flush>
          {agg ? agg.total ? <BarList labelWidth="11ch" rows={methods} /> : <p className="pa-empty">No users yet.</p> : <div className="ov-card-b"><div className="ov-skel" style={{ height: 90 }} /></div>}
          {agg && !agg.exact && <p className="pa-empty">Linked Google and GitHub accounts show for admins.</p>}
        </Card>
      </div>
      <Card title="From your server">
        <Cli cmd="supabase.auth.admin.listUsers()" />
      </Card>
    </Summary>
  );

  return (
    <Frame section="auth" menuTitle="Authentication" menu={<AuthMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {open ? null : summary}
        <UserPane id={open} wide={wide} onClose={() => setQ({ id: null }, false)} onChanged={reload} {...steps} />
      </Inbox>
      {!wide && <UserPane id={open} wide={false} onClose={() => setQ({ id: null })} onChanged={reload} {...steps} />}
      <AddSheet mode={adding} onClose={() => setAdding(null)} onDone={() => { setAdding(null); reload(); }} />
    </Frame>
  );
}

function UserPane({ id, wide, onClose, onChanged, prev, next }: { id: string | null; wide: boolean; onClose: () => void; onChanged: () => void; prev?: () => void; next?: () => void }) {
  const u = useApi<User>(id ? `/auth/v1/admin/users/${id}` : null);
  const toast = useToast();
  const confirm = useConfirm();
  const user = u.data;
  const act = async (f: () => Promise<any>, done: string) => {
    try {
      await f();
      toast.ok(done);
      void u.reload();
      onChanged();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <Pane
      open={!!id}
      wide={wide}
      prev={prev}
      next={next}
      onClose={onClose}
      title="User"
      head={id ? <Copy text={id} label="user id" /> : null}
      foot={
        user && (
          <>
            <Cli cmd={`supabase.auth.admin.getUserById('${user.id}')`} />
            <span className="sp" />
            <Btn
              kind="danger"
              onClick={async () => {
                if (!(await confirm({ title: `Delete ${user.email || "this anonymous user"}?`, body: "Their sessions end and their row in auth.users is removed. Rows of yours that point at them stay.", ok: "Delete user", danger: true, type: user.email || undefined })))
                  return;
                await act(() => api(`/auth/v1/admin/users/${user.id}`, { method: "DELETE" }), "User deleted");
                onClose();
              }}
            >
              Delete
            </Btn>
          </>
        )
      }
    >
      <Failed error={u.error} what="the user" />
      {user && (
        <>
          <div className="sh-title">{user.email || "Anonymous user"}</div>
          <Kv
            rows={[
              ["Id", <span className="mono" key="i">{user.id}</span>],
              ["Name", user.name ?? <span className="muted">—</span>],
              ["Status", <span className="gap2" key="s">{user.disabled ? <Pill tone="bad-p">disabled</Pill> : <Pill tone="ok-p">active</Pill>}{user.is_anonymous && <Pill>anonymous</Pill>}</span>],
              ["Email", user.email_verified ? <>verified <span className="muted">{when(user.email_verified_at)}</span></> : <span className="muted">not verified</span>],
              ["Password", user.has_password ? "set" : <span className="muted">none (link or social sign-in)</span>],
              ["Created", <span className="num" key="c">{when(user.created_at)}</span>],
              ["Last sign-in", <span className="num" key="l">{user.last_sign_in_at ? `${when(user.last_sign_in_at)} · ${ago(user.last_sign_in_at)}` : "never"}</span>],
            ]}
          />
          <div className="gap2">
            <Btn onClick={() => act(() => api(`/auth/v1/admin/users/${user.id}/logout`, { method: "POST" }), "Signed out of every device")}>Sign out everywhere</Btn>
            <Btn onClick={() => act(() => api(`/auth/v1/admin/users/${user.id}`, { method: "PUT", body: { disabled: !user.disabled } }), user.disabled ? "User enabled" : "User disabled; their sessions ended")}>
              {user.disabled ? "Enable" : "Disable"}
            </Btn>
            {!user.email_verified && <Btn onClick={() => act(() => api(`/auth/v1/admin/users/${user.id}`, { method: "PUT", body: { email_confirm: true } }), "Email marked verified")}>Mark email verified</Btn>}
          </div>
          {!!user.identities?.length && (
            <div className="stack">
              <span className="label">Sign-in methods</span>
              <div className="card">
                <table>
                  <thead><tr><th>Provider</th><th>Email</th><th className="right">Last used</th></tr></thead>
                  <tbody>
                    {user.identities.map((i, n) => (
                      <tr key={n}><td>{i.provider}</td><td className="muted">{i.email ?? "—"}</td><td className="right muted num">{ago(i.last_use_at)}</td></tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
          <div className="stack">
            <span className="label">Multi-factor</span>
            {user.factors?.length ? (
              <div className="card">
                <table>
                  <thead><tr><th>Factor</th><th>Status</th><th className="right">Added</th><th /></tr></thead>
                  <tbody>
                    {user.factors.map((f) => (
                      <tr key={f.id}>
                        <td>{f.friendly_name ?? <span className="muted">{f.factor_type}</span>}</td>
                        <td>{f.status === "verified" ? <Pill tone="ok-p">verified</Pill> : <Pill>unverified</Pill>}</td>
                        <td className="right muted num" title={when(f.created_at)}>{ago(f.created_at)}</td>
                        <td className="right">
                          <Btn
                            small
                            kind="ghost"
                            iconOnly
                            icon="trash"
                            aria-label={`Remove the factor ${f.friendly_name ?? f.id}`}
                            onClick={async () => {
                              if (!(await confirm({ title: "Remove this factor?", body: "Their authenticator app stops working for this account, and sessions it raised go back to aal1.", ok: "Remove", danger: true }))) return;
                              await act(() => api(`/auth/v1/admin/users/${user.id}/factors/${f.id}`, { method: "DELETE" }), "Factor removed");
                            }}
                          />
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            ) : (
              <p className="muted">No authenticator app. People add one with supabase.auth.mfa.enroll().</p>
            )}
          </div>
          <div className="stack">
            <span className="label">app_metadata · set by your server</span>
            <pre className="code" tabIndex={0}>{JSON.stringify(user.app_metadata ?? {}, null, 2)}</pre>
            <span className="label">user_metadata · the user&apos;s own</span>
            <pre className="code" tabIndex={0}>{JSON.stringify(user.user_metadata ?? {}, null, 2)}</pre>
          </div>
        </>
      )}
    </Pane>
  );
}

function AddSheet({ mode, onClose, onDone }: { mode: "create" | "invite" | null; onClose: () => void; onDone: () => void }) {
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [confirmIt, setConfirmIt] = useState(true);
  const [redirect, setRedirect] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  useEffect(() => {
    setEmail("");
    setPassword("");
    setErr(null);
  }, [mode]);
  const submit = async () => {
    setBusy(true);
    setErr(null);
    try {
      if (mode === "create") await api("/auth/v1/admin/users", { method: "POST", body: { email, password: password || undefined, email_confirm: confirmIt } });
      else await api("/auth/v1/admin/invite", { method: "POST", body: { email, redirect_to: redirect || undefined } });
      toast.ok(mode === "create" ? `Added ${email}` : `Invitation sent to ${email}`);
      onDone();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet
      open={!!mode}
      onClose={onClose}
      title={mode === "invite" ? "Invite a user" : "Add a user"}
      foot={
        <>
          <Cli cmd={mode === "invite" ? "supabase.auth.admin.inviteUserByEmail(email)" : "supabase.auth.admin.createUser({ email, password })"} />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={busy || !email} onClick={submit}>{mode === "invite" ? "Send invitation" : "Add user"}</Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title={mode === "invite" ? "Couldn't invite" : "Couldn't add the user"}>{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Email</span>
          <input className="in" type="email" autoComplete="off" value={email} onChange={(e) => setEmail(e.target.value)} required data-autofocus />
        </label>
        {mode === "create" ? (
          <>
            <label className="fl">
              <span>Password</span>
              <input className="in" type="password" autoComplete="new-password" value={password} onChange={(e) => setPassword(e.target.value)} />
              <small>Leave empty for a user who signs in by link or with Google or GitHub.</small>
            </label>
            <Check checked={confirmIt} onChange={setConfirmIt}>
              Count the email as verified
            </Check>
          </>
        ) : (
          <label className="fl">
            <span>Redirect to</span>
            <input className="in mono" value={redirect} onChange={(e) => setRedirect(e.target.value)} placeholder="https://your.app/accept (default: auth.site_url)" />
            <small>The page of your app where they set a password.</small>
          </label>
        )}
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
