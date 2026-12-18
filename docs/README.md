# Forkbase documentation

Forkbase is the backend for products that run themselves: AI agents act on real data, safely. It gives you what Supabase gives you (Postgres
tables over REST, sign-in, storage, realtime, functions) and adds the part agents need: **every agent run works on
its own fork of your data, a merge policy decides what reaches the real data, a person reviews the rest, and any
merged change can be undone.**

One binary. It runs over a Postgres you already have, or on the bundled Chronos engine. Free to self-host under
[FSL-1.1-ALv2](../LICENSE).

## Start here

| Page | What it covers |
|---|---|
| [Forkbase Cloud](cloud.md) | Nothing to install: sign up, make a project, review your first agent change |
| [Getting started](getting-started.md) | Install, start a server, make a table, run your first agent |
| [Concepts](concepts.md) | Runs, worlds, merge policies, held runs, undo, keys and tokens, the two database modes |
| [Set up with an AI agent](agent-setup.md) | One prompt for Claude Code, Codex or Cursor that installs Forkbase or connects your app |

## Build with it

| Page | What it covers |
|---|---|
| [Auth](auth.md) | Sign-up, passwords, emailed links and codes, phone sign-in, social providers, SSO (SAML and OIDC), anonymous users, MFA, captcha, auth hooks, sessions, admin |
| [Database and REST](rest.md) | `/rest/v1`: PostgREST-style reads and writes under row-level security |
| [GraphQL](graphql.md) | `/graphql/v1`: Supabase's GraphQL (pg_graphql's schema) over the same tables, as the caller |
| [Migrations and types](migrations.md) | SQL files applied in order by `forkbase migration push`; TypeScript types for supabase-js |
| [Realtime](realtime.md) | Table changes, broadcast, presence and private channels over WebSocket |
| [Storage](storage.md) | Buckets and files, on disk or S3, signed URLs, policies, resumable uploads, byte ranges, image transformations, an S3-compatible endpoint |
| [Vault](vault.md) | Secrets kept encrypted in the database, read in SQL by the roles you allow (Supabase Vault's SQL) |
| [Advisors](advisors.md) | Security and performance checks of your schema, each with SQL that fixes it |
| [Vectors](vectors.md) | Collections of embedded items, searched by nearness: agents' memory and retrieval |
| [Memory](memory.md) | Facts agents remember about people and work: scoped, searched by words and meaning, versioned, forgettable |
| [Agents](agents.md) | Runs, policies as code, approvals, webhooks, undo |
| [Guardrails](guardrails.md) | What agents send models and get back (personal data, keys, injection), tool argument limits, checks before merge, call and run limits |
| [Chat](chat.md) | Your app's people chat with a declared agent: threads, streamed turns, each run as the person and held to their rows |
| [Jobs](jobs.md) | TypeScript and Python functions: retries, steps, sleeps, schedules, triggers |
| [Dry runs, evals and replay](evals.md) | Try an agent function without merging, test it with eval suites, replay a past run |
| [Gateway: connections and actions](gateway.md) | Sealed credentials for Slack, email, HTTP APIs and model providers; Slack posts, emails and HTTP calls sent after the merge |
| [People's accounts](accounts.md) | People link their Google, Microsoft, GitHub or Slack account; agents read and act as them under a policy. Each provider's app setup, Google's verification |
| [MCP](mcp.md) | Connect Claude, Cursor or any MCP client, with OAuth 2.1 |
| [Observability](observability.md) | Each agent run's ledger, OpenTelemetry traces and metrics, log drains |
| [SDKs](sdks.md) | `forkbase` for TypeScript, Python, Dart and Flutter, Swift and .NET, beside Supabase's own clients |
| [Frameworks](frameworks.md) | LangGraph, OpenAI Agents SDK, Claude Agent SDK, Vercel AI SDK and Mastra: an agent's work in a Forkbase run |
| [Dashboard](dashboard.md) | The built-in studio at `/dashboard` |

## Run it

| Page | What it covers |
|---|---|
| [Configuration](configuration.md) | Every `forkbase.toml` setting and `FORKBASE_*` variable, with defaults |
| [CLI](cli.md) | `init`, `start`, `migrate`, `keys`, `status`, `deploy`, `invoke`, `branch` |
| [Requirements](requirements.md) | Platforms, minimum and recommended memory, processor and disk, ports, software |
| [Install](install.md) | The install script and every option, server installs, installing by hand, upgrade, uninstall |
| [Docker](docker.md) | The image, `docker run`, Compose for both modes, configuration, backups, upgrades |
| [Self-hosting](self-hosting.md) | A TLS proxy, systemd, production checklist, several servers, backups, monitoring |
| [Branches](branches.md) | Dev and preview branches: a copy of the project with its own keys, merged back by migrations |
| [HTTP reference](http-reference.md) | Every route, who may call it, and the error shapes |
| [Troubleshooting](troubleshooting.md) | Common errors and what to do |
| [Skills](skills.md) | The whole manual as skills for coding agents, and how to install them |

## For AI agents and LLMs

- [`/llms.txt`](../llms.txt): a short map of these docs, in the [llms.txt](https://llmstxt.org) format.
- [`llms-full.txt`](llms-full.txt): every page above in one file, for a model's context.
- [Skills for coding agents](skills.md): the whole of these docs as installable skills, so any coding agent knows
  Forkbase: `curl -fsSL <your forkbase>/skills/install.sh | sh`.
