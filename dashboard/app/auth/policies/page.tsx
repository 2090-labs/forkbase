"use client";

import "../../platform-a.css";
import Link from "next/link";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AuthMenu } from "@/components/menus";
import { Btn, Callout, Check, Empty, Failed, Icon, Num, Pill, SearchField, Select, Sheet, Tabs, Toggle, useConfirm, useToast } from "@/components/ui";
import { Inbox, Item, Pane, Queue, QueueTools, Summary, useSteps, useWide } from "@/components/inbox";
import { BarList, Card, ConsoleHead, Fact, Kpi, Kpis, pct, SegBar } from "@/components/console";
import { objects, pgArray, runSql, Table } from "@/lib/api";
import { useApi, useKey, useQuery } from "@/lib/hooks";
import { highlight, ident, lit, num } from "@/lib/format";

type Rel = { schema: string; name: string; rls: boolean; api: boolean };
type Policy = { schema: string; table: string; name: string; permissive: boolean; roles: string[]; cmd: Cmd; using: string | null; check: string | null };
type Cmd = "ALL" | "SELECT" | "INSERT" | "UPDATE" | "DELETE";

const CMDS: { value: Cmd; label: string }[] = [
  { value: "SELECT", label: "SELECT · read" },
  { value: "INSERT", label: "INSERT · add" },
  { value: "UPDATE", label: "UPDATE · change" },
  { value: "DELETE", label: "DELETE · remove" },
  { value: "ALL", label: "ALL · everything" },
];
const ROLES = ["anon", "authenticated"] as const;
const usesUsing = (c: Cmd) => c !== "INSERT";
const usesCheck = (c: Cmd) => c === "INSERT" || c === "UPDATE" || c === "ALL";
const q = (s: string) => `"${s.replace(/"/g, '""')}"`;
const qn = (schema: string, name: string) => `${ident(schema)}.${ident(name)}`;
const key = (r: { schema: string; name?: string; table?: string }) => `${r.schema}.${r.name ?? r.table}`;

/** Where a table stands: policies apply and exist, RLS on with none (only the service key gets in), RLS off and
 *  reachable by the API roles, or RLS off with no grants to them. */
type Cover = "covered" | "locked" | "exposed" | "private";
const cover = (r: Rel, n: number): Cover => (r.rls ? (n ? "covered" : "locked") : r.api ? "exposed" : "private");
const COVER: { k: Cover; label: string; color: string }[] = [
  { k: "covered", label: "RLS on, with policies", color: "var(--success)" },
  { k: "locked", label: "RLS on, no policy", color: "var(--violet)" },
  { k: "exposed", label: "RLS off, API can reach", color: "var(--destructive)" },
  { k: "private", label: "RLS off, service key only", color: "var(--fg-lighter)" },
];
const CMD_COLOR: Record<Cmd, string> = { SELECT: "var(--chart-1)", INSERT: "var(--chart-2)", UPDATE: "var(--chart-4)", DELETE: "var(--chart-3)", ALL: "var(--fg-lighter)" };
type Filter = "all" | Cover;

/** Forkbase's own tables whose policies people write: storage.objects (files) and realtime.messages (private
 *  realtime channels). */
const OWN = (r: { schema: string }) => r.schema === "storage" || r.schema === "realtime";

/** The served tables (and storage.objects, realtime.messages), whether row level security is on, and every policy on them. */
function useRls(schemas: string[]) {
  const [rels, setRels] = useState<Rel[] | null>(null);
  const [pols, setPols] = useState<Policy[]>([]);
  const [error, setError] = useState<Error | null>(null);
  const where = (s: string, t: string) => `(${s} in (${schemas.map(lit).join(", ") || "''"}) or (${s} = 'storage' and ${t} = 'objects') or (${s} = 'realtime' and ${t} = 'messages'))`;
  const load = async () => {
    try {
      const [a, b] = await runSql(
        `select n.nspname as schema, c.relname as name, c.relrowsecurity as rls,
                has_table_privilege('anon', c.oid, 'select,insert,update,delete') or has_table_privilege('authenticated', c.oid, 'select,insert,update,delete') as api
           from pg_class c join pg_namespace n on n.oid = c.relnamespace
          where c.relkind in ('r', 'p') and ${where("n.nspname", "c.relname")}
          order by n.nspname in ('storage', 'realtime'), n.nspname, c.relname;
         select schemaname as schema, tablename as "table", policyname as name, permissive, roles::text as roles, cmd, qual, with_check
           from pg_policies where ${where("schemaname", "tablename")} order by policyname;`,
      );
      setRels(objects(a).map((r) => ({ schema: r.schema!, name: r.name!, rls: r.rls === "t" || r.rls === "true", api: r.api === "t" || r.api === "true" })));
      setPols(
        objects(b).map((p) => ({
          schema: p.schema!,
          table: p.table!,
          name: p.name!,
          permissive: (p.permissive ?? "PERMISSIVE").toUpperCase() === "PERMISSIVE",
          roles: pgArray(p.roles),
          cmd: (p.cmd ?? "ALL").toUpperCase() as Cmd,
          using: p.qual,
          check: p.with_check,
        })),
      );
      setError(null);
    } catch (e: any) {
      setError(e);
      setRels((r) => r ?? []);
    }
  };
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [schemas.join(",")]);
  return { rels, pols, error, load };
}

export default function Policies() {
  const { project } = useProject();
  const { rels, pols, error, load } = useRls(project.schemas);
  const tables = useApi<{ tables: Table[] }>("/platform/v1/tables");
  const [qs, setQs] = useQuery();
  const [find, setFind] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [sheet, setSheet] = useState<{ rel: Rel; policy: Policy | null } | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const count = (r: Rel) => pols.filter((p) => p.schema === r.schema && p.table === r.name).length;
  const state = new Map((rels ?? []).map((r) => [key(r), cover(r, count(r))]));
  const byCover = (c: Cover) => (rels ?? []).filter((r) => state.get(key(r)) === c).length;
  const shown = (rels ?? []).filter((r) => key(r).toLowerCase().includes(find.toLowerCase()) && (filter === "all" || state.get(key(r)) === filter));
  const off = (rels ?? []).filter((r) => !r.rls && r.api && !OWN(r));
  const nRls = (rels ?? []).filter((r) => r.rls).length;
  const cmdCounts = (["SELECT", "INSERT", "UPDATE", "DELETE", "ALL"] as Cmd[]).map((c) => ({ key: c, label: <span className="mono">{c}</span>, n: pols.filter((p) => p.cmd === c).length, color: CMD_COLOR[c] }));
  const restrictive = pols.filter((p) => !p.permissive).length;
  const anonPols = pols.filter((p) => p.roles.includes("anon") || p.roles.includes("public") || !p.roles.length).length;
  const top = (rels ?? [])
    .map((r) => ({ r, n: count(r) }))
    .filter((x) => x.n)
    .sort((a, b) => b.n - a.n)
    .slice(0, 6);

  const setRls = async (r: Rel, on: boolean) => {
    if (!on) {
      const ok = await confirm({
        title: `Turn off row level security on ${r.name}?`,
        body: <>Policies stop applying: the anon key and every signed-in person get whatever the roles&apos; grants allow on <code className="inline">{key(r)}</code>, every row of it.</>,
        ok: "Turn off",
        danger: true,
      });
      if (!ok) return;
    }
    try {
      await runSql(`alter table ${qn(r.schema, r.name)} ${on ? "enable" : "disable"} row level security`);
      toast.ok(`Row level security ${on ? "on" : "off"} for ${r.name}`);
      void load();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  const drop = async (p: Policy) => {
    const ok = await confirm({ title: `Delete the policy ${p.name}?`, body: <>On <code className="inline">{key(p)}</code>. What it allowed stops being allowed.</>, ok: "Delete policy", danger: true });
    if (!ok) return;
    try {
      await runSql(`drop policy ${q(p.name)} on ${qn(p.schema, p.table)}`);
      toast.ok(`Deleted ${p.name}`);
      void load();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  // ?t=schema.table&new=1 (from the table editor) opens the new-policy sheet for that table
  useEffect(() => {
    if (!rels || qs.get("new") !== "1") return;
    const r = rels.find((x) => key(x) === qs.get("t"));
    if (r) setSheet({ rel: r, policy: null });
    setQs({ new: null });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rels]);

  const wide = useWide();
  const openKey = qs.get("t");
  const openRel = (rels ?? []).find((r) => key(r) === openKey) ?? null;
  const go = (k: string) => setQs({ t: k }, false);
  const steps = useSteps(useMemo(() => shown.map(key), [shown]), openKey, go);
  useKey("/", (e) => {
    const el = document.querySelector<HTMLInputElement>(".apv-find input");
    if (el) {
      e.preventDefault();
      el.focus();
    }
  });
  const coverPill = (r: Rel) => {
    const c = state.get(key(r));
    return c === "covered" ? <Pill tone="ok-p">RLS on</Pill> : c === "locked" ? <Pill tone="warn-p">no policy</Pill> : c === "exposed" ? <Pill tone="bad-p">exposed</Pill> : <Pill>service only</Pill>;
  };

  const head = (
    <>
      <ConsoleHead
        title="Policies"
        info={<>Row level security decides which rows the anon key and signed-in people can read and change through <code className="inline">/rest/v1</code>, realtime and storage. The service key skips it.</>}
        facts={
          rels ? (
            <>
              <Fact label="Tables">{num(rels.length)}</Fact>
              <Fact label="RLS on" tone={nRls === rels.length ? "ok" : undefined}>{`${num(nRls)} of ${num(rels.length)}`}</Fact>
              <Fact label="Policies">{num(pols.length)}</Fact>
              {off.length > 0 && <Fact label="Exposed" tone="bad">{num(off.length)}</Fact>}
            </>
          ) : undefined
        }
      >
        <Link className="btn" href="/sql/?q=select%20*%20from%20pg_policies">Policies in SQL</Link>
        <Btn iconOnly icon="refresh" aria-label="Refresh" onClick={() => void load()} />
      </ConsoleHead>
      <Failed error={error} what="policies" />
    </>
  );

  const queue = (
    <Queue
      label="Tables"
      head={
        <>
          <div className="rn-tabs">
            <Tabs
              small
              label="Show tables"
              value={filter}
              onChange={setFilter}
              tabs={[
                { id: "all", label: "All", n: rels?.length },
                { id: "exposed", label: "Exposed", n: rels ? byCover("exposed") : null },
                { id: "locked", label: "No policy", n: rels ? byCover("locked") : null },
                { id: "covered", label: "Covered", n: rels ? byCover("covered") : null },
                { id: "private", label: "Service only", n: rels ? byCover("private") : null },
              ]}
            />
          </div>
          <QueueTools>
            <span className="apv-find"><SearchField value={find} onChange={setFind} placeholder="Search tables" label="Search tables" /></span>
          </QueueTools>
        </>
      }
      loading={!rels}
      empty={
        rels && !shown.length ? (
          <Empty icon="shield" title={find || filter !== "all" ? "No table matches" : "No tables yet"}>
            {find || filter !== "all" ? "Try another name or filter." : <>Make a table in the <Link href="/tables/" style={{ textDecoration: "underline" }}>table editor</Link> first.</>}
          </Empty>
        ) : null
      }
      foot={
        <>
          <span>{num(shown.length)} {shown.length === 1 ? "table" : "tables"}</span>
          <span className="sp" />
          <span><kbd>J</kbd> <kbd>K</kbd> move, <kbd>/</kbd> search</span>
        </>
      }
    >
      {shown.map((r) => {
        const mine = pols.filter((p) => p.schema === r.schema && p.table === r.name);
        const cmds = [...new Set(mine.map((p) => p.cmd))];
        return (
          <Item
            key={key(r)}
            on={openKey === key(r)}
            onOpen={() => go(key(r))}
            mono
            title={<span className="mono">{r.schema === "public" ? r.name : key(r)}</span>}
            meta={
              <>
                {coverPill(r)}
                {cmds.map((c) => <span key={c} className="ag-tag">{c.toLowerCase()}</span>)}
                {r.schema === "storage" && <span>files in every bucket</span>}
                {r.schema === "realtime" && <span>private realtime channels</span>}
              </>
            }
            aside={<span className="num muted">{mine.length ? `${mine.length} ${mine.length === 1 ? "policy" : "policies"}` : "none"}</span>}
          />
        );
      })}
    </Queue>
  );

  const summary = (
    <Summary>
      {off.length > 0 && (
        <Callout tone="warn" title={`Row level security is off on ${off.length === 1 ? "1 table" : `${off.length} tables`}`}>
          {off.map((r) => r.name).join(", ")}: anyone with the anon key gets what the table&apos;s grants allow, every row. Turn it on, then add a policy for what people may do.
        </Callout>
      )}
      <Kpis label="Row level security">
        <Kpi label="RLS on" value={rels ? pct(rels.length ? (nRls / rels.length) * 100 : null) : "—"} sub={rels ? `${num(nRls)} of ${num(rels.length)} tables` : "…"} tone={rels && rels.length && nRls === rels.length ? "ok" : undefined} />
        <Kpi label="Exposed" value={rels ? <Num n={off.length} /> : "—"} sub="RLS off, API roles have grants" tone={off.length ? "bad" : undefined} />
        <Kpi label="No policy yet" value={rels ? <Num n={byCover("locked")} /> : "—"} sub="RLS on: service key only" />
        <Kpi label="Policies" value={rels ? <Num n={pols.length} /> : "—"} sub={rels ? `${num(restrictive)} restrictive, ${num(anonPols)} reach anon` : "…"} />
      </Kpis>
      <Card title="Coverage" count={rels ? num(rels.length) : undefined}>
        {rels ? <SegBar parts={COVER.map((c) => ({ key: c.k, label: c.label, n: byCover(c.k), color: c.color }))} /> : <div className="ov-skel" style={{ height: 150 }} />}
      </Card>
      <div className="apv-sum-grid">
        <Card title="By command" count={num(pols.length)} flush>
          <BarList labelWidth="7ch" rows={cmdCounts} />
        </Card>
        <Card title="Most policies" flush>
          {top.length ? (
            <BarList labelWidth="14ch" rows={top.map(({ r, n }) => ({ key: key(r), label: <span className="mono">{r.schema === "public" ? r.name : key(r)}</span>, n }))} />
          ) : (
            <p className="pa-empty">{rels ? "No policies yet." : "…"}</p>
          )}
        </Card>
      </div>
    </Summary>
  );

  const pane = (w: boolean) => {
    const r = openRel;
    const mine = r ? pols.filter((p) => p.schema === r.schema && p.table === r.name) : [];
    return (
      <Pane
        open={!!r}
        wide={w}
        sheetWide
        onClose={() => setQs({ t: null }, false)}
        title={r ? (r.schema === "public" ? r.name : key(r)) : ""}
        head={r ? coverPill(r) : null}
        {...steps}
        foot={
          r && (
            <>
              <Toggle checked={r.rls} onChange={(v) => void setRls(r, v)}>Row level security</Toggle>
              <span className="sp" />
              <Link className="btn" href={`/tables/?t=${encodeURIComponent(key(r))}`}>Open table</Link>
              <Btn kind="primary" icon="plus" onClick={() => setSheet({ rel: r, policy: null })}>New policy</Btn>
            </>
          )
        }
      >
        {r && (
          <>
            {!r.rls && r.api && (
              <Callout tone="bad" title="Anyone with the anon key can reach every row">Turn on row level security, then add a policy for what people may do.</Callout>
            )}
            {r.schema === "realtime" && (
              <Callout tone="info" title="Private realtime channels">
                Select decides who may join a channel and receive its <code className="inline">broadcast</code> or <code className="inline">presence</code>; insert, who may send them. <code className="inline">realtime.topic()</code> is the channel&apos;s name.
              </Callout>
            )}
            {!r.api && !OWN(r) && (
              <Callout tone="info" title="Service key only">
                anon and authenticated have no grant on it. <Link href={`/tables/?t=${encodeURIComponent(key(r))}`} style={{ textDecoration: "underline" }}>Open it to the API</Link> under Structure.
              </Callout>
            )}
            {mine.length ? (
              <div className="pa-pols">
                {mine.map((p) => (
                  <section key={p.name} className="card pa-pol" aria-label={p.name}>
                    <div className="pa-pol-h">
                      <b>{p.name}</b>
                      <Pill>{p.cmd}</Pill>
                      {!p.permissive && <Pill tone="warn-p">restrictive</Pill>}
                      <span className="mono muted">to {p.roles.join(", ") || "public"}</span>
                      <span className="sp" />
                      <Btn small kind="ghost" icon="edit" onClick={() => setSheet({ rel: r, policy: p })}>Edit</Btn>
                      <Btn small kind="ghost" iconOnly icon="trash" aria-label={`Delete ${p.name}`} onClick={() => void drop(p)} />
                    </div>
                    {p.using && <pre className="code pa-rule" tabIndex={0}><span className="muted">using </span>{p.using}</pre>}
                    {p.check && <pre className="code pa-rule" tabIndex={0}><span className="muted">with check </span>{p.check}</pre>}
                  </section>
                ))}
              </div>
            ) : (
              <Empty icon="shield" title="No policies">
                {r.rls ? "No one but the service key can reach these rows. Add one for what people may do." : "With row level security off they wouldn't apply anyway."}
              </Empty>
            )}
          </>
        )}
      </Pane>
    );
  };

  return (
    <Frame section="auth" menuTitle="Authentication" menu={<AuthMenu />} full>
      <Inbox head={head} queue={queue} wide={wide}>
        {openRel ? pane(true) : summary}
      </Inbox>
      {!wide && pane(false)}
      <PolicySheet
        target={sheet}
        table={sheet ? tables.data?.tables.find((t) => key(t) === key(sheet.rel)) : undefined}
        onClose={() => setSheet(null)}
        onDone={() => {
          setSheet(null);
          void load();
        }}
      />
    </Frame>
  );
}

type Draft = { name: string; cmd: Cmd; permissive: boolean; roles: string[]; using: string; check: string };
type Template = { label: string; hint: string; d: Omit<Draft, "permissive"> };

/** The column that most likely names a row's owner, and how to compare it with auth.uid() (text). */
function owner(t: Table | undefined): string {
  const cols = t?.columns ?? [];
  const c = cols.find((x) => /^(user_id|owner_id|owner|created_by|author_id|profile_id)$/.test(x.name)) ?? cols.find((x) => /user|owner/.test(x.name));
  const name = c?.name ?? "user_id";
  return c && c.type !== "text" ? `${ident(name)}::text = auth.uid()` : `${ident(name)} = auth.uid()`;
}

function templates(rel: Rel, t: Table | undefined): Template[] {
  if (rel.schema === "realtime")
    return [
      {
        label: "Signed-in people join a channel",
        hint: "Receive broadcasts and presence on room:1",
        d: { name: "Join room 1", cmd: "SELECT", roles: ["authenticated"], using: "realtime.topic() = 'room:1' and extension in ('broadcast', 'presence')", check: "" },
      },
      {
        label: "Signed-in people send on a channel",
        hint: "Broadcast and track presence on room:1",
        d: { name: "Send in room 1", cmd: "INSERT", roles: ["authenticated"], using: "", check: "realtime.topic() = 'room:1' and extension in ('broadcast', 'presence')" },
      },
      {
        label: "Each person has a channel of their own",
        hint: "user:<user id>",
        d: { name: "Own channel", cmd: "ALL", roles: ["authenticated"], using: "realtime.topic() = 'user:' || auth.uid()", check: "realtime.topic() = 'user:' || auth.uid()" },
      },
    ];
  if (rel.schema === "storage")
    return [
      { label: "Anyone can read files in a bucket", hint: "Public reads, one bucket", d: { name: "Anyone reads avatars", cmd: "SELECT", roles: ["anon", "authenticated"], using: "bucket_id = 'avatars'", check: "" } },
      {
        label: "People manage files in their own folder",
        hint: "<bucket>/<user id>/…",
        d: { name: "Own folder in docs", cmd: "ALL", roles: ["authenticated"], using: "bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid()", check: "bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid()" },
      },
      { label: "People manage files they uploaded", hint: "By the owner column", d: { name: "Own files", cmd: "ALL", roles: ["authenticated"], using: "owner = auth.uid()", check: "owner = auth.uid()" } },
    ];
  const own = owner(t);
  return [
    { label: "Anyone can read", hint: "Public data: products, posts", d: { name: "Anyone can read", cmd: "SELECT", roles: ["anon", "authenticated"], using: "true", check: "" } },
    { label: "Signed-in people can read", hint: "Any account, every row", d: { name: "Signed-in people can read", cmd: "SELECT", roles: ["authenticated"], using: "true", check: "" } },
    { label: "People read their own rows", hint: own, d: { name: "Read own rows", cmd: "SELECT", roles: ["authenticated"], using: own, check: "" } },
    { label: "People add rows as themselves", hint: own, d: { name: "Add own rows", cmd: "INSERT", roles: ["authenticated"], using: "", check: own } },
    { label: "People change their own rows", hint: own, d: { name: "Change own rows", cmd: "UPDATE", roles: ["authenticated"], using: own, check: own } },
    { label: "People delete their own rows", hint: own, d: { name: "Delete own rows", cmd: "DELETE", roles: ["authenticated"], using: own, check: "" } },
  ];
}

function policySql(rel: Rel, d: Draft, old: Policy | null): string {
  const lines = [
    `create policy ${q(d.name.trim())}`,
    `  on ${qn(rel.schema, rel.name)}`,
    `  as ${d.permissive ? "permissive" : "restrictive"}`,
    `  for ${d.cmd.toLowerCase()}`,
    `  to ${d.roles.length ? d.roles.join(", ") : "public"}`,
  ];
  if (usesUsing(d.cmd) && d.using.trim()) lines.push(`  using (${d.using.trim()})`);
  if (usesCheck(d.cmd) && d.check.trim()) lines.push(`  with check (${d.check.trim()})`);
  const create = lines.join("\n") + ";";
  // a policy's command can't be altered: an edit drops it and makes it again, in one transaction
  return old ? `begin;\ndrop policy ${q(old.name)} on ${qn(rel.schema, rel.name)};\n${create}\ncommit;` : create;
}

function PolicySheet({ target, table, onClose, onDone }: { target: { rel: Rel; policy: Policy | null } | null; table: Table | undefined; onClose: () => void; onDone: () => void }) {
  const toast = useToast();
  const blank: Draft = { name: "", cmd: "SELECT", permissive: true, roles: ["authenticated"], using: "", check: "" };
  const [d, setD] = useState<Draft>(blank);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!target) return;
    const p = target.policy;
    setD(p ? { name: p.name, cmd: p.cmd, permissive: p.permissive, roles: p.roles.filter((r) => r !== "public"), using: p.using ?? "", check: p.check ?? "" } : blank);
    setErr(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target]);
  const rel = target?.rel;
  const sql = useMemo(() => (rel ? policySql(rel, d, target?.policy ?? null) : ""), [rel, d, target]);
  const missing = !d.name.trim() ? "a name" : usesUsing(d.cmd) && !d.using.trim() && !(usesCheck(d.cmd) && d.check.trim()) ? "a rule" : d.cmd === "INSERT" && !d.check.trim() ? "a check" : null;
  const save = async () => {
    setBusy(true);
    setErr(null);
    try {
      await runSql(sql);
      toast.ok(target?.policy ? `Saved ${d.name}` : `Made the policy ${d.name}`);
      onDone();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const set = (p: Partial<Draft>) => setD({ ...d, ...p });
  return (
    <Sheet
      open={!!target}
      onClose={onClose}
      wide
      title={target?.policy ? `Edit ${target.policy.name}` : `New policy on ${rel?.name ?? ""}`}
      foot={
        <>
          <Link className="btn ghost" href={`/sql/?q=${encodeURIComponent(sql)}`}>
            <Icon name="sql" />Open in SQL editor
          </Link>
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={busy || !!missing} title={missing ? `Needs ${missing}` : undefined} onClick={save}>
            {busy ? "Saving…" : target?.policy ? "Save policy" : "Make policy"}
          </Btn>
        </>
      }
    >
      {err && <Callout tone="bad" title="The database refused">{err}</Callout>}
      {rel && !rel.rls && <Callout title="Row level security is off on this table">The policy is saved, but applies only once it&apos;s on.</Callout>}
      {rel && !target?.policy && (
        <div className="stack">
          <span className="label">Start from</span>
          <div className="tpl-grid">
            {templates(rel, table).map((t) => (
              <button key={t.label} type="button" className="tpl" onClick={() => setD({ ...t.d, permissive: true })}>
                <b>{t.label}</b>
                <span className="mono">{t.hint}</span>
              </button>
            ))}
          </div>
        </div>
      )}
      <form className="form" onSubmit={(e) => { e.preventDefault(); if (!missing) void save(); }}>
        <label className="fl">
          <span>Name</span>
          <input className="in" value={d.name} onChange={(e) => set({ name: e.target.value })} placeholder="People read their own orders" required data-autofocus />
        </label>
        <div className="gap2" style={{ alignItems: "flex-end" }}>
          <div className="fl" style={{ flex: 1 }}>
            <span>Command</span>
            <Select label="Command" value={d.cmd} onChange={(v) => set({ cmd: v as Cmd })} options={CMDS} />
          </div>
          <div className="fl" style={{ flex: 1 }}>
            <span>Kind</span>
            <Select
              label="Kind"
              value={d.permissive ? "permissive" : "restrictive"}
              onChange={(v) => set({ permissive: v === "permissive" })}
              options={[
                { value: "permissive", label: "Permissive · any one lets a row through" },
                { value: "restrictive", label: "Restrictive · every one must" },
              ]}
            />
          </div>
        </div>
        <fieldset className="fl">
          <legend>Applies to</legend>
          <div className="gap2">
            {ROLES.map((r) => (
              <label key={r} className="check">
                <Check checked={d.roles.includes(r)} onChange={(v) => set({ roles: v ? [...d.roles, r] : d.roles.filter((x) => x !== r) })} label={r} />
                <span className="mono">{r}</span>
                <span className="muted">{r === "anon" ? "not signed in" : "signed in"}</span>
              </label>
            ))}
          </div>
          <small>Neither: every role (public).</small>
        </fieldset>
        {usesUsing(d.cmd) && (
          <label className="fl">
            <span>Using · which existing rows it may {d.cmd === "SELECT" ? "read" : d.cmd === "DELETE" ? "delete" : d.cmd === "UPDATE" ? "change" : "touch"}</span>
            <textarea className="in mono" rows={3} value={d.using} onChange={(e) => set({ using: e.target.value })} placeholder="user_id = auth.uid()" spellCheck={false} />
          </label>
        )}
        {usesCheck(d.cmd) && (
          <label className="fl">
            <span>With check · what new or changed rows must hold</span>
            <textarea className="in mono" rows={3} value={d.check} onChange={(e) => set({ check: e.target.value })} placeholder="user_id = auth.uid()" spellCheck={false} />
            <small><code className="inline">auth.uid()</code> is the signed-in person&apos;s id (text); <code className="inline">auth.jwt()</code> their token&apos;s claims.</small>
          </label>
        )}
        <button type="submit" hidden />
      </form>
      <div className="stack">
        <span className="label">SQL it runs</span>
        <pre className="code" tabIndex={0} dangerouslySetInnerHTML={{ __html: highlight(sql) }} />
      </div>
    </Sheet>
  );
}
