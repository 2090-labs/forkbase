---
name: forkbase
description: Everything a coding agent needs to build on Forkbase — Cloud (https://app.forkbase.tech) or self-hosted — the backend for apps where AI agents write data (Supabase-compatible tables over REST, auth, storage, realtime, jobs, plus a fork per agent run, merge policies, human review and undo). Use when writing or changing code, SQL, config or infrastructure for an app that uses Forkbase — a forkbase.toml, FORKBASE_* variables, *.forkbase.tech URLs, the `forkbase` CLI or SDK, /rest/v1 /auth/v1 /storage/v1 /agents/v1 /jobs/v1 routes, policies/*.toml, fba_/fbr_/fbj_/fbm_ tokens — or when the user asks how Forkbase does something.
---

# Forkbase

Forkbase gives an app what Supabase gives it (Postgres tables over a PostgREST-style API, sign-in, storage, realtime,
functions) and adds what agents need: **every agent run works on its own fork of the data, a merge policy decides what
reaches the real data, a person reviews the rest, and any merge can be undone.**

Run it on **Forkbase Cloud** (`https://app.forkbase.tech`, hosted Chronos projects at `https://<ref>.forkbase.tech`,
OAuth 2.1 MCP) or **self-hosted** (one binary over your Postgres 16+ in `postgres` mode or the bundled Chronos engine in
`chronos` mode; free to self-host under FSL-1.1-ALv2 — never call it open source).

The user's own code (servers, browsers) reads and writes the data directly, as with any Postgres. **Only agents go
through runs.**

## Where to look

Read the reference for the task before writing code. Don't guess routes, fields or defaults: they're all in here.

| Task | Read |
|---|---|
| Install, start, first table, first agent | [references/getting-started.md](references/getting-started.md) |
| Forkbase Cloud: hosted, nothing to install | [references/cloud.md](references/cloud.md) |
| The model: runs, worlds, policies, held, undo, keys, modes | [references/concepts.md](references/concepts.md) |
| A common task, end to end (Next.js auth, RLS table, uploads, agent, cron job, webhook, Supabase move) | [references/recipes.md](references/recipes.md) |
| Sign-in, sessions, PKCE, admin, email, Google/GitHub, RLS roles | [references/auth.md](references/auth.md) |
| `/rest/v1` reads, filters, writes, embedding, errors | [references/rest.md](references/rest.md) |
| Live table changes, broadcast | [references/realtime.md](references/realtime.md) |
| Buckets, files, signed URLs, storage policies, S3 | [references/storage.md](references/storage.md) |
| Vector collections: embedded items, nearest-item search | [references/vectors.md](references/vectors.md) |
| Memory: facts agents remember, scopes, search, versions, forget, erase a person | [references/memory.md](references/memory.md) |
| Agents, runs, propose outcomes, policy rules, approvals, webhooks, events, undo | [references/agents.md](references/agents.md) |
| Guardrails: personal data, keys, prompt injection, tool argument limits, checks before merge, call and run limits | [references/guardrails.md](references/guardrails.md) |
| Chat with a declared agent: threads, SSE turns, per-person rows | [references/chat.md](references/chat.md) |
| Functions, jobs, retries, steps, sleep, schedules, triggers, agent functions | [references/jobs.md](references/jobs.md) |
| Gateway: connections, actions after the merge, the model and tool gateways | [references/gateway.md](references/gateway.md) |
| People's linked accounts: each provider's app setup, linking, account tools, typed actions | [references/accounts.md](references/accounts.md) |
| MCP server, its tools, OAuth 2.1, connecting clients | [references/mcp.md](references/mcp.md) |
| `forkbase` SDK (TS, Python), supabase-js | [references/sdks.md](references/sdks.md) |
| An agent framework in a run: LangGraph, OpenAI Agents SDK, Claude Agent SDK, Vercel AI SDK, Mastra | [references/frameworks.md](references/frameworks.md) (each in `references/frameworks/`) |
| Dashboard, `/platform/v1` | [references/dashboard.md](references/dashboard.md) |
| Every `forkbase.toml` key and `FORKBASE_*` variable | [references/configuration.md](references/configuration.md) |
| CLI: init, start, migrate, keys, status, deploy, invoke | [references/cli.md](references/cli.md) |
| Every route, its credential, error shapes | [references/http-reference.md](references/http-reference.md) |
| Requirements: platforms, CPU, memory, disk, ports | [references/requirements.md](references/requirements.md) |
| Install script options, server and offline installs, upgrade, uninstall | [references/install.md](references/install.md) |
| Docker image, docker run, Compose, backups in containers | [references/docker.md](references/docker.md) |
| TLS proxy, systemd, production checklist, backups | [references/self-hosting.md](references/self-hosting.md) |
| An error message | [references/troubleshooting.md](references/troubleshooting.md) |
| Installing these skills elsewhere, the skill routes | [references/skills.md](references/skills.md) |

Other skills in this pack: **forkbase-agent** (doing data work *as* an agent: start a run, change, propose, stop when
held) and **forkbase-setup** (setting up Forkbase on Cloud or self-hosted and wiring an app to it, one question at a
time).

## The ten things to get right

1. **Two keys.** `anon` goes in browsers and phones; `service_role` stays on servers and bypasses RLS. Never put the
   service key in client code, a `NEXT_PUBLIC_*` variable, a repo, or the chat.
2. **Every table people reach needs `grant` + RLS + a policy.** A new table is closed to `anon` and `authenticated`
   until granted. `auth.uid()` returns **text** (the user's id): compare it to a `text` column.
3. **supabase-js works as is.** `createClient(FORKBASE_URL, ANON_KEY, { auth: { flowType: "pkce" } })`. Use it for
   tables, auth, storage and realtime. Not supported yet: `rpc`, presence, edge functions (use jobs).
4. **The Forkbase SDK (`@chronosdb/forkbase`, Python `forkbase`) is for agents and jobs.** `fb.agents.withRun(intent, fn)` and `fb.jobs.*`. Auth for it is an
   agent token (`fba_`), a run token (`fbr_`) or the service key.
5. **Agent writes go through runs.** Start a run, write in its world (`run.sql` or its `database_url`), read
   `changes`, `propose`. Never give an agent the service key or the main database URL.
6. **Propose has three outcomes, all normal.** `merged` (200), `held` (202, with `reasons`: a person decides; don't
   retry, split the change, or loosen the policy), `conflict` (409: start a new run on fresh data). Code must handle
   all three.
7. **Policies.** On self-hosted, policies live in `policies/<name>.toml` beside `forkbase.toml` and apply on start. On
   Forkbase Cloud, manage policies in the project dashboard (**Agents → Policies**) or via `/platform/v1`. Agents
   without a policy get `forkbase_default` (`max_deletes = 0`).
8. **Only people approve.** No agent, run, job or MCP token can approve, reject or undo. Don't build a path around
   that.
9. **Jobs run your files as given.** No `npm install` / `pip install` on the server: use the standard library and
   `fetch`, or bundle to one file with esbuild. `.ts` needs Node 22.6+. Not a sandbox: only trusted code.
10. **Mode differences.** In chronos mode (including Forkbase Cloud), merged agent rows don't fire table triggers or
    realtime: use a `run.merged` event trigger or webhook. In postgres mode, agents see only `public` tables with a
    primary key.

## Fast facts

- **Forkbase Cloud:** Console & unified project dashboards at `https://app.forkbase.tech`. Project API/REST/Auth/Storage/MCP
  at `https://<project-ref>.forkbase.tech`. Control-plane MCP at `https://app.forkbase.tech/mcp` (OAuth 2.1). Keys in
  `https://app.forkbase.tech/settings`. Free projects sleep after 6h idle and wake automatically on request.
- **Self-hosted:** `http://127.0.0.1:8000` by default. Health: `GET /health`. Keys: `forkbase keys` (JSON `anon`,
  `service_role`). Dashboard: `/dashboard/` (sign in with the service key).
- Database URL for apps (self-hosted): your Postgres URL (`postgres` mode) or
  `postgres://app:<engine_token>@127.0.0.1:54329/main?sslmode=require` (`chronos` mode; password is `engine_token` in
  `secrets.json`).
- Headers: `apikey: <key>` on `/rest`, `/auth`, `/storage`; `Authorization: Bearer <token or service key>` on
  `/agents`, `/jobs`, `/platform`, `/mcp`.
- Token prefixes: `fba_` agent, `fbr_` run, `fbj_` job, `fbm_`/`fbmr_` MCP, `whsec_` webhook secret.
- Run statuses: `open`, `merging`, `merged`, `held`, `rejected`, `discarded`, `expired`, `undone`.
- Job statuses: `queued`, `running`, `succeeded`, `failed`, `canceled`.
- Webhook signature: `forkbase-signature: t=<unix>,v1=<hex HMAC-SHA256 of "<t>.<body>">` with the `whsec_` secret.
- Names (agents, policies): letters, digits, `_`. Function names also allow `-`.
- The SDKs: `@chronosdb/forkbase` on npm (`npm i @chronosdb/forkbase`). Python: `pip install forkbase`. Inside jobs
  both are already there, no install.
