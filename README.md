# Forkbase

The self-hostable backend for agents and agentic apps.

Forkbase gives an app, and the AI agents that work inside it, one backend: a database, sign-in for people and
agents, an auto REST API, storage, realtime, an agent runtime with schedules and jobs, and the part no other backend
has: **every agent run works on its own fork of the data, policy decides what merges, people review the rest, and any
agent's change can be undone row by row.** It runs on a Postgres you already have, or on the Chronos engine.

> Status: **M8**. Everything below works: both database modes, auth, REST, realtime, storage, agents, the dashboard,
> jobs, MCP with OAuth, the SDKs, and each run's ledger with OpenTelemetry export (see [docs/ROADMAP.md](docs/ROADMAP.md)).

**Docs:** [docs/](docs/README.md), starting with [Getting started](docs/getting-started.md). For language models:
[llms.txt](llms.txt) and [docs/llms-full.txt](docs/llms-full.txt) (also served by every server at `/llms.txt` and
`/llms-full.txt`).

**Set up with a coding agent:** paste this into Claude Code, Codex or Cursor. It asks one question at a time.

```text
Read https://chronos.2090.tech/forkbase/setup.md and set up Forkbase for me.
```

## Run it

```bash
# install forkbase and the Chronos engine into ~/.local/bin (macOS, Linux; checksums checked)
curl -fsSL https://forkbase.tech/install.sh | FORKBASE_ENGINE=1 sh
```

Servers, signatures and pinning a version: [Self-hosting](docs/self-hosting.md#install-the-binary).

```bash
# over your Postgres 16+
forkbase init --db postgres --database-url postgres://user:pass@127.0.0.1:5432/app
forkbase start

# or with the Chronos engine as the database (needs `chronos` on PATH or FORKBASE_CHRONOS_BIN)
forkbase init --db chronos
forkbase start

forkbase keys             # the API keys: anon (browsers), service_role (your servers only)
forkbase status           # GET /health
```

Docker (built from a checkout of the release; no published image yet):

```bash
docker build -f deploy/Dockerfile -t forkbase .
POSTGRES_PASSWORD=$(openssl rand -hex 16) docker compose -f deploy/docker-compose.postgres.yml up -d
docker compose -f deploy/docker-compose.chronos.yml up -d
```

## Database modes

| | `postgres` | `chronos` |
|---|---|---|
| Holds the data | your Postgres (16 or later) | the bundled Chronos engine |
| Agent worlds (fork, merge, undo) | through the bundled engine, attached to your Postgres | native |
| Apps connect with | your Postgres URL | `postgres://…@127.0.0.1:54329/main` |

In chronos mode Forkbase turns the engine's `protect_main` off, so apps write `main` as they would a Postgres;
agents still work in worlds and merge.

## Configuration

`forkbase.toml` (made by `forkbase init`), with any setting overridden by a variable:

| Variable | Setting |
|---|---|
| `FORKBASE_CONFIG` | the file (default `forkbase.toml`) |
| `FORKBASE_DATA` | the data folder: secrets, the engine's database, logs (default `.forkbase`) |
| `FORKBASE_LISTEN` | `server.listen` (default `127.0.0.1:8000`) |
| `FORKBASE_DB` | `database.mode`: `postgres` or `chronos` |
| `FORKBASE_DATABASE_URL`, `FORKBASE_DATABASE_URL_FILE` | `database.url` (postgres mode) |
| `FORKBASE_POOL_SIZE` | `database.pool_size` (default 16) |
| `FORKBASE_CHRONOS_BIN` | `chronos.bin` |
| `FORKBASE_CHRONOS_PG_LISTEN` | `chronos.pg_listen` (default `127.0.0.1:54329`) |
| `FORKBASE_LOG` | log filter (default `info`) |
| `FORKBASE_EXTERNAL_URL` | `auth.external_url`: where this server is reached (tokens name it; links point at it) |
| `FORKBASE_SITE_URL` | `auth.site_url`: your app, where people return after links and social sign-in |
| `FORKBASE_REDIRECT_URLS`, `FORKBASE_ORIGINS` | `auth.redirect_urls`, `auth.origins` (comma-separated) |
| `FORKBASE_SIGNUPS`, `FORKBASE_PASSWORDS`, `FORKBASE_MAGIC_LINKS`, `FORKBASE_REQUIRE_VERIFIED` | `auth.*` switches |
| `FORKBASE_ACCESS_TTL_S` | `auth.access_ttl_s` (default 3600) |
| `FORKBASE_SESSION_TTL_S` | `auth.session_ttl_s` (default 0: sessions last until sign-out) |
| `FORKBASE_INACTIVITY_TTL_S` | `auth.inactivity_ttl_s` (default 0: no inactivity timeout) |
| `FORKBASE_MAIL` | `auth.email.mode`: `log` (default), `smtp`, `file`, `off` |
| `FORKBASE_MAIL_FROM`, `FORKBASE_SMTP_HOST`, `FORKBASE_SMTP_PORT`, `FORKBASE_SMTP_USER`, `FORKBASE_SMTP_PASSWORD`, `FORKBASE_SMTP_TLS` | `auth.email.*` |
| `FORKBASE_GOOGLE_CLIENT_ID`, `FORKBASE_GOOGLE_CLIENT_SECRET`, `FORKBASE_GITHUB_CLIENT_ID`, `FORKBASE_GITHUB_CLIENT_SECRET` | `auth.google`, `auth.github` |
| `FORKBASE_REST_SCHEMAS` | `rest.schemas`: the schemas the REST API serves (default `public`) |
| `FORKBASE_MAX_ROWS` | `rest.max_rows`: the most rows one read returns (default 1000) |
| `FORKBASE_REALTIME_TABLES` | `realtime.tables`: tables that send their changes (`schema.table`, comma-separated) |
| `FORKBASE_STORAGE_BACKEND` | `storage.backend`: `local` (default) or `s3` |
| `FORKBASE_STORAGE_PATH` | `storage.path`: the local backend's folder (default `<data>/storage`) |
| `FORKBASE_FILE_SIZE_LIMIT` | `storage.file_size_limit`: the largest file in bytes (default 50 MiB; a bucket may set less) |
| `FORKBASE_S3_BUCKET`, `FORKBASE_S3_REGION`, `FORKBASE_S3_ENDPOINT`, `FORKBASE_S3_ACCESS_KEY_ID`, `FORKBASE_S3_SECRET_ACCESS_KEY` | `storage.s3_*` (unset keys and region come from `AWS_*`; an endpoint is for S3-compatible services) |

## HTTP

| Route | |
|---|---|
| `GET /` | name, version, mode |
| `/dashboard/` | the dashboard (below) |
| `/platform/v1/...` | what the dashboard calls: the project, tables, SQL, the request log, stats (service key only) |
| `GET /health` | 200 when the database (and in chronos mode the engine) answers, 503 otherwise |
| `GET /metrics` | Prometheus text |
| `/auth/v1/...` | sign-in for your app's people (below) |
| `/rest/v1/...` | your tables, as the caller, under row-level security (below) |
| `/realtime/v1/...` | changes and broadcasts over WebSocket (below) |
| `/storage/v1/...` | files in buckets (below) |
| `/agents/v1/...` | agents' runs: worlds, policies, approvals, undo (below) |
| `/jobs/v1/...` | functions, jobs, schedules, triggers (below) |
| `/gateway/v1/...` | connections (sealed credentials) and the actions Forkbase sends after a merge (below) |
| `/llm/v1/...` | model calls (Anthropic Messages, OpenAI Chat Completions) with a run's token, metered on the run (below) |
| `POST /mcp` | the MCP server for AI clients (below) |
| `/oauth/...`, `/.well-known/oauth-*` | OAuth 2.1 for MCP clients (below) |
| `GET /skills/install.sh` | installs the skill pack (every doc, recipes, agent and setup skills) into `.claude/skills` |
| `GET /skills/index.json`, `/skills/{skill}/{path}` | the pack's list and its files |
| `GET /skill/SKILL.md`, `/skill/setup.md` | the agent skill and the setup skill |
| `GET /llms.txt`, `/llms-full.txt` | the docs for language models |

## Auth

Every call sends an API key in the `apikey` header: `anon` from browsers and phones, `service_role` from your
servers only. A signed-in person also sends `Authorization: Bearer <access token>`. Access tokens are JWTs signed
EdDSA, checkable offline against `/auth/v1/.well-known/jwks.json`; refresh tokens rotate on every use, and a
spent one presented again ends its session.

| Route | |
|---|---|
| `POST /auth/v1/signup` | `{email, password, name?, data?, redirect_to?}`: a user, signed in, and a verification email |
| `POST /auth/v1/token?grant_type=password` | `{email, password}` |
| `POST /auth/v1/token?grant_type=refresh_token` | `{refresh_token}` |
| `POST /auth/v1/otp` | `{email, code_challenge, redirect_to?}`: emails a sign-in link and a six-digit code |
| `POST /auth/v1/token?grant_type=email_code` | `{email, code}` |
| `POST /auth/v1/token?grant_type=pkce` | `{auth_code, code_verifier}`: the `?code=` a link or social sign-in hands your page |
| `GET /auth/v1/authorize?provider=google\|github&code_challenge=&redirect_to=` | social sign-in |
| `POST /auth/v1/recover`, `POST /auth/v1/reset` | forgotten password: emails `?type=recovery&token=`, then `{token, password}` |
| `POST /auth/v1/resend` | another verification email |
| `GET /auth/v1/user`, `PUT /auth/v1/user` | who is signed in; change own password, name, `data` |
| `POST /auth/v1/logout?scope=local\|global\|others` | sign out |
| `/auth/v1/admin/users[/{id}]`, `/admin/invite`, `/admin/events`, `/admin/keys[/rotate]` | `service_role` only |
| `GET`, `PATCH /auth/v1/admin/settings`, `POST /admin/settings/test-email` | the dashboard's auth settings (below), `service_role` only |

**Settings from the dashboard.** Sign-ups, passwords, emailed links, verification, session length, the site and
redirect URLs, allowed origins, Google and GitHub, email delivery (SMTP) and the sign-in emails' words can be changed
in the dashboard (Authentication, Configuration) or with `PATCH /auth/v1/admin/settings {"signups": false}`. They
win over `forkbase.toml` and `FORKBASE_*`, take effect at once, and are kept in `auth.settings` (secrets sealed with
the instance's key); other instances on the database take them up within 10 s. `null` gives a setting back to the
file. Every value is checked, and the mailer built, before anything is saved. `auth.external_url` stays in the file:
tokens name it as their issuer.

Emailed links and social sign-ins return to your page (`auth.site_url`, or an allowed `redirect_to`) with a
one-time `?code=` that only the PKCE `code_verifier` your page kept can redeem: tokens never travel in a URL.
Failed sign-ins are throttled (10 per 15 minutes per address, and per IP when a proxy sets `X-Forwarded-For`);
emails are capped at 5 of a kind per address per hour.

## REST

`/rest/v1/<table>` serves the tables and views of `rest.schemas`, as PostgREST does, so `supabase-js`
(`createClient(url, anonKey)`, then `.from('notes').select()`) and plain HTTP both work:

| | |
|---|---|
| `GET /rest/v1/notes?select=id,body,tags(name)&n=gt.1&order=n.desc&limit=20` | read; `Prefer: count=exact` adds the total to `Content-Range` |
| `POST /rest/v1/notes` | insert one object or an array; `Prefer: resolution=merge-duplicates` upserts (`on_conflict=cols`, default the primary key) |
| `PATCH /rest/v1/notes?id=eq.5` | update the rows the filters match (a filter is required) |
| `DELETE /rest/v1/notes?id=eq.5` | delete them (a filter is required) |
| `GET /rest/v1/` | the served tables, columns and keys |

Filters: `eq neq gt gte lt lte like ilike is in cs cd`, `not.` before any, `or=(a.eq.1,and(b.gt.2,c.is.null))`.
`Prefer: return=representation` returns the written rows; `Accept: application/vnd.pgrst.object+json` asks for
exactly one row. One level of embedding follows single-column foreign keys either way (`tags(name)`,
`note:notes(body)`, `rel!column(...)` when two keys join the same tables).

Each request runs as a database role: `anon` (the anon key alone), `authenticated` (a signed-in person) or
`service_role` (the service key, which bypasses row-level security). Forkbase makes these roles at start. A new
table is closed to `anon` and `authenticated` until you grant it, and row-level security decides which rows:

```sql
create table notes (id text primary key, owner text not null, body text);
grant select, insert, update, delete on notes to authenticated;
alter table notes enable row level security;
create policy own on notes for all to authenticated using (owner = auth.uid()) with check (owner = auth.uid());
```

`auth.uid()`, `auth.role()` and `auth.jwt()` read the caller's token claims (`request.jwt.claims`).

## Realtime

`/realtime/v1/websocket?apikey=<key>&vsn=1.0.0` speaks the protocol `supabase-js` uses
(`supabase.channel('notes').on('postgres_changes', {event: '*', schema: 'public', table: 'notes'}, cb)`):

- **Changes** of the tables that send them: `realtime.tables`, or while running
  `POST /realtime/v1/tables {"table": "public.notes"}` (and `GET`, `DELETE /realtime/v1/tables/public.notes`)
  with the service key. Filters: `col=eq.value` (`eq neq lt lte gt gte in`).
- **Who sees what:** the service key gets every change as written. Anyone else gets an insert or update only if
  they may select that row (by primary key, under their own role and policies), and then the row as they read it at
  that moment, with only the columns they may select; a delete comes as the row's primary key alone. A table without
  a primary key sends changes to the service key only. A channel whose token expires stops getting changes: send a
  new token (`access_token`) and join again.
- **Broadcast:** messages between the sockets joined to one topic (`self` and `ack` as in supabase-js).
- Changes travel by `LISTEN`/`NOTIFY`, so every Forkbase on the database sends them. A row over about 8 KB is
  sent without its values. Changes made while Forkbase is reconnecting to the database are not sent: read the
  table again when a channel reconnects. Presence and private channels are not supported yet.

## Storage

`/storage/v1` serves files in buckets the way Supabase Storage does (`supabase.storage.from('avatars').upload(...)`).
Each file is a row in `storage.objects`; its bytes are in the backend: a local folder (`storage.path`) or S3 and
anything that speaks it (`storage.backend = "s3"`).

- **Who may do what** is decided by row-level security on `storage.objects` (and `storage.buckets`): every request
  reads and writes those rows as the caller. With no policy, only the service key reaches them. Policies can use
  `auth.uid()`, the row's `owner` (who uploaded it), and `storage.foldername(name)`, `storage.filename(name)`,
  `storage.extension(name)`:
  ```sql
  create policy own_folder on storage.objects for all to authenticated
    using (bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid())
    with check (bucket_id = 'docs' and (storage.foldername(name))[1] = auth.uid());
  ```
- **Buckets:** `GET`/`POST /bucket`, `GET`/`PUT`/`DELETE /bucket/{id}`, `POST /bucket/{id}/empty`. A bucket may be
  `public` (its files read by anyone at `/object/public/{bucket}/{path}`, no key), and set `file_size_limit`
  (bytes, or `"5MB"`) and `allowed_mime_types` (`["image/*"]`).
- **Files:** `POST /object/{bucket}/{path}` uploads (a raw body with its `content-type`, or a form as supabase-js
  sends a Blob); `x-upsert: true` replaces a file there, `PUT` only replaces. `GET` downloads (`?download` to save
  it), with `etag` and `If-None-Match`. `GET /object/info/{bucket}/{path}`, `POST /object/list/{bucket}`
  (`prefix`, `search`, `limit`, `offset`, `sortBy`: folders come back with `id: null`), `POST /object/move`,
  `POST /object/copy`, `DELETE /object/{bucket}` (`{"prefixes": [...]}`) and `DELETE /object/{bucket}/{path}`.
- **Signed URLs:** `POST /object/sign/{bucket}/{path}` (`{"expiresIn": 60}`, or `POST /object/sign/{bucket}` with
  `paths`) by someone who may read the file gives a URL anyone can read it at until then. `POST
  /object/upload/sign/{bucket}/{path}` by someone who may upload there gives a URL anyone can `PUT` that one file
  to for two hours; the file is the URL maker's.
- Every upload is a new version of the bytes, so a reader never gets half of one, and replaced or deleted bytes
  are removed once no row points at them. Not yet: image transforms, resumable (TUS) uploads, byte ranges.

## Agents

`/agents/v1` lets agents change real data safely. Each **run** works in a world of its own (a copy-on-write branch
kept by the Chronos engine), and its changes reach the data only by a merge its **merge policy** allows or a person
approves. Any merged run can be undone.

```bash
# the service key makes an agent; its fba_ token starts runs
curl -X POST $URL/agents/v1/agents -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" -d '{"name": "fixer", "policy": "careful"}'
# a run: its world, a fbr_ token, and a database_url any Postgres driver connects to
curl -X POST $URL/agents/v1/runs -H "authorization: Bearer $CBA" -d '{"intent": "close stale tickets"}'
psql "$DATABASE_URL" -c "update tickets set status = 'closed' where updated_at < now() - interval '90 days'"
curl $URL/agents/v1/runs/$RUN/changes -H "authorization: Bearer $CBR"      # row by row
curl -X POST $URL/agents/v1/runs/$RUN/propose -H "authorization: Bearer $CBR"
#   200 {"status": "merged"} | 202 {"status": "held", "reasons": "..."} | 409 conflict
```

- **Who:** the service key manages everything; an agent's `fba_` token starts and sees its own runs; a run's `fbr_`
  token acts on that run only (`sql`, `changes`, `propose`, `discard`). Only the service key, or an approval link,
  approves, rejects and undoes.
- **Runs:** `POST /runs` (`intent`, `ttl_seconds`, `meta`, `act_as: {"user_token": ...}` so row-level security
  judges the merged writes as that person's, in both modes; reads inside the run's world are not filtered), `GET /runs`, `GET /runs/:id`, `POST /runs/:id/sql`, `GET /runs/:id/changes`,
  `POST /runs/:id/propose|approve|reject|undo|discard`. A run's engine agent and token expire with it
  (`agents.run_ttl_s`); a held run waits `agents.hold_ttl_s`.
- **Policies as code:** `policies/<name>.toml` beside `forkbase.toml`, each key one of the engine's
  [merge-policy rules](https://github.com/2090-labs/Chronos-DB) (`max_rows`, `max_deletes`, `review_tables`,
  `review_columns`, `rows_per_hour`, `max_age`, `check_reads`, ...). Applied at every start; a file is the whole
  policy. Runs of agents with no policy keep to `agents.default_policy`, `max_deletes = 0` unless a file says more.
- **Approvals:** a held run is announced as a `run.held` event, to Slack (`agents.slack_webhook_url`) and by email
  (`agents.approver_emails`), each with a signed link to a page that shows the rows and approves or rejects them.
  An approval merges no more than what was held.
- **Webhooks:** `POST /webhooks` (`url`, `events`: `*`, `run.held`, `run.*`, `effect.*`) returns a `whsec_` secret;
  every delivery is signed `forkbase-signature: t=<unix>,v1=<hex HMAC-SHA256 of "<t>.<body>">` and retried with
  backoff. `GET /events` lists them. Side effects a merge queues (`NOTIFY ON MERGE` in the engine's outbox) arrive as
  `effect.<channel>` events once the merge lands, never before.
- **Actions:** `slack.post`, `email.send` and `http.request` effects are sent by Forkbase itself after the merge,
  with a sealed [connection](docs/gateway.md) (`/gateway/v1/connections`), retries, and the result on the run. A
  policy's `[forkbase.actions]` lists where they may go; anything else holds the run for a person.
- **Models:** agents call Anthropic, OpenAI or an OpenAI-compatible server through `/llm/v1` with their run's token;
  the provider's key stays in a connection, the policy's `models`, `max_cost_usd` and `max_tokens` apply, and each
  call's tokens and cost land on the run ([gateway](docs/gateway.md#models)).
- **Declared agents:** an agent as a file (`agent.md`: model, the tables it may read and change, actions, triggers,
  limits, output schema, prompt), deployed with `forkbase deploy agent.md`; Forkbase runs its loop in a world, under a
  role granted only those tables, each model and tool call a journaled step ([agents](docs/agents.md#declared-agents)).
- **Postgres mode:** the engine attaches to your `public` tables that have a primary key (at the first run), writes
  merges back to Postgres in one checked transaction, and refreshes from it every `agents.refresh_every_s`. A table
  made later is taken by attaching again once no run is open; merges from before that can no longer be undone.
- **Chronos mode:** agents read Forkbase's own tables (`auth`, `storage`, `agents`, ...) masked, every policy holds
  a change to them for review, and Forkbase never approves one. Merges can be undone for `agents.undo_window`.

## Jobs

`/jobs/v1` runs code: deploy a TypeScript or Python **function**, then start **jobs** of it by a call, a delay, a
schedule, a table's changes or an event. Each attempt is a process of its own on the server (Node 22.6+ for
TypeScript, Python 3), with a time limit, a memory limit, a clean environment and the function's own variables.

```bash
# deploy: a folder or one file; the entry's extension picks the runtime
forkbase deploy ./welcome --name welcome --entry index.ts --env RESEND_KEY=... --max-attempts 5
forkbase deploy ./nightly.py --cron "0 3 * * *"
forkbase invoke welcome --payload '{"email": "ada@example.com"}' --wait 30
```

```ts
// index.ts: the default export (or `handler`) gets the payload and a context
import { step, sleep } from "@chronosdb/forkbase";
export default async function (payload: { email: string }) {
  await step("welcome", () => send(payload.email, "welcome"));  // done once, even when a later step fails and the job retries
  await sleep("a-day", 86_400);                                  // the job leaves its worker and comes back tomorrow
  await step("tips", () => send(payload.email, "tips"));
  return { sent: 2 };
}
```

- **Functions:** `POST /functions` (`name`, `files` or `source`, `entry`, `env`, `timeout_s`, `memory_mb`,
  `max_attempts`, `concurrency`, `agent`), `GET /functions`, `GET|PATCH|DELETE /functions/:name`. Every deploy is a new
  version; jobs keep the version they started on. Variables are sealed at rest; `null` removes one.
- **Jobs:** `POST /functions/:name/invoke` (`payload`, `delay_s` or `run_at`, `idempotency_key`; `?wait=` up to 60 s),
  `GET /jobs?function=&status=&before=`, `GET /jobs/:id` (each attempt with its output, the steps),
  `POST /jobs/:id/cancel|retry`. A failed attempt is retried after 10 s, 20 s, 40 s ... (up to an hour) until
  `max_attempts`. A job whose server stopped goes back in line when its lease runs out.
- **Steps:** `step(name, fn)` keeps what `fn` returned, so a retry skips it; `sleep(name, seconds)` frees the worker
  and resumes the job later without using an attempt. Both go through `/jobs/v1/self` with the job's own `fbj_` token.
- **Schedules:** `POST /schedules` (`function`, `cron` in UTC: five fields, `@daily`, `@every 30m`, `payload`),
  `PATCH` to pause, `POST /schedules/:id/run`. Each time is started once, however many servers share the database.
- **Triggers:** `POST /triggers` with `table` and `ops` (the row comes as the payload, shaped like Supabase's database
  webhooks) or `event` (`run.held`, `run.*`, `job.failed`, `effect.*`, `*`). In chronos mode a table trigger, like
  realtime, doesn't see rows an agent's merge writes (the engine applies merges without running triggers); a
  `run.merged` event trigger does. Jobs started by job events stop three
  deep. Jobs emit `job.succeeded` and `job.failed` events, which webhooks receive too.
- **Agent functions:** deploy with `agent` set and each job runs as a run of that agent: `DATABASE_URL` is its own
  world, and when the job ends well the run is proposed, so the agent's merge policy decides what reaches the data
  (a held run still counts as succeeded; a conflict fails the job). A failed or canceled job discards its world.
  `sql(query, params)` from the SDK runs in that world. A world lives `agents.run_ttl_s`: a job whose world expires
  while it sleeps, after steps ran in it, fails rather than go on in a new one.
- **Config:** `[jobs]` in `forkbase.toml`: `enabled` (this server runs jobs), `workers`, `node_bin`, `python_bin`,
  default and maximum time and memory, `max_attempts`, `log_bytes`, `keep_days`. A server without a runtime leaves
  those jobs to one that has it.
- **Not a sandbox:** a function runs as Forkbase's own user, like code you deploy yourself. Run untrusted code
  elsewhere.

## MCP

`POST /mcp` is a Model Context Protocol server (Streamable HTTP, stateless; protocol 2025-06-18 and earlier) that
lets an AI client work in your data **as one agent**: every change goes through a run and that agent's merge policy.

```bash
claude mcp add --transport http forkbase https://api.example.com/mcp
```

- **Sign-in:** the client discovers OAuth from the 401 (`/.well-known/oauth-protected-resource/mcp`), registers
  itself and opens `/oauth/authorize`. You land on the dashboard's consent page, pick which agent it works as and
  whether it may run jobs, and approve. Clients without OAuth send an agent's `fba_` token as the bearer instead.
  The service key is never an MCP token.
- **Tools:** `describe_schema`, `start_run`, `run_sql`, `run_changes`, `propose_run`, `discard_run`, `list_runs`,
  `get_run`; with the `jobs` scope also `list_functions`, `invoke_function`, `get_job`, `list_jobs`. A held proposal
  comes back as `{"status": "held", "reasons": ...}` for a person to review; nothing over MCP approves, rejects or
  undoes.
- **OAuth:** open registration (public clients, PKCE S256), scopes `agent`, `jobs`, `offline_access`. Access tokens
  `fbm_` last an hour; refresh tokens `fbmr_` (with `offline_access`) 30 days, rotated on use. A reused code or a
  replayed refresh token ends the grant. Redirects: https, http on localhost, or an app's own scheme.
- **Connected apps** (dashboard, Agents) lists grants and disconnects them; `GET /oauth/grants`,
  `DELETE /oauth/grants/{id}` with the service key.
- **The skills:** `curl -fsSL <forkbase>/skills/install.sh | sh` puts the whole manual into `.claude/skills` as three
  skills (`skills/` in this repo): `forkbase` (every doc and recipe), `forkbase-agent` (the run, propose, held flow)
  and `forkbase-setup`. See [docs/skills.md](docs/skills.md).

## Observability

Every agent run keeps a **ledger**: each SQL statement and tool call it made, its proposal, the policy's decision, who
approved it, an undo. `GET /agents/v1/runs/{id}/ledger` (or `?format=jsonl`), and the dashboard's run sheet as a
timeline.

- **OpenTelemetry:** `FORKBASE_OTLP_ENDPOINT` (or `OTEL_EXPORTER_OTLP_ENDPOINT`) sends one trace per run, the run as
  `invoke_agent <agent>` and each statement as `execute_tool run_sql`, under the GenAI semantic conventions, plus
  metrics. OTLP/HTTP JSON, so any collector takes it.
- **`/metrics`** adds `forkbase_ledger_entries_total`, `forkbase_runs_total{outcome}` and
  `forkbase_agent_tool_duration_seconds`.
- Kept `observe.retention_days` (30). See [docs/observability.md](docs/observability.md).

## Example: a claims desk

[examples/claims](examples/claims) is an insurance app on Forkbase: claims under $1,000 are decided by one agent and
land on their own; larger ones are decided by another and wait for a person. `docker compose up` in that folder.

## SDKs

`sdk/typescript` (npm `@chronosdb/forkbase`, no dependencies, Node 18+, browsers, Deno, Bun) and `sdk/python` (`forkbase`,
standard library only) cover what Supabase's clients don't: agents' runs and jobs. `client.supabase()` hands back a
supabase-js or supabase-py client for tables, auth, storage and realtime.

```ts
import { createClient } from "@chronosdb/forkbase";
const fb = createClient("https://api.example.com", process.env.FORKBASE_AGENT_TOKEN!);
const { outcome } = await fb.agents.withRun("close stale carts", async (run) => {
  await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'");
});
// "merged" | "held" (a person reviews it) | "conflict"; a block that throws discards its run
await fb.jobs.invoke("send-digest", { day: "monday" }, { wait: 30 }); // with the service key
```

```python
from forkbase import create_client
fb = create_client("https://api.example.com", agent_token)
with fb.agents.with_run("close stale carts") as run:
    run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
```

The same module is what a job imports (`step`, `sleep`, `sql`, `context`): the runtime ships it with every function.

## Dashboard

`/dashboard/` is built into the binary. Sign in with the `service_role` key (`forkbase keys`) or a team member's own key; it stays in that
browser tab unless "remember" is ticked. Pages: an overview (requests, errors, latency and agent runs over an hour,
a day or a week; database and storage size), the table editor (rows, several filters, a cell edited in place, JSON
values in a viewer, foreign keys followed to their row, columns sized by dragging, CSV import and export, all
through `/rest/v1`), the SQL editor (runs as the database owner, a result per statement, snippets kept in the
browser), the database's objects (a schema diagram; indexes, views, functions, triggers, enums, roles), backups
(checkpoints, restore main to a checkpoint or a time, engine backups while it serves; a `pg_dump` download in postgres
mode), the connection string, new tables and columns without SQL (types, defaults, keys, foreign keys, unique, not null, rename, delete,
API access: each change shown as the SQL it runs, in one transaction), row level security policies (on or off per
table, policies from templates, edit, delete), users, auth settings (sign-in methods, URLs, Google and GitHub,
email and SMTP with a test send, email templates), API docs for every table, auth and storage (supabase-js,
supabase-py and curl, with the project's URL and keys; a table's realtime switch), storage (upload, download, signed links), realtime (connected clients, channels, recent messages, tables sending
changes), agents (the approvals inbox, the run under review beside the list
with the rows it changes before and after; runs; worlds and undo; agents; merge policies edited as their files and tried
against a run before saving; webhooks; connected MCP apps; the OAuth consent page), jobs (jobs with each attempt's live output and a timeline of steps,
functions with deploy and run, schedules, triggers), logs (API requests with a time range, status and method facets,
a histogram, each request's detail and a live tail; auth and agent events) and
settings (keys, signing keys, the team with viewer, operator and admin roles, the audit log). ⌘K searches pages and tables.

- `/platform/v1`: `GET /project`, `GET /tables`, `POST /sql` (`{"query": "..."}`: up to 1,000 rows a statement,
  60 s, on a connection of its own; errors keep Postgres's code and position), `GET /logs?after=&limit=` (the last
  5,000 requests in memory, paths only), `GET /stats?range=1h|24h|7d` (requests, errors and latency by time, kept a
  minute at a time for a week in memory; runs by outcome; sizes). Service key only.
- The pages hold no data, send a strict CSP, and call only this origin.
- Build it with Node 20+: `cd dashboard && npm ci && npm run build` (through `ctest exec --` on the shared machine),
  then build Forkbase. A binary built without it serves a page saying so. `FORKBASE_DASHBOARD_OUT` points the
  build at another export folder.

## Build and test

Through `ctest` on the shared build machine (see the parent CLAUDE.md): `ctest check` while coding, `ctest` to build
and run the related tests. The end-to-end tests need a Postgres (`FORKBASE_TEST_PG`, else the reference server on
port 5416) and the `chronos` engine; without them they say SKIPPED, unless `FORKBASE_E2E_REQUIRED=1`.

## Licence

[FSL-1.1-ALv2](LICENSE): source-available; each version becomes Apache-2.0 two years after its release.
