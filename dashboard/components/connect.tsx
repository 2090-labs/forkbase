"use client";

// The header's Connect sheet, two tabs:
//  - Connect project: wire an app to this project. A prompt for a coding agent (Claude Code, Codex, Cursor) that
//    points at this server's setup skill (/skill/setup.md), then the URL, keys and client snippets by hand.
//  - Connect agent: connect an AI client as an agent. A prompt that adds this server's MCP endpoint and points at the
//    agent skill (/skill/SKILL.md), then the endpoints and each client's config by hand.
// Prompts name only this server's address: keys never travel through an agent's chat.
import Link from "next/link";
import { ReactNode, useEffect, useState } from "react";
import { Card, Fact, Health } from "@/components/console";
import { Btn, Callout, Icon, Pill, useToast } from "@/components/ui";
import { apiBase, Project } from "@/lib/api";
import { num } from "@/lib/format";
import { Brand, Branded, Logo } from "@/components/logos";

const AGENTS: { name: string; brand: Brand }[] = [
  { name: "Claude Code", brand: "claude" },
  { name: "Codex", brand: "openai" },
  { name: "Cursor", brand: "cursor" },
];

/** The server the dashboard talks to: this page's origin, or the one picked under "Another server". */
export function useOrigin() {
  const [origin, setOrigin] = useState("");
  useEffect(() => setOrigin(apiBase()), []);
  return origin;
}

function useCopy() {
  const toast = useToast();
  return (value: string, what: string) => {
    void navigator.clipboard?.writeText(value);
    toast.ok(`Copied ${what}`);
  };
}

// ---- the prompt for a coding agent, with the steps it takes ----
function PromptCard({ prompt, steps, children }: { prompt: string | null; steps: ReactNode[]; children: ReactNode }) {
  const copy = useCopy();
  return (
    <Card title="With a coding agent" actions={<span className="cx-agents">{AGENTS.map((a) => <Branded key={a.name} name={a.name} brand={a.brand} size={14} />)}</span>}>
      <p className="cx-lead">{children}</p>
      <div className="cx-prompt">
        <code>{prompt ?? "…"}</code>
        <Btn kind="primary" icon="copy" disabled={!prompt} onClick={() => prompt && copy(prompt, "the prompt")}>
          Copy prompt
        </Btn>
      </div>
      <ol className="cx-steps">
        {steps.map((s, i) => (
          <li key={i}>
            <span className="cx-n num" aria-hidden="true">{i + 1}</span>
            <span>{s}</span>
          </li>
        ))}
      </ol>
    </Card>
  );
}

// ---- values: URLs shown whole, keys masked until shown ----
type Row = { name: string; value: string | null; scope: ReactNode; secret?: boolean; note?: ReactNode; missing?: ReactNode };

function Values({ title, rows }: { title: string; rows: Row[] }) {
  return (
    <Card title={title} count={rows.length} flush>
      <ul className="cx-vals">
        {rows.map((r) => (
          <ValueRow key={r.name} r={r} />
        ))}
      </ul>
    </Card>
  );
}

function ValueRow({ r }: { r: Row }) {
  const [shown, setShown] = useState(false);
  const copy = useCopy();
  const what = r.name.toLowerCase();
  const v = r.value;
  return (
    <li>
      <div className="cx-k">
        <span>{r.name}</span>
        {r.scope}
      </div>
      <div className="cx-v">
        {v === null ? (
          <span className="muted">{r.missing}</span>
        ) : (
          <code className="mono ellipsis">{r.secret && !shown ? v.slice(0, 12) + "•".repeat(20) : v}</code>
        )}
        {v !== null && (
          <span className="cx-act">
            {r.secret && <Btn kind="ghost" iconOnly small icon="eye" aria-label={shown ? `Hide the ${what}` : `Show the ${what}`} aria-pressed={shown} onClick={() => setShown(!shown)} />}
            <Btn kind="ghost" iconOnly small icon="copy" aria-label={`Copy the ${what}`} onClick={() => copy(v, `the ${what}`)} />
          </span>
        )}
      </div>
      {r.note && <p className="cx-note">{r.note}</p>}
    </li>
  );
}

// ---- code snippets in tabs, copy in the card's header ----
type Snip = { id: string; label: string; brand?: Brand; file?: string; code: string };

function Snippets({ title, snips }: { title: string; snips: Snip[] }) {
  const [at, setAt] = useState(snips[0].id);
  const copy = useCopy();
  const s = snips.find((x) => x.id === at) ?? snips[0];
  return (
    <Card
      title={title}
      flush
      actions={<Btn small icon="copy" onClick={() => copy(s.code, s.label)}>Copy</Btn>}
    >
      <div className="cx-tabs" role="tablist" aria-label={title}>
        {snips.map((x) => (
          <button key={x.id} type="button" role="tab" aria-selected={x.id === s.id} className="cx-tab" onClick={() => setAt(x.id)}>
            {x.brand && <Logo brand={x.brand} size={14} />}
            {x.label}
          </button>
        ))}
      </div>
      <div className="cx-code" role="tabpanel" aria-label={s.label}>
        {s.file && <div className="cx-file mono">{s.file}</div>}
        <pre tabIndex={0}>{s.code}</pre>
      </div>
    </Card>
  );
}

// ---- Connect project ----
export function ConnectProject({ project, onClose }: { project: Project; onClose: () => void }) {
  const url = useOrigin();
  const prompt = url ? `Read ${url}/skill/setup.md and connect this project to my Forkbase at ${url}.` : null;
  const anon = project.keys.anon;
  const host = url ? new URL(url).host : "";
  const snips: Snip[] = [
    {
      id: "js",
      label: "supabase-js",
      brand: "supabase",
      code: `import { createClient } from '@supabase/supabase-js'

const forkbase = createClient(
  process.env.FORKBASE_URL,
  process.env.FORKBASE_ANON_KEY,
  { auth: { flowType: 'pkce' } },
)

const { data } = await forkbase.from('todos').select()`,
    },
    {
      id: "py",
      label: "supabase-py",
      brand: "supabase",
      code: `import os
from supabase import create_client

forkbase = create_client(os.environ["FORKBASE_URL"], os.environ["FORKBASE_ANON_KEY"])
rows = forkbase.table("todos").select("*").execute()`,
    },
    {
      id: "env",
      label: ".env",
      brand: "dotenv",
      file: ".env",
      code: `FORKBASE_URL=${url}\nFORKBASE_ANON_KEY=${anon}\n# servers only: it bypasses row-level security\nFORKBASE_SERVICE_ROLE_KEY=<service role key>`,
    },
    {
      id: "rest",
      label: "REST",
      brand: "curl",
      code: `curl "${url}/rest/v1/todos?select=*" \\
  -H "apikey: $FORKBASE_ANON_KEY"`,
    },
  ];
  return (
    <div className="cx">
      <div className="ov-health">
        <Health ok={project.database.ok} label={project.mode === "chronos" ? "Chronos engine" : "Postgres"} detail={project.database.version} />
        <Fact label="Host">{host || "…"}</Fact>
        <Fact label="Tables">{num(project.counts.tables)}</Fact>
        <Fact label="You">{project.me.kind === "member" ? project.me.role : "service key"}</Fact>
      </div>
      <PromptCard
        prompt={prompt}
        steps={[
          <>Copy the prompt</>,
          <>Paste it into your agent, in your app&apos;s folder</>,
          <>
            Answer its questions. It asks you to put keys in your env file from{" "}
            <Link className="ul" href="/settings/?tab=keys" onClick={onClose}>Settings</Link>
          </>,
        ]}
      >
        It wires your app to this project: clients, tables with row-level security, sign-in, and agents with a merge
        policy.
      </PromptCard>
      <Values
        title="URL and keys"
        rows={[
          { name: "Project URL", value: url || null, scope: <Pill>public</Pill>, missing: "…" },
          { name: "Anon key", value: anon, secret: true, scope: <Pill>browsers and phones</Pill> },
          {
            name: "Service role key",
            value: project.keys.service_role,
            secret: true,
            scope: <Pill tone="warn-p">servers only</Pill>,
            note: project.keys.service_role ? "Bypasses row-level security. Never ship it in a browser or app." : undefined,
            missing: "Admins only",
          },
        ]}
      />
      <Snippets title="Clients" snips={snips} />
      <p className="cx-foot muted"><Logo brand="supabase" />Forkbase speaks the Supabase APIs, so the Supabase clients work as they are.</p>
    </div>
  );
}

// ---- Connect agent ----
export function ConnectAgent({ project, onClose }: { project: Project; onClose: () => void }) {
  const url = useOrigin();
  const mcp = url ? `${url}/mcp` : "";
  const prompt = url
    ? `Add the Forkbase MCP server at ${mcp}, sign in when the browser opens and connect as an agent, then read ${url}/skill/SKILL.md and follow it for every change you make to this project's data.`
    : null;
  const snips: Snip[] = [
    { id: "claude", label: "Claude Code", brand: "claude", code: `claude mcp add --transport http forkbase ${mcp}` },
    { id: "cursor", label: "Cursor", brand: "cursor", file: ".cursor/mcp.json", code: `{ "mcpServers": { "forkbase": { "url": "${mcp}" } } }` },
    { id: "codex", label: "Codex", brand: "openai", file: "~/.codex/config.toml", code: `[mcp_servers.forkbase]\nurl = "${mcp}"` },
    {
      id: "ts",
      label: "TypeScript",
      brand: "typescript",
      code: `import { createClient } from "@chronosdb/forkbase";

const fb = createClient("${url}", process.env.FORKBASE_AGENT_TOKEN!);

const { outcome } = await fb.agents.withRun("close stale carts", async (run) => {
  await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'");
});
if (outcome.status === "held") console.log("waiting for a person:", outcome.reasons);`,
    },
    {
      id: "py",
      label: "Python",
      brand: "python",
      code: `from forkbase import create_client

fb = create_client("${url}", agent_token)

scope = fb.agents.with_run("close stale carts")
with scope as run:
    run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
print(scope.outcome)  # merged, held or conflict`,
    },
    {
      id: "http",
      label: "HTTP",
      brand: "curl",
      code: `curl -X POST ${url}/agents/v1/runs \\
  -H "apikey: $FORKBASE_SERVICE_ROLE_KEY" \\
  -H "authorization: Bearer $AGENT_TOKEN" \\
  -d '{"intent": "close duplicate claims"}'
# answers database_url: any Postgres driver works on the run's own world`,
    },
  ];
  const held = project.counts.held;
  return (
    <div className="cx">
      <div className="ov-health">
        <Health ok={project.agents ? true : null} label="Agents" detail={project.agents ? "on" : "off"} />
        {project.counts.agents !== null && <Fact label="Agents">{num(project.counts.agents)}</Fact>}
        {held !== null && <Fact label="Waiting for review" tone={held ? "warn" : undefined}>{num(held)}</Fact>}
      </div>
      {!project.agents && (
        <Callout tone="info" title="Agents are off">
          Postgres mode needs the chronos engine installed to give agents worlds of their own. Install it and restart:{" "}
          <code>forkbase start</code>.
        </Callout>
      )}
      <PromptCard
        prompt={prompt}
        steps={[
          <>Paste the prompt into your agent</>,
          <>Sign in when the browser opens</>,
          <>Pick which agent it works as. Its merge policy decides what reaches the data</>,
        ]}
      >
        It adds this project as an MCP server, then works through runs: every change happens in a fork and is proposed
        for merge.
      </PromptCard>
      <Values
        title="Endpoints"
        rows={[
          { name: "MCP server", value: mcp || null, scope: <Pill>OAuth</Pill>, missing: "…" },
          { name: "Agent API", value: url ? `${url}/agents/v1` : null, scope: <Pill>fba_ token</Pill>, missing: "…" },
          { name: "Agent skill", value: url ? `${url}/skill/SKILL.md` : null, scope: <Pill>markdown</Pill>, missing: "…" },
        ]}
      />
      <Snippets title="Clients" snips={snips} />
      <div className="cx-foot">
        <Icon name="key2" />
        <span className="muted">Clients without OAuth send an agent&apos;s <code>fba_</code> token as a bearer token.</span>
        <span className="sp" />
        <Link className="btn btn-sm" href="/agents/agents/" onClick={onClose}>Agents and tokens</Link>
      </div>
    </div>
  );
}
