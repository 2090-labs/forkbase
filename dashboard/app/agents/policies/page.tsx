"use client";

import { useEffect, useMemo, useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentsOff, useAgents } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, Icon, LoadingRows, Menu, PageHead, Pill, Select, Sheet, useConfirm, useToast } from "@/components/ui";
import { api, Run } from "@/lib/api";
import { useApi, useQuery } from "@/lib/hooks";
import { cell } from "@/lib/format";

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
  const agents = useAgents();
  const toast = useToast();
  const confirm = useConfirm();
  const [q, setQ] = useQuery();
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
      <PageHead title="Merge policies" sub="What an agent's run may merge on its own. A merge a policy doesn't allow is held for a person, never applied.">
        {project.agents && (
          <Btn kind="primary" icon="plus" onClick={() => setQ({ edit: "new" })}>
            New policy
          </Btn>
        )}
      </PageHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={p.error} what="policies" />
          {p.data && (
            <Callout tone="info" title={<>Runs without a policy use <code>{p.data.default}</code></>}>
              Policies are files in <code>{p.data.folder}</code>, one <code>&lt;name&gt;.toml</code> each. Saving here writes the file and applies it at once; review the folder like code.
            </Callout>
          )}
          {!p.data ? (
            <div className="card"><table><LoadingRows cols={3} rows={2} /></table></div>
          ) : !rows.length ? (
            <div className="card"><Empty icon="shield" title="No policies yet">Make one, or add a file to the policies folder.</Empty></div>
          ) : (
            <div className="stack">
              {rows.map((r) => {
                const name = String(r.name);
                const file = p.data!.files[name];
                const set = rulesOf(r);
                const who = users.get(name) ?? [];
                return (
                  <div className="card" key={name}>
                    <div className="card-head">
                      <Icon name="shield" size={14} />
                      <span className="mono" style={{ color: "var(--fg)" }}>{name}</span>
                      {name === p.data!.default && <Pill tone="brand">default</Pill>}
                      {!file && <Pill>no file</Pill>}
                      <span className="muted hide-sm">{who.length ? `${who.length} ${who.length === 1 ? "agent" : "agents"}: ${who.slice(0, 4).join(", ")}${who.length > 4 ? "…" : ""}` : "no agent keeps to it"}</span>
                      <span className="sp" />
                      <Btn small onClick={() => setQ({ edit: name })}>{file ? "Edit" : "Edit as a file"}</Btn>
                      <Menu
                        label={`${name} actions`}
                        trigger={<Btn kind="ghost" small iconOnly icon="more" aria-label={`More for ${name}`} />}
                        items={[
                          { label: "Try against a run", icon: "play", onSelect: () => setQ({ edit: name, try: "1" }) },
                          ...(file && name !== p.data!.default ? ["sep" as const, { label: "Delete policy", icon: "trash", danger: true, onSelect: () => void drop(name) }] : []),
                        ]}
                      />
                    </div>
                    <div className="card-body">
                      {set.length ? (
                        <dl className="kv">
                          {set.map(([k, v]) => (
                            <div key={k} style={{ display: "contents" }}>
                              <dt className="mono">{k}</dt>
                              <dd className="mono">{cell(v)}</dd>
                            </div>
                          ))}
                        </dl>
                      ) : (
                        <span className="muted">No rules: every merge goes through on its own.</span>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
          <div className="stack">
            <h2 className="sec">The rules</h2>
            <dl className="kv">
              {RULES.map(([k, v]) => (
                <div key={k} style={{ display: "contents" }}>
                  <dt className="mono">{k}</dt>
                  <dd>{v}</dd>
                </div>
              ))}
            </dl>
            <p className="muted">Any other merge-policy rule the engine has works too; one it doesn&apos;t know is refused on save.</p>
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
