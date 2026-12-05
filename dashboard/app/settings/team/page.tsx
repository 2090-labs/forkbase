"use client";

import "../../admin.css";
import "../../agents-core.css";
import Link from "next/link";
import { useState } from "react";
import { Frame, useCan, useProject } from "@/components/shell";
import { SettingsMenu } from "@/components/menus";
import { Btn, Callout, Cli, Copy, Empty, Failed, Icon, Kv, Menu, Num, Pill, SearchField, Secret, Select, Sheet, Tabs, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar } from "@/components/console";
import { api } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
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
  const [q, setQ] = useQuery();
  const open = q.get("id");
  const wide = useWide();
  const go = (id: string) => setQ({ id }, false);
  const steps = useSteps(shownList.map((m) => m.id), open, go);
  const SORTS: [typeof sort, string][] = [["seen", "Last seen"], ["added", "Newest"], ["name", "Name"]];

  const head = (
    <>
      <ConsoleHead
        title="Team"
        info="People who sign in here with their own key and a role, so the audit log says who did what. The service key stays on your servers."
        facts={
          <>
            {me?.kind === "member" ? <Fact label="You">{me.email}, {me.role}</Fact> : <Fact label="You">service key</Fact>}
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
      <Failed error={members.error} what="members" />
    </>
  );

  const roleCard = (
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
  );

  if (!admin)
    return (
      <Frame section="settings" menuTitle="Project settings" menu={<SettingsMenu />}>
        {head}
        {me?.kind === "member" && (
          <Callout tone="info" title={`You are signed in as ${me.email}`}>Your role: <b>{me.role}</b>. {ROLES.find((r) => r.value === me.role)?.what}</Callout>
        )}
        <div className="card"><Empty icon="users" title="Admins manage the team" /></div>
      </Frame>
    );

  const queue = (
    <Queue
      label="Members"
      head={
        <>
          <div className="rn-tabs">
            <Tabs
              small
              label="Role"
              value={roleTab}
              onChange={setRoleTab}
              tabs={[
                { id: "all", label: "All", n: members.data ? list.length : null },
                { id: "admin", label: "Admins", n: members.data ? by("admin") : null },
                { id: "operator", label: "Operators", n: members.data ? by("operator") : null },
                { id: "viewer", label: "Viewers", n: members.data ? by("viewer") : null },
                ...(off ? [{ id: "off" as const, label: "Off", n: off }] : []),
              ]}
            />
          </div>
          <QueueTools>
            <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search by name or email" label="Search members" /></span>
            <Menu
              label="Sort members"
              trigger={<Btn kind="ghost" iconOnly icon="filter" aria-label={`Sort: ${SORTS.find(([k]) => k === sort)?.[1]}`} />}
              items={SORTS.map(([k, l]) => ({ label: l, icon: sort === k ? "check" : undefined, onSelect: () => setSort(k) }))}
            />
            <Btn kind="ghost" iconOnly icon="refresh" aria-label="Refresh" onClick={() => void members.reload()} />
          </QueueTools>
        </>
      }
      loading={!members.data && !members.error}
      empty={
        members.data && !list.length ? (
          <Empty icon="users" title="Only the service key so far">Add the people who review agents&apos; runs as operators, so each approval names who gave it.</Empty>
        ) : members.data && !shownList.length ? (
          <Empty icon="search" title="No member matches">Try another tab or search.</Empty>
        ) : null
      }
      foot={<><span>{num(shownList.length)} {shownList.length === 1 ? "member" : "members"}, by {SORTS.find(([k]) => k === sort)?.[1].toLowerCase()}</span><span className="sp" /><span><kbd>J</kbd> <kbd>K</kbd> move</span></>}
    >
      {shownList.map((m) => (
        <Item
          key={m.id}
          on={open === m.id}
          onOpen={() => go(m.id)}
          title={<span className={m.disabled ? "muted" : undefined}>{m.name ?? m.email}{me?.id === m.id && <span className="muted"> (you)</span>}</span>}
          meta={
            <>
              {m.disabled ? <Pill>turned off</Pill> : <Pill tone={m.role === "admin" ? "brand" : undefined}>{m.role}</Pill>}
              {m.name && <span className="muted ellipsis">{m.email}</span>}
              {m.password && <span className="muted">password</span>}
            </>
          }
          aside={<span className="muted num" title={m.last_seen_at ? when(m.last_seen_at) : undefined}>{m.last_seen_at ? ago(m.last_seen_at) : "never"}</span>}
        />
      ))}
    </Queue>
  );

  const summary = (
    <Summary>
      {me?.kind === "member" && (
        <Callout tone="info" title={`You are signed in as ${me.email}`}>Your role: <b>{me.role}</b>. {ROLES.find((r) => r.value === me.role)?.what}</Callout>
      )}
      <Kpis label="Team">
        <Kpi label="Members" value={members.data ? <Num n={list.length} /> : "—"} sub={members.data ? `${num(on.length)} can sign in` : "…"} />
        <Kpi label="Seen in 7 days" value={members.data ? <Num n={active7} /> : "—"} sub={on.length ? `${pct((active7 / on.length) * 100)} of those on` : "no one on"} />
        <Kpi label="Never signed in" tone={never ? "warn" : undefined} value={members.data ? <Num n={never} /> : "—"} sub="key not used yet" />
        <Kpi label="With a password" value={members.data ? <Num n={withPw} /> : "—"} sub="also sign in by email" />
      </Kpis>
      <div className="apv-sum-grid">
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
        {roleCard}
      </div>
    </Summary>
  );

  const sel = list.find((m) => m.id === open) ?? null;
  const self = !!sel && me?.id === sel.id;
  const pane = (w: boolean) => (
    <Pane
      open={!!sel}
      wide={w}
      onClose={() => setQ({ id: null }, false)}
      title={sel ? sel.name ?? sel.email : ""}
      head={sel && (sel.disabled ? <Pill>turned off</Pill> : self ? <Pill>you</Pill> : null)}
      foot={
        sel && (
          <>
            <Btn kind="danger" disabled={self} onClick={() => void remove(sel)}>Remove</Btn>
            <span className="sp" />
            {sel.disabled ? (
              <Btn onClick={() => void patch(sel, { disabled: false }, `${sel.email} can sign in again`)}>Turn back on</Btn>
            ) : (
              <Btn disabled={self} onClick={() => void patch(sel, { disabled: true }, `${sel.email} is turned off`)}>Turn off</Btn>
            )}
            <Btn onClick={() => setPwFor(sel)}>{sel.password ? "Change password" : "Set a password"}</Btn>
            <Btn kind="primary" icon="key2" onClick={() => void newKey(sel)}>New key</Btn>
          </>
        )
      }
      {...steps}
    >
      {sel && (
        <>
          <div className="fl">
            <span>Role</span>
            <Select
              label={`Role of ${sel.email}`}
              value={sel.role}
              disabled={self || sel.disabled}
              width={200}
              onChange={(v) => void patch(sel, { role: v }, `${sel.email} is ${v === "admin" ? "an" : "a"} ${v} now`)}
              options={ROLES.map((r) => ({ value: r.value, label: r.label }))}
            />
            <small>{ROLES.find((r) => r.value === sel.role)?.what}</small>
          </div>
          <Kv
            rows={[
              ["Email", sel.email],
              ["Id", <Copy key="i" text={sel.id} label="member id" />],
              ["Last seen", sel.last_seen_at ? <span key="l" title={when(sel.last_seen_at)}>{ago(sel.last_seen_at)}</span> : "never"],
              ["Added", <span key="a" title={when(sel.created_at)}>{ago(sel.created_at)} by {sel.created_by}</span>],
              ["Password", sel.password ? "set" : "none, key only"],
            ]}
          />
          <MemberProjects key={sel.id} member={sel} self={self} />
          <MemberLog email={sel.email} />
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
    </Frame>
  );
}

type Entry = { id: string; at: number; actor: string; method: string; path: string; status: number };

/** A member's latest entries in the audit log. */
function MemberLog({ email }: { email: string }) {
  const log = useApi<{ entries: Entry[] }>(`/platform/v1/audit?limit=8&actor=${encodeURIComponent(email)}`);
  const rows = log.data?.entries ?? [];
  return (
    <Card title="Latest in the audit log" flush actions={<Link className="btn btn-sm" href={`/settings/audit/?actor=${encodeURIComponent(email)}`}>All</Link>}>
      {log.error ? (
        <p className="muted ag-pad">The audit log can&apos;t be read.</p>
      ) : !log.data ? (
        <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
      ) : rows.length ? (
        <ul className="ag-mini">
          {rows.map((e) => (
            <li key={e.id}>
              <span className="ellipsis mono"><span className={e.status >= 400 ? "bad" : "muted"}>{e.method}</span> {e.path}</span>
              <span className="muted num" title={when(e.at)}>{ago(e.at)}</span>
            </li>
          ))}
        </ul>
      ) : (
        <p className="muted ag-pad">Nothing yet.</p>
      )}
    </Card>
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

type ProjRole = Member["role"] | "none";
const PROJECT_OPTS: { value: string; label: string }[] = [
  { value: "", label: "Same as their role" },
  { value: "viewer", label: "Viewer" },
  { value: "operator", label: "Operator" },
  { value: "admin", label: "Admin" },
  { value: "none", label: "No access" },
];

/** The member's role in each project other than main: their own role unless set here. */
function MemberProjects({ member, self }: { member: Member; self: boolean }) {
  const projects = useApi<{ enabled: boolean; projects: { name: string }[] }>("/platform/v1/projects");
  const roles = useApi<{ projects: Record<string, ProjRole> }>(`/platform/v1/members/${member.id}/projects`);
  const [busy, setBusy] = useState<string | null>(null);
  const toast = useToast();
  const names = projects.data?.projects.map((p) => p.name) ?? [];
  if (projects.data && (!projects.data.enabled || !names.length)) return null;
  const current = roles.data?.projects ?? {};
  const set = async (name: string, v: string) => {
    setBusy(name);
    const next: Record<string, ProjRole | null> = { ...current };
    next[name] = v ? (v as ProjRole) : null;
    try {
      await api(`/platform/v1/members/${member.id}/projects`, { method: "PUT", body: { projects: next } });
      toast.ok(v === "none" ? `${member.email} can't open ${name} now` : v ? `${member.email} is ${v === "admin" ? "an" : "a"} ${v} in ${name}` : `${member.email} has their own role in ${name}`);
      void roles.reload();
    } catch (e: any) {
      toast.bad(e.message);
    } finally {
      setBusy(null);
    }
  };
  return (
    <Card title="Projects" count={projects.data ? num(names.length + 1) : undefined} flush>
      {projects.error || roles.error ? (
        <p className="muted ag-pad">The projects can&apos;t be read.</p>
      ) : !projects.data || !roles.data ? (
        <div className="ag-pad stack"><div className="skel" /><div className="skel" /></div>
      ) : (
        <ul className="ag-mini">
          <li>
            <span className="mono">main</span>
            <span className="muted">{member.role}</span>
          </li>
          {names.map((n) => (
            <li key={n}>
              <span className="mono">{n}</span>
              <Select
                label={`${member.email}'s role in ${n}`}
                value={current[n] ?? ""}
                disabled={self || member.disabled || busy === n}
                width={180}
                onChange={(v) => void set(n, v)}
                options={PROJECT_OPTS}
              />
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}
