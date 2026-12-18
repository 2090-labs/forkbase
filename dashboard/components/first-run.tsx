"use client";

// What a new project shows instead of an overview full of zeros: a table, an agent told to change it, and the change
// waiting for the reader. It is one real run through the same API an agent uses, with nothing to install. Beside it,
// what connects the reader's own agent and app.
import Link from "next/link";
import { ReactNode, useRef, useState } from "react";
import { agentPrompt, useOrigin } from "@/components/connect";
import { openConnect, useCan, useProject } from "@/components/shell";
import { Btn, Callout, useConfirm, useToast } from "@/components/ui";
import { Agent, api, ApiError, Change, Project, Run } from "@/lib/api";
import { num } from "@/lib/format";
import { useApi } from "@/lib/hooks";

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

const INTENT = "Close the tickets that were already answered";
const ROWS = [
  { id: 1, customer: "Maya Okafor", subject: "Charged twice this month", status: "open" },
  { id: 2, customer: "Leo Brandt", subject: "How do I export my data?", status: "answered" },
  { id: 3, customer: "Ines Duarte", subject: "Please close my old workspace", status: "answered" },
];

type Log = { text: string; ms?: number }[];

/**
 * Whether this project is still new: agents can work in it, nobody has connected one, and the only runs it has had are
 * the sample's. `null` while that isn't known yet.
 */
export function useFirstRun() {
  const { project } = useProject();
  const c = project.counts;
  const key = `fb.start.${project.name}`;
  const [hidden, setHidden] = useState(() => localStorage.getItem(key) === "hidden");
  // Opened again from the overview.
  const [back, setBack] = useState(false);
  const fresh = project.agents && !c.users && !c.functions && !c.buckets;
  const on = fresh && (!hidden || back);
  const agents = useApi<{ agents: Agent[] }>(on ? "/agents/v1/agents" : null);
  const runs = useApi<{ runs: Run[] }>(on ? "/agents/v1/runs?limit=50" : null);
  const list = agents.data?.agents;
  const sample = list?.find((a) => a.name === NAME);
  const mine = (runs.data?.runs ?? []).filter((r) => sample && r.agent_id === sample.id);
  // Once shown it stays until it's put away: the counts and the list of runs load at different moments.
  const shown = useRef(false);
  const known = !!list && !!runs.data;
  if (known && !list.some((a) => a.name !== NAME) && runCount(project) <= mine.length) shown.current = true;
  const hide = () => {
    localStorage.setItem(key, "hidden");
    setHidden(true);
    setBack(false);
    shown.current = false;
  };
  const open = fresh ? () => setBack(true) : undefined;
  const show = !on || agents.error || runs.error ? false : shown.current || (back && known) ? true : known ? false : null;
  return { show, hide, open, sample, run: mine[0], reload: () => Promise.all([agents.reload(), runs.reload()]) };
}

type Guide = ReturnType<typeof useFirstRun>;

export function FirstRun({ guide }: { guide: Guide }) {
  return (
    <div className="fr">
      <Sample guide={guide} />
      <Yours />
    </div>
  );
}

/** The sample, drawn as the fork it makes: main, the change on its own line, and main again once it's decided. */
function Sample({ guide }: { guide: Guide }) {
  const { reload } = useProject();
  const { admin } = useCan();
  const toast = useToast();
  const confirm = useConfirm();
  const [busy, setBusy] = useState<"run" | "approve" | "reject" | "undo" | "remove" | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [log, setLog] = useState<Log>([]);
  const { sample, run } = guide;
  const status = busy === "run" ? "running" : (run?.status ?? "none");
  const proposed = status === "held" || status === "merged" || status === "rejected" || status === "undone";
  const changes = useApi<{ changes: Change[] }>(proposed && run ? `/agents/v1/runs/${run.id}/changes?limit=10` : null);
  const closed = status === "merged";
  const took = log.reduce((a, l) => a + (l.ms ?? 0), 0);

  const refresh = async () => {
    await guide.reload();
    void reload();
  };

  const play = async () => {
    setBusy("run");
    setErr(null);
    setLog([]);
    const step = async <T,>(text: string, work: () => Promise<T>): Promise<T> => {
      setLog((l) => [...l, { text }]);
      const from = performance.now();
      const out = await work();
      setLog((l) => [...l.slice(0, -1), { text, ms: performance.now() - from }]);
      return out;
    };
    try {
      await step(`Make ${TABLE} on main, with three rows`, () => api("/platform/v1/sql", { method: "POST", body: { query: MAKE } }));
      await step("Set its rule: a person reviews every change to it", async () => {
        await api(`/agents/v1/policies/${POLICY}`, { method: "PUT", body: { toml: `# Made by the sample on the Overview page.\nreview_tables = ["${TABLE}"]\n` } });
        if (!sample) await ignoring(409, api("/agents/v1/agents", { method: "POST", body: { name: NAME, policy: POLICY } }));
      });
      const made = await step("Fork main for the agent", () => api<{ id: string }>("/agents/v1/runs", { method: "POST", body: { agent: NAME, intent: INTENT } }));
      await step("Change the rows in the fork", () => api(`/agents/v1/runs/${made.id}/sql`, { method: "POST", body: { sql: `update ${TABLE} set status = 'closed' where status = 'answered'` } }));
      await step("Ask to merge", () => api(`/agents/v1/runs/${made.id}/propose`, { method: "POST", body: {} }));
      await refresh();
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(null);
    }
  };

  const decide = async (verb: "approve" | "reject" | "undo") => {
    if (!run) return;
    setBusy(verb);
    setErr(null);
    try {
      await api(`/agents/v1/runs/${run.id}/${verb}`, { method: "POST", body: verb === "reject" ? { reason: "Turned down in the sample" } : {} });
      await refresh();
    } catch (e: any) {
      setErr(e.message);
    } finally {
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
      guide.hide();
      void reload();
    } catch (e: any) {
      setErr(e.message);
      setBusy(null);
    }
  };

  return (
    <section className="fr-sample" aria-labelledby="fr-h">
      <div className="fr-h">
        <h2 id="fr-h">See an agent ask before it changes your data</h2>
        {admin && run && status !== "running" && (
          <Btn small kind="ghost" disabled={!!busy} onClick={() => void remove()}>{busy === "remove" ? "Removing…" : "Remove the sample"}</Btn>
        )}
      </div>
      <ol className="fr-rail" data-status={status}>
        <li className="fr-main">
          <b>main</b>
          <div className="fr-table">
            <table>
              <caption>{TABLE}</caption>
              <thead><tr><th>customer</th><th>subject</th><th>status</th></tr></thead>
              <tbody>
                {ROWS.map((r) => (
                  <tr key={r.id}>
                    <td>{r.customer}</td>
                    <td>{r.subject}</td>
                    <td><code>{closed && r.status === "answered" ? "closed" : r.status}</code></td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </li>
        <li className="fr-fork">
          <div className="fr-card">
            <div className="fr-ask">
              <div>
                <span>A sample agent is told</span>
                <b>{INTENT}</b>
              </div>
              {status === "none" && admin && <Btn kind="primary" disabled={!!busy} onClick={() => void play()}>Run the sample agent</Btn>}
            </div>
            {status === "none" && !admin && <p className="fr-note">An admin of this project can run it here.</p>}
            {log.length > 0 && (status === "running" || err) && (
              <ul className="fr-log" aria-live="polite">
                {log.map((l) => (
                  <li key={l.text} className={l.ms === undefined && !err ? "now" : undefined}>
                    <span>{l.text}</span>
                    {l.ms !== undefined && <span className="num">{Math.round(l.ms)} ms</span>}
                  </li>
                ))}
              </ul>
            )}
            {proposed && (changes.data?.changes.length ?? 0) > 0 && (
              <table className="fr-diff">
                <tbody>
                  {changes.data!.changes.map((c) => (
                    <tr key={c.key}>
                      <td>{String(c.after?.customer ?? c.before?.customer ?? c.key)}</td>
                      <td><del>{String(c.before?.status ?? "")}</del><ins>{String(c.after?.status ?? "")}</ins></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            {status === "held" && took > 0 && <p className="fr-took">Five API calls, {num(Math.round(took))} ms. Your own agent makes the last three.</p>}
            {err && <Callout tone="bad" title="That didn't finish">{err}</Callout>}
            {err && status !== "held" && status !== "merged" && admin && <div className="fr-do"><Btn onClick={() => void play()}>Try again</Btn></div>}
            {status === "held" && (
              <div className="fr-do">
                <Btn kind="primary" disabled={!!busy} onClick={() => void decide("approve")}>{busy === "approve" ? "Merging…" : "Approve and merge"}</Btn>
                <Btn disabled={!!busy} onClick={() => void decide("reject")}>{busy === "reject" ? "Rejecting…" : "Reject"}</Btn>
                <Link className="btn btn-ghost" href={`/agents/approvals/?id=${run!.id}`}>See the whole review</Link>
              </div>
            )}
          </div>
        </li>
        <li className="fr-end" aria-live="polite">
          <b>main</b>
          <End status={status} busy={!!busy} admin={admin} undo={() => void decide("undo")} again={() => void play()} />
        </li>
      </ol>
    </section>
  );
}

function End({ status, busy, admin, undo, again }: { status: string; busy: boolean; admin: boolean; undo: () => void; again: () => void }) {
  const retry = admin && <Btn small disabled={busy} onClick={again}>Run it again</Btn>;
  if (status === "merged")
    return (
      <div className="fr-result">
        <p>Two tickets are closed, in the table above and in the API. Every merge can be undone.</p>
        {admin && <Btn small disabled={busy} onClick={undo}>Undo merge</Btn>}
      </div>
    );
  if (status === "undone") return <div className="fr-result"><p>Undone. The two tickets are back to answered.</p>{retry}</div>;
  if (status === "rejected") return <div className="fr-result"><p>Turned down. The fork is gone and nothing here changed.</p>{retry}</div>;
  if (status === "held") return <p>Nothing has changed here yet. The two rows arrive when you approve them.</p>;
  return <p>Nothing reaches your data until you approve it.</p>;
}

/** What connects the reader's own agent, app and tables. Always in reach: the sample is optional. */
function Yours() {
  const { project } = useProject();
  const url = useOrigin();
  const prompt = url ? agentPrompt(url) : null;
  const n = project.counts.tables;
  return (
    <aside className="fr-yours" aria-label="Use your own">
      <section>
        <h2>Connect your agent</h2>
        <p>Paste this into Claude Code, Codex or Cursor. Your browser opens to ask for access.</p>
        <Copyable what="the prompt" value={prompt} wrap />
        <button type="button" className="link" onClick={() => openConnect("agent")}>Set it up by hand</button>
      </section>
      <section>
        <h2>Connect your app</h2>
        <p>supabase-js works as it is. The anon key is safe in a browser.</p>
        <dl>
          <dt>URL</dt><dd><Copyable what="the URL" value={url || null} /></dd>
          <dt>Anon key</dt><dd><Copyable what="the anon key" value={project.keys.anon} /></dd>
        </dl>
        <button type="button" className="link" onClick={() => openConnect("project")}>Client code and the service key</button>
      </section>
      <section>
        <h2>{n ? "Your tables" : "Add your tables"}</h2>
        <p>{n ? <Tables /> : "Each one has a REST, GraphQL and realtime API as soon as it exists."}</p>
        <div className="gap2"><Link className="btn btn-sm" href="/tables/">Table editor</Link><Link className="btn btn-sm" href="/sql/">SQL editor</Link></div>
      </section>
    </aside>
  );
}

function Tables(): ReactNode {
  const t = useApi<{ tables: { schema: string; name: string }[] }>("/platform/v1/tables");
  const list = (t.data?.tables ?? []).filter((x) => x.name !== TABLE);
  if (!list.length) return t.data ? "None of your own yet. Each one has an API as soon as it exists." : "…";
  return list.slice(0, 6).map((x, i) => (
    <span key={`${x.schema}.${x.name}`}>{i > 0 && ", "}<Link className="ul mono" href={`/tables/?t=${encodeURIComponent(`${x.schema}.${x.name}`)}`}>{x.name}</Link></span>
  ));
}

function Copyable({ value, what, wrap }: { value: string | null; what: string; wrap?: boolean }) {
  const toast = useToast();
  return (
    <div className={`fr-copy ${wrap ? "wrap" : ""}`}>
      <code title={wrap ? undefined : (value ?? undefined)}>{value ?? "…"}</code>
      <Btn
        small
        disabled={!value}
        aria-label={`Copy ${what}`}
        onClick={() => {
          void navigator.clipboard?.writeText(value!);
          toast.ok(`Copied ${what}`);
        }}
      >
        Copy
      </Btn>
    </div>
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
