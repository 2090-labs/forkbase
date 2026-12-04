"use client";

import { Logo } from "@/components/logos";
import "../../platform-a.css";
import { useEffect, useMemo, useState } from "react";
import { Frame, useCan } from "@/components/shell";
import { AuthMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, Kv, LoadingRows, Num, Pill, SearchField, Sheet, useConfirm, useToast, Check } from "@/components/ui";
import { BarList, Card, ConsoleHead, Fact, Health, Kpi, Kpis, pct, SegBar, Spark } from "@/components/console";
import { int, perDay, useAggregates } from "@/components/platform-a";
import { api, AuthSettings, User } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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

export default function Users() {
  const [q, setQ] = useQuery();
  const { admin } = useCan();
  const [find, setFind] = useState("");
  const [term, setTerm] = useState("");
  const [page, setPage] = useState(1);
  const [adding, setAdding] = useState<"create" | "invite" | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const t = setTimeout(() => {
      setTerm(find.trim());
      setPage(1);
    }, 250);
    return () => clearTimeout(t);
  }, [find]);
  const users = useApi<{ users: User[]; total: number }>(`/auth/v1/admin/users?page=${page}&per_page=${PER}${term ? `&q=${encodeURIComponent(term)}` : ""}`);
  const settings = useApi<AuthSettings>(admin ? "/auth/v1/admin/settings" : null);
  const secs = useMemo(() => Math.floor(Date.now() / 1000), [tick]); // eslint-disable-line react-hooks/exhaustive-deps
  const sql = useAggregates(admin ? usersSql(secs) : null, tick);
  const open = q.get("id");
  const list = users.data?.users ?? [];
  const total = users.data?.total ?? 0;
  const reload = () => {
    void users.reload();
    setTick((t) => t + 1);
  };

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
    return users.data && !term && page === 1 ? fromList(list) : null;
  }, [sql.data, users.data, term, page]); // eslint-disable-line react-hooks/exhaustive-deps

  const s = settings.data;
  const sv = (k: string) => s?.settings[k]?.value;
  const scope = agg && !agg.exact ? (total > list.length ? `of the ${num(list.length)} newest` : undefined) : undefined;
  const methods = agg
    ? [
        { key: "password", label: "Password", n: agg.password, color: "var(--violet)" },
        ...agg.providers.map((p, i) => ({ key: p.provider, label: p.provider[0].toUpperCase() + p.provider.slice(1), n: p.n, color: i % 2 ? "var(--chart-2)" : "var(--chart-3)" })),
        { key: "nopw", label: "No password", n: agg.total - agg.password, color: "var(--fg-lighter)" },
      ]
    : [];

  return (
    <Frame section="auth" menuTitle="Authentication" menu={<AuthMenu />}>
      <ConsoleHead
        title="Users"
        facts={
          <>
            <Fact label="Users">{users.data ? num(total) : "…"}</Fact>
            {s && <Fact label="Sign-ups" tone={sv("signups") ? undefined : "warn"}>{sv("signups") ? "open" : "closed"}</Fact>}
            {s && <Health ok={s.email_on} label="Email" detail={String(sv("email.mode") ?? (s.email_on ? "on" : "off"))} />}
            {s && <Health ok={s.google_on ? true : null} label="Google" logo={<Logo brand="google" size={13} />} />}
            {s && <Health ok={s.github_on ? true : null} label="GitHub" logo={<Logo brand="github" size={13} />} />}
          </>
        }
      >
        <Btn onClick={() => setAdding("invite")}>Invite</Btn>
        <Btn kind="primary" icon="plus" onClick={() => setAdding("create")}>
          Add user
        </Btn>
      </ConsoleHead>

      <Kpis label="Users at a glance">
        <Kpi
          label="Users"
          value={agg ? <Num n={agg.total} /> : "—"}
          sub={agg ? `${num(agg.new7)} new in 7 days${scope ? ` ${scope}` : ""}` : "…"}
          spark={<Spark values={agg?.days ?? []} />}
        />
        <Kpi
          label="Verified"
          value={agg ? pct(agg.total ? (agg.verified / agg.total) * 100 : null) : "—"}
          sub={agg ? `${num(agg.unverified)} not verified` : "…"}
          tone={agg && agg.unverified && s?.settings.require_verified?.value ? "warn" : undefined}
        />
        <Kpi label="Signed in, 7 days" value={agg ? <Num n={agg.active7} /> : "—"} sub={agg ? `${num(agg.never)} never signed in` : "…"} />
        <Kpi label="Disabled" value={agg ? <Num n={agg.disabled} /> : "—"} sub={agg ? (agg.disabled ? "sessions ended, sign-in refused" : "none") : "…"} tone={agg?.disabled ? "bad" : undefined} />
      </Kpis>
      {agg && !agg.exact && total > list.length && <p className="pa-note">Counts above cover the {num(list.length)} newest users. Admins see every user.</p>}

      <div className="ov-grid">
        <Card
          title="All users"
          count={users.data ? num(total) : undefined}
          flush
          actions={
            <>
              <SearchField value={find} onChange={setFind} placeholder="Search by email or name" label="Search users" />
              <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={reload} />
            </>
          }
        >
          <Failed error={users.error} what="users" />
          <div className="scroll" tabIndex={0} role="region" aria-label="Users">
            <table className="ov-table pa-table">
              <thead>
                <tr><th>User</th><th>Sign-in</th><th>Status</th><th className="right">Created</th><th className="right">Last sign-in</th></tr>
              </thead>
              {users.loading && !users.data ? (
                <LoadingRows cols={5} rows={6} />
              ) : (
                <tbody className="rows">
                  {list.map((u) => (
                    <tr key={u.id} tabIndex={0} aria-selected={open === u.id} onClick={() => setQ({ id: u.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: u.id })}>
                      <td>
                        <div className="t ellipsis">{u.email}{u.name && <span className="muted"> · {u.name}</span>}</div>
                        <div className="sub mono">{u.id}</div>
                      </td>
                      <td className="muted">{u.has_password ? "password" : "link or social"}</td>
                      <td>
                        {u.disabled ? <Pill tone="bad-p">disabled</Pill> : u.email_verified ? <Pill tone="ok-p">verified</Pill> : <Pill>unverified</Pill>}
                      </td>
                      <td className="right muted num" title={when(u.created_at)}>{ago(u.created_at)}</td>
                      <td className="right muted num" title={u.last_sign_in_at ? when(u.last_sign_in_at) : undefined}>{u.last_sign_in_at ? ago(u.last_sign_in_at) : "never"}</td>
                    </tr>
                  ))}
                </tbody>
              )}
            </table>
            {users.data && !list.length && (
              <Empty icon="lock" title={term ? `No user matches “${term}”` : "No users yet"}>
                {term ? "Try part of the email." : "They appear here when they sign up through /auth/v1/signup, or when you add one."}
              </Empty>
            )}
          </div>
          <div className="tfoot">
            <span>{users.data ? `${num(total)} ${total === 1 ? "user" : "users"}${term ? ` match` : ""}` : "…"}</span>
            {total > PER && (
              <>
                <Btn small disabled={page === 1} onClick={() => setPage(page - 1)}>Previous</Btn>
                <span className="num">Page {page} of {Math.ceil(total / PER)}</span>
                <Btn small disabled={page * PER >= total} onClick={() => setPage(page + 1)}>Next</Btn>
              </>
            )}
            <span className="sp" />
            <span className="hide-sm">From a server: <code>supabase.auth.admin.listUsers()</code></span>
          </div>
        </Card>

        <div className="pa-side">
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
            {agg ? (
              agg.total ? <BarList labelWidth="11ch" rows={methods} /> : <p className="pa-empty">No users yet.</p>
            ) : (
              <div className="ov-card-b"><div className="ov-skel" style={{ height: 90 }} /></div>
            )}
            {agg && !agg.exact && <p className="pa-empty">Linked Google and GitHub accounts show for admins.</p>}
          </Card>
        </div>
      </div>

      <UserSheet id={open} onClose={() => setQ({ id: null })} onChanged={reload} />
      <AddSheet mode={adding} onClose={() => setAdding(null)} onDone={() => { setAdding(null); reload(); }} />
    </Frame>
  );
}

function UserSheet({ id, onClose, onChanged }: { id: string | null; onClose: () => void; onChanged: () => void }) {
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
    <Sheet
      open={!!id}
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
                if (!(await confirm({ title: `Delete ${user.email}?`, body: "Their sessions end and their row in auth.users is removed. Rows of yours that point at them stay.", ok: "Delete user", danger: true, type: user.email ?? undefined })))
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
          <div className="sh-title">{user.email}</div>
          <Kv
            rows={[
              ["Id", <span className="mono" key="i">{user.id}</span>],
              ["Name", user.name ?? <span className="muted">—</span>],
              ["Status", user.disabled ? <Pill tone="bad-p">disabled</Pill> : <Pill tone="ok-p">active</Pill>],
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
            <span className="label">app_metadata · set by your server</span>
            <pre className="code" tabIndex={0}>{JSON.stringify(user.app_metadata ?? {}, null, 2)}</pre>
            <span className="label">user_metadata · the user&apos;s own</span>
            <pre className="code" tabIndex={0}>{JSON.stringify(user.user_metadata ?? {}, null, 2)}</pre>
          </div>
        </>
      )}
    </Sheet>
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
