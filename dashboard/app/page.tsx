"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { ConnectAgent } from "@/components/connect";
import { Frame, useProject } from "@/components/shell";
import { Callout, Icon, PageHead, Pill, StatusPill, Num } from "@/components/ui";
import { useApi } from "@/lib/hooks";
import { Run } from "@/lib/api";
import { ago, num } from "@/lib/format";

export default function Home() {
  const { project } = useProject();
  const router = useRouter();
  const runs = useApi<{ runs: Run[] }>(project.agents ? "/agents/v1/runs?limit=6" : null);
  const c = project.counts;
  const up = project.uptime_s;
  const upText = up < 3600 ? `${Math.floor(up / 60)}m` : up < 86400 ? `${Math.floor(up / 3600)}h` : `${Math.floor(up / 86400)}d`;
  return (
    <Frame section="home">
      <PageHead
        title="Project overview"
        sub={
          <>
            {project.mode === "chronos" ? "The Chronos engine is the database." : "Your Postgres is the database; a Chronos engine keeps agents' worlds."} Instance{" "}
            <span className="mono">{project.instance}</span>, up {upText}.
          </>
        }
      />
      <section className="stats" aria-label="Project">
        <div className="stat">
          <span className="label">Tables</span>
          <span className="v"><Num n={c.tables} /></span>
          <span className="s">in {project.schemas.join(", ")}</span>
        </div>
        <div className="stat">
          <span className="label">Users</span>
          <span className="v"><Num n={c.users} /></span>
          <span className="s">auth.users</span>
        </div>
        <div className="stat">
          <span className="label">Buckets</span>
          <span className="v"><Num n={c.buckets} /></span>
          <span className="s">storage</span>
        </div>
        <div className="stat">
          <span className="label">Waiting</span>
          <span className="v">{project.agents ? <Num n={c.held} /> : "—"}</span>
          <span className={`s ${c.held ? "warn" : ""}`}>{project.agents ? c.held ? <b>held for review</b> : "no runs held" : "agents are off"}</span>
        </div>
      </section>

      {!project.agents && (
        <Callout tone="info" title="Agents are off">
          Postgres mode needs the chronos engine installed to give agents worlds of their own. Install it and restart: <code>forkbase start</code>.
        </Callout>
      )}
      {c.held ? (
        <Callout title={`${c.held} agent ${c.held === 1 ? "run waits" : "runs wait"} for a person`}>
          A merge policy held {c.held === 1 ? "it" : "them"}. Nothing has touched <code>main</code> yet. <Link href="/agents/approvals/" style={{ textDecoration: "underline" }}>Review</Link>
        </Callout>
      ) : null}

      <ConnectAgent />

      <div className="cols3">
        <Link className="panel" href="/tables/">
          <div className="gap2"><Icon name="table" /><h2>Table editor</h2></div>
          <p>Browse and edit rows in {num(c.tables)} {c.tables === 1 ? "table" : "tables"}.</p>
        </Link>
        <Link className="panel" href="/sql/">
          <div className="gap2"><Icon name="sql" /><h2>SQL editor</h2></div>
          <p>Run SQL on <span className="mono">main</span> as the database&apos;s owner. <kbd>⌘</kbd> <kbd>↵</kbd> runs.</p>
        </Link>
        <Link className="panel" href="/agents/runs/">
          <div className="gap2"><Icon name="bot" /><h2>Agent runs</h2></div>
          <p>Every run works in a world of its own and merges by policy, or by you.</p>
        </Link>
      </div>

      {project.agents && (
        <div className="stack">
          <div className="sec-head">
            <h2 className="sec">Recent runs</h2>
            <span className="sp" />
            <Link className="btn" href="/agents/runs/">All runs</Link>
          </div>
          <div className="card">
            <div className="scroll" tabIndex={0} role="region" aria-label="Recent runs">
              <table>
                <thead>
                  <tr><th>Run</th><th>Status</th><th>World</th><th className="right">Started</th></tr>
                </thead>
                <tbody className="rows">
                  {(runs.data?.runs ?? []).map((r) => (
                    <tr key={r.id} onClick={() => router.push(`/agents/runs/?id=${r.id}`)}>
                      <td>
                        <div className="t">{r.intent || <span className="muted">No intent given</span>}</div>
                        <div className="sub"><span className="mono">{r.id}</span></div>
                      </td>
                      <td><StatusPill status={r.status} /></td>
                      <td className="mono muted">{r.world}</td>
                      <td className="right num muted">{ago(r.created_at)}</td>
                    </tr>
                  ))}
                  {runs.data && !runs.data.runs.length && (
                    <tr><td colSpan={4} className="muted">No runs yet. An agent starts one with <code className="inline">POST /agents/v1/runs</code>.</td></tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      <div className="cols2">
        <div className="panel">
          <h2>Database</h2>
          <dl className="kv">
            <dt>Mode</dt><dd><Pill>{project.mode}</Pill></dd>
            <dt>Server</dt><dd><span className="mono">{project.database.version}</span></dd>
            <dt>Engine</dt><dd><span className="mono">{project.engine?.version ?? (project.agents ? "attached for agents" : "not installed")}</span></dd>
          </dl>
        </div>
        <div className="panel">
          <h2>APIs</h2>
          <dl className="kv">
            <dt>REST</dt><dd><span className="mono">/rest/v1</span></dd>
            <dt>Auth</dt><dd><span className="mono">/auth/v1</span></dd>
            <dt>Storage</dt><dd><span className="mono">/storage/v1</span></dd>
            <dt>Agents</dt><dd><span className="mono">{project.agents ? "/agents/v1" : "off"}</span></dd>
            <dt>Jobs</dt><dd><span className="mono">/jobs/v1</span> · <Link href="/jobs/functions/" style={{ textDecoration: "underline" }}>{num(c.functions ?? 0)} {c.functions === 1 ? "function" : "functions"}</Link></dd>
          </dl>
        </div>
      </div>
    </Frame>
  );
}
