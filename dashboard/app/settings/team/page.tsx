"use client";

import "../../admin.css";
import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Empty, Failed, Icon, LoadingRows, Menu, Num, Pill, SearchField, Secret, Select, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar } from "@/components/console";
import { api } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago, num, when } from "@/lib/format";

type Member = { id: string; email: string; name: string | null; role: "viewer" | "operator" | "admin"; disabled: boolean; created_by: string; created_at: number; last_seen_at: number | null; password?: boolean };

const ROLES: { value: Member["role"]; label: string; what: string }[] = [
  { value: "viewer", label: "Viewer", what: "Reads everything the dashboard shows, and tries merge policies against runs. Changes nothing." },
  { value: "operator", label: "Operator", what: "A viewer who also approves, rejects, undoes and discards agents' runs, and cancels, retries or runs jobs." },
  { value: "admin", label: "Admin", what: "Everything the service key does: tables, SQL, settings, policies, backups, and the team." },
];

const DAY = 86_400_000;

export default function Team() {
  const { project } = useProject();
  const { admin } = useCan();
  const members = useApi<{ members: Member[] }>(admin ? "/platform/v1/members" : null, 30000);
  const [adding, setAdding] = useState(false);
  const [shown, setShown] = useState<{ email: string; key: string; again: boolean } | null>(null);
  const [pwFor, setPwFor] = useState<Member | null>(null);
  const [find, setFind] = useState("");
  const [roleTab, setRoleTab] = useState<"all" | Member["role"] | "off">("all");
  const [sort, setSort] = useState<"seen" | "added" | "name">("seen");
  const toast = useToast();
  const confirm = useConfirm();
  const me = project.me;
  const list = members.data?.members ?? [];
  const on = list.filter((m) => !m.disabled);
  const by = (r: Member["role"]) => on.filter((m) => m.role === r).length;
  const off = list.length - on.length;
  const now = Date.now();
  const active7 = on.filter((m) => m.last_seen_at && now - m.last_seen_at < 7 * DAY).length;
  const never = on.filter((m) => !m.last_seen_at).length;
  const withPw = list.filter((m) => m.password).length;
  const f = find.trim().toLowerCase();
  const shownList = list
    .filter((m) => (roleTab === "all" ? true : roleTab === "off" ? m.disabled : !m.disabled && m.role === roleTab))
    .filter((m) => !f || m.email.toLowerCase().includes(f) || (m.name ?? "").toLowerCase().includes(f))
    .sort((a, b) => (sort === "name" ? (a.name ?? a.email).localeCompare(b.name ?? b.email) : sort === "added" ? b.created_at - a.created_at : (b.last_seen_at ?? 0) - (a.last_seen_at ?? 0)));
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
  const sortTh = (k: typeof sort, children: string) => (
    <th aria-sort={sort === k ? (k === "name" ? "ascending" : "descending") : undefined}>
      <button type="button" className="ad-th" onClick={() => setSort(k)}>{children}{sort === k && <Icon name={k === "name" ? "up" : "down"} size={12} />}</button>
    </th>
  );
  return (
    <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
      <ConsoleHead
        title="Team"
        facts={
          <>
            {me?.kind === "member" ? <Fact label="You">{me.email} · {me.role}</Fact> : <Fact label="You">service key</Fact>}
            {admin && members.data && (
              <>
                <Fact label="Members">{num(list.length)}</Fact>
                <Fact label="Admins">{num(by("admin"))}</Fact>
                {off > 0 && <Fact label="Turned off" tone="warn">{num(off)}</Fact>}
              </>
            )}
          </>
        }
      >
        {admin && <Btn kind="primary" icon="plus" onClick={() => setAdding(true)}>Add a member</Btn>}
      </ConsoleHead>
      <p className="ad-note">People who sign in to this dashboard with their own key, each with a role, so the audit log says who did what. The service key stays for your servers.</p>
      {me?.kind === "member" && (
        <Callout tone="info" title={`You are signed in as ${me.email}`}>Your role: <b>{me.role}</b>. {ROLES.find((r) => r.value === me.role)?.what}</Callout>
      )}
      {!admin ? (
        <div className="card"><Empty icon="users" title="Admins manage the team" /></div>
      ) : (
        <>
          <Failed error={members.error} what="members" />
          <Kpis label="Team">
            <Kpi label="Members" value={members.data ? <Num n={list.length} /> : "—"} sub={members.data ? `${num(on.length)} can sign in` : "…"} />
            <Kpi label="Seen in 7 days" value={members.data ? <Num n={active7} /> : "—"} sub={on.length ? `${pct((active7 / on.length) * 100)} of those on` : "no one on"} />
            <Kpi label="Never signed in" tone={never ? "warn" : undefined} value={members.data ? <Num n={never} /> : "—"} sub="key not used yet" />
            <Kpi label="With a password" value={members.data ? <Num n={withPw} /> : "—"} sub="also sign in by email" />
          </Kpis>
          <div className="ov-grid">
            <Card
              title="Members"
              count={members.data ? num(shownList.length) : undefined}
              flush
              actions={
                <Tabs
                  small
                  label="Role"
                  value={roleTab}
                  onChange={setRoleTab}
                  tabs={[
                    { id: "all", label: "All", n: list.length },
                    { id: "admin", label: "Admins", n: by("admin") },
                    { id: "operator", label: "Operators", n: by("operator") },
                    { id: "viewer", label: "Viewers", n: by("viewer") },
                    ...(off ? [{ id: "off" as const, label: "Off", n: off }] : []),
                  ]}
                />
              }
            >
              {list.length > 5 && (
                <div className="ov-card-b" style={{ paddingBottom: "var(--space-3)" }}>
                  <div className="ad-tools"><SearchField value={find} onChange={setFind} placeholder="Search by name or email" label="Search members" /></div>
                </div>
              )}
              <div className="scroll" tabIndex={0} role="region" aria-label="Members">
                <table className="ov-table ad-table">
                  <thead><tr>{sortTh("name", "Member")}<th>Role</th>{sortTh("seen", "Last seen")}{sortTh("added", "Added")}<th className="right"><span className="sr">Actions</span></th></tr></thead>
                  {!members.data ? <LoadingRows cols={5} rows={3} /> : (
                    <tbody>
                      {shownList.map((m) => {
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
                {members.data && list.length > 0 && !shownList.length && <div className="ad-empty">No member matches.</div>}
              </div>
              {members.data && list.length > 0 && (
                <div className="ad-foot"><span>Their actions are in the <Link href="/settings/audit/" style={{ textDecoration: "underline" }}>audit log</Link>.</span></div>
              )}
            </Card>
            <div className="ad-side">
              <Card title="By role" count={members.data ? num(list.length) : undefined}>
                <SegBar
                  parts={[
                    { key: "admin", label: "Admins", n: by("admin"), color: "var(--brand-fill)" },
                    { key: "operator", label: "Operators", n: by("operator"), color: "var(--violet)" },
                    { key: "viewer", label: "Viewers", n: by("viewer"), color: "var(--info)" },
                    { key: "off", label: "Turned off", n: off, color: "var(--fg-muted)" },
                  ]}
                />
              </Card>
              <Card title="Roles" flush>
                <ul className="ad-roles">
                  {ROLES.map((r) => (
                    <li key={r.value}>
                      <Icon name={r.value === "admin" ? "shield" : r.value === "operator" ? "check" : "eye"} size={14} />
                      <div><b>{r.label}</b><p>{r.what}</p></div>
                    </li>
                  ))}
                </ul>
              </Card>
            </div>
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
