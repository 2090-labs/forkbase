"use client";

import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, Icon, LoadingRows, Menu, PageHead, Pill, Secret, Select, Sheet, useConfirm, useToast } from "@/components/ui";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, when } from "@/lib/format";

type Member = { id: string; email: string; name: string | null; role: "viewer" | "operator" | "admin"; disabled: boolean; created_by: string; created_at: number; last_seen_at: number | null; password?: boolean };

const ROLES: { value: Member["role"]; label: string; what: string }[] = [
  { value: "viewer", label: "Viewer", what: "Reads everything the dashboard shows, and tries merge policies against runs. Changes nothing." },
  { value: "operator", label: "Operator", what: "A viewer who also approves, rejects, undoes and discards agents' runs, and cancels, retries or runs jobs." },
  { value: "admin", label: "Admin", what: "Everything the service key does: tables, SQL, settings, policies, backups, and the team." },
];

export default function Team() {
  const { project } = useProject();
  const { admin } = useCan();
  const members = useApi<{ members: Member[] }>(admin ? "/platform/v1/members" : null);
  const [adding, setAdding] = useState(false);
  const [shown, setShown] = useState<{ email: string; key: string; again: boolean } | null>(null);
  const [pwFor, setPwFor] = useState<Member | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const me = project.me;
  const list = members.data?.members ?? [];
  const patch = async (m: Member, body: object, done: string) => {
    try {
      await api(`/platform/v1/members/${m.id}`, { method: "PATCH", body });
      toast.ok(done);
      void members.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const newKey = async (m: Member) => {
    if (!(await confirm({ title: `A new key for ${m.email}?`, body: "Their current key stops working within a few seconds. Send them the new one.", ok: "Make a new key", danger: true }))) return;
    try {
      const r = await api<{ key: string }>(`/platform/v1/members/${m.id}/key`, { method: "POST" });
      setShown({ email: m.email, key: r.key, again: true });
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const remove = async (m: Member) => {
    if (!(await confirm({ title: `Remove ${m.email}?`, body: "Their key stops working within a few seconds. The audit log keeps what they did.", ok: "Remove", danger: true }))) return;
    try {
      await api(`/platform/v1/members/${m.id}`, { method: "DELETE" });
      toast.ok(`${m.email} removed`);
      void members.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <PageHead title="Team" sub="People who sign in to this dashboard with their own key, each with a role, so the audit log says who did what. The service key stays for your servers.">
        {admin && <Btn kind="primary" icon="plus" onClick={() => setAdding(true)}>Add a member</Btn>}
      </PageHead>
      {me?.kind === "member" && (
        <Callout tone="info" title={`You are signed in as ${me.email}`}>Your role: <b>{me.role}</b>. {ROLES.find((r) => r.value === me.role)?.what}</Callout>
      )}
      {!admin ? (
        <div className="card"><Empty icon="users" title="Admins manage the team" /></div>
      ) : (
        <>
          <Failed error={members.error} what="members" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Members">
              <table>
                <thead><tr><th>Member</th><th>Role</th><th>Last seen</th><th>Added</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                {!members.data ? <LoadingRows cols={5} rows={2} /> : (
                  <tbody>
                    {list.map((m) => {
                      const self = me?.id === m.id;
                      return (
                        <tr key={m.id} className={m.disabled ? "muted" : undefined}>
                          <td>
                            <div className="t">{m.name ?? m.email}{self && <span className="muted"> (you)</span>}</div>
                            <div className="sub">{m.name ? m.email : <span className="mono">{m.id}</span>}{m.password && <span className="muted"> · password</span>}</div>
                          </td>
                          <td>
                            {m.disabled ? <Pill>turned off</Pill> : (
                              <Select label={`Role of ${m.email}`} value={m.role} disabled={self} width={130}
                                onChange={(v) => void patch(m, { role: v }, `${m.email} is ${v === "admin" ? "an" : "a"} ${v} now`)}
                                options={ROLES.map((r) => ({ value: r.value, label: r.label }))} />
                            )}
                          </td>
                          <td className="muted num" title={m.last_seen_at ? when(m.last_seen_at) : undefined}>{m.last_seen_at ? ago(m.last_seen_at) : "never"}</td>
                          <td className="muted" title={when(m.created_at)}>{ago(m.created_at)} <span className="hide-sm">by {m.created_by}</span></td>
                          <td className="right">
                            <Menu label={`Actions for ${m.email}`} trigger={<Btn kind="ghost" small iconOnly icon="more" aria-label={`Actions for ${m.email}`} />} items={[
                              { label: m.password ? "Change password" : "Set a password", icon: "lock", onSelect: () => setPwFor(m) },
                              { label: "New key", icon: "key2", onSelect: () => void newKey(m) },
                              m.disabled
                                ? { label: "Turn back on", icon: "play", onSelect: () => void patch(m, { disabled: false }, `${m.email} can sign in again`) }
                                : { label: "Turn off", icon: "x", disabled: self, onSelect: () => void patch(m, { disabled: true }, `${m.email} is turned off`) },
                              "sep",
                              { label: "Remove", icon: "trash", danger: true, disabled: self, onSelect: () => void remove(m) },
                            ]} />
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                )}
              </table>
              {members.data && !list.length && <Empty icon="users" title="Only the service key so far">Add the people who review agents&apos; runs as operators, so each approval names who gave it.</Empty>}
            </div>
          </div>
          <div className="role-grid">
            {ROLES.map((r) => (
              <div key={r.value} className="panel">
                <div className="gap2"><Icon name={r.value === "admin" ? "shield" : r.value === "operator" ? "check" : "eye"} size={14} /><b>{r.label}</b></div>
                <p className="muted">{r.what}</p>
              </div>
            ))}
          </div>
          <SetPassword member={pwFor} onClose={() => setPwFor(null)} onDone={(m) => { setPwFor(null); toast.ok(`${m.email} can sign in with that password`); void members.reload(); }} />
          <AddMember open={adding} onClose={() => setAdding(false)} onDone={(email, key) => { setAdding(false); setShown({ email, key, again: false }); void members.reload(); }} />
          <Sheet open={!!shown} onClose={() => setShown(null)} title={shown?.again ? `New key for ${shown?.email}` : `${shown?.email} added`} foot={<><span className="sp" /><Btn kind="primary" onClick={() => setShown(null)}>Done</Btn></>}>
            {shown && (
              <>
                <Callout title="Copy the key now">It is shown once. Send it to {shown.email} privately; they paste it on the sign-in page.</Callout>
                <Secret value={shown.key} label="the member key" />
              </>
            )}
          </Sheet>
        </>
      )}
    </Frame>
  );
}

function AddMember({ open, onClose, onDone }: { open: boolean; onClose: () => void; onDone: (email: string, key: string) => void }) {
  const [email, setEmail] = useState("");
  const [name, setName] = useState("");
  const [role, setRole] = useState<Member["role"]>("operator");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    setBusy(true);
    setErr(null);
    try {
      const r = await api<Member & { key: string }>("/platform/v1/members", { method: "POST", body: { email, name: name || undefined, role } });
      setEmail("");
      setName("");
      onDone(r.email, r.key);
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet open={open} onClose={onClose} title="Add a member" foot={<><Cli cmd="POST /platform/v1/members" /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || !email} onClick={() => void submit()}>Add and make a key</Btn></>}>
      {err && <Callout tone="bad" title="Couldn't add them">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Email</span>
          <input className="in" type="email" value={email} onChange={(e) => setEmail(e.target.value)} placeholder="sam@yourco.com" required data-autofocus />
          <small>It names them in the audit log and on the runs they decide. Nothing is sent to it.</small>
        </label>
        <label className="fl">
          <span>Name <span className="muted">(optional)</span></span>
          <input className="in" value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <div className="fl">
          <span>Role</span>
          <Select label="Role" value={role} onChange={(v) => setRole(v as Member["role"])} options={ROLES.map((r) => ({ value: r.value, label: r.label }))} width={200} />
          <small>{ROLES.find((r) => r.value === role)?.what}</small>
        </div>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}

function SetPassword({ member, onClose, onDone }: { member: Member | null; onClose: () => void; onDone: (m: Member) => void }) {
  const [pw, setPw] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!member) return;
    setBusy(true);
    setErr(null);
    try {
      await api(`/platform/v1/members/${member.id}/password`, { method: "PUT", body: { password: pw } });
      setPw("");
      onDone(member);
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet open={!!member} onClose={onClose} title={member?.password ? `Change ${member?.email}'s password` : `A password for ${member?.email}`} foot={<><Cli cmd="forkbase owner --email …" /><span className="sp" /><Btn onClick={onClose}>Cancel</Btn><Btn kind="primary" disabled={busy || pw.length < 8} onClick={() => void submit()}>Save password</Btn></>}>
      {err && <Callout tone="bad" title="Couldn't save it">{err}</Callout>}
      <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
        <label className="fl">
          <span>Password</span>
          <input className="in" type="password" autoComplete="new-password" minLength={8} value={pw} onChange={(e) => setPw(e.target.value)} required data-autofocus />
          <small>At least 8 characters. They sign in with their email and this; their other sign-ins end. Their key keeps working.</small>
        </label>
        <button type="submit" hidden />
      </form>
    </Sheet>
  );
}
