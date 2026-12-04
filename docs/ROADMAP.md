# Roadmap

Forkbase is built in milestones, each one PR with its tests green on both database modes. It was called
Chronobase until 2026-12-02; the rename changed every name (crates, binary, `FORKBASE_*` variables, `forkbase.toml`,
the `forkbase` schema, token prefixes `fb*_`, SDK packages) with no aliases, since nothing had shipped.

| # | Milestone | Status |
|---|---|---|
| M0 | Workspace, config, CLI (`init`, `start`, `migrate`, `status`), both database modes, the bundled engine (supervised, pinned TLS), Forkbase's schemas, `/health`, `/metrics`, Docker Compose for both modes | done |
| M1 | Auth for people: sign-up and sign-in, magic link and code, Google and GitHub, JWT + JWKS, refresh rotation, user admin; anon and service keys | done |
| M2 | Auto REST API over the schema with row-level security; realtime over WebSocket | done |
| M3 | Storage: buckets, objects (local disk or S3), signed URLs, policies | done |
| M4 | Agents: agent identities, per-run tokens, a world per run, propose/merge/undo, policies as code, approvals (web, Slack, email), webhooks, held side effects | done |
| M5 | Dashboard: Next.js (`output: 'export'`) built into the binary at `/dashboard`: tables and SQL, auth users, storage, agents and runs, approvals, worlds and undo, logs | done |
| M6 | Agent runtime and jobs: deploy TypeScript and Python agents, limits, a step journal and retries, cron, delayed jobs, triggers (adds the dashboard's jobs pages) | done |
| M7 | MCP with OAuth 2.1, the agent skill, TypeScript and Python SDKs | done |
| M8 | Observability (run ledger, OpenTelemetry), docs, signed releases (`--profile dist`) and image, example app | done |
| M9 | Dry runs, evals and replay: a run's `mode`; trials that can't merge, send or trigger; snapshots of every run; `forkbase try`, `eval`, `replay`; the Try tab; a trial worker pool ([evals](evals.md)) | done |
| M10 | Connections and actions: sealed connections (Slack, SMTP, HTTP, model providers, MCP) bound to functions; `slack.post`, `email.send` and `http.request` effects sent by Forkbase after the merge, with retries; `[forkbase.actions]` allowlists in policies; the Connections and Actions pages ([gateway](gateway.md)) | done |
| M11 | Model gateway: `/llm/v1` passes Anthropic Messages and OpenAI Chat Completions to a connection with the run's token; policy `models`, `max_cost_usd`, `max_tokens`, `agent_daily_cost_usd`, `over_budget`, `require_run`; tokens and cost on runs, the overview and `/metrics`; a price table; evals' `max_cost_usd` ([gateway](gateway.md#models)) | done |
| M12 | Declared agents: an agent as a file (`agent.md`: model, SQL tables, actions, functions and agents as tools, triggers, limits, output schema, prompt) run by a built-in loop through the model gateway in its world, under a role granted only its tables; each model and tool call a journaled step; `forkbase deploy x.md`; the Declared agents page ([agents](agents.md#declared-agents)) | done |
| E4 | Slack app: held runs posted to a channel over Socket Mode (no public URL) with Approve and Reject, deciding as the linked team member (one-time link codes, operators and admins only, no guests or other workspaces); messages updated once decided anywhere; the Slack settings page ([gateway](gateway.md#slack-approvals)) | done |
| E5 | Tool gateway: upstream MCP servers as `mcp` connections, synced every 6 hours; each tool pinned by an admin's approval (a definition changed upstream turns it off until approved again); tools assigned per agent and narrowed by policy `tools`; read tools called at once, write tools take `forkbase_run` and are called by the actions' executor after the merge; `search_tools`/`call_tool` past 20; declared agents' `mcp` tools; the Tools page ([gateway](gateway.md#tools)) | done |
| P2 UI | Eval dashboard and compare: suites kept on the server (`forkbase eval --push`), run there against a version with per-case results, budgets and stop; two runs compared case by case (now failing, now passing, different outcome, cost and time); the Evals pages ([evals](evals.md#on-the-server)) | done |
| P5 | Chat: a declared agent's `chat:` setting; `/chat/v1` threads for signed-in people (or the service key with `user_id`); each message a turn of the agent, run as the person (`act_as` from their claims, no token kept) and held to their rows (a run's `tenant`); turns streamed over SSE step by step; held replies follow their review, broadcast on `thread:<id>`; SDKs' `chat`; the Chat page ([chat](chat.md)) | done |

## Design notes

- **One binary.** Services are crates in this workspace (`crates/`), mounted on one axum server under their own
  prefixes (`/auth/v1`, `/rest/v1`, `/storage/v1`, `/realtime/v1`, `/agents/v1`, `/jobs/v1`, `/gateway/v1`, `/llm/v1`, `/mcp`).
- **The engine is a separate program.** Forkbase runs the signed `chronos` release and talks to it over HTTP and
  the Postgres protocol, as chronos-gateway does; it never links the engine.
- **Forkbase's own tables** live in the database in their own schemas (`forkbase`, later `auth`, `storage`,
  `agents`, `jobs`), made by numbered migrations that run on Postgres 16 and on the engine alike: plain DDL, no
  extensions, ids made by Forkbase.
- **Agents drive the engine directly, not chronos-gateway.** M4 calls the engine's HTTP operations (`create_agent`,
  `fork`, `merge`, `undo_merge`, merge policies, the outbox) itself, one engine agent per run as the Gateway does.
  Depending on the Gateway crate would pull in its process-wide state, its own store and licence; the parts
  Forkbase needs are a few hundred lines over the engine (decided 2026-12-01).
- **Postgres mode attaches lazily.** The engine copies the app's keyed `public` tables at the first run, not at start,
  and attaches again into a new folder when the table set changes and no run is open (the engine can't add tables
  to an attached folder).
- **Jobs are processes, not a sandbox.** M6 runs each attempt as a child process (its own process group, a clean
  environment, CPU and memory limits, killed on timeout or cancel), as a self-hosted server runs code its owner
  deployed. A V8 isolate or a microVM would cost a runtime per language and still not run the npm and pip code
  agents need; isolation of untrusted code is left to the operator (decided 2026-12-01).
- **The step journal is HTTP.** A function's `step` and `sleep` call `/jobs/v1/self` with the job's token instead of
  holding a database connection, so the same SDK works from any runtime and a job never sees Forkbase's database
  password. Event triggers read `agents.events`, the table webhooks already deliver from.
- **MCP lives in the app crate.** Its tools span agents, jobs and the schema, so `mcp.rs` and `oauth.rs` sit in
  `forkbase` beside the router rather than in a crate of their own.
- **An MCP client is always one agent.** The operator picks the agent on the consent page; every tool runs as it,
  under its merge policy. No tool approves, rejects or undoes: those stay a person's, in the dashboard (decided
  2026-12-01). The service key is refused as an MCP bearer; an agent's `fba_` token works for clients without OAuth.
- **OAuth is self-contained and stateless at the edge.** Open dynamic registration (public clients, PKCE S256
  only); the pending authorization is sealed into the consent link instead of stored; codes, access and refresh
  tokens are stored hashed in `mcp.*`. A reused code or a refresh token replayed after 10 s ends the grant.
- **One SDK module serves both sides.** `sdk/typescript/index.mjs` and `sdk/python/forkbase/__init__.py` are the
  client and the job helpers (`step`, `sleep`, `sql`, `context`); the job runtime ships the same files, so a function
  can `import { createClient, step } from "forkbase"` with no install.
