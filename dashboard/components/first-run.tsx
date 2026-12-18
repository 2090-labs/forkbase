"use client";

// What a new project shows first: a table, an agent's change held for a person, then the reader's own agent or app.
// The sample makes one real run with nothing to install, so the first thing they see is the thing Forkbase is for.
import Link from "next/link";
import { useRouter } from "next/navigation";
import { ReactNode, useState } from "react";
import { Btn, Callout, Icon, useConfirm, useToast } from "@/components/ui";
import { openConnect, useCan, useProject } from "@/components/shell";
import { Agent, api, ApiError, Project, Run } from "@/lib/api";
import { Load, useApi } from "@/lib/hooks";

const NAME = "sample_agent";
const POLICY = "sample_review";
const TABLE = "sample_tickets";

const MAKE = `create table if not exists ${TABLE} (
  id bigint primary key,
  customer text not null,
  subject text not null,
  status text not null default 'open'
);
alter table ${TABLE} enable row level security;
insert into ${TABLE} (id, customer, subject, status) values
  (1, 'Maya Okafor', 'Charged twice this month', 'open'),
  (2, 'Leo Brandt', 'How do I export my data?', 'answered'),
  (3, 'Ines Duarte', 'Please close my old workspace', 'answered')
on conflict (id) do nothing;`;

/** Every run this project has had. */
export function runCount(p: Project): number {
  const { by_policy: _, ...byStatus } = (p.counts.runs ?? {}) as Record<string, unknown>;
  return Object.values(byStatus).reduce<number>((a, n) => a + (typeof n === "number" ? n : 0), 0);
}

type Guide = { show: boolean; hide: () => void; agents: Load<{ agents: Agent[] }>; own: boolean };

/** Whether to show the guide: until its steps are done or it is put away, and only where agents can work. */
export function useFirstRun(): Guide {
  const { project } = useProject();
  const key = `fb.start.${project.name}`;
  const [hidden, setHidden] = useState(() => localStorage.getItem(key) === "hidden");
  const on = project.agents && !hidden;
  const agents = useApi<{ agents: Agent[] }>(on ? "/agents/v1/agents" : null);
  const own = (agents.data?.agents ?? []).some((a) => a.name !== NAME);
  const done = !!project.counts.tables && runCount(project) > 0 && own;
  const hide = () => {
    localStorage.setItem(key, "hidden");
    setHidden(true);
  };
  return { show: on && !!agents.data && !done, hide, agents, own };
}

export function FirstRun({ guide }: { guide: Guide }) {
  const { project, reload } = useProject();
  const { admin } = useCan();
  const router = useRouter();
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState<"run" | "remove" | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const sample = guide.agents.data?.agents.find((a) => a.name === NAME);
  const ran = runCount(project) > 0;
  const tables = project.counts.tables;

  const run = async () => {
    setBusy("run");
    setErr(null);
    try {
      await api("/platform/v1/sql", { method: "POST", body: { query: MAKE } });
      await api(`/agents/v1/policies/${POLICY}`, { method: "PUT", body: { toml: `# Made by the sample on the Overview page.\nreview_tables = ["${TABLE}"]\n` } });
      if (!sample) await ignoring(409, api("/agents/v1/agents", { method: "POST", body: { name: NAME, policy: POLICY } }));
      const made = await api<{ id: string }>("/agents/v1/runs", { method: "POST", body: { agent: NAME, intent: "Close the tickets that were already answered" } });
      await api(`/agents/v1/runs/${made.id}/sql`, { method: "POST", body: { sql: `update ${TABLE} set status = 'closed' where status = 'answered'` } });
      await api(`/agents/v1/runs/${made.id}/propose`, { method: "POST", body: {} });
      void reload();
      router.push(`/agents/approvals/?id=${made.id}`);
    } catch (e: any) {
      setErr(e.message);
      setBusy(null);
    }
  };

  const remove = async () => {
    const ok = await confirm({
      title: "Remove the sample?",
      body: `Deletes the ${TABLE} table and its rows, the ${NAME} agent and the ${POLICY} policy. Its runs stay in the history.`,
      ok: "Remove the sample",
      danger: true,
    });
    if (!ok) return;
    setBusy("remove");
    setErr(null);
    try {
      const held = await api<{ runs: Run[] }>("/agents/v1/runs?status=held&limit=100");
      for (const r of held.runs.filter((r) => r.agent_id === sample?.id)) {
        await ignoring(409, api(`/agents/v1/runs/${r.id}/reject`, { method: "POST", body: { reason: "The sample was removed" } }));
      }
      await ignoring(404, api(`/agents/v1/agents/${NAME}`, { method: "DELETE" }));
      await ignoring(404, api(`/agents/v1/policies/${POLICY}`, { method: "DELETE" }));
      await api("/platform/v1/sql", { method: "POST", body: { query: `drop table if exists ${TABLE}` } });
      toast.ok("Sample removed");
      await Promise.all([reload(), guide.agents.reload()]);
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(null);
    }
  };

  return (
    <section className="card ov-card start" aria-labelledby="start-h">
      <div className="ov-card-h">
        <h2 id="start-h">Get started</h2>
        <span className="sp" />
        {admin && sample && !sample.disabled && (
          <Btn small kind="ghost" disabled={!!busy} onClick={() => void remove()}>{busy === "remove" ? "Removing…" : "Remove the sample"}</Btn>
        )}
        <Btn small kind="ghost" onClick={guide.hide}>Hide this</Btn>
      </div>
      {err && <div className="ov-card-b"><Callout tone="bad" title="That didn't finish">{err}</Callout></div>}
      <ol className="start-steps">
        <Step n={1} done={ran} title="See an agent ask first" action={
          ran ? (
            <Link className="btn" href="/agents/approvals/">Open approvals</Link>
          ) : admin ? (
            <Btn kind="primary" disabled={!!busy} onClick={() => void run()}>{busy === "run" ? "Running…" : "Run the sample agent"}</Btn>
          ) : null
        }>
          {ran
            ? "Runs held for review wait in Approvals. You see every row they would change before you decide."
            : admin
              ? `Makes a small ${TABLE} table and an agent that changes two rows in its own copy. Nothing reaches your data until you approve it.`
              : "An admin of this project can run a sample agent here."}
        </Step>
        <Step n={2} done={!!tables} title="Add your tables" action={<><Link className="btn" href="/tables/">Table editor</Link><Link className="btn" href="/sql/">SQL editor</Link></>}>
          Each table gets a REST, GraphQL and realtime API as soon as it exists.
        </Step>
        <Step n={3} done={guide.own} title="Connect your agent or app" action={<><Btn onClick={() => openConnect("agent")}>Connect an agent</Btn><Btn onClick={() => openConnect("project")}>Connect an app</Btn></>}>
          Paste one prompt into Claude Code, Codex or Cursor, or copy the keys and use any Postgres or supabase-js client.
        </Step>
      </ol>
    </section>
  );
}

function Step({ n, done, title, action, children }: { n: number; done: boolean; title: string; action: ReactNode; children: ReactNode }) {
  return (
    <li className={done ? "done" : undefined}>
      <span className="cx-n num" aria-hidden="true">{done ? <Icon name="check" size={12} /> : n}</span>
      <div className="start-t">
        <b>{title}{done && <span className="sr"> (done)</span>}</b>
        <p>{children}</p>
      </div>
      <div className="start-a">{action}</div>
    </li>
  );
}

/** Waits for `p`, taking an answer of `status` as done. */
async function ignoring(status: number, p: Promise<unknown>) {
  try {
    await p;
  } catch (e) {
    if (!(e instanceof ApiError && e.status === status)) throw e;
  }
}
