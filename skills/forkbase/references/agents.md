<!-- Generated from docs/agents.md by docs/build-llms.sh: edit that file, not this one. -->

# Agents

`/agents/v1` lets AI agents change real data safely. Read [Concepts](concepts.md) first for runs, worlds and
policies.

Agents need the Chronos engine. In postgres mode without it, Forkbase starts with agents off (the log says `agents are off`), `/agents/v1` is not served, and the rest works.

## Who may call what

| Caller | Header | Can |
|---|---|---|
| service key | `Authorization: Bearer <service_role>` | everything: make agents, see every run, approve, reject, undo, webhooks |
| agent token `fba_` | `Authorization: Bearer fba_...` | start runs as that agent, list and read its own runs |
| run token `fbr_` | `Authorization: Bearer fbr_...` | `sql`, `changes`, `propose`, `discard` on that one run |
| approval link | the signed link in a Slack message or email | approve or reject that one held run |

Only the service key and approval links approve, reject and undo. An agent can never approve its own work.

## Agents

```bash
# make one; the token is shown once
curl -X POST $URL/agents/v1/agents -H "authorization: Bearer $SERVICE" -H "content-type: application/json" \
  -d '{"name": "support_bot", "policy": "careful"}'
# 201 {"id": "...", "name": "support_bot", "policy": "careful", "token": "fba_..."}

curl $URL/agents/v1/agents -H "authorization: Bearer $SERVICE"            # {"agents": [...]}
curl -X DELETE $URL/agents/v1/agents/support_bot -H "authorization: Bearer $SERVICE"   # disables it
```

`name`: letters, digits and `_`, up to 63. `policy`: a policy's name; none means `agents.default_policy`. A disabled
agent's token stops working.

## Runs

### Start: `POST /runs`

| Field | |
|---|---|
| `intent` | what the run will do, in a sentence. Reviewers read it. |
| `ttl_seconds` | how long the world lives (at most `agents.run_ttl_s`) |
| `meta` | any JSON you want kept with the run |
| `agent` | with the service key: whose run it is |
| `policy` | with the service key: a policy for this run instead of the agent's |
| `act_as` | `{"user_token": "<a signed-in person's access token>"}`: the run's changes merge only if that person could make them under row-level security. See [Acting as a person](#acting-as-a-person) for what this does and doesn't cover |
| `thread` | the conversation the run belongs to (up to 200 characters), shown with it; a framework adapter sets it |
| `parent` | a run (that the caller may see) this one was started from: a sub-agent's run, a retry |
| `tenant` | with the service key: `{"column": "user_id", "value": "..."}`. In its world the run reads and changes only rows whose `column` holds `value`, in every table that has that column (tables without it read whole). [Chat](chat.md) holds each turn to its person this way |

Answers 201 with the run: `id`, `status`, `agent`, `intent`, `world`, `token` (`fbr_`, shown once) and
`database_url`.

`database_url` is a plain Postgres URL to the run's world. Anything that speaks Postgres works there:

```bash
psql "$DATABASE_URL" -c "update tickets set status = 'closed' where updated_at < now() - interval '90 days'"
```

### Work: `POST /runs/{id}/sql`

```json
{"sql": "update carts set closed = true where id = $1", "params": [42]}
```

One statement per call, `$1`-style parameters. Answers `{"columns": [...], "rows": [[...]], ...}`. Reads see the
data as of the fork plus the run's own writes.

### Check: `GET /runs/{id}/changes`

| `view` | Answer |
|---|---|
| `rows` (default) | `changes`: the inserted, updated and deleted rows, per table (`limit` rows per table, default 200, at most 1000) |
| `summary` | `total`, `tables`, `summary`: counts only |
| `sql` | `sql`: the statements that would replay the change |

Always read the changes before proposing: it's what a person will review.

### Acting as a person

`act_as` makes the run's **merge** answer to a signed-in person's row-level security policies and grants (role
`authenticated`, their claims in `request.jwt.claims` and `request.jwt.claim.sub`, so `auth.uid()` is theirs).

What is enforced:

- **Merged writes, in both modes.** Every row the run inserts, updates or deletes must be one the person could
  write. If one isn't, nothing merges: propose and approve answer 403 (chronos mode) or the database's refusal
  (postgres mode), the run stays as it was, and main is unchanged. This holds for runs a person approves too.
  - postgres mode: the engine writes the merge back to Postgres as that role with those settings, so Postgres
    judges it.
  - chronos mode: before merging, Forkbase replays the merge's statements on main as the person, in a transaction
    it rolls back. A statement the policies or grants refuse, or an update or delete that reaches no row the person
    can see, refuses the merge. The merge then goes no further than the version that was checked.

What is **not** enforced:

- **Reads inside the world.** In its world the run reads as its own engine agent, not as the person: every row is
  visible (`current_user` is the run's id and the person's settings are unset there). Don't use `act_as` to keep
  data from an agent; give the agent only the tables it may read, a policy with `tables`, or a `tenant` (which does
  filter the world's rows).
- **Writes inside the world.** The run can change any row in its own world; only the merge is judged. Its
  `/changes` show those rows, so a review can show a change that will be refused when merged.

`{"role": "...", "settings": {...}}` in place of `user_token` (service key only) acts as any database role with
those settings, under the same rules.

### Propose: `POST /runs/{id}/propose`

| HTTP | Body | Meaning |
|---|---|---|
| 200 | `{"status": "merged", ...}` | in the data now |
| 202 | `{"status": "held", "reasons": [...]}` | a person decides; nothing changed yet |
| 403 | `{"code": "forbidden", "message": ...}` | chronos mode: an `act_as` run changed a row its person may not; nothing merged, the run stays open |
| 409 | `{"code": "conflict", "message": ..., "conflicts": [...]}` | rows changed under the run; start a new run. `code` is `stale_reads` when the policy has `check_reads` and rows the run read changed |

### The rest

| Route | Who | |
|---|---|---|
| `GET /runs?status=&limit=` | service, agent | runs, newest first; an agent sees its own |
| `GET /runs/{id}` | service, agent, run | one run, with its `outcome` |
| `POST /runs/{id}/discard` | service, agent, run | throw the world away |
| `POST /runs/{id}/approve` | service | merge a held run, exactly what was held |
| `POST /runs/{id}/reject` | service | `{"reason": "..."}`; nothing merges |
| `POST /runs/{id}/undo` | service | put back what a merged run changed; `{"skip_changed": true}` leaves rows changed since |
| `POST /runs/{id}/ledger` | service, agent, run | add the client's own steps to the run's ledger (below) |
| `POST /runs/{id}/checkpoints` | service, agent, run | `{"name": "..."}`: name the run's world as it is now (an open run) |
| `GET /runs/{id}/checkpoints` | service, agent, run | its checkpoints, oldest first, each with `at` (ms) |
| `POST /runs/{id}/restore` | service, agent, run | `{"checkpoint": "..."}`: put the run's world back as it was at that checkpoint (an open run); later changes are gone from the world, the ledger keeps the steps |

| `GET /runs/{id}/snapshot` | service, agent, run | what the run changed, kept when it was proposed: rows with before and after, effects, and for a trial the policy's verdict and its checks |
| `GET /compare?a=&b=&ignore=` | service, agent | two runs' snapshots, row by row |
| `GET /spend?days=7` | service | each agent's model spend a UTC day at a time (at most 90 days), beside its policy's `max_cost_usd`, `max_tokens`, `agent_daily_cost_usd` and `over_budget`; calls billed to no agent are `unattributed` |

Every run, listed or alone, has its `mode` (`live`, or a trial's `dry`, `eval`, `replay`) and, from its events,
`held_at` (its first hold), `merged_at` (its last merge) and `undone_at` (its last undo), in ms; null when it has none.

**Client ledger entries.** A framework adapter records its own steps on the run: `POST /runs/{id}/ledger` with one
entry or `{"entries": [...]}` (at most 100). Each has `kind` (`step`, `tool`, `handoff` or `note`), `summary` (up
to 500 characters), and optionally `name`, `ok` (default true), `duration_ms` and `detail` (a JSON object up to 16
KB). They show in the run's ledger beside the server's own entries, with `detail.source = "client"` and the run's
agent as the actor. Answers 201 `{run, recorded}`.

**Checkpoints and restore** rewind a run's data while it is open: name a point with `POST /runs/{id}/checkpoints`,
keep working, then `POST /runs/{id}/restore {"checkpoint": name}` to put the world back there. Both are ledger
entries (`checkpoint`, `restore`). A run can't yet be started from another run's checkpoint (keeping both
timelines): that waits for the engine to fork a world as it was at a moment for an agent.

### A framework's checkpointer: `/threads`

Frameworks that keep their own state between steps (LangGraph's checkpointer) store it on main through
`/agents/v1/threads`, so it outlives the runs. Each caller sees its own threads: an agent's (and its runs'), or the
service key's.

| Route | |
|---|---|
| `PUT /threads/{thread}/checkpoints/{id}` | `{ns?, parent_id?, checkpoint, metadata?, run?}`: store or replace a checkpoint (JSON, up to 4 MB). A run's token records its run |
| `PUT /threads/{thread}/checkpoints/{id}/writes` | `{ns?, task_id, task_path?, writes: [{idx?, channel, kind?, value}]}`: a task's writes after the checkpoint (an index already stored is replaced) |
| `GET /threads/{thread}/checkpoints/{id}?ns=` | one checkpoint with its `writes`; `id` = `latest` for the newest |
| `GET /threads/{thread}/checkpoints?ns=&before=&limit=` | newest first (by id), without writes; without `ns`, every namespace |
| `DELETE /threads/{thread}` | its checkpoints and writes |

### A framework's conversations: `/conversations`

Conversation history (Mastra's threads and messages) is kept on main through `/agents/v1/conversations`, outside
the runs, per caller like checkpoints: an agent's (and its runs'), or the service key's. A message's `content` is
the client's JSON, up to 4 MB; times are milliseconds.

| Route | |
|---|---|
| `PUT /conversations/threads/{id}` | `{resource_id, title?, metadata?, created_at?, updated_at?}`: store or replace a thread (it keeps its `created_at`; moving it to another resource moves its messages) |
| `GET /conversations/threads/{id}` | one thread |
| `GET /conversations/threads?resource_id=&order=created_at\|updated_at&dir=asc\|desc&limit=&offset=` | threads (newest made first by default), with `total` |
| `DELETE /conversations/threads/{id}` | the thread and its messages |
| `POST /conversations/messages` | `{messages: [{id, thread_id, resource_id?, role, kind?, content, created_at?}]}` (up to 500): store or replace; each thread must exist and is marked updated |
| `POST /conversations/messages/query` | `{threads?, resource_id?, ids?, from?, to?, from_exclusive?, to_exclusive?, dir?, limit?, offset?}`: by `created_at`, oldest first by default, at most 1,000 a call, with `total`; at least one of `threads`, `resource_id`, `ids` |
| `POST /conversations/messages/delete` | `{ids}` |

A run started with `"mode": "dry"` (or `eval`, `replay`) is a **trial**: it can't merge, sends nothing and records no
events; proposing it keeps its snapshot, asks its policy what it would decide and discards it. It may have `setup`
and `checks`. See [Dry runs, evals and replay](evals.md).

Undo refuses (409) a run that isn't `merged`, and in postgres mode a run that merged before the engine was attached
again (`reattached`).

## Declared agents

An agent written as a file instead of code: its model, the tables and tools it may use, what starts it, its limits
and its prompt. Forkbase runs the loop (model, tools, model, ... until it answers) inside a job, in a world of its
own, and proposes its changes when it ends, like any agent function. It needs agents on (a Chronos engine).

```markdown
---
name: triage                       # its function's name (letters, digits, _)
description: Triage new claims
model: claude-haiku-5-5            # or connection/model; called through the model gateway
agent: claims_bot                  # the agent its runs belong to (default: its name; made if missing)
policy: small_claims               # that agent's merge policy (optional)
tools:
  - sql: { read: [policies, customers], write: [claims] }
  - action: [email.send]           # sent by Forkbase after the merge
  - fn: [lookup-customer]          # a deployed function, run in its world
  - agent: [fraud_check]           # another declared agent, asked a question
  - mcp: [github__*]               # tools of MCP servers (the tool gateway)
  - account: [google.calendar.*]   # the run's person's linked accounts (see gateway.md)
triggers:
  - table: claims
    on: [insert]
  - event: run.held
  - cron: "@daily"
limits: { max_steps: 8, max_cost_usd: 0.50, timeout_s: 300, max_tokens: 4096 }
temperature: 0.2
output: { schema: ./triage.schema.json }
# chat: { owner_column: user_id }  # people may chat with it (see Chat); not with output
# memory: { scopes: [user, thread], recall: 8 }  # memory tools and recall (see memory.md)
---
You triage new insurance claims. ...
```

```bash
forkbase deploy agents/triage.md                 # named by its frontmatter; sends the schema file it names
forkbase invoke triage --payload '{"claim": 42}' --wait 120
forkbase try triage --payload '{"claim": 42}'    # a dry run; evals and replay work as for any function
```

Over HTTP it is a deploy like any other: `POST /jobs/v1/functions {"name": "triage", "files": {"agent.md": "...",
"triage.schema.json": "..."}}`. The file is checked at deploy (an unknown setting is an error, not ignored); its
`triggers` replace the function's triggers and schedules; `limits.timeout_s` is the job's timeout. The dashboard's
**Agents ▸ Declared agents** page lists them and writes or edits one, as a form or as the file.

**Settings.** Only the frontmatter above: a block of `key: value` lines with lists (`- item` or `[a, b]`) and maps
(`{ k: v }` or indented). Anchors, tags and several documents are refused.

**The loop.** The job's payload is the first message (a string as it is, `{"message": "..."}` as its text, any other
JSON as JSON). Each model call goes to this server's own `/llm/v1` with the run's token, so the run's budgets, the
policy's `models` and the price table apply and its tokens land on the run. Anthropic's format is used for a
connection of kind `anthropic` or a model named `claude-*`; OpenAI's otherwise. It stops when the model answers
without a tool call.

**Tools.**

| Tool | What it does |
|---|---|
| `sql_query` | one SELECT (or WITH) in its world; at most 200 rows and 64 KB back |
| `sql_execute` | one INSERT, UPDATE or DELETE in its world, on its `write` tables only |
| `email_send`, `slack_post`, ... (one per `action`) | queues that effect with `NOTIFY ON MERGE`: sent after the merge, never if it is rejected |
| `fn_<name>` | runs that function as a job in the agent's world (its changes are the agent's, proposed with them) and returns its result |
| `agent_<name>` | asks another declared agent; it reads the world under its own grants and changes nothing |
| `<server>__<tool>` (one per `mcp` tool) | calls that tool through the [tool gateway](gateway.md#tools). A read tool runs at once; a write tool is queued in the run and called after the merge. Only tools also given to its `agent`, approved and on, and allowed by its policy, are offered; an `agent_<name>` it asks sees only read tools |
| `account_list`, `account_read`, `account_write` (with `account`) | the run's person's [linked accounts](gateway.md#in-runs): their list, a read at once (a typed read or `account.request`), and a write queued until the merge. Only the actions its `account` list names, and its policy's `[forkbase.accounts]` allows; its runs must act for a person (a chat turn, or a job started with `act_as`). Not offered to an `agent_<name>` it asks |

Its SQL runs as a database role of its own, `fbagent_<name>_<hash>`, granted SELECT on its `read` tables and INSERT,
UPDATE, DELETE on its `write` tables (write tables are readable too), so any other table is "permission denied".
Row-level security is for people, not for this role: in chronos mode Forkbase adds a policy for the role alone on
each of its tables (`fbagent_<hash>_r` or `_w`), so it reads them whole as in postgres mode. To hold it to one
person's rows, use [chat](chat.md) (a run's `tenant`).
Each call is one statement that starts with a word its tool allows; a second statement, `SET`, `RESET`, `NOTIFY`,
`COPY` and the like are refused before they run. A tool's error goes back to the model to work around; three in a
row stop the run.

**The journal.** Each model call and each tool call is a step of the job (`model.1`, `tool.1.0`, ...). An attempt
that ends early (the provider failed, the server restarted) is tried again and goes on from the last step, without
calling the model or running a tool twice. Each tool call is a `tool` entry in the run's ledger, and the run's end an
`agent` entry (OpenTelemetry `execute_tool` spans under the run's `invoke_agent` span).

**Limits.** `max_steps` (default 20, at most 200) model calls; `max_cost_usd` of the run's model spend, checked
after each call (a 402 from the model gateway stops it too); `timeout_s`; `max_tokens` per call (a reply cut there
fails the run). These end the job without another attempt.

**Its answer.** With `output.schema` (a JSON Schema: `type`, `enum`, `const`, `properties`, `required`,
`additionalProperties`, `items`, `minimum`/`maximum`, lengths, `anyOf`), the answer is read as JSON (in a `` ```json `` fence
or not), checked, and asked for once more if it doesn't fit; it is the job's result. Without one, the
result is the answer's text.

**Chat.** With `chat:`, your app's people can talk to it in threads, each turn run as the person and held to their
rows: see [Chat](chat.md).

## Policies as code

Write one file per policy in `agents.policies` (default `policies/` beside `forkbase.toml`). The file name is the
policy name. Forkbase applies every file when it starts: new files make policies, changed files change them, and a
rule removed from a file is removed from the policy. Policies the engine has that no file names are left alone.

The dashboard's **Agents, Policies** page edits the same files: saving writes `<name>.toml` and applies it at once (a
file the engine refuses is put back as it was), and **Try** checks an open or held run's world against the text in
the editor without merging anything. From a server: `PUT /agents/v1/policies/<name> {"toml": "..."}`,
`POST /agents/v1/policies/check {"run": "<id>", "toml": "..."}` (or `"name"` for a policy as it is), and
`DELETE /agents/v1/policies/<name>` (not the default policy, nor one an agent keeps to).

```toml
# policies/support.toml: a support bot fixing tickets
tables = ["tickets", "ticket_notes"]   # it may change nothing else
max_rows = 20
max_deletes = 0
review_columns = ["tickets.assignee"]
```

```toml
# policies/money.toml: an agent near payments
max_deletes = 0
review_tables = ["payments", "refunds", "payouts"]
check_reads = true
max_age = "30m"
```

A file's `[forkbase]` table holds rules Forkbase checks itself before the engine's: `[forkbase.actions]` lists where
the `slack.post`, `email.send` and `http.request` actions a run queues may go, and `invalid_effects` says whether an
invalid one holds the run ([gateway](gateway.md#actions-in-policies)); `models`, `max_cost_usd`, `max_tokens`,
`agent_daily_cost_usd`, `over_budget` and `require_run` limit the models a run calls through Forkbase and what they
cost ([gateway](gateway.md#budgets-in-policies)).

### Policy rules

A merge that breaks any rule is **held** for a person. A rule left out doesn't limit.

| Rule | Value | Holds a merge when |
|---|---|---|
| `max_rows` | number | it changes more rows than this |
| `max_deletes` | number | it deletes more rows than this |
| `rows_per_hour` | number | the agent's merges changed more rows than this in the last hour, this one included |
| `deletes_per_hour` | number | the same, for deletes |
| `confirm_deletes_over` | number | it deletes more than this; the approver must confirm the count |
| `max_age` | `"1h"`, `"30 minutes"` | the run was forked longer ago than this |
| `tables` | list of tables | it changes a table not in the list |
| `review_tables` | list of tables | it changes any table in the list |
| `review_columns` | list of `table.column` | it changes any of these columns, even in one row |
| `schema` | `true`/`false` (default false) | `false` and it changes a table's shape, a view, function, sequence, schema or type |
| `overwrite` | `true`/`false` (default false) | `false` and it overwrites rows changed in the data since the fork |
| `critical` | `true`/`false` (default false) | `false` and it changes a column marked critical in the engine |
| `check_reads` | `true`/`false` (default false) | `true` and rows it read changed since the fork (it decided on state that's gone) |
| `max_effects` | number | it queues more side effects than this |
| `effects_per_hour` | number | the agent's merges queued more effects than this in the last hour |
| `review_channels` | list of channels | it queues an effect on one of these channels |

The default policy, `agents.default_policy` (`forkbase_default`), is made with `max_deletes = 0` unless a file of that
name says otherwise. `GET /agents/v1/policies` (service key) lists every policy with its rules.

`[forkbase.memory]` holds a run for the memories it writes (`max_writes`, `max_forgets`, `review_shared`,
`review_kinds`) and limits what it writes and reads (`allow_apps`, `read_agents`): see
[memory.md](memory.md#memory-in-runs). A reviewer sees those memories in the run's **Memory** tab, and
`GET /memory/v1/runs/{run}` lists them.

In chronos mode every policy also lists Forkbase's own tables in `review_tables`, and Forkbase never approves those
holds: agents cannot change sign-ins, files or other agents behind your back.

## Guardrails

The full guide, with every detector, recipes and the API: [Guardrails](guardrails.md).

Policy rules judge what a run merges. Guardrails judge what it says and does on the way: what it sends models and
what comes back, the arguments of the tools it calls, and checks run in its world before the merge. They live in the
same policy file, under `[forkbase.guardrails]`, and apply to every agent on that policy. Nothing is sent to the
engine.

```toml
# policies/support.toml
max_rows = 50

[forkbase.guardrails]
pii = { input = "redact", output = "hold" }       # or one action for both: pii = "redact"
secrets = "block"                                 # API keys, private keys, tokens
terms = { words = ["project falcon"], output = "block" }
injection = "hold"                                # instructions hidden in tool results
streams = "refuse"                                # see below
checks = [{ name = "no_big_refunds", sql = "select id from refunds where amount > 500" }]
on_check_fail = "hold"                            # or "reject"
max_model_calls = 40                              # per run
max_tool_calls = 20                               # per run
max_runs_per_hour = 30                            # per agent, live runs only

[forkbase.guardrails.tools.stripe__create_refund]
amount = "<= 500"                                 # <, <=, >, >=, ==, !=
currency = ["usd", "eur"]                         # one of
reason = { max_length = 200, match = "^[a-z ]+$" }
```

Each content check takes an action:

| Action | What happens |
|---|---|
| `flag` | recorded, nothing else |
| `redact` | the match is replaced by `[REDACTED:<what>]` before the model sees it (input) or the agent does (output) |
| `hold` | the call goes through; the run is held for a person when it is proposed, with the finding as a reason |
| `block` | the call is refused: `403 guardrail_blocked`, and the provider never sees it (input) or the agent never gets the answer (output) |

| Check | Finds |
|---|---|
| `pii` | email addresses, phone numbers, card numbers (Luhn-checked), US SSNs, Aadhaar numbers (Verhoeff-checked); `kinds = ["email", ...]` picks some |
| `secrets` | private keys, AWS, Anthropic, OpenAI, Stripe, GitHub, Slack and Google keys, Forkbase tokens, JWTs |
| `terms` | your words and phrases, whole words, any case; a list blocks both ways |
| `injection` | "ignore previous instructions", "reveal your system prompt", jailbreak phrases, chat-template tokens and the like, in tool results only (not in what your own code writes); `redact` is not allowed |

Model calls (`/llm/v1`) are checked both ways, Anthropic and OpenAI shapes alike. A streamed answer goes out as it
comes, so it can't be redacted or blocked: findings in it hold the run instead. With `streams = "refuse"`, a policy
that checks or rewrites answers refuses streamed calls (`400 guardrail_stream`).

Tool calls through the tool gateway are checked against `tools`; a breaking call is refused (`403 guardrail_blocked`),
and a write tool staged for after the merge is checked again when it is sent. `max_model_calls` and `max_tool_calls`
refuse calls past the limit (`429 guardrail_limit`); `max_runs_per_hour` refuses `POST /runs` the same way.

`checks` are `select` queries run in the run's world when it is proposed: any row found holds the run (or rejects it,
`422 guardrail_rejected`, with `on_check_fail = "reject"`). A dry run or eval reports what they would do without
merging.

Every finding is kept in `agents.guardrail_hits` and the run's ledger (`kind = "guardrail"`), without the value
found: a sample keeps two characters and the length. `GET /agents/v1/guardrails/hits?run=&agent=&kind=&action=`
lists them; `GET /agents/v1/guardrails` lists each policy's guardrails; `PUT /agents/v1/guardrails/{policy}`
`{"guardrails": {...}}` rewrites the section in the file, keeping the rest of it and its comments (admins);
`POST /agents/v1/guardrails/test` `{"policy" | "guardrails", "text", "dir"?, "from_tool"?, "tool"?, "arguments"?}`
tries them on text or a tool call without saving. The dashboard's **Agents, Guardrails** page does all of this.

## Approvals

A held run reaches people three ways:

1. **The dashboard**: Agents, Approvals. Each held run with its intent, reasons, rows, SQL and counts.
2. **Slack**: the [Slack app](gateway.md#slack-approvals) posts each held run with Approve and Reject, which decide
   as the linked team member. Or, for a link only, set `agents.slack_webhook_url` (or `FORKBASE_SLACK_WEBHOOK_URL`)
   to an incoming-webhook URL.
3. **Email**: list addresses in `agents.approver_emails`. Uses the [auth email settings](auth.md#email).

Slack messages and emails carry a signed link to a page (`/agents/v1/approvals/{token}`) that shows the rows and
has Approve and Reject buttons. A link works only for its run, only while the run is held.

A held run that nobody decides within `agents.hold_ttl_s` (seven days) is discarded.

## Webhooks and events

Everything that happens to a run is an **event**. `GET /agents/v1/events` (service key) lists them, oldest first:
`?run=` one run's, `?limit=` up to 1000 a page (100). Each page has `next`, a cursor (`<created_at>:<id>`): pass it as
`?after=` for the page after it, so events made in the same millisecond are neither skipped nor repeated. An empty
page gives back the cursor it was asked with, to poll again. A bare time in ms (`?after=1733140000000`) still works and
means after that whole millisecond.

| Event | When |
|---|---|
| `run.created` | a run started |
| `run.merged` | a run's changes reached the data |
| `run.held` | a policy held a run |
| `run.conflict` | a proposal hit a conflict |
| `run.rejected` | a person rejected a held run |
| `run.discarded`, `run.expired` | a world was thrown away |
| `run.undone` | a merged run was undone |
| `memory.applied` | a merged run's memory changes were applied |
| `effect.<channel>` | a side effect a merge queued, delivered after the merge landed |
| `job.succeeded`, `job.failed` | a job ended (see [Jobs](jobs.md)) |
| `account.linked`, `account.unlinked` | a person linked or unlinked their own account (see [Gateway](gateway.md#peoples-own-accounts)) |
| `account.needs_relink` | a provider refused an account's refresh: the person links it again |

Subscribe a URL:

```bash
curl -X POST $URL/agents/v1/webhooks -H "authorization: Bearer $SERVICE" -H "content-type: application/json" \
  -d '{"url": "https://example.com/hooks/forkbase", "events": ["run.held", "run.merged"]}'
# 201 {"id": "...", "url": "...", "events": [...], "secret": "whsec_..."}
```

`events` takes names, `run.*`, `effect.*` or `*`. `GET /webhooks` lists, `DELETE /webhooks/{id}` removes.

Every delivery is a JSON `POST` signed in a `forkbase-signature` header:

```
forkbase-signature: t=1733140000,v1=<hex HMAC-SHA256 of "<t>.<raw body>" with the whsec_ secret>
```

Check it before trusting a delivery:

```ts
import { createHmac, timingSafeEqual } from "node:crypto";
function verify(body: string, header: string, secret: string) {
  const { t, v1 } = Object.fromEntries(header.split(",").map((p) => p.split("=")));
  if (Math.abs(Date.now() / 1000 - Number(t)) > 300) return false;          // older than 5 minutes
  const want = createHmac("sha256", secret).update(`${t}.${body}`).digest("hex");
  return timingSafeEqual(Buffer.from(want), Buffer.from(v1));
}
```

The body is `{"id", "type", "run", "created_at", "data"}`: `run` is the id of the run it is about (`run_...`), or null.

A failed delivery (not 2xx) is retried with backoff.

### Side effects that wait for the merge

An agent's world can queue a side effect (an email, a payment call) with the engine's `NOTIFY ON MERGE`. It is sent
as an `effect.<channel>` event only once the merge lands, never for a run that was held and rejected or discarded.
Its `run` is the run that queued it, and its `data` is `{"id", "channel", "payload", "world", "approved"}`.
`max_effects`, `effects_per_hour` and `review_channels` put effects under policy too.

Three channels Forkbase performs itself, with a [connection](gateway.md) that keeps the key: `slack.post`,
`email.send` and `http.request`. Their payloads are checked when the run is proposed, a policy's
`[forkbase.actions]` lists where they may go (anything else holds the run), the approval view shows each one, and
`GET /runs/{id}` shows what was sent. See [Gateway: actions](gateway.md#actions).

## Postgres mode details

- The engine attaches to your `public` tables that have a primary key, at the first run.
- It refreshes its copy from Postgres every `agents.refresh_every_s` (60 s).
- A merge is written back to Postgres in one transaction, checked against the rows as they are now.
- A table made later is picked up by attaching again, once no run is open. Runs merged before a re-attach can't be
  undone.
- Tables without a primary key are invisible to agents.

## Chronos mode details

- Agents read Forkbase's own tables (`auth`, `storage`, `agents`, `jobs`, `mcp`) masked, and every change to them is
  held for a person, who Forkbase never stands in for.
- Merges can be undone for `agents.undo_window` (`"7 days"`).
- Table triggers and realtime don't see merged rows: react to `run.merged` events instead.
