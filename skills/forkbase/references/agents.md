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
  data from an agent; give the agent only the tables it may read, or a policy with `tables`.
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

| `GET /runs/{id}/snapshot` | service, agent, run | what the run changed, kept when it was proposed: rows with before and after, effects, and for a trial the policy's verdict and its checks |
| `GET /compare?a=&b=&ignore=` | service, agent | two runs' snapshots, row by row |

A run started with `"mode": "dry"` (or `eval`, `replay`) is a **trial**: it can't merge, sends nothing and records no
events; proposing it keeps its snapshot, asks its policy what it would decide and discards it. It may have `setup`
and `checks`. See [Dry runs, evals and replay](evals.md).

Undo refuses (409) a run that isn't `merged`, and in postgres mode a run that merged before the engine was attached
again (`reattached`).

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

In chronos mode every policy also lists Forkbase's own tables in `review_tables`, and Forkbase never approves those
holds: agents cannot change sign-ins, files or other agents behind your back.

## Approvals

A held run reaches people three ways:

1. **The dashboard**: Agents, Approvals. Each held run with its intent, reasons, rows, SQL and counts.
2. **Slack**: set `agents.slack_webhook_url` (or `FORKBASE_SLACK_WEBHOOK_URL`) to an incoming-webhook URL.
3. **Email**: list addresses in `agents.approver_emails`. Uses the [auth email settings](auth.md#email).

Slack messages and emails carry a signed link to a page (`/agents/v1/approvals/{token}`) that shows the rows and
has Approve and Reject buttons. A link works only for its run, only while the run is held.

A held run that nobody decides within `agents.hold_ttl_s` (seven days) is discarded.

## Webhooks and events

Everything that happens to a run is an **event**. `GET /agents/v1/events` (service key) lists them.

| Event | When |
|---|---|
| `run.created` | a run started |
| `run.merged` | a run's changes reached the data |
| `run.held` | a policy held a run |
| `run.conflict` | a proposal hit a conflict |
| `run.rejected` | a person rejected a held run |
| `run.discarded`, `run.expired` | a world was thrown away |
| `run.undone` | a merged run was undone |
| `effect.<channel>` | a side effect a merge queued, delivered after the merge landed |
| `job.succeeded`, `job.failed` | a job ended (see [Jobs](jobs.md)) |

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

A failed delivery (not 2xx) is retried with backoff.

### Side effects that wait for the merge

An agent's world can queue a side effect (an email, a payment call) with the engine's `NOTIFY ON MERGE`. It is sent
as an `effect.<channel>` event only once the merge lands, never for a run that was held and rejected or discarded.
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
