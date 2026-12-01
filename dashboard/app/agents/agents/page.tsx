"use client";

import { useState } from "react";
import { Frame, useProject } from "@/components/shell";
import { AgentsMenu } from "@/components/menus";
import { AgentName, AgentsOff } from "@/components/run";
import { Btn, Callout, Cli, Empty, Failed, LoadingRows, PageHead, Pill, Secret, Sheet, useConfirm, useToast } from "@/components/ui";
import { Agent, api, apiBase } from "@/lib/api";
import { useApi } from "@/lib/hooks";
import { ago } from "@/lib/format";

export default function Agents() {
  const { project } = useProject();
  const agents = useApi<{ agents: Agent[] }>(project.agents ? "/agents/v1/agents" : null);
  const policies = useApi<{ policies: any[]; default: string }>(project.agents ? "/agents/v1/policies" : null);
  const [making, setMaking] = useState(false);
  const toast = useToast();
  const confirm = useConfirm();
  const list = agents.data?.agents ?? [];
  const disable = async (a: Agent) => {
    if (!(await confirm({ title: `Disable ${a.name}?`, body: "Its token stops working. Its runs stay as they are.", ok: "Disable", danger: true }))) return;
    try {
      await api(`/agents/v1/agents/${encodeURIComponent(a.name)}`, { method: "DELETE" });
      toast.ok(`${a.name} disabled`);
      void agents.reload();
    } catch (e: any) {
      toast.bad(e.message);
    }
  };
  return (
    <Frame section="agents" menuTitle="Agents" menu={<AgentsMenu />}>
      <PageHead title="Agents" sub="Each agent has a token of its own. It starts runs with it and sees only its own runs.">
        {project.agents && <Btn kind="primary" icon="plus" onClick={() => setMaking(true)}>New agent</Btn>}
      </PageHead>
      {!project.agents ? (
        <div className="card"><AgentsOff /></div>
      ) : (
        <>
          <Failed error={agents.error} what="agents" />
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Agents">
              <table>
                <thead><tr><th>Agent</th><th>Policy</th><th>Status</th><th>Created</th><th className="right"><span className="sr">Actions</span></th></tr></thead>
                {!agents.data ? (
                  <LoadingRows cols={5} rows={2} />
                ) : (
                  <tbody>
                    {list.map((a) => (
                      <tr key={a.id}>
                        <td>
                          <div className="t"><AgentName name={a.name} /></div>
                          <div className="sub"><span className="mono">{a.id}</span></div>
                        </td>
                        <td className="mono muted">{a.policy ?? `${policies.data?.default ?? "default"} (default)`}</td>
                        <td>{a.disabled ? <Pill tone="bad-p">disabled</Pill> : <Pill tone="ok-p">active</Pill>}</td>
                        <td className="muted num">{ago(a.created_at)}</td>
                        <td className="right">{!a.disabled && <Btn kind="danger" small onClick={() => void disable(a)}>Disable</Btn>}</td>
                      </tr>
                    ))}
                  </tbody>
                )}
              </table>
              {agents.data && !list.length && (
                <Empty icon="bot" title="No agents yet">
                  Make one to get its token. The service key can start runs too, but an agent&apos;s token keeps each agent to its own runs.
                </Empty>
              )}
            </div>
          </div>
          <NewAgent open={making} policies={policies.data?.policies ?? []} onClose={() => setMaking(false)} onDone={() => void agents.reload()} />
        </>
      )}
    </Frame>
  );
}

function NewAgent({ open, policies, onClose, onDone }: { open: boolean; policies: any[]; onClose: () => void; onDone: () => void }) {
  const [name, setName] = useState("");
  const [policy, setPolicy] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [made, setMade] = useState<{ name: string; token: string } | null>(null);
  const names = [...new Set(policies.map((p) => p.name ?? p.policy).filter(Boolean))] as string[];
  const close = () => {
    setMade(null);
    setName("");
    setErr(null);
    onClose();
  };
  const submit = async () => {
    setErr(null);
    try {
      const r = await api<{ name: string; token: string }>("/agents/v1/agents", { method: "POST", body: { name, policy: policy || undefined } });
      setMade(r);
      onDone();
    } catch (e: any) {
      setErr(e.message);
    }
  };
  const run = `curl -X POST ${apiBase()}/agents/v1/runs \\
  -H "apikey: $CHRONOBASE_ANON_KEY" \\
  -H "authorization: Bearer ${made?.token ?? "cba_..."}" \\
  -H "content-type: application/json" \\
  -d '{"intent": "what this run will do"}'`;
  return (
    <Sheet
      open={open}
      onClose={close}
      title={made ? `${made.name} is ready` : "New agent"}
      foot={
        made ? (
          <>
            <span className="sp" />
            <Btn kind="primary" onClick={close}>Done</Btn>
          </>
        ) : (
          <>
            <Cli cmd={`POST /agents/v1/agents {"name": "${name || "claims_triage"}"}`} />
            <span className="sp" />
            <Btn onClick={close}>Cancel</Btn>
            <Btn kind="primary" disabled={!name} onClick={submit}>Create agent</Btn>
          </>
        )
      }
    >
      {made ? (
        <>
          <Callout tone="warn" title="Copy the token now">It is shown once. Chronobase keeps only its hash.</Callout>
          <Secret value={made.token} label="the agent token" />
          <span className="label">Start a run with it</span>
          <pre className="code" tabIndex={0}>{run}</pre>
        </>
      ) : (
        <>
          {err && <Callout tone="bad" title="Couldn't create the agent">{err}</Callout>}
          <form className="form" onSubmit={(e) => { e.preventDefault(); void submit(); }}>
            <label className="fl">
              <span>Name</span>
              <input className="in mono" value={name} onChange={(e) => setName(e.target.value.replace(/[^A-Za-z0-9_]/g, "_"))} placeholder="claims_triage" required data-autofocus />
              <small>Letters, digits and _.</small>
            </label>
            <label className="fl">
              <span>Merge policy</span>
              <select className="in mono" value={policy} onChange={(e) => setPolicy(e.target.value)}>
                <option value="">the default</option>
                {names.map((n) => <option key={n}>{n}</option>)}
              </select>
              <small>What its runs may merge on their own; anything more waits for a person.</small>
            </label>
            <button type="submit" hidden />
          </form>
        </>
      )}
    </Sheet>
  );
}
