"use client";

import { useEffect, useState } from "react";
import { Frame } from "@/components/shell";
import { AuthMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, Kv, LoadingRows, PageHead, Pill, SearchField, Sheet, useConfirm, useToast } from "@/components/ui";
import { api, User } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

const PER = 50;

export default function Users() {
  const [q, setQ] = useQuery();
  const [find, setFind] = useState("");
  const [term, setTerm] = useState("");
  const [page, setPage] = useState(1);
  const [adding, setAdding] = useState<"create" | "invite" | null>(null);
  useEffect(() => {
    const t = setTimeout(() => {
      setTerm(find.trim());
      setPage(1);
    }, 250);
    return () => clearTimeout(t);
  }, [find]);
  const users = useApi<{ users: User[]; total: number }>(`/auth/v1/admin/users?page=${page}&per_page=${PER}${term ? `&q=${encodeURIComponent(term)}` : ""}`);
  const open = q.get("id");
  const list = users.data?.users ?? [];
  const total = users.data?.total ?? 0;
  return (
    <Frame section="auth" menuTitle="Authentication" menu={<AuthMenu />}>
      <PageHead title="Users" sub="People who sign up to your app. Their sessions sign requests to /rest/v1 and /storage/v1 as authenticated.">
        <Btn onClick={() => setAdding("invite")}>Invite</Btn>
        <Btn kind="primary" icon="plus" onClick={() => setAdding("create")}>
          Add user
        </Btn>
      </PageHead>
      <div className="toolbar">
        <SearchField value={find} onChange={setFind} placeholder="Search by email or name" label="Search users" />
        <span className="sp" />
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void users.reload()} />
      </div>
      <Failed error={users.error} what="users" />
      <div className="card">
        <div className="scroll" tabIndex={0} role="region" aria-label="Users">
          <table>
            <thead>
              <tr><th>User</th><th>Provider</th><th>Status</th><th>Created</th><th className="right">Last sign-in</th></tr>
            </thead>
            {users.loading && !users.data ? (
              <LoadingRows cols={5} />
            ) : (
              <tbody className="rows">
                {list.map((u) => (
                  <tr key={u.id} tabIndex={0} aria-selected={open === u.id} onClick={() => setQ({ id: u.id })} onKeyDown={(e) => e.key === "Enter" && setQ({ id: u.id })}>
                    <td>
                      <div className="t">{u.email}</div>
                      <div className="sub"><span className="mono">{u.id}</span>{u.name && <>· {u.name}</>}</div>
                    </td>
                    <td className="muted">{u.has_password ? "email" : "link or social"}</td>
                    <td>
                      {u.disabled ? <Pill tone="bad-p">disabled</Pill> : u.email_verified ? <Pill tone="ok-p">verified</Pill> : <Pill>unverified</Pill>}
                    </td>
                    <td className="muted num">{when(u.created_at)}</td>
                    <td className="right muted num">{u.last_sign_in_at ? ago(u.last_sign_in_at) : "never"}</td>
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
          <span>{users.data ? `${num(total)} ${total === 1 ? "user" : "users"}` : "…"}</span>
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
      </div>
      <UserSheet id={open} onClose={() => setQ({ id: null })} onChanged={() => void users.reload()} />
      <AddSheet mode={adding} onClose={() => setAdding(null)} onDone={() => { setAdding(null); void users.reload(); }} />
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
            <label className="check">
              <input type="checkbox" checked={confirmIt} onChange={(e) => setConfirmIt(e.target.checked)} />
              Count the email as verified
            </label>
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
