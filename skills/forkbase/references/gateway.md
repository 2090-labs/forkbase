<!-- Generated from docs/gateway.md by docs/build-llms.sh: edit that file, not this one. -->

# Gateway: connections, actions and models

The gateway (`/gateway/v1`, and `/llm/v1` for models) holds what agents use through Forkbase instead of holding it
themselves:

- **Connections:** each credential once (Slack, SMTP, an HTTP API, a model provider, an MCP server), sealed, by name.
- **Actions:** a Slack post, an email or an HTTP request that a run queues in its world and Forkbase sends **only
  after the run merges**: never for a rejected, discarded or expired run, and checked against the policy before.
- **[Slack approvals](#slack-approvals):** held runs posted to a channel, where a linked team member approves or
  rejects them as themself.
- **[Models](#models):** calls to Anthropic, OpenAI or an OpenAI-compatible server with the run's token, within the
  policy's models and budgets, with tokens and cost counted on the run.

Every route takes the service key. In the dashboard, admins manage connections (**Settings, Connections**) and anyone
sees actions (**Agents, Actions**); operators may retry or dismiss a failed action.

## Connections

```sh
curl -X POST $FORKBASE_URL/gateway/v1/connections -H "apikey: $SERVICE_KEY" -H "content-type: application/json" -d '{
  "name": "slack", "kind": "slack",
  "secret": { "bot_token": "xoxb-..." },
  "meta": { "default_channel": "#claims" }
}'
```

A name is a lowercase letter then 1 to 40 lowercase letters, digits or `_`. Each kind takes a fixed set of fields;
an unknown field is refused, so a secret under the wrong name is never stored in the clear.

| `kind` | `secret` | `meta` |
|---|---|---|
| `slack` | `bot_token` (`chat:write`), `signing_secret`?, `app_token`? ([approvals](#slack-approvals)) | `team_id`?, `default_channel`?, `approvals_channel`?, `base_url`? (`https://slack.com/api`) |
| `smtp` | `password`? | `host`, `port`, `from` (`Ops <ops@yourco.com>`), `username`?, `tls`? (`starttls` default, `tls`, `none`) |
| `http` | `header_value` (`Bearer ...`) | `base_url`, `header_name`? (`Authorization`), `allow_private`? |
| `anthropic` | `api_key` | `base_url`? (`https://api.anthropic.com`), `allow_private`? |
| `openai` | `api_key` | `base_url`? (`https://api.openai.com`), `organization`?, `allow_private`? |
| `openai_compatible` | `api_key`? | `base_url`, `organization`?, `allow_private`? |
| `mcp` | `bearer_token`? | `url`, `allow_private`? |
| `oauth_google` | `client_secret` | `client_id`, `scopes`? ([accounts](#peoples-own-accounts)) |
| `oauth_microsoft` | `client_secret` | `client_id`, `tenant`? (`common`), `scopes`? |
| `oauth_github` | `client_secret` | `client_id`, `scopes`?, `api_base_url`? (GitHub Enterprise) |
| `oauth_slack` | `client_secret` | `client_id`, `user_scopes`? |
| `oauth2` | `client_secret` | `client_id`, `auth_url`, `token_url`, `api_base_url`, `userinfo_url`?, `revoke_url`?, `scopes`?, `pkce`? (`true`) |

- **Sealed.** Secret fields are sealed with a key made from the instance's secret. No response, log, ledger entry
  or audit row holds them: reads show `secret_hint`, `"••••"` and the last 4 characters.
- **Read:** `GET /connections` lists them with `used_by` (bound functions, policies whose `http.request` actions
  name them, actions not sent yet that name them) and `last_used_at`.
- **Change:** `PATCH /connections/{name} {meta?, secret?}`: meta fields given replace theirs (`null` removes one); a
  `secret` replaces the whole secret. Actions read a connection when they are sent, so a rotated key is used at once.
- **Delete:** `DELETE /connections/{name}` answers 409 with `used_by` while something uses it, unless `?force=true`.
- **Test:** `POST /connections/{name}/test` makes one cheap call (Slack `auth.test`, SMTP `NOOP`, `HEAD base_url`,
  `GET /v1/models`, MCP `initialize`) within 10 s and answers `{ok, detail}`. The detail never repeats what the far
  end sent beyond a status.
- **Private addresses.** Before a request, its host is resolved and every address checked; loopback, private,
  link-local (`169.254.169.254`), unique-local and similar addresses are refused, and the request goes to the
  checked address (a second lookup can't move it). `allow_private: true` on a connection (a local Ollama, a service
  on your network) or `gateway.allow_private_urls` lets them through. Redirects are never followed.

### People's own accounts

Setting up each provider's app, and Google's verification: [People's accounts](accounts.md).

An OAuth connection is an app your users link their own Google, Microsoft, GitHub or Slack account through (or an
account at any OAuth 2 server, with `oauth2`). Register the app at the provider with this redirect URI:
`<auth.external_url>/gateway/v1/accounts/callback`. Its `scopes` are the most a person may grant; Google's take their
short names (`calendar.events`, `gmail.compose`), Microsoft's Graph names (`Mail.Send`). The OAuth kinds also take
`auth_url`, `token_url`, `userinfo_url` and `revoke_url` to replace their provider's.

```ts
// in your app, for the signed-in person
const res = await fetch(`${FORKBASE_URL}/gateway/v1/accounts/link`, {
  method: "POST",
  headers: { apikey: ANON_KEY, authorization: `Bearer ${session.access_token}`, "content-type": "application/json" },
  body: JSON.stringify({ provider: "google", scopes: ["calendar.events"], redirect_to: "https://myapp.com/settings" }),
});
window.location.href = (await res.json()).url; // consent at Google, back to Forkbase, then to redirect_to
```

- **Link.** `POST /gateway/v1/accounts/link {provider, scopes?, redirect_to?}` with the person's token (or the service
  key and `user_id`) answers `{url, scopes, expires_at}`: the provider's consent URL, with PKCE and a sealed `state`
  that works once, for 10 minutes. Scopes beyond the app's are refused. `redirect_to` must be under `auth.site_url`
  or `auth.redirect_urls`, as for sign-in.
- **Back.** The provider sends the browser to the callback; Forkbase exchanges the code, reads who the account is and
  the scopes the provider granted, and shows a page asking the person to confirm: "Link the Google account
  ann@gmail.com to ann@acme.com?" Only on **Link** does it keep the tokens sealed and send the browser on to
  `redirect_to` with `?account=<id>&provider=<name>` (or `?error=&error_description=`, `error=cancelled` on
  **Cancel**). The page is there because a consent URL sent to someone else would otherwise link *their* account to
  the sender; it can't be framed and its form works once, for 5 minutes. Linking the same account again replaces its
  tokens and keeps its id. Event: `account.linked`.
- **Read.** `GET /gateway/v1/accounts` lists a person's own (the service key: anyone's, `?user_id=`): provider,
  account (email or login), granted scopes, `status`, `linked_at`, `last_used_at`. Never a token.
- **Tokens.** Forkbase refreshes a token that expires within a minute before it uses it, one refresh at a time. A
  refresh the provider refuses marks the account `needs_relink` (event `account.needs_relink`); the person links
  it again. `POST /gateway/v1/accounts/{id}/test` asks the provider who the account is, with a token good now.
- **Unlink.** `DELETE /gateway/v1/accounts/{id}` revokes the grant at the provider (Google, GitHub, Slack, an
  `oauth2` server with `revoke_url`; Microsoft has no revocation endpoint), then deletes it. Event:
  `account.unlinked`. Deleting a person deletes their accounts.
- Tokens are sealed with a key made from the instance's secret, like connections' secrets (the vault's key rotation
  doesn't touch either).

#### In runs

An account is used only in a run that acts for its own person: a run started with `act_as` (the person's access
token, or the service key's role and settings), and only under a policy that lets it. A run for Bob never reaches
Alice's account, whoever's key started it.

```toml
# policies/assistant.toml
[forkbase.accounts]
providers = ["google"]            # the OAuth connections whose accounts its runs may use
read = ["account_request"]        # reads made at once
write = ["account.http"]          # writes that merge with the run, sent after it
review = []                       # writes allowed, but the run is held for a person
max_writes = 5                    # more account writes in one run: held
external_recipients = "review"    # typed email actions to another domain: held (from 0.12)
```

Without the table a run uses no account. A pattern may end in `*` (`google.calendar.*`).

- **Read at once.** `POST /gateway/v1/accounts/request {run, provider, account?, path}` with the run's token (or its
  agent's, or the service key): a GET of `path` under the provider's API with the person's account. The answer is
  `{status, body, truncated, account, untrusted: true, injection}`: the provider's status and body, cut to
  `gateway.account_max_read_bytes` (64 KB), and the prompt-injection patterns the text holds (an email saying
  "ignore previous instructions" is marked, not dropped; a policy with `injection` in its guardrails also records
  it). The ledger keeps the path (without its query) and the status, never the content. A read counts toward the
  guardrails' `max_tool_calls`.
- **Write after the merge.** A run queues `account.http` like any action:
  `NOTIFY ON MERGE "account.http", '{"provider": "google", "method": "POST", "path": "/gmail/v1/users/me/drafts", "body": {...}}'`
  (`account` names one when the person has several at that provider). At propose the write is checked: the policy's
  providers, `write` and `review`, `max_writes`, and that the run's person has that account, linked and usable. The
  approval view shows each one's `acts_as` (the account's id and who it is at the provider). After the merge the
  executor sends it with a token good now; `GET /gateway/v1/actions` shows the provider's status and the id it gave,
  never the body. A refusal (a 4xx) fails it; a server error or a 429 is tried again on `gateway.retry_waits_s`.
- **Limits.** `gateway.account_calls_per_minute` (60) per person and provider, reads and writes together, on each
  server: a read past it is refused (429, `retry_after_s`), a write waits for the next minute.

**As tools.** A run that acts for a person gets three MCP tools on `/mcp` (with the run's token) and in the SDKs'
toolkit (the `accounts` group, on by default): `account_list` (the person's accounts, without tokens),
`account_read` (`{action, args}` for a typed read, or `{provider, path}`) and `account_write` (`{action, args}`: a
typed write or `account.http`, queued with `NOTIFY ON MERGE` and sent after the merge). A declared agent offers them
when its file lists `tools: - account: [google.calendar.*, account.request]`, and only for those actions. The
policy's table still decides: a tool doesn't widen it.

From an app, `fb.accounts` in every SDK wraps the routes: `link`, `list`, `get`, `unlink`, `test`, `request`.

#### Typed actions

Typed actions check their arguments, make one request, and keep a small result: a write keeps the ids and links the
provider gives back, a read a short shape a model can use. A typed read is `POST /gateway/v1/accounts/request {run,
action, args}`; a typed write is an effect on its own channel, `NOTIFY ON MERGE "google.gmail.send", '{...}'`, sent
after the merge. `provider` in the args names the OAuth connection (default: the family's name: `google`,
`microsoft`, `github`, `slack`), and it must be of that family's kind (`oauth_google`...); `account` picks one of the
person's accounts there. The policy names them in `read`, `write` and `review` (`google.calendar.*` for a family).

| Action | Kind | Arguments | Keeps |
|---|---|---|---|
| `google.gmail.send` | write | `to`, `cc?`, `subject`, `text` | `id`, `threadId` |
| `google.gmail.draft` | write | `to`, `cc?`, `subject`, `text` | `id` |
| `google.calendar.create_event` | write | `summary`, `start`, `end` (RFC 3339, or a date for all day), `description?`, `location?`, `attendees?`, `calendar?` | `id`, `htmlLink` |
| `google.calendar.update_event` | write | `event_id`, and any of the above | `id`, `htmlLink` |
| `google.calendar.delete_event` | write | `event_id`, `calendar?` | |
| `microsoft.mail.send` | write | `to`, `cc?`, `subject`, `text` or `html` | |
| `microsoft.calendar.create_event` | write | `summary`, `start`, `end`, `time_zone?` (UTC), `description?`, `location?`, `attendees?` | `id`, `webLink` |
| `github.create_issue` | write | `repo` (`owner/name`), `title`, `body?`, `labels?` | `number`, `html_url` |
| `github.comment` | write | `repo`, `number`, `body` | `id`, `html_url` |
| `github.create_pr` | write | `repo`, `title`, `head`, `base`, `body?`, `draft?` | `number`, `html_url` |
| `slack.post_as_user` | write | `channel`, `text`, `thread_ts?` | `ts`, `channel` |
| `google.calendar.list_events` | read | `time_min?`, `time_max?`, `q?`, `max?` (20, up to 50), `calendar?` | `events`: id, summary, start, end, location, organizer, attendees, description, link |
| `google.gmail.search` | read | `q` (Gmail's search), `max?` (10) | `messages`: id, thread, subject, from, date, snippet |
| `microsoft.mail.search` | read | `q`, `max?` (10, up to 25) | `messages`: id, subject, from, received, preview, link |
| `microsoft.calendar.list_events` | read | `start`, `end`, `max?` | `events`: id, summary, start, end, time zone, location, organizer, attendees, link |
| `github.list_issues` | read | `repo`, `state?` (open, closed, all), `labels?`, `max?` (20, up to 100) | `issues`: number, title, state, author, labels, pull_request, url, updated |

`external_recipients = "review"` (the default) holds a run whose email or invitation (`to`, `cc`, `attendees`) goes
to an address outside the domain of the account it acts as; `"allow"` lets it merge. A draft isn't sent, so it isn't
held for its recipients.

### Functions

A function sees a connection only if it is bound to it: deploy with `"connections": ["slack", "billing"]` and each
attempt gets `FORKBASE_CONNECTION_SLACK`, `FORKBASE_CONNECTION_BILLING`: the connection's fields (secret and meta,
with `kind` and `base_url`) as JSON, read when the attempt starts. An unbound connection isn't there.

```ts
const billing = JSON.parse(process.env.FORKBASE_CONNECTION_BILLING!);
await fetch(`${billing.base_url}/refunds`, { method: "POST", headers: { [billing.header_name ?? "Authorization"]: billing.header_value } });
```

Binding hands the key to the function's code: it is trusted code, run as this server's user, not a sandbox. An
agent outside the server (an MCP client, a remote agent with a run token) never gets a key this way. Prefer actions,
which leave the key in Forkbase.

## Actions

In its world, an agent queues an action with `NOTIFY ON MERGE` on one of three channels:

```sql
notify on merge "slack.post", '{"channel": "#claims", "text": "Claim 42 approved"}';
notify on merge "email.send", '{"to": ["ada@yourco.com"], "subject": "Claim 42", "text": "Approved."}';
notify on merge "http.request", '{"connection": "billing", "method": "POST", "path": "/refunds", "body": {"claim": 42}}';
```

| Channel | Payload | Result |
|---|---|---|
| `slack.post` | `channel`, `text`, `blocks`?, `thread_ts`?, `connection`? | `{ts, channel}` |
| `email.send` | `to` (an address or up to 20), `subject`, `text`, `html`?, `connection`? | `{message_id}` |
| `http.request` | `connection`, `path`, `method`? (`POST`), `body`?, `headers`? | `{status, body}` (body cut at 4 KB) |

- `connection` defaults to the only connection of that kind (`slack`, `smtp`); none or several fail the action.
  `http.request` always names its `http` connection and reaches only paths under its `base_url`: no other host, no
  `..`, no `//`. It carries `Idempotency-Key: <effect id>`, and the connection's header, which a payload can't set.
- Email addresses are taken strictly (`local@domain`, no names, brackets, commas or line breaks); a subject has no
  line break.
- **When.** Nothing goes out while the run is open or held. When it merges, the engine releases the effect and
  Forkbase keeps it as an action, sent within a second or two. A rejected, discarded or expired run's actions are
  dropped (a rejected one's ledger says `effect.dropped`). Every action is also an `effect.<channel>` event, as before.
- **Retries.** A server error, a timeout or a 429 is tried again after 1 min, 5 min, 30 min, 2 h and 6 h
  (`gateway.retry_waits_s`); a 429's `Retry-After` is used instead, up to an hour. A refusal (a 4xx, Slack's
  `channel_not_found`, an invalid payload, a missing connection) fails it at once. `POST /actions/{id}/retry` sends
  a failed one again with its tries started over; `POST /actions/{id}/dismiss` sets it aside.
- **At least once.** If the server stops between the call and its record, the action is tried again: a Slack post or
  an email may then arrive twice; an HTTP receiver can drop the repeat by its `Idempotency-Key`.
- **Undo.** Undoing a merged run cancels its actions not sent yet. The ones already sent stay sent: the undo answer
  lists them (`actions_sent`), so whoever undid it can follow up.
- **On the run.** `GET /agents/v1/runs/{id}` has `actions`: before the merge, what it queued with a one-line
  `summary` and any `problem`; after, each action's `status`, `attempts` and `result`. The approval page and the
  dashboard's run view list them, so approving a run is approving what it sends. The [ledger](observability.md)
  records `action.queued`, `action.done`, `action.retry`, `action.failed` and `effect.dropped`.
- `GET /gateway/v1/actions?status=&run=&limit=` lists actions, newest first; `status` is `pending`, `running`,
  `done`, `failed`, `dismissed` or `cancelled`.

For managed SaaS projects the [hosted action rules](SAAS.md#hosted-agent-actions) also apply. They require explicit targets for unattended delivery, keep only the HTTP status in the action result and restrict connection destinations.

### Actions in policies

A policy file's `[forkbase]` table holds rules Forkbase checks itself (the engine never sees them):

```toml
# policies/claims.toml
max_rows = 20

[forkbase]
invalid_effects = "hold"          # the default; "allow" lets an invalid payload merge (its action then fails)

[forkbase.actions]
"slack.post" = ["#claims", "#ops"]
"email.send" = ["*@yourco.com", "finance@partner.com"]
"http.request" = ["billing:POST /refunds", "billing:* /refunds/*"]
```

When a run is proposed, every action it queued is checked. An invalid payload, or a target its channel's list
doesn't name, **holds the run** for a person with the reason (`slack.post to #random isn't in the policy's
actions`); approving it merges no more than what was held. On standalone servers without `[forkbase.actions]` every target is allowed;
with it, a channel it doesn't list allows none. Slack channels match as written (case aside), emails by address or
`*@domain`, HTTP requests as `<connection>:<METHOD> <path>` (`*` for any method, a trailing `*` for a path prefix,
the query left out). The engine's own rules (`max_effects`, `effects_per_hour`, `review_channels`) still apply.

### Turning actions off

`gateway.actions` is `auto` (the default), `on` or `off`. With `auto`, Forkbase doesn't send these three channels
while a webhook listens for them (`*`, `effect.*` or the channel's own event): a consumer of your own would send them
twice. Effects queued before the first start of a version with actions are never sent. With actions off, the three
channels are events only, as other channels are.

## Slack approvals

A Slack app of your own posts every held run to a channel with **Approve** and **Reject**. A click decides as the
team member that Slack account is linked to: the same approve and reject as the dashboard, with the member's email as
the run's `decided_by` and an entry in the audit log. It uses Slack's Socket Mode, so the server needs no public URL.

1. **Make the app.** `GET /gateway/v1/slack/manifest?name=Forkbase` (or **Settings, Slack**, Download the manifest) is
   a manifest for **Create New App, From a manifest** at api.slack.com/apps: a bot with `chat:write`,
   `chat:write.public` and `users:read`, interactivity on, Socket Mode on. Install it to your workspace.
2. **Give Forkbase its tokens.** A `slack` connection with `bot_token` (the Bot User OAuth Token, `xoxb-`),
   `app_token` (an App-Level Token with `connections:write`, `xapp-`) and `approvals_channel` (`#approvals`, or a
   channel id). Invite the app to the channel if it is private.
3. **Link people.** Each member presses **Get my link code** in **Settings, Slack** (`POST /gateway/v1/slack/link`,
   which needs a member's own sign-in), clicks Approve or Reject on any message, and pastes the code when Slack asks.
   A code works once, for 15 minutes.

What it checks:

- Only accounts of the app's own workspace decide (not Slack Connect users), and never guests: linking asks Slack
  (`users.info`) and refuses restricted accounts.
- Only enabled operators and admins decide. A viewer can link, and their click is refused with a note only they see.
  A disabled or removed member's link stops working at once.
- Reject asks why; the reason is kept with the run.
- Every click, link and refusal goes in the audit log (method `SLACK`).
- A message lists the tables and row counts, the actions sent on merge, the policy's reasons and the cost so far.
  When a run has more than fits (over 10 tables or actions, or a long action), the message offers only **Open in
  Forkbase**, so nobody approves what they couldn't see.
- Each held run is posted once, whichever server sees it first; once it is decided anywhere (Slack, the dashboard, an
  approval link) or expires, its message is replaced with what happened and who decided, without buttons.
- Slack may send an interaction twice; each is handled once.

Without `app_token`, held runs are still posted, with only **Open in Forkbase**. With an approvals channel set, the
old incoming webhook (`agents.slack_webhook_url`) isn't sent too.

| Route (service key; admins in the dashboard) | |
|---|---|
| `GET /gateway/v1/slack` | the app's state (`connected`), its channel, the linked accounts, the latest messages |
| `GET /gateway/v1/slack/manifest?name=` | the app's manifest |
| `POST /gateway/v1/slack/link` | the calling member's link code (`{code, expires_at, role, decides}`); any member may call it |
| `POST /gateway/v1/slack/test` | a message to the approvals channel |
| `DELETE /gateway/v1/slack/users/{slack_user}` | unlinks a Slack account |

## Tools

Agents call the tools of other MCP servers through Forkbase: GitHub, Linear, an internal service. Forkbase holds the
server's token, shows each agent only the tools it was given, pins every tool's definition, and calls a tool that
changes things only after the agent's run merges.

1. **Add the server.** A connection of kind `mcp` with its `url` (Streamable HTTP) and, if it needs one, its
   `bearer_token`. A private address is refused unless the connection sets `allow_private`.
2. **Sync it.** `POST /gateway/v1/mcp-servers/{name}/sync` (or **Agents, Tools**, Sync now) lists its tools; Forkbase
   syncs each server again every 6 hours by itself. A tool is named `<server>__<name>` (`github__create_issue`).
3. **Review each tool.** A new tool starts turned off, as a write tool. An admin reads its definition, says whether it
   reads or writes (`kind`), and approves it: `PATCH /gateway/v1/tools/{id} {"approve": true, "kind": "read",
   "enabled": true}`.
4. **Give it to agents.** `PUT /gateway/v1/agents/{name}/tools {"tools": ["github__create_issue", ...]}`. An agent's
   policy may narrow what it can use further:

```toml
[forkbase]
tools = ["github__*", "linear__search_issues"]   # *, an id, or a prefix ending in *
```

**Pinning.** Approving copies the definition (its description, schemas and annotations, hashed over canonical JSON),
and agents only ever see that copy. When a sync finds a tool's definition changed upstream, the tool is turned off:
it leaves every agent's list and calls to it fail until an admin compares the two and approves the new one. A
description is text the model reads, so a server can't slip new instructions to your agents. A tool the server stops
listing is `gone` and can't be called.

**Read and write.** A read tool is called at once. A write tool takes one more argument, `forkbase_run`: the caller's
own open run. The call is queued in that run's world as an effect on channel `tool.<id>` (arguments up to 64 KB) and
answers `{"staged": true}`; the actions' executor makes the call only once the run merges, with the actions' retries,
and never for a rejected or discarded run. It shows on the **Actions** page like any other effect. The server's own
`readOnlyHint` is only a hint: the kind an admin set decides.

**Checks.** Each call checks that the tool is assigned to the agent, that its policy allows it, and that it is
present, approved at its current definition and on. The executor checks again at merge, including that the run's
agent was given the tool, so an agent can't reach one by writing `NOTIFY ON MERGE 'tool.x'` itself. A policy holds a
run that queued a tool it doesn't allow. Every call, read or write, is a `tool` entry in the run's ledger with its
arguments. Tokens never leave Forkbase: not in definitions, results or the ledger.

**Over MCP.** An agent connected to Forkbase's `/mcp` sees its tools beside Forkbase's own. With more than 20, it sees
`search_tools` (`query`: the best 8 by name and description) and `call_tool` (`name`, `arguments`) instead.

| Route (service key; admins in the dashboard) | |
|---|---|
| `GET /gateway/v1/mcp-servers` | each `mcp` connection: last sync, error, tool counts |
| `POST /gateway/v1/mcp-servers/{name}/sync` | sync now: `{tools, new, changed, gone}` |
| `GET /gateway/v1/tools?server=` | every tool: `state` (`new`, `approved`, `changed`, `gone`), `kind`, `enabled`, its definition (and the approved one when changed), its agents |
| `GET /gateway/v1/tools/{id}` | one tool |
| `PATCH /gateway/v1/tools/{id}` | `approve`, `kind` (`read` or `write`), `enabled` (turning on needs the current definition approved) |
| `GET /gateway/v1/agents/{name}/tools` | an agent's tools |
| `PUT /gateway/v1/agents/{name}/tools` | sets them: `{"tools": [...]}` |

Tool arguments can be limited per tool by guardrails: see [Agents, Guardrails](agents.md#guardrails).

## Models

Agents call models through Forkbase (`/llm/v1`) with their **run's token** instead of a provider's key. Forkbase
checks the policy's models and budgets, sends the call to the provider with the connection's key, passes the answer
back as the provider sent it (streams included), and counts its tokens and cost on the run.

| Route | Format | Connections |
|---|---|---|
| `POST /llm/v1/messages` | Anthropic Messages | `anthropic` |
| `POST /llm/v1/chat/completions` | OpenAI Chat Completions | `openai`, `openai_compatible` (OpenRouter, Ollama, vLLM, Groq...) |
| `POST /llm/v1/responses` | OpenAI Responses | `openai`, `openai_compatible` |
| `GET /llm/v1/models` | | the models the caller may name |

Point the provider's SDK at Forkbase and use the run's token (`FORKBASE_RUN_TOKEN` in a job) as its key:

```ts
import Anthropic from "@anthropic-ai/sdk";
const claude = new Anthropic({ baseURL: `${process.env.FORKBASE_URL}/llm`, apiKey: process.env.FORKBASE_RUN_TOKEN });
await claude.messages.create({ model: "anthropic/claude-haiku-5-5", max_tokens: 512, messages: [...] });
```

```py
from openai import OpenAI
llm = OpenAI(base_url=f"{os.environ['FORKBASE_URL']}/llm/v1", api_key=os.environ["FORKBASE_RUN_TOKEN"])
llm.chat.completions.create(model="openrouter/meta-llama/llama-4-scout", messages=[...])
```

- **Model.** `connection/model` (`anthropic/claude-sonnet-5-5`), or the model alone when only one connection speaks
  the route's format. Forkbase sends the provider the model alone, and answers with `x-forkbase-model:
  connection/model`.
- **Who.** A run's token (`fbr_`, `x-api-key` or `Authorization: Bearer`) while the run is open: a held or decided
  run calls no model (409 `run_not_open`). An agent's own token (`fba_`) bills the agent with no run, unless its
  policy has `require_run`. Any other key is refused (403). A job's function uses its run's token.
- **Passed through.** The body as sent (except `model`, a lowered `max_tokens`, and `stream_options.include_usage`
  asked of an OpenAI stream), `anthropic-version` and `anthropic-beta`. The caller's own credentials never reach the
  provider. A provider's error comes back with its status and body.
- **Timeouts.** 120 s to the provider's first byte, 15 min for a whole call. Private addresses are refused as for
  other connections (`allow_private` for a local Ollama).
- **Errors** are in the route's format (`{type: "error", error: {type, message}}` or `{error: {message, type}}`)
  with a `code`: `model_not_allowed` 403, `budget_exhausted` 402, `run_required` 403, `run_not_open` 409,
  `format_mismatch` 400, `provider_unreachable` 502, `provider_timeout` 504.

Guardrails in the run's policy also apply here: see [Agents, Guardrails](agents.md#guardrails).

### Responses

`POST /llm/v1/responses` passes OpenAI's Responses API through like Chat Completions, streamed or not, with these
differences:

- **Nothing is stored.** Forkbase sends `store: false` (a request asking `store: true` is refused, 400
  `responses_store`) and refuses what needs OpenAI to keep state: `previous_response_id` and `conversation` (400
  `responses_state`; send the whole conversation as `input`), `background` (400 `responses_background`) and stored
  `prompt` templates (400 `responses_prompt`). `GET`/`DELETE /llm/v1/responses/{id}` answer 404
  `responses_not_stored`.
- **Hosted tools are off** unless the policy lists them in `model_tools` (below): `web_search`, `file_search`,
  `code_interpreter`, `computer_use_preview`, `image_generation`, a remote `mcp` server, `shell`, `tool_search` run at
  OpenAI with no Forkbase run in the way, so by default a request naming one is refused (403 `tool_not_allowed`).
  Your own tools (`function`, `custom`) always pass: they run in your code. Chat Completions' `web_search_options`
  is held to the same rule.
- **Limits.** A token budget lowers `max_output_tokens`. Usage comes from the final event (`response.completed`,
  `response.incomplete`, or `response.failed`, counted as an error); reasoning tokens and cached input are kept on
  the ledger entry with the response's id and status.

```py
from openai import OpenAI
llm = OpenAI(base_url=f"{os.environ['FORKBASE_URL']}/llm/v1", api_key=os.environ["FORKBASE_RUN_TOKEN"])
llm.responses.create(model="openai/gpt-5.2", input="Summarise ticket 42")
```

### Budgets in policies

```toml
# policies/claims.toml
[forkbase]
models = ["anthropic/claude-haiku-5-5", "anthropic/claude-sonnet-5-5", "local/*"]
max_cost_usd = 0.50          # per run
max_tokens = 200000          # per run, input and output
agent_daily_cost_usd = 20    # per agent, per UTC day, its runs and its own token
over_budget = "hold"         # at propose: "hold" (the default), "reject" or "allow"
require_run = true           # the agent's own token may not call models
model_tools = ["web_search"] # hosted tools the provider may run (Responses); default none
```

- `models` lists `connection/model`, `connection/*`, a model alone (on any connection) or `*`. Absent: any.
- **Before a call**, the run's spend plus what its calls in flight reserved (their `max_tokens` at the model's price)
  must be under `max_cost_usd`, its tokens under `max_tokens`, and the agent's day under `agent_daily_cost_usd`;
  otherwise 402 `budget_exhausted`. A token budget lowers the call's `max_tokens` (or `max_completion_tokens`) to the
  tokens left. A call's cost is known only when it ends, so the last call may take a run past `max_cost_usd`.
- **At propose**, a run that spent past `max_cost_usd` or `max_tokens` is held for a person with the reason
  (`spent $0.62 of $0.50 on models`), rejected with 402 (`reject`: its world is discarded), or merged as its other
  rules say (`allow`).

### Spend and prices

- `GET /agents/v1/runs/{id}` has `usage: {calls, input_tokens, output_tokens, cost_usd, unmetered, unpriced}`; the run
  view shows it, and the overview shows what runs cost by outcome, and per merged run.
- Usage is read from the answer (`usage`, or the stream's last events). A provider that reports none (some local
  servers) leaves the call `unmetered`: counted, never failed.
- Cost comes from the price table, per million tokens: input, output, cached input (cache writes at 1.25 times
  input, OpenAI's 12-hour cache writes at 2.5 times). Forkbase ships prices for Anthropic's current models; `PUT /gateway/v1/prices/{model}
  {input_usd, output_usd, cached_input_usd?}` sets any other (an OpenAI model, a local one at 0) or overrides one
  (**Agents, Models** in the dashboard). A model with no price is counted in tokens (`unpriced`), at no cost.
- A run's model calls made elsewhere count too: `POST /agents/v1/runs/{id}/usage {model, input_tokens,
  output_tokens, cost_usd?}` with the run's token (without `cost_usd`, the price table's).
- Each call is an `llm` ledger entry (model, connection, tokens, cost, time to first byte, `result`: `ok`, `error`,
  `refused`, `unmetered`), an OpenTelemetry `chat <model>` span, and on `/metrics`: `forkbase_llm_requests_total`,
  `forkbase_llm_tokens_total`, `forkbase_llm_cost_usd_total`, `forkbase_llm_first_byte_seconds`
  ([observability](observability.md)). Prompts and answers are never kept.
