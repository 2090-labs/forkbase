"use client";

import "../../agents-platform.css";
import "../../agents-adv.css";
import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff, useAgents } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, Menu, PageHead, Pill, SearchField, Select, Sheet, useConfirm, useToast } from "@/components/ui";
import { Card, ConsoleHead, Fact, Kpi, Kpis } from "@/components/console";
import { Bars, CopyBtn, useSlashFocus } from "@/components/agents-platform-kit";
import { api, Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { ago, cell, num } from "@/lib/format";
import { byStatus, mergeRate, RUN_LIMIT } from "@/components/agents-core-kit";
import { pct } from "@/components/console";

type Policies = { policies: Record<string, any>[]; default: string; files: Record<string, string>; folder: string };

const RULES: [string, string][] = [
  ["max_rows", "more rows changed than this waits for a person"],
  ["max_deletes", "more rows deleted than this waits (0: any delete waits)"],
  ["review_tables", "changes to these tables always wait"],
  ["max_age", "a world older than this waits (\"1h\", \"30m\")"],
];

const TEMPLATE = `# changes an agent may merge on its own; anything past these waits for a person
max_rows = 50
max_deletes = 0
review_tables = ["payouts"]
max_age = "1h"
`;

/** The rules a policy has in the engine, as a policy file: what to start an edit from when no file exists. */
function asToml(p: Record<string, any>) {
  const out: string[] = [];
  for (const [k, v] of Object.entries(p)) {
    if (["name", "created", "person_only"].includes(k) || v === null || v === false || v === "" || v === undefined) continue;
    if (k.endsWith("_tables") || k.endsWith("_channels")) {
      const list = Array.isArray(v) ? v : String(v).split(",").map((x) => x.trim()).filter(Boolean);
      out.push(`${k} = [${list.map((x: string) => JSON.stringify(x)).join(", ")}]`);
    } else if (typeof v === "number" || typeof v === "boolean" || /^\d+$/.test(String(v))) out.push(`${k} = ${v}`);
    else if (v === "t" || v === "true") out.push(`${k} = true`);
    else out.push(`${k} = ${JSON.stringify(String(v))}`);
  }
  return out.join("\n") + "\n";
}

/** Rules a policy sets, for its card: the non-empty ones. */
function rulesOf(p: Record<string, any>) {
  return Object.entries(p).filter(([k, v]) => !["name", "created"].includes(k) && v !== null && v !== false && v !== "" && v !== "f" && v !== undefined);
}

export default function Policies() {
  const { project } = useProject();
  const p = useApi<Policies>(project.agents ? "/agents/v1/policies" : null);
  const runs = useApi<{ runs: Run[] }>(project.agents ? `/agents/v1/runs?limit=${RUN_LIMIT}` : null, 15000);
  const agents = useAgents();
  const toast = useToast();
  const confirm = useConfirm();
  const [q, setQ] = useQuery();
  const [find, setFind] = useState("");
  useSlashFocus(".ap-find-pol");
  const editing = q.get("edit");
  const rows = p.data?.policies ?? [];
  const users = useMemo(() => {
    const m = new Map<string, string[]>();
    for (const a of agents.values()) {
      const name = a.policy ?? p.data?.default ?? "";
      m.set(name, [...(m.get(name) ?? []), a.name]);
    }
    return m;
  }, [agents, p.data]);
  const live = (runs.data?.runs ?? []).filter((r) => r.status === "held" || r.status === "open");
  const held = live.filter((r) => r.status === "held");
  // each policy's runs: how many, how many held now, how many merged of those decided
  const perPolicy = useMemo(() => {
    const m = new Map<string, Run[]>();
    for (const r of runs.data?.runs ?? []) {
      const k = r.policy ?? p.data?.default ?? "default";
      m.set(k, [...(m.get(k) ?? []), r]);
    }
    return new Map([...m].map(([k, rs]) => [k, byStatus(rs)] as const));
  }, [runs.data, p.data]);
  const withFile = rows.filter((r) => p.data?.files[String(r.name)] !== undefined).length;
  const onDefault = p.data ? [...agents.values()].filter((a) => !a.policy || a.policy === p.data!.default).length : 0;
  const f = find.trim().toLowerCase();
  const shown = rows.filter((r) => !f || String(r.name).toLowerCase().includes(f) || rulesOf(r).some(([k, v]) => k.toLowerCase().includes(f) || cell(v).toLowerCase().includes(f)));

  const drop = async (name: string) => {
    const ok = await confirm({ title: `Delete the policy ${name}?`, body: <>Its file <code className="inline">{name}.toml</code> is removed and the engine drops it. Runs already held by it stay held.</>, ok: "Delete policy", danger: true });
    if (!ok) return;
    try {
      await api(`/agents/v1/policies/${encodeURIComponent(name)}`, { method: "DELETE" });
      toast.ok(`Deleted ${name}`);
      void p.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };

  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      {!project.agents ? (
        <>
          <PageHead title="Merge policies" sub="What an agent's run may merge on its own. A merge a policy doesn't allow is held for a person, never applied." />
          <div className="card"><AgentsOff /></div>
        </>
      ) : (
        <>
          <ConsoleHead
            title="Merge policies"
            info={p.data ? <>One <code>&lt;name&gt;.toml</code> per policy in <code>{p.data.folder}</code>. Saving writes the file and applies it at once, so review the folder like code.</> : undefined}
            facts={
              p.data ? (
                <>
                  <Fact label="Policies">{num(rows.length)}</Fact>
                  <Fact label="Default"><span className="mono">{p.data.default}</span></Fact>
                  {held.length > 0 && <Fact label="Held runs" tone="warn">{num(held.length)}</Fact>}
                  
                </>
              ) : null
            }
          >
            <Btn kind="primary" icon="plus" onClick={() => setQ({ edit: "new" })}>
              New policy
            </Btn>
          </ConsoleHead>
          <Failed error={p.error} what="policies" />

          <Kpis label="Policies and the runs they hold">
            <Kpi label="Policies" value={p.data ? num(rows.length) : "—"} sub={p.data ? `${num(withFile)} with a file` : "…"} />
            <Kpi label="Agents" value={p.data ? num(agents.size) : "—"} sub={p.data ? `${num(onDefault)} on ${p.data.default}` : "…"} href="/agents/agents/" />
            <Kpi label="Held for a person" tone={held.length ? "warn" : undefined} value={runs.data ? num(held.length) : "—"} sub={runs.data ? `of the latest ${num(runs.data.runs.length)} runs` : "…"} href="/agents/approvals/" />
            <Kpi label="Open runs" value={runs.data ? num(live.length - held.length) : "—"} sub="not proposed yet" href="/agents/runs/" />
          </Kpis>

          <div className="ov-grid">
            <Card title="Policies" count={p.data ? num(rows.length) : undefined} flush>
              <div className="ap-tools">
                {p.data && (
                  <span className="av-folder" title="The policies folder">
                    <span className="mono ellipsis">{p.data.folder}</span>
                    <CopyBtn text={p.data.folder} what="the policies folder" />
                  </span>
                )}
                <span className="sp" />
                <span className="ap-find-pol"><SearchField value={find} onChange={setFind} placeholder="Search policies and rules  /" label="Search policies and rules" /></span>
              </div>
              <div className="scroll" tabIndex={0} role="region" aria-label="Policies">
                <table className="ap-table av-fixed av-pol">
                  <colgroup>
                    <col style={{ width: "20%" }} />
                    <col />
                    <col style={{ width: 64 }} />
                    <col style={{ width: 122 }} />
                    <col style={{ width: 118 }} />
                  </colgroup>
                  <thead><tr><th>Policy</th><th>Rules</th><th className="right">Held</th><th>Merge rate</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                  {!p.data ? (
                    <LoadingRows cols={5} rows={2} />
                  ) : (
                    <tbody className="rows">
                      {shown.map((r) => {
                        const name = String(r.name);
                        const file = p.data!.files[name];
                        const set = rulesOf(r);
                        const who = users.get(name) ?? [];
                        const c: Record<string, number> = perPolicy.get(name) ?? {};
                        const rate = mergeRate(c);
                        return (
                          <tr key={name} tabIndex={0} onClick={() => setQ({ edit: name })} onKeyDown={(e) => e.key === "Enter" && e.currentTarget === e.target && setQ({ edit: name })}>
                            <td>
                              <div className="t mono ellipsis" title={name}>{name}</div>
                              <div className="av-polsub">
                                {name === p.data!.default && <Pill tone="brand">default</Pill>}
                                {!file && <Pill>no file</Pill>}
                                <span className="sub ellipsis" title={who.join(", ")}>{who.length ? `${num(who.length)} ${who.length === 1 ? "agent" : "agents"}` : "no agents"}</span>
                              </div>
                            </td>
                            <td>
                              {set.length ? (
                                <span className="ap-chips">
                                  {set.map(([k, v]) => (
                                    <span key={k} className="ap-chip" title={`${k} = ${cell(v)}`}>{k} <b>{cell(v)}</b></span>
                                  ))}
                                </span>
                              ) : (
                                <span className="muted">No rules: every merge goes through on its own.</span>
                              )}
                            </td>
                            <td className="right num">{runs.data ? (c.held ? <span className="av-warn">{num(c.held)}</span> : <span className="muted">0</span>) : "…"}</td>
                            <td>
                              {runs.data ? (
                                rate == null ? <span className="muted">none decided</span> : (
                                  <span className="av-rate" title={`${num((c.merged ?? 0) + (c.undone ?? 0))} merged, ${num(c.rejected ?? 0)} rejected`}>
                                    <span className="av-meter"><i style={{ width: `${rate}%`, background: rate < 50 ? "var(--warning)" : "var(--success)" }} /></span>
                                    <span className="num">{pct(rate)}</span>
                                  </span>
                                )
                              ) : "…"}
                            </td>
                            
                            <td className="right" onClick={(e) => e.stopPropagation()}>
                              <Btn small onClick={() => setQ({ edit: name })} title={file ? undefined : "No file yet: saving writes one"}>Edit</Btn>{" "}
                              <Menu
                                label={`${name} actions`}
                                trigger={<Btn kind="ghost" small iconOnly icon="more" aria-label={`More for ${name}`} />}
                                items={[
                                  { label: "Try against a run", icon: "play", onSelect: () => setQ({ edit: name, try: "1" }) },
                                  ...(file && name !== p.data!.default ? ["sep" as const, { label: "Delete policy", icon: "trash", danger: true, onSelect: () => void drop(name) }] : []),
                                ]}
                              />
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  )}
                </table>
                {p.data && !rows.length && <Empty icon="shield" title="No policies yet">Make one, or add a file to the policies folder.</Empty>}
                {p.data && !!rows.length && !shown.length && <Empty icon="search" title="No policies match">Try another search.</Empty>}
              </div>
            </Card>

            <div className="ap-stack">
              <CheckCard data={p.data} live={live} />
              <Card title="Agents by policy" flush>
                <Bars
                  labelWidth="13ch"
                  empty="No agents yet."
                  rows={[...users.entries()].sort((a, b) => b[1].length - a[1].length).map(([k, v]) => ({ key: k, label: <span className="mono">{k}</span>, title: v.join(", "), n: v.length, color: k === p.data?.default ? "var(--brand-fill)" : "var(--violet)", onClick: rows.some((r) => r.name === k) ? () => setQ({ edit: k }) : undefined }))}
                />
              </Card>
              <Card title="The rules" info="Any other merge-policy rule the engine has works too. One it doesn't know is refused on save.">
                <dl className="ap-rules" style={{ padding: 0 }}>
                  {RULES.map(([k, v]) => (
                    <div key={k}>
                      <dt>{k}</dt>
                      <dd>{v}</dd>
                    </div>
                  ))}
                </dl>
              </Card>
            </div>
          </div>
        </>
      )}
      <PolicySheet
        name={editing}
        data={p.data}
        tryNow={q.get("try") === "1"}
        onClose={() => setQ({ edit: null, try: null })}
        onSaved={() => {
          setQ({ edit: null, try: null });
          void p.reload();
        }}
      />
    </Frame>
  );
}

/** Checks a saved policy against an open or held run, without saving or merging anything. */
function CheckCard({ data, live }: { data: Policies | undefined; live: Run[] }) {
  const [policy, setPolicy] = useState("");
  const [run, setRun] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [out, setOut] = useState<{ merges: boolean; broken: string[]; key: string } | null>(null);
  const names = (data?.policies ?? []).map((r) => String(r.name));
  const pol = policy || data?.default || names[0] || "";
  const runId = run || live.find((r) => r.status === "held")?.id || live[0]?.id || "";
  const key = `${pol}|${runId}`;
  const check = async () => {
    if (!data || !pol || !runId) return;
    const row = data.policies.find((r) => r.name === pol);
    const toml = data.files[pol] ?? (row ? asToml(row) : "");
    setBusy(true);
    setErr(null);
    try {
      const r = await api<{ merges: boolean; broken: string[] }>("/agents/v1/policies/check", { method: "POST", body: { run: runId, toml } });
      setOut({ ...r, key });
    } catch (e: any) {
      setOut(null);
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title="Check a run">
      {!data ? (
        <div className="ov-skel" style={{ height: 90 }} />
      ) : !live.length ? (
        <span className="muted">No open or held run to check. Runs that merged or were rejected no longer have their world.</span>
      ) : (
        <div className="ap-check">
          <Select label="Policy" value={pol} onChange={(v) => { setPolicy(v); setOut(null); }} width="100%" mono options={names.map((n) => ({ value: n, label: n }))} />
          <div className="gap2">
            <Select label="Run" value={runId} onChange={(v) => { setRun(v); setOut(null); }} width="100%" options={live.map((r) => ({ value: r.id, label: `${r.status === "held" ? "Held" : "Open"} · ${r.intent || r.id}` }))} />
            <Btn icon="play" disabled={busy || !pol || !runId} onClick={() => void check()}>{busy ? "Checking…" : "Check"}</Btn>
          </div>
          {err && <Callout tone="bad" title="Refused">{err}</Callout>}
          {out && out.key === key && (
            out.merges ? (
              <div className="ap-verdict ok" role="status"><b>It would merge on its own</b><span className="muted">Nothing in this run asks for a person under {pol}. Nothing was merged.</span></div>
            ) : (
              <div className="ap-verdict warn" role="status">
                <b>It would wait for a person</b>
                <ul>{out.broken.map((b) => <li key={b}>It {b}</li>)}</ul>
              </div>
            )
          )}
        </div>
      )}
    </Card>
  );
}

function PolicySheet({ name, data, tryNow, onClose, onSaved }: { name: string | null; data: Policies | undefined; tryNow: boolean; onClose: () => void; onSaved: () => void }) {
  const toast = useToast();
  const isNew = name === "new";
  const [newName, setNewName] = useState("");
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [run, setRun] = useState("");
  const [check, setCheck] = useState<{ merges: boolean; broken: string[]; against: string } | null>(null);
  const [checking, setChecking] = useState(false);
  const runs = useApi<{ runs: Run[] }>(name ? "/agents/v1/runs?limit=200" : null);
  const live = (runs.data?.runs ?? []).filter((r) => r.status === "held" || r.status === "open");
  const original = useMemo(() => {
    if (!name || !data || isNew) return TEMPLATE;
    const file = data.files[name];
    if (file !== undefined) return file;
    const row = data.policies.find((r) => r.name === name);
    return row ? asToml(row) : "";
  }, [name, data, isNew]);
  // the text starts from the file once the policies are in (a link straight to ?edit= opens before they load)
  const ready = !!name && (isNew || !!data);
  const [seeded, setSeeded] = useState<string | null>(null);
  useEffect(() => {
    if (!name) {
      setSeeded(null);
      return;
    }
    if (!ready || seeded === name) return;
    setText(original);
    setNewName("");
    setErr(null);
    setCheck(null);
    setSeeded(name);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [name, ready]);
  useEffect(() => {
    if (!run && live.length) setRun(live.find((r) => r.status === "held")?.id ?? live[0].id);
  }, [live, run]);

  const finalName = isNew ? newName.trim() : name ?? "";
  const nameOk = /^[A-Za-z_][A-Za-z0-9_]*$/.test(finalName);
  const exists = isNew && !!data?.policies.some((r) => r.name === finalName);
  const changed = text !== original || isNew;

  const tryIt = async () => {
    if (!run) return;
    setChecking(true);
    setErr(null);
    try {
      const out = await api<{ merges: boolean; broken: string[] }>("/agents/v1/policies/check", { method: "POST", body: { run, toml: text } });
      setCheck({ ...out, against: run });
    } catch (e: any) {
      setCheck(null);
      setErr(e.message);
    } finally {
      setChecking(false);
    }
  };
  useEffect(() => {
    if (tryNow && run && name && seeded === name && !check && !checking) void tryIt();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tryNow, run, name, seeded]);

  const save = async () => {
    setBusy(true);
    setErr(null);
    try {
      await api(`/agents/v1/policies/${encodeURIComponent(finalName)}`, { method: "PUT", body: { toml: text } });
      toast.ok(isNew ? `Made the policy ${finalName}` : `Saved ${finalName}`);
      onSaved();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Sheet
      open={!!name}
      onClose={onClose}
      wide
      title={isNew ? "New merge policy" : `Policy ${name ?? ""}`}
      foot={
        <>
          <Cli cmd={`PUT /agents/v1/policies/${finalName || "<name>"}`} />
          <span className="sp" />
          <Btn onClick={onClose}>Cancel</Btn>
          <Btn kind="primary" disabled={busy || !nameOk || exists || !changed || !text.trim()} onClick={() => void save()}>
            {busy ? "Saving…" : isNew ? "Make policy" : "Save and apply"}
          </Btn>
        </>
      }
    >
      {isNew && (
        <label className="fl">
          <span>Name · the file is <span className="mono">{finalName || "<name>"}.toml</span></span>
          <input className="in mono" autoFocus value={newName} onChange={(e) => setNewName(e.target.value)} placeholder="careful" aria-invalid={!!finalName && (!nameOk || exists)} />
          {finalName && !nameOk && <small className="err">Letters, digits and _, not starting with a digit.</small>}
          {exists && <small className="err">There is a policy {finalName} already: edit it instead.</small>}
        </label>
      )}
      {!isNew && data && name && data.files[name] === undefined && (
        <Callout tone="info" title="This policy has no file">
          Below are its rules as the engine has them. Saving writes <code>{name}.toml</code>, and from then on the file is the whole policy.
        </Callout>
      )}
      <label className="fl">
        <span>{isNew ? "Rules" : `${name}.toml`}</span>
        <textarea className="in mono code-in" rows={10} spellCheck={false} value={text} onChange={(e) => { setText(e.target.value); setCheck(null); }} />
      </label>
      {err && <Callout tone="bad" title="Refused">{err}</Callout>}
      <div className="stack try">
        <span className="label">Try it on a run</span>
        {!live.length ? (
          <span className="muted">No open or held run to try it on. Runs that already merged or were rejected no longer have their world.</span>
        ) : (
          <>
            <div className="gap2" style={{ flexWrap: "nowrap" }}>
              <Select
                label="Run"
                value={run}
                onChange={(v) => { setRun(v); setCheck(null); }}
                width="100%"
                options={live.map((r) => ({ value: r.id, label: `${r.status === "held" ? "Held" : "Open"} · ${r.intent || r.id}` }))}
              />
              <Btn icon="play" disabled={checking || !text.trim()} onClick={() => void tryIt()}>{checking ? "Trying…" : "Try"}</Btn>
            </div>
            {check && check.against === run && (
              check.merges ? (
                <Callout tone="ok" title="It would merge on its own">Under these rules, nothing in this run asks for a person. Nothing was merged.</Callout>
              ) : (
                <Callout title="It would wait for a person">
                  <ul className="words">
                    {check.broken.map((b) => <li key={b}><span>It {b}</span></li>)}
                  </ul>
                </Callout>
              )
            )}
          </>
        )}
      </div>
    </Sheet>
  );
}
