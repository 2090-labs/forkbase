# Changelog

## Unreleased

## 1.0.2 (2026-12-22)

- REST: the schema cache no longer stalls under load. When it expired, every request in flight read the catalog
  again at once (50 requests, 50 reads), which on the Chronos engine held every request for 4 to 7 seconds every 35
  seconds. Now one read runs at a time: a stale cache keeps serving while one read replaces it in the background, a
  cold cache is one read shared by every caller, a change (DDL through the SQL editor, migrations, a restore) gets a
  read begun after it, and a failed read keeps the last schema and isn't retried for 5 seconds.
- Realtime: a table in `realtime.tables` that doesn't exist yet no longer stops Forkbase from starting (on a fresh
  install the table can only be made once the server runs). It waits as pending, listed under `pending` in
  `GET /realtime/v1/tables`, and sends changes once it is made: from the first subscription to it, or within 5 seconds
  of the schema cache seeing it. A schema `rest.schemas` doesn't serve, or a view, still stops the start.
- `effect.<channel>` events name their run. Their `run`, in `GET /agents/v1/events`, in webhook deliveries and in a
  trigger's payload, was the world's name (`world_...`) instead of the run's id (`run_...`), so `?run=` and the run's
  ledger missed them, and a function started by an effect its own run queued could start itself without end. **A
  webhook receiver that reads `run` of an `effect.*` event gets the run's id now**; `data.world` is still the world.
  Events and ledger entries already kept are corrected at the first start.
- **Engine 0.9.5** (1.0.1 came with 0.9.3). After `ALTER TABLE` adds, renames or drops a column of a table that has
  rows, a filter, `UPDATE` or `DELETE` on that column no longer misses rows. An action a merge releases always says
  which run it came from, even when it is picked up the moment the merge lands. The installer and the image use it.

## 1.0.1 (2026-12-11)

- Restores the TypeScript and Python framework adapters missing from the published 1.0.0 packages.

- Upgrades. `forkbase upgrade` moves an install to the newest release (or `--version`): it reads the release's
  `install.sh` for the Forkbase and engine versions, downloads each binary and checks it against `SHA256SUMS` (and
  Sigstore with `cosign`, as the installer does), makes a `pre-upgrade` backup through the server, puts the new
  binaries in place keeping the old ones (`.forkbase.prev`, `.chronos.prev`), and restarts the server on them in the
  same process (pid files and systemd keep tracking it). A new version whose first start fails, or that dies before it
  serves, goes back to the old binaries by itself; `--rollback` goes back by hand. `--check`, `--yes`, `--no-backup`,
  `--max-step`, and `--url` to have another server upgrade itself. Refused in a container (change the image tag).
- `[upgrades]`: the main server looks for a newer release once a day (`check`, on by default) and logs it;
  `forkbase status` says so from the data folder. `auto = "patch" | "minor" | "major"` installs releases up to that
  step by itself inside `window` (UTC), backing up first (`backup`); a version whose upgrade failed isn't retried.
  `releases_url` and `engine_releases_url` point at a mirror.
- `GET /platform/v1/upgrade`, `POST /platform/v1/upgrade` and `POST /platform/v1/upgrade/restart` (admins), and the
  dashboard's **Settings > Upgrades** page: what runs, what is out, upgrade now, and the last upgrade's outcome.
  `POST /platform/v1/backups` takes `{"kind": "pre-upgrade"}`.

- People's own accounts: OAuth connection kinds `oauth_google`, `oauth_microsoft`, `oauth_github`, `oauth_slack` and
  `oauth2`, and `/gateway/v1/accounts`: a person links their account (consent URL with PKCE and a sealed state that
  works once, scopes within the app's, `redirect_to` on the sign-in allowlist), Forkbase keeps the tokens sealed with
  the scopes the provider granted, refreshes them one caller at a time, marks an account `needs_relink` when a
  refresh is refused, and revokes at the provider on unlink. Events `account.linked`, `account.unlinked`,
  `account.needs_relink`. Deleting a person deletes their accounts. Migration `0040` adds `gateway.accounts`.
- Accounts in runs: a run that acts for a person (`act_as`) uses that person's accounts under its policy's
  `[forkbase.accounts]` (`providers`, `read`, `write`, `review`, `max_writes`, `external_recipients`). Reads at once
  with `POST /gateway/v1/accounts/request` (cut to `gateway.account_max_read_bytes`, marked untrusted, injection
  patterns named, path and status on the ledger); writes as the `account.http` action, checked at propose (the
  person's own account, linked and usable; the approval view shows `acts_as`) and sent after the merge.
  `gateway.account_calls_per_minute` limits each person's account at each provider.
- Typed actions with people's accounts: writes `google.gmail.send`, `google.gmail.draft`,
  `google.calendar.create_event`, `update_event`, `delete_event`, `microsoft.mail.send`,
  `microsoft.calendar.create_event`, `github.create_issue`, `github.comment`, `github.create_pr`,
  `slack.post_as_user` (each its own channel, sent after the merge, keeping only ids and links), and reads
  `google.calendar.list_events`, `google.gmail.search`, `microsoft.mail.search`, `microsoft.calendar.list_events`,
  `github.list_issues` (`POST /gateway/v1/accounts/request {action, args}`, shaped small). An email or invitation to
  an address outside the person's domain holds the run unless `external_recipients = "allow"`.
- Account tools: a run that acts for a person gets `account_list`, `account_read` and `account_write` on `/mcp` and
  in the SDK toolkits (group `accounts`, on by default); declared agents offer them with `tools: - account: [...]`,
  only for the actions listed. `fb.accounts` (`link`, `list`, `get`, `unlink`, `test`, `request`) in the
  TypeScript, Python, Dart, .NET and Swift SDKs.

- Hardening (security review of memory in runs and people's accounts):
  - Linking an account asks the person to confirm on a Forkbase page ("Link the Google account X to person Y?")
    before the tokens are kept, so a consent URL sent to someone else can't link their account to the sender. The
    page can't be framed; its form works once, for 5 minutes. `error=cancelled` on Cancel.
  - A refresh re-reads the tokens after taking the lock (providers that rotate refresh tokens no longer see an old
    one); a provider that is busy or rate-limiting (429, `temporarily_unavailable`) no longer marks an account
    `needs_relink`. Redirects after a failed link carry a generic message; the details go to the log.
  - A held run's write with an account goes out only as the account its approver saw (`acts_as`).
  - Typed actions refuse ids that are only dots, and encode them in paths.
  - A run that acts for a person reaches only that person's memories (and shared ones).
  - Erasing a person's memories also drops changes runs staged for them, every version of their deleted memories,
    and the memory text in run ledgers. A hard forget keeps no text in history.
  - A merged run's memory changes are claimed one at a time (no double apply from the merge hook and the sweep at
    once); a change to a memory edited on main since is skipped (`conflicts`); a run stages nothing after propose;
    `review_kinds` sees the kind before and after a change; guardrails read tags, entities, kind, source and reason
    too.
  - Only the service key (or the embedding model) sets the memory embedding length; search queries are cut at 2,000
    characters; `as_of` and `profile` read only the scope's memories.

## 0.11.0 (2026-12-08)

- Run-scoped MCP: a run's `fbr_` token works on `/mcp` with tools for that run only (`describe_schema`, `sql_query`,
  `sql_execute`, `run_changes`, `get_run`, and `email_send`, `slack_post`, `http_request` queued until the merge),
  plus an agent's memory and gateway tools. Framework adapters use it as their default tool source.
- `POST /llm/v1/responses`: OpenAI's Responses API through the model gateway, streamed or not, with nothing stored
  at OpenAI (`store: false`; `previous_response_id`, `conversation`, `background` and stored prompts refused). Hosted
  tools (web search, file search, code interpreter, remote MCP...) are refused unless the policy lists them in
  `model_tools`; Chat Completions' `web_search_options` follows the same rule. Usage comes from the final event, with
  reasoning tokens, cached input and the response id on the ledger. Cache writes are now priced at 1.25 times input
  on Chat Completions too (12-hour writes at 2.5 times).
- `POST /agents/v1/runs/{id}/ledger`: a client adds its own steps (`step`, `tool`, `handoff`, `note`) to a run's
  ledger.
- Runs take `thread` and `parent`. Run checkpoints: `POST /agents/v1/runs/{id}/checkpoints {name}` names the run's
  world as it is, `POST /agents/v1/runs/{id}/restore {checkpoint}` puts it back there (open runs).
- A framework checkpointer store: `/agents/v1/threads/{thread}/checkpoints` (put, get, `latest`, list, writes,
  delete the thread), kept on main per agent. Migration `0038` adds the columns and tables.
- The agent toolkit: `fb.agents.session()` in the TypeScript and Python SDKs starts a run with the toolkit around it.
  The run's tools as OpenAI Chat Completions, Responses and Anthropic definitions; `tools.call` and
  `runOpenAI`/`runResponses`/`runAnthropic` answer a model's tool calls inside the run (each a ledger entry); `llm`
  gives the model gateway's base URL and key for the provider's SDK; `mcp` the run's MCP endpoint; `log`,
  `checkpoint`, `restore`, `finish` (propose, or discard on an error). Memory tools default their scope to the
  session's person and thread. Python sessions are context managers (`with` and `async with`).
- LangGraph (Python): `forkbase.integrations.langgraph` (`pip install "forkbase[langgraph]"`). `ForkbaseSaver` keeps
  LangGraph's checkpoints on Forkbase threads; `with_forkbase_run(graph, fb)` works each thread in one run, proposed
  when the graph ends, kept open across an `interrupt()` and discarded on an exception; invoking from an earlier
  checkpoint restores the run's data there before the replay; `ForkbaseStore` is LangGraph's store on Forkbase
  memory, its writes staged with the run. Example: `examples/langgraph-support`; docs: `docs/frameworks/langgraph.md`.
- OpenAI Agents SDK (Python): `forkbase.integrations.openai_agents` (`pip install "forkbase[openai-agents]"`).
  `run_in_forkbase(agent, input, fb, ...)` runs `Runner.run` in a Forkbase run: every agent (handoffs included) gets
  the run's tools, models are called through the gateway with the run's token (Chat Completions, or Responses),
  function tools and handoffs are ledger entries, tracing to OpenAI is off, and the run is proposed at the end
  (discarded on an exception, kept open across tool approvals). Example: `examples/openai-agents-refunds`.
- Vercel AI SDK: `@chronosdb/forkbase/ai-sdk` with `forkbaseModel`, `forkbaseTools`, `withForkbaseRun` and
  `forkbaseChatResponse`, a chat route's UI message stream whose `data-forkbase` parts carry the run's outcome.
  Example: `examples/ai-sdk-chat`. Docs: `docs/frameworks/openai-agents.md`, `docs/frameworks/ai-sdk.md`.
- Claude Agent SDK (TypeScript and Python): `@chronosdb/forkbase/claude-agent-sdk` (`withForkbaseQuery`,
  `forkbaseOptions`) and `forkbase.integrations.claude_agent_sdk` (`run_in_forkbase`, `forkbase_options`;
  `pip install "forkbase[claude-agent-sdk]"`). One `query()` in a run: the run's MCP endpoint is the agent's only tool
  source (built-in tools, settings files and other MCP servers off, anything else denied by a hook), every model the
  CLI uses goes through the gateway with the run's token, your own tools are ledger entries, and the run is proposed
  on a successful turn. Example: `examples/claude-agent-ops`; docs: `docs/frameworks/claude-agent-sdk.md`.
- Mastra: `@chronosdb/forkbase/mastra` with `forkbaseMastraModel`, `generateInForkbase`, `streamInForkbase` and
  `forkbaseSessionOf`: an agent's `generate` or `stream` in a run, with the run's tools as a toolset and the model at
  the gateway. Docs: `docs/frameworks/mastra.md`.
- Run MCP: `memory_add`, `memory_search` and `memory_profile` without a `scope` are scoped to the run's person and
  thread; sessions put the `user.id` they were given in the run's meta.
- Mastra memory: `forkbaseStore(fb)` (a Mastra storage whose memory domain keeps threads and messages in Forkbase and
  resource working memory in Forkbase memory, staged with the run and applied at its merge) and `ForkbaseVector` (the
  vector API on Forkbase's vector collections), in `@chronosdb/forkbase/mastra`.
- A conversation store: `/agents/v1/conversations` threads and messages, kept on main per agent (store, read, list,
  query by thread, resource, ids and time, delete). Migration `0039` adds `agents.conv_threads` and
  `agents.conv_messages`.
- Vector collections: `GET .../items?filter=` and `POST /vectors/v1/collections/<name>/remove` (`ids`, `filter`).
- LangGraph.js: `@chronosdb/forkbase/langgraph` (`ForkbaseSaver`, `ForkbaseStore`, `withForkbaseRun`,
  `forkbaseSession`), the Python adapter's behaviour for `@langchain/langgraph` 1: one run per thread, kept open across
  an interrupt, discarded on a throw, time travel restoring the run's data, the store on Forkbase memory. Example:
  `examples/langgraph-support/support.mjs`.
- OpenAI Agents SDK for JavaScript: `@chronosdb/forkbase/openai-agents` (`runInForkbase`, `forkbaseRunner`,
  `forkbaseAgent`, `forkbaseTools`, `forkbaseModelProvider`) for `@openai/agents`: the run's tools on every agent of
  the run, models through the gateway, function tools and handoffs in the ledger, tracing off, a run left open for
  tool approvals. Example: `examples/openai-agents-refunds/refunds.mjs`.
- Docs: `docs/frameworks.md`, every framework adapter on one page (what each does, what they share, agents without
  a framework); the README's "Works with your agent framework" table; the skill's frameworks reference.
- Vault: a key rotation that finished while its status was read no longer shows as `stopped`.

## 0.10.0 (2026-12-08)

- Memory (`/memory/v1`): facts agents remember about people and work, in both database modes. A memory has a scope
  (`user_id`, `thread`, `agent`, `app`), a kind, tags, entities and an importance; adding one returns the nearest
  memories of its scope and a suggestion (`add`, `update:<id>`, `duplicate:<id>`), with `dedup: skip | check`.
  Search fuses full-text and embedding ranks (reciprocal rank fusion) with recency, importance and entity boosts, and
  returns every signal; an embedding model set once in `/memory/v1/settings` embeds memories and queries through a
  model connection. Every change is a version in `memory.versions` with who made it: history, `as_of` reads, restore
  a version, forget (soft or hard), and erase a person. A signed-in person may search, read and forget their own
  memories. Both modes keep memories in `memory.items` with a stored `tsvector` and `real[]` embeddings; the `memory`
  schema is masked from agents' SQL in chronos mode like Forkbase's other schemas.
  `forkbase_memory_ops_total` in `/metrics`. See [docs/memory.md](docs/memory.md).
- Memory in runs: a run's token reads memory with its own changes laid over main's and stages its writes in
  `memory.pending`, seen by no one else; they are applied when the run merges (each once, retried every 30 s; event
  `memory.applied`, versions carry the run's id), dropped when it is rejected, discarded or expires, and put back when
  it is undone (a memory changed since stops the undo unless `skip_changed`). `[forkbase.memory]` in a policy holds
  runs for shared memories, kinds, or too many writes or forgets, limits the `app` scopes they write and other agents'
  memories they read, and runs the policy's guardrails on memory text. An agent's token reads memory and writes only
  inside a run. Migration `0037` adds `memory.pending.applied_at`.
- Memory for agents: declared agents take `memory:` (`scopes`, `recall`, `write`): memory tools in their scope (the
  chat's person and thread, or the job's `user_id` and `thread`) and recalled memories after their prompt. MCP clients
  get `memory_search`, `memory_profile`, `memory_add`, `memory_update`, `memory_forget` (writes staged in a run).
  `POST /memory/v1/extract` turns a conversation into memories through a model (a run's call metered to it, its
  memories staged). Search takes `as_of`.
- Memory in the SDKs: `memory` on the client and on a run in TypeScript, Python, Dart, Swift and .NET (`add`,
  `search`, `profile`, `list`, `get`, `update`, `forget`, `restore`, `history`, `extract`, erase a person, settings).
  A run's memory uses its token, so its writes are staged and merge with it.
- Memory in the dashboard: **Agents, Memory** lists, filters and searches memories by scope and kind, opens a
  memory's history (restore a version), forgets, restores, deletes for good, erases a person, exports JSON and sets the
  embedding model. A held run's review has a **Memory** tab with the memories it adds, changes and forgets; a decided
  run lists the memory it changed. `GET /memory/v1/runs/{run}` (service key) lists a run's memory changes.

## 0.9.1 (2026-12-06)

- Realtime speaks protocol 2.0.0, which supabase-js 2.120 and later ask for by default, beside 1.0.0: apps no longer
  need `realtime: { vsn: "1.0.0" }` in `createClient`, on the main server or a project's `/p/<name>`. A socket's
  `vsn` picks its framing: 1.0.0 JSON objects, or 2.0.0 JSON arrays with broadcasts as binary frames (Supabase
  Realtime's user broadcast frames); no `vsn` is 1.0.0, as before. On 2.0.0 a broadcast's payload can be bytes
  (`ArrayBuffer`), delivered as bytes to the other 2.0.0 clients and, as on Supabase, not to 1.0.0 ones. An
  end-to-end test runs supabase-js with its default options (postgres_changes, broadcast of JSON and of bytes,
  presence) in both database modes.

## 0.9.0 (2026-12-06)

- API fixes: `GET /agents/v1/events` pages by `(created_at, id)`, so events made in the same millisecond are neither
  skipped nor repeated; each page returns `next`, the cursor to pass as `after` (a bare time in ms still works). A
  function deploy (`POST /jobs/v1/functions`) takes bodies up to 8 MB, so the 5 MB limit on its files answers with its
  own error instead of axum's 2 MB one. MCP's `propose_run` and `propose()` in the TypeScript and Python SDKs answer
  `conflict` only for a real conflict; a run already decided answers its status now with `code: "not_open"`, and
  other refusals are errors. Storage listings (`POST /storage/v1/object/list/{bucket}`) group folders, order and
  page in the database, so a prefix with more than 10,000 files lists every folder and file, in order.
- MFA enroll's `totp.qr_code` stays the raw SVG, exactly as Supabase's auth server (GoTrue) answers it; supabase-js
  (and supabase-py, supabase_flutter) turn it into a `data:image/svg+xml;utf-8,` data URL for `<img src>`. Not a
  format change: an end-to-end test now runs supabase-js's own `auth.mfa.enroll()` in both database modes and checks
  the prefix appears once, and the auth docs say who adds it.
- Actions no longer wait 5 minutes after a database error. When a merge releases an effect (`NOTIFY ON MERGE`), the
  worker that turns it into an action claimed it for 5 minutes; if the database failed while it was being kept, the
  whole batch stayed claimed and hidden for those 5 minutes, logged only at debug. Now each effect that can't be kept
  goes back to the engine's outbox at once (`RETRY OUTBOX`) and is kept on the next pass, about 2 s later, while the
  rest of the batch goes on; the claim lasts 1 minute, and each failure is a warning. This was the cause of the
  intermittent `tools_on_postgres` and `gateway_on_postgres` timeouts in full test runs.
- Dashboard fixes, each checked in both database modes. Approvals lists past 500 runs: the held inbox loads every
  held run, the other tabs load 500 at a time with "Load more", and the counts and "merged on policy alone" come from
  the server over every run (`GET /agents/v1/runs?before=<run id>` pages newest first by `(created_at, id)` and
  answers `next`; `/platform/v1/project` has `counts.runs`, each status and `by_policy`). The table editor keeps
  integers past 2^53 (and long decimals) inside JSON, jsonb and array cells exact when it shows, copies, exports and
  writes them back, and still sends only the fields that were edited. Generated columns are read-only in the table
  editor, row form and CSV import (`/platform/v1/tables` marks them `generated`, from `is_generated`, on Postgres and
  on the Chronos engine). Logs' agent events load past 1,000: from the range's start, a page at a time with an
  advancing `after` cursor (the events API's `(created_at, id)` `next`), then the new ones every 5 s. Storage drops a folder listing that answers after another
  folder opened, so a slow listing no longer replaces the folder on screen.
- Vault key rotation. Keys have an id and a status (active, retiring, retired; migration 33), and
  `POST /platform/v1/vault/keys/rotate` (admins and the service key), the dashboard's **Rotate key** button on the
  Vault page, or `forkbase vault rotate` make a new active key and seal every secret again with it in the background,
  100 at a time, then retire the old key and overwrite its material. Reads keep working throughout (each secret opens
  with its own key), new values go to the new key, and a rotation stopped by a crash carries on at the next start.
  `GET /platform/v1/vault/keys` and `forkbase vault keys` show each key's secrets and the progress. Tested in both
  database modes.
- Version graph fields: the server now gives what the dashboard's version graph guessed. Each run, listed or alone,
  has `held_at`, `merged_at` and `undone_at` from its events (and its `mode`, as before); `/platform/v1/project` has
  `created_at`; a migration merged from a dev branch keeps `merged_from` (the branch) and `applied_by` (who merged it,
  a member's email or `service_role`, also for migrations pushed by a member, which kept the raw member header);
  a branch has `merged_at` and `merges`; deleted branches stay listed under `deleted` in `GET /platform/v1/branches`
  with `deleted_at` and `deleted_by`. Main keeps its branches' history in `forkbase.branch_log` (migration 0034).
  The graph reads these instead of scanning up to 20,000 events and matching migrations by checksum, and shows
  deleted branches, crossed out where they were deleted, and trial runs as trials.
- Projects, the rest. Realtime's WebSocket works through `/p/<name>` (and a dev branch's `/b/<name>`), with the
  host's service key or the project's own keys, so supabase-js subscribes to a project at its URL. A member can have
  another role in a project, or no access to it, which also hides it from their list (**Settings, Team**, or
  `PUT /platform/v1/members/{id}/projects`); `/platform/v1/me` lists those roles. A project can have a domain of its
  own, which the main server routes to it, and a port of its own (a project's **Settings** on **Settings, Projects**,
  `PATCH /platform/v1/projects/{name}`, or `forkbase project set`). A project moves between installs with **Export**
  and **Import** (`forkbase project export|import`, admins only): a `.tar.gz` of its folder (data, storage, keys,
  secrets) and, on Postgres, a `pg_dump` of its database; its tables, files and auth users come with it, and its API
  keys are new at its new URL. Migration 35 adds `forkbase.member_projects`.
- Realtime's `postgres_changes` messages also carry `record` and `old_record`, which supabase-js reads: its
  callbacks' `payload.new` held `{}` before. (`new` and `old` stay.) supabase-js 2.120 and later ask for realtime
  protocol 2.0.0 unless given `realtime: { vsn: "1.0.0" }`; Forkbase speaks 1.0.0.
- The sign-in page no longer shows the key form for a moment before the email and password form.

## 0.8.1 (2026-12-05)

- REST answers as PostgREST does in three more cases, on Postgres and on the Chronos engine: writes with
  `Prefer: return=representation` return only the columns the `select` reads, so tables with column-level grants
  work (`select=*` still needs every column, as in PostgREST); enums and other types from a served schema that is not
  on the search path are named with their schema; embeds of more than 50 columns, embeds two or more levels down, and
  pages of embeds from tables without a primary key now run on the engine.
- The Dart, .NET and Swift SDKs are built and tested against a real Forkbase, with live tests
  (`sdk/live-test.sh`) beside their unit tests. Their code is unchanged.
- Data safety under races and crashes: a schedule's occurrence is moved on and its job queued in one transaction, so a
  server stopping between them no longer loses it; two replacements (or upserts) of one file at once take turns on
  the row's lock and remove the version each really replaced, leaving no bytes behind; in Postgres mode a re-attach
  waits for runs still being made, so their worlds aren't deleted; expiry ends a run only in the status and at the
  time it was selected with; two first starts on one database share one instance row (a unique key, migration 32,
  which keeps the first row where a database already has two), and on one data folder share one `secrets.json`.

## 0.8.0 (2026-12-05)

- GraphQL at `/graphql/v1`, compatible with Supabase's (pg_graphql's schema): a `<type>Collection` connection per
  table and view with `first`/`last`/`before`/`after`/`offset`, filters per column (`eq`, `in`, `is`, `like`,
  `ilike`, `startsWith`, `and`/`or`/`not`, ...), `orderBy`, `totalCount` and page info; relationships from foreign
  keys both ways; `node(nodeId:)`; `insertInto`/`update`/`deleteFrom<type>Collection` with `atMost`; functions as
  queries (stable, immutable) and mutations (volatile); enums and pg_graphql's scalars; names inflected to camelCase
  with `comment on schema ... '@graphql({"inflect_names": true})'`; introspection for GraphiQL and codegen. Each
  request runs as the caller, so grants and row-level security apply exactly as over REST, and each role's schema
  shows only what it was granted. A query is one SQL statement however deep it nests. The dashboard's API docs have a
  GraphQL page: query editor, variables, answer and schema explorer.
- Realtime presence: supabase-js's `channel.track()` / `untrack()` and its `presence` events work. A channel's
  state comes after joining (`presence_state`) and every change after that (`presence_diff`), keyed by
  `config.presence.key`; an entry ends when its client untracks, leaves, or its socket closes or goes silent. One
  channel tracks at most `realtime.presence_limit` clients (1000), each state up to 16 KB.
- Private realtime channels (`supabase.channel(name, { config: { private: true } })`): joining takes a person's
  access token, and row-level security policies on `realtime.messages`, as in Supabase, decide who may join and
  receive (select) and who may send broadcasts and track presence (insert), with `realtime.topic()` naming the
  channel. Broadcast from the database with `realtime.send(payload, event, topic, private)` (or an insert into
  `realtime.messages`), and over HTTP with `POST /realtime/v1/api/broadcast`, which honours private channels.
- A setting to allow only private channels: `realtime.private_only` in `forkbase.toml`
  (`FORKBASE_REALTIME_PRIVATE_ONLY`), or the toggle on the dashboard's Realtime page (Access), which also lists the
  realtime policies and opens them in the policy editor. Channels there show whether they are private and who is
  present.
- Multi-factor sign-in: people add an authenticator app (`POST /auth/v1/factors`, with a QR code and an
  `otpauth://` URI), and a verified code (`/factors/{id}/challenge`, `/factors/{id}/verify`) raises their session
  to `aal2`; tokens carry `aal` and `amr` as Supabase's do, and `supabase.auth.mfa.*` works. Codes are TOTP (30 s,
  six digits), accepted once, with wrong codes limited per factor; secrets are sealed. Admins list and remove a
  user's factors (`/auth/v1/admin/users/{id}/factors`, and the user's pane in the dashboard).
- Anonymous sign-ins: with `auth.anonymous_sign_ins` on (off by default), `supabase.auth.signInAnonymously()` makes
  a signed-in user with `is_anonymous: true` (a claim policies can check). `PUT /auth/v1/user` with an email and a
  password makes them a permanent user with the same id.
- Captcha: hCaptcha or Cloudflare Turnstile (`[auth.captcha]`, or the dashboard) checked on sign-up, password
  sign-in, emailed sign-in links and codes, texted codes, and password recovery, from `gotrue_meta_security.captcha_token`
  (supabase-js `captchaToken`).
- Auth hooks: a custom access token hook (claims added before signing), a send-email hook (your endpoint sends the
  sign-in emails), a send-SMS hook (your endpoint texts the codes) and a before-user-created hook (refuse an account), each an HTTP endpoint with a signing secret,
  signed the Standard Webhooks way as Supabase's are, with a timeout and a clear failure. Set in `forkbase.toml` or
  the dashboard's auth settings (Hooks).
- SQL snippets on the server: the SQL editor saves snippets to the database instead of the browser, so they follow
  you to any browser. Put them in folders, rename them, share one with the team (others read it and save a copy), and
  move the ones a browser kept with one click. Over HTTP: `/platform/v1/snippets`.
- SQL assistant: a panel in the SQL editor writes SQL from a description, explains the selected SQL and fixes the last
  error, using a model connection of the gateway and the served schemas (tables, columns, keys, policies; never rows).
  The answer streams in; you insert or replace and run it yourself. `POST /platform/v1/sql/assist`, model chosen by
  `gateway.assistant_model`.
- Reports: a page per area in the dashboard (API, auth, storage, realtime, database, jobs and agents) over the last
  hour, day or week: requests and p50/p95/p99 latency by route group and status, sign-ups and sign-ins by provider,
  uploads, downloads and egress, realtime connections and messages, table sizes, cache hit ratio and, with
  `pg_stat_statements`, the slowest queries. `GET /platform/v1/reports/{kind}`.
- SDKs for Dart and Flutter (`sdk/dart`), Swift (`sdk/swift`, SwiftPM from the repository's URL) and .NET 8
  (`sdk/dotnet`): agents' runs (start, SQL, changes, ledger, snapshot, propose, review, undo), webhooks and
  policies, jobs (deploy, invoke, replay, schedules, triggers), chat with declared agents with streamed turns, evals,
  vectors and the gateway's connections and actions, with typed models and errors that carry the server's `code` and
  `message`. They sit beside supabase_flutter, supabase-swift and supabase-csharp, which keep tables, auth, storage
  and realtime: hand the session's access token to the Forkbase client and chat runs as the signed-in person.
- REST embeds go to any depth, as PostgREST's do: nested embeds, many-to-many through a junction table, `!fk_name`
  and `!column` hints (a `300` `PGRST201` when two keys are possible and none is named), `!inner`, filters, order and
  paging inside an embed (`books.year=gte.2002`, `books.order=year.desc`, `books.limit=2`), ordering by a to-one
  embed's column (`order=author(name).desc`), `embed=is.null`, spread embeds (`...authors(name)`), and embeds on what
  a write returns and on a function's rows. Each read is still one SQL statement.
- Backups in postgres mode: `pg_dump` backups made by hand or on a schedule (`[backups] schedule`, cron), kept in the
  data folder or an S3 bucket with a retention count, listed, downloaded, deleted and restored in place from the
  dashboard and `/platform/v1/backups`. A restore asks for confirmation and makes a pre-restore backup first. The
  Postgres client tools are found on PATH or in the usual install folders, must match the server's major version or
  newer, and are named when missing. Chronos mode gets the same schedule, S3 destination and downloads.
- Log drains: send API requests, auth, functions and jobs, database errors and agents' ledger entries to an HTTP
  webhook, Datadog, Grafana Loki or syslog over TCP or TLS, batched, gzipped if asked, and retried with backoff.
  Managed at `/platform/v1/log-drains` and on Settings, Log drains (add, send a test event, pause, delete, delivery
  status); their headers, API keys and passwords are sealed.
- Dev branches: `forkbase branch create|list|delete|reset|merge` and `/platform/v1/branches` make a copy of the
  project (main's data, or main's migrations on an empty database) with its own database, API keys and URL at
  `/b/<name>`. Merging applies the branch's new migrations to main. The dashboard has a branch switcher and a
  Branches page. App migrations now keep their SQL so branches can be set up and merged.
- Vault, as in Supabase: secrets kept encrypted in the database (`vault.secrets`), read in SQL from
  `vault.decrypted_secrets` by the service role or a role you grant it, and made or changed with
  `vault.create_secret(...)` and `vault.update_secret(...)`. It needs no extension and works the same in both modes; the
  key is made when Forkbase first starts. Over HTTP at `/platform/v1/vault/secrets` (values never listed; revealing one
  is for admins and goes in the audit log), and on the dashboard's Database, Vault page. See docs/vault.md for what it
  protects against and what it does not.
- Advisors, like Supabase's database linter: `GET /platform/v1/advisors?type=security|performance` finds tables open
  to the API without row-level security, policies that let anon write anything, security definer views and functions,
  mutable search paths, keys written into functions, unindexed foreign keys, unused and duplicate indexes, tables
  without a primary key, policies calling `auth.uid()` per row and overlapping permissive policies, each with SQL that
  fixes it. The dashboard has an Advisors page, with the security advisor's count in the sidebar.
- Storage: resumable uploads with the TUS 1.0 protocol at `/storage/v1/upload/resumable`, as Supabase serves them
  (tus-js-client, Uppy): uploads in pieces that survive a dropped connection or a restart, the length told up front
  or later, `x-upsert`, signed upload URLs (`/upload/resumable/sign`), the bucket's limits and the caller's policies
  checked when an upload starts and when it ends. Unfinished uploads are removed after `storage.upload_expiry_s`.
- Storage: byte ranges on every download (`Range`, answered `206` with `Content-Range`, `416` past the end), with
  `Accept-Ranges`, `Last-Modified`, `If-Modified-Since` and `If-Range`, so players can seek in stored video and audio.
- Storage: image transformations at `/storage/v1/render/image/public|authenticated|sign/...` (supabase-js
  `transform`): width, height, `cover`/`contain`/`fill`, quality, and WebP for browsers that take it, made once and
  kept beside the file. `storage.image_transformation`, `image_max_input_bytes` and `image_max_dimension` set it.
- Storage: an S3-compatible endpoint at `/storage/v1/s3` (AWS CLI, SDKs, rclone): buckets, listings, get with
  ranges, put, copy, delete, and multipart uploads, signed with AWS Signature Version 4. S3 access keys are made and
  revoked in the dashboard's Storage page or at `/storage/v1/s3-credentials` (secrets kept sealed); a person's
  session token works too, with their policies. `storage.s3_protocol = false` turns it off.
- Single sign-on: a company's identity provider signs its people in, by SAML 2.0 or OpenID Connect.
  `POST /auth/v1/sso` (supabase-js `signInWithSSO`, by domain or provider id) answers the provider's sign-in page;
  the person comes back to the app with a one-time code like every other sign-in. SAML responses are checked against
  the provider's certificate (XML signatures, made without C libraries), its audience, recipient, request and times,
  and each assertion is taken once; OIDC uses PKCE, a nonce and the issuer's keys. Providers and their email domains
  are kept at `/auth/v1/admin/sso/providers`, as in Supabase, or on the dashboard's **Auth, SSO** page.
- Phone sign-in: six-digit codes by text message (`POST /auth/v1/otp {phone}`, `POST /auth/v1/verify {type: "sms"}`),
  phone and password sign-up and sign-in, and changing a number, as in Supabase. Texts go through Twilio, Twilio
  Verify, MessageBird or Vonage, set in `[auth.phone]` or on the dashboard with the secrets sealed; test numbers get a
  fixed code, and a number gets at most one code a minute and five an hour.
- Seventeen more social sign-in providers: Apple, Azure, GitLab, Bitbucket, Discord, Facebook, Twitter (X), Slack,
  Spotify, Twitch, LinkedIn, Notion, Zoom, Keycloak, WorkOS, Figma and Kakao, each set up in `[auth.<provider>]` or
  on the dashboard. Apple's client secret is made from its `.p8` key for each sign-in.
- Dashboard: one project / branch switcher in the top bar (it showed three unlabelled "main"s), a chip with the
  agents' open and held runs, and a Version graph page: main, dev branches, agent runs (merged, held, open, rejected,
  undone, discarded), migrations and backups on one time axis, with zoom and pan, filters, keyboard steps and a side
  panel to review, approve, reject or undo a run, or switch to a branch.

## 0.7.0 (2026-12-05)

- A policy file edited by hand into one that doesn't parse no longer turns its `[forkbase]` rules off: nothing on that
  policy goes ahead until it is fixed. Starting a run, model calls and tool calls answer `409 policy_broken` with the
  parse error; a run opened before it broke is held at propose; staged tool calls wait. It was a logged warning.
- Guardrails: a policy's `[forkbase.guardrails]` checks what its agents send models and get back (personal data,
  keys and tokens, your own words, prompt injection in tool results) and flags, redacts, holds or blocks it; limits
  tool arguments (`amount = "<= 500"`), checked again when a staged write is sent; runs `select` checks in the run's
  world before the merge (hold or reject); caps model calls and tool calls per run and runs per hour per agent. Every
  finding is kept without its value, in `agents.guardrail_hits` and the ledger. Trials and evals report them
  (`guardrail` / `no_guardrail` expectations). API under `/agents/v1/guardrails`; dashboard **Agents, Guardrails**
  edits them as a form, tries them on text and lists findings, and each agent's page shows its own.

## 0.6.0 (2026-12-05)

- Functions over REST: `GET`/`POST /rest/v1/rpc/<function>` calls a function of a served schema by its argument names,
  as PostgREST does, so `supabase.rpc()` works. Rows come back filtered, ordered and paged like a table's; one value as
  JSON; void as 204. Overloads, defaults, JSON, array and `vector` arguments; `GET` for stable functions only; it runs
  as the caller, under their grants and row-level security. `GET /rest/v1/` lists the functions too.
- Deleting from the dashboard: backups (**Database, Backups**, or `DELETE /platform/v1/backups/<name>`), views,
  indexes, functions, triggers and enum types (**Database**, from an object's sheet), declared agents (from the
  editor) and projects (**Settings, Projects**, or **Settings, General** on the project shown). Admins only; each
  asks first, and a project or agent asks for its name.
- Vectors: collections of items (id, text, JSON metadata, embedding) searched by nearness, for agents' memory and
  retrieval (`/vectors/v1`). Text sent without an embedding is embedded by the collection's model connection
  (OpenAI or OpenAI-compatible `/embeddings`); a search takes an embedding or text, `k`, a metadata `filter` and
  `max_distance`; cosine, L2 or inner product. pgvector's type and an HNSW index in chronos mode and on a Postgres
  with pgvector; `real[]` searched exactly otherwise. Each collection is the table `vectors.<name>`.
- Actions: when writing a try's outcome fails (the database busy or away for a moment), the write is tried again for a
  few seconds instead of leaving the action `running` until its lease ran out and sending it a second time.
- Functions over HTTP: a job function deployed with `http: public` or `http: user` (`forkbase deploy --http`) is
  called by apps at `/functions/v1/<name>`, like a Supabase Edge Function (`supabase.functions.invoke` works). It
  gets the body as its payload and `ctx.request` and `ctx.caller`; `ctx.call()` reads and writes as the caller under
  their row-level security; it answers with what it returns or `respond(body, {status, headers})`. Tried once,
  waited for up to its time limit (at most 150 s); the caller's token lives only as long as the attempt.
- Migrations and types: `forkbase migration new|list|push` keeps your app's schema as SQL files in `migrations/`
  and applies the new ones in order, each in a transaction, recorded with a checksum, so a file edited after it ran
  is refused (`--dry-run` tries them and rolls back; `-- forkbase:no-transaction` for `create index concurrently`).
  `forkbase gen types` writes the served schemas as a supabase-js `Database` type. Over HTTP:
  `/platform/v1/migrations` and `/platform/v1/types`.
- Session lifetime: `auth.session_ttl_s` (how long a session lasts from sign-in) and `auth.inactivity_ttl_s` (how
  long it may go unrefreshed), both `0` or `"never"` by default, as in Supabase: a session now lasts until sign-out
  instead of ending after 30 days without a refresh. Both, and the access token lifetime (`auth.access_ttl_s`, the
  JWT's), are in `forkbase.toml`, `FORKBASE_SESSION_TTL_S` / `FORKBASE_INACTIVITY_TTL_S`, and the dashboard's Auth
  settings (Sessions), and apply to open sessions from their next refresh. An ended session's refresh answers
  `session_expired`.

## 0.5.0 (2026-12-05)

- Tool gateway: agents call the tools of other MCP servers (connections of kind `mcp`) through Forkbase. Each tool
  starts off and is pinned when an admin approves it; a definition changed upstream turns it off until approved
  again. Tools are given to agents (`PUT /gateway/v1/agents/{name}/tools`) and narrowed by a policy's `tools`. Read
  tools are called at once; write tools take the caller's run (`forkbase_run`) and are called only after it merges.
  Over `/mcp` and in declared agents (`tools: - mcp: [...]`); `search_tools` and `call_tool` past 20 tools; the
  **Agents, Tools** page.
- Evals on the server: suites saved by name (`forkbase eval --push`, or the dashboard) and run on the server against
  the deployed code or a version, one case at a time, each case's result kept (what failed, its trials, its cost);
  a suite's `max_cost_usd` skips the rest once spent (also in `forkbase eval`), and a run can be stopped. Compare two
  runs case by case: cases now failing or passing, whether the outcome (rows, effects, verdict) changed, and the cost
  and time. The **Agents, Evals** pages; `/evals/v1`.
- Chat: your app's people chat with a declared agent whose file says `chat:`. `/chat/v1` keeps each person's threads;
  each message is a turn of the agent run as that person (their claims, never their token) and held to their rows
  (`chat.owner_column`; also a run's new `tenant` field). A turn streams over SSE step by step (`text`, `tool`,
  `done`); a reply whose changes are held turns `done` or `rejected` once reviewed, broadcast on realtime
  `thread:<id>`. `client.chat` in both SDKs; the **Agents, Chat** page.
- Declared agents in chronos mode read their tables whole when row-level security is on (a policy for their role
  alone, matching its grants), as in postgres mode; before, such a table read as empty.
- **Settings, Server**: every setting the server runs with and where it came from (`forkbase.toml`, a `FORKBASE_*`
  variable, or the default), searchable; secrets only say whether they are set. `GET /platform/v1/settings`.
- Model spend per agent: `GET /agents/v1/spend` gives each agent's spend a day at a time beside its policy's budgets.
  The **Agents** page shows spend by agent, and each agent's spend today against its daily cap.
- Runs: a decided run shows the rows it changed (its snapshot) and can be replayed from the run pane; pick two runs to
  compare what they changed, row by row.
- The dashboard's first sign-in is an email and a password, asked for during setup: the installer no longer lets it
  be skipped in a terminal, `forkbase init` asks for it, and `FORKBASE_OWNER_EMAIL` with `FORKBASE_OWNER_PASSWORD` (or
  `_FILE`) makes it at start for containers. The service key stays for scripts and recovery.
- **Projects**: one install holds many projects, each with its own database (a Chronos engine of its own, or a
  database made on the main server's Postgres), keys, users, storage and agents. Each runs as a server of its own,
  started and restarted by the main one, and is reached at `/p/<name>`. Sign-in, the team and the audit log are the
  install's: one login sees every project, and a member's role holds in each. `forkbase project list|create|delete`,
  `/platform/v1/projects`, the dashboard's project switcher and **Settings, Projects**. Realtime (WebSockets) is not
  forwarded through `/p/<name>` yet.

## 0.4.0 (2026-12-04)

- **Declared agents**: write an agent as a file (`agent.md`): its model, the tables it may read and change, its
  actions, other functions and agents as tools, its triggers, limits (`max_steps`, `max_cost_usd`, `timeout_s`) and an
  output schema, then its prompt. Forkbase runs the loop in a job, calling the model through its own model gateway
  with the run's token, in the run's world, under a database role granted only the file's tables; each model and
  tool call is a journaled step, so a retry never calls either twice. `forkbase deploy agents/triage.md`, the
  Declared agents page in the dashboard, and an example in `examples/claims/agents` ([agents](docs/agents.md#declared-agents)).
- **Slack approvals**: a Slack app of your own (Socket Mode, made from `GET /gateway/v1/slack/manifest`) posts each held
  run to `approvals_channel` with Approve and Reject. A click decides as the team member the Slack account is linked
  to (a one-time code from **Settings, Slack**), with the same checks and audit log as the dashboard; viewers, guests
  and other workspaces are refused. The message is replaced with the decision once the run is decided anywhere.

## 0.3.0 (2026-12-04)

- **Dry runs, evals and replay**: a run has a `mode` (`live`, `dry`, `eval`, `replay`); a dry run, eval or replay runs
  the agent for real in its world but can't merge, send an effect or trigger anything, and says what its policy
  would have done. Every run keeps a snapshot. `forkbase try`, `forkbase eval` (TOML suites, `repeat`, JUnit output) and
  `forkbase replay` (a past run against today's code), the Try tab in the dashboard, and a worker pool of their own
  (`jobs.trial_workers`) so trials never crowd out live jobs ([evals](docs/evals.md)).
- **Connections and actions**: sealed connections (Slack, SMTP, HTTP, model providers, MCP) that functions are
  bound to, so their secrets never reach the agent. `slack.post`, `email.send` and `http.request` effects are sent
  by Forkbase itself after the merge, never before, with retries and the result on the run; a policy's
  `[forkbase.actions]` lists where they may go, and anything else holds the run for a person. `gateway.actions`
  (auto, on, off) leaves effects to your own webhook consumer when it hears them. The Connections and Actions pages
  in the dashboard ([gateway](docs/gateway.md)).
- **Model gateway**: agents call Anthropic (`/llm/v1/messages`), OpenAI or an OpenAI-compatible server
  (`/llm/v1/chat/completions`) through Forkbase with their run's token; the provider's key stays in a connection.
  Streams pass through as sent. A policy's `models`, `max_cost_usd`, `max_tokens` and `agent_daily_cost_usd` are
  checked before each call (402 when spent), a token budget lowers the call's `max_tokens`, and a run over budget
  is held or rejected at propose (`over_budget`). Each call's tokens and cost land on the run, the overview, the
  ledger, OpenTelemetry (`chat <model>` spans) and `/metrics`; a price table with Anthropic's prices, editable on
  the new Models page; evals' `max_cost_usd` and `max_tokens` ([gateway](docs/gateway.md#models)).

## 0.2.4 (2026-12-03)

- **Engine 0.9.3**: queries no longer stall after a burst of writes (every query that needed a table's search
  index rebuilt it at once; list queries and agent runs' `SELECT`s took up to 5 s on a 30,000-row table), and
  tenant agents can't reach another tenant's rows through a foreign key. The installer and the image use it.
- **Security: `act_as` in chronos mode**: a run acting as a person could merge changes that person's row-level
  security doesn't allow (the engine merges a world into main as itself; its `pg_role` only applies to postgres
  mode's write-back). Forkbase now replays an `act_as` run's merge on main as the person, in a transaction it rolls
  back, before merging it (propose and approve): a change the policies or grants refuse answers 403 and nothing
  merges, and the merge goes no further than the version checked. Postgres mode was already judged by Postgres.
- **Docs**: `act_as` judges the writes a run merges, in both modes; reads and writes inside the run's world are not
  filtered (agents.md, "Acting as a person").
- **Fix: the SQL editor makes tables where the API serves them.** `create table items` without a schema now lands in
  `public` (the schemas in `rest.schemas`), like the REST API reads it. In chronos mode it went into Forkbase's own
  `forkbase` schema, where REST never served it. Tables made that way stay there: move one with
  `alter table forkbase.items set schema public`.

## 0.2.3 (2026-12-03)

- **Installer**: refuses a project folder it can't use (a stray `\` or space, a name starting with `.` or `-`, your
  home folder itself) and asks again, instead of setting the project up there. `--project` with such a folder stops
  with the reason. Install from `https://forkbase.tech/install.sh`, which starts at once.
- **MCP with your team role**: connect an MCP client (Claude Code, Cursor, Codex, claude.ai, ChatGPT) over OAuth "as
  me" and it works with your role: a viewer reads, an operator also decides agents' runs and jobs, an admin does
  everything, through every route of the HTTP API (`api_request`) and SQL (`execute_sql`, admins). Pick a lower role
  or read-only on the consent page. The role is checked on every call, so taking it down or turning a member off
  reaches the app at once; changes go in the audit log under your name. Connecting as an agent is now for admins.

## 0.2.2 (2026-12-03)

- **Runs in the background**: `forkbase start --background` keeps the server running after the terminal closes
  (logs in `<data>/forkbase.log`); `forkbase stop` stops it. The installer now starts a new project this way and
  ends, instead of holding the terminal.
- **`forkbase uninstall`**: stops the server started here and removes the `forkbase` and `chronos` binaries;
  `--purge` also deletes this project's data.

## 0.2.1 (2026-12-03)

- **Sign in with an email and a password**: the dashboard asks for them once anyone has one, instead of a key.
  `forkbase owner --email` makes or changes one (an admin by default), admins set them under Settings, Team, and
  `POST /platform/v1/login` returns a session token (`fbts_`) used like a member key; `POST /platform/v1/logout`
  ends it. Passwords are kept as Argon2id hashes; ten wrong ones lock an address for 15 minutes.
- **Installer**: shows each download's progress, retries and resumes, and in a terminal sets up a project: folder,
  database, a free port, your dashboard sign-in, start, open the dashboard. It asks before sharing your email with
  the Forkbase team, and never sends the password.

## 0.2.0 (2026-12-02)

- **Run ledger**: every step of every agent run (its SQL, tool calls, proposal, the policy's decision, approvals,
  undo, its jobs' attempts) at `GET /agents/v1/runs/{id}/ledger`, as JSON or JSON lines, a page at a time. The
  dashboard's run sheet shows it as a timeline. Kept `observe.retention_days` (30).
- **OpenTelemetry**: with `FORKBASE_OTLP_ENDPOINT` or `OTEL_EXPORTER_OTLP_ENDPOINT`, one trace per run (`invoke_agent`,
  `execute_tool run_sql`, GenAI semantic conventions) and metrics, over OTLP/HTTP JSON.
- **Metrics**: `/metrics` adds ledger, run-outcome and tool-duration series.
- **Docker**: images carry Node 22, so TypeScript and JavaScript jobs run in the container. `deploy/Dockerfile.release`
  builds the multi-arch image from the signed release tarballs.
- **Example**: `examples/claims`, an insurance claims desk with two agents and two policies, on `docker compose up`.
- **Dashboard, daily use**: the table editor takes several filters (kept in the URL), inline edits, CSV and JSON
  export and foreign-key links; approvals show the run's diff beside the policy's reasons; policies are editable as
  TOML (`PUT/DELETE /agents/v1/policies/{name}`, with a dry-run check); a logs explorer; overview charts.
- **Dashboard, operations**: team members with viewer, operator and admin roles and an audit log; database objects
  (functions, triggers, indexes, extensions); connection details; backups, checkpoints and restore; a realtime
  inspector; live job logs.

## 0.1.0 (2026-12-02)

The first release. Forkbase is a self-hosted backend for apps where AI agents write data: what Supabase gives you,
plus a fork of your data per agent run, merge policies, review by a person, and undo.

- **Install**: `curl -fsSL https://github.com/2090-labs/forkbase/releases/latest/download/install.sh | FORKBASE_ENGINE=1 sh`
  puts `forkbase` and the Chronos engine (v0.9.2) in `~/.local/bin`. Builds for macOS and Linux, x86-64 and ARM,
  checked against `SHA256SUMS` and, with cosign, their Sigstore signature.
- **Two database modes**: your own Postgres 16+, or the bundled Chronos engine. One binary serves every API on one
  port.
- **Auth**: email and password, magic links and codes, Google and GitHub, PKCE, sessions, admin API, signing-key
  rotation. Row-level security with `auth.uid()`.
- **REST and realtime**: PostgREST-style `/rest/v1` (filters, embedding, upserts) and table changes and broadcast over
  WebSocket. supabase-js and supabase-py work as they are.
- **Storage**: buckets and files on disk or S3, signed URLs, policies on `storage.objects`.
- **Agents**: every run works in its own world; a merge policy written as code merges it, holds it for a person, or
  reports a conflict. Approvals in the dashboard, by link, Slack or email; webhooks and events; undo of any merge.
- **Jobs**: TypeScript and Python functions with retries, durable steps and sleeps, schedules, table triggers, and
  agent functions that run inside a world.
- **MCP**: `/mcp` with OAuth 2.1, so Claude Code, Cursor and Codex work in the data as one agent.
- **Dashboard** at `/dashboard`: tables and SQL, a table builder, auth users and settings, storage, agents, runs,
  approvals, policies, jobs, logs, API docs, and "Connect with an AI agent".
- **SDKs**: `@chronosdb/forkbase` on npm and `forkbase` on PyPI.
- **For coding agents**: the docs as installable skills (`/skills/install.sh`), `/llms.txt` and `/llms-full.txt`, and a
  one-prompt guided setup.

Free to self-host under FSL-1.1-ALv2.
