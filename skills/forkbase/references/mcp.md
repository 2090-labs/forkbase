<!-- Generated from docs/mcp.md by docs/build-llms.sh: edit that file, not this one. -->

# MCP

`POST /mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server. An AI client (Claude Code, Claude
Desktop, Cursor, Codex, your own agent) connects in one of two ways:

- **As an agent**, to work in your data: every change goes through a run, and that agent's merge policy decides what
  reaches the data ([agent tools](#as-an-agent)).
- **As yourself**, a team member, to run the project from your editor: it calls the API with your role, or a lower
  one, or read-only ([team member tools](#as-a-team-member)).

Transport: Streamable HTTP, stateless, protocol `2025-06-18` and earlier. No server-sent stream (`GET /mcp` answers
405).

## Connect a client

```bash
claude mcp add --transport http forkbase https://api.myapp.com/mcp
```

Cursor, `.cursor/mcp.json`:

```json
{ "mcpServers": { "forkbase": { "url": "https://api.myapp.com/mcp" } } }
```

Codex, `~/.codex/config.toml`:

```toml
[mcp_servers.forkbase]
url = "https://api.myapp.com/mcp"
```

The first call answers 401. The client finds Forkbase's OAuth server from it, registers itself, and opens a browser
at `/oauth/authorize`. You land on the dashboard's consent page (sign in if you aren't) and choose how it connects:

- **As an agent** (admins only): pick **which agent** the client works as and whether it may run **jobs**.
- **As yourself** (any team member): pick the role it works with (yours or a lower one) and whether it is
  **read-only**.

Clients without OAuth: send an agent's `fba_` token as `Authorization: Bearer fba_...`. The service key is never
accepted as an MCP token.

## Tools

### As an agent

| Tool | Arguments | |
|---|---|---|
| `describe_schema` | | tables, columns, types, primary and foreign keys |
| `start_run` | `intent`, `ttl_seconds?` | a new run (a private world) |
| `run_sql` | `run`, `sql`, `params?` | one statement in the run's world |
| `run_changes` | `run`, `limit?` | the rows the run changed (default 200 per table) |
| `propose_run` | `run` | `merged`, `held` (with `reasons`) or `conflict`; a run already decided answers its status now, with `code: "not_open"` |
| `discard_run` | `run` | throw an open run away |
| `list_runs` | `status?`, `limit?` | this agent's runs |
| `get_run` | `run` | one run: status, intent, policy, outcome |
| `memory_search` | `query`, `scope`, `k?`, `run?` | the best memories of a scope (with `run`: its staged ones too) |
| `memory_profile` | `scope`, `limit?`, `run?` | a scope's memories, most important first |
| `memory_add` | `content`, `scope`, `run`, `kind?`, `tags?`, `importance?`, `dedup?` | remember a fact, staged in the run |
| `memory_update` | `id`, `run`, `content?`, `importance?`, `kind?` | correct a memory, staged |
| `memory_forget` | `id`, `run`, `reason?` | forget a memory, staged |

With the `jobs` scope, also:

| Tool | Arguments | |
|---|---|---|
| `list_functions` | | the functions deployed with this agent |
| `invoke_function` | `name`, `payload?`, `idempotency_key?`, `wait_s?` | start a job (wait up to 60 s) |
| `get_job` | `id` | status, result, attempts, steps |
| `list_jobs` | `function`, `status?`, `limit?` | a function's jobs |

The tools of other MCP servers given to the agent (the [tool gateway](gateway.md#tools)) are listed too, as
`<server>__<tool>`; with more than 20 of them, `search_tools` and `call_tool` stand in. A write tool takes the
agent's open run as `forkbase_run` and is called only after that run merges.

### As a run

A framework adapter (or any MCP client) can work inside one run: connect to `/mcp` with the run's `fbr_` token as
`Authorization: Bearer fbr_...`. No OAuth: the token is the run, and it stops working when the run ends. The tools
work in that run only, so none takes a `run` argument:

| Tool | Arguments | |
|---|---|---|
| `describe_schema` | | tables, columns, types, primary and foreign keys |
| `sql_query` | `sql`, `params?` | one read in the run's world |
| `sql_execute` | `sql`, `params?` | one change in the run's world |
| `run_changes` | `limit?` | the rows the run changed |
| `get_run` | | the run: status, intent, policy, outcome |
| `email_send` | `to`, `subject`, `text?`, `html?`, `connection?` | queue an email, sent after the merge |
| `slack_post` | `channel`, `text`, `blocks?`, `thread_ts?`, `connection?` | queue a Slack message, sent after the merge |
| `http_request` | `connection`, `path`, `method?`, `body?` | queue a call to an http connection's API, sent after the merge |

A run of an agent also gets the memory tools (staged in the run) and the agent's [gateway tools](gateway.md#tools).
`memory_add`, `memory_search` and `memory_profile` called without a `scope` are scoped to the run's person (the user
it acts as, else the `user_id` the session put in the run's meta) and its thread.
Queued actions are checked by the policy's `[forkbase.actions]` at propose, like actions queued in SQL. A run's
token can't propose, discard or start runs over MCP: whoever started the run does that. Each call is a `tool`
ledger entry on the run.

Nothing an agent does over MCP approves, rejects or undoes. A held proposal comes back as
`{"status": "held", "reasons": [...]}` for a person to review in the dashboard.

### As a team member

| Tool | Arguments | |
|---|---|---|
| `whoami` | | who the client works as, its role, whether it is read-only, and what that role may do |
| `describe_schema` | | tables, columns, types, primary and foreign keys |
| `api_reference` | | every route of this server's HTTP API, with its method and what it does |
| `api_request` | `method`, `path`, `query?`, `body?` | calls one route as you; returns the status and the JSON body |
| `execute_sql` | `sql` | admins, not read-only: any SQL straight on the database (the dashboard's SQL editor) |

What a request may do is what your role may do in the [dashboard](dashboard.md#team): viewers read, operators also
approve, reject and undo runs and run jobs, admins do everything. A route the role can't use answers 403 with the
reason.

- **Read-only** connections, and viewers, get `GET` and `POST` only, and every change is refused (trying a policy
  against a run, which only reads, is allowed).
- The role is checked on **every call**: lower your role, or remove or turn off the member, and the client loses it
  at once (a removed member's client must connect again). A connection never gets more than the role it was given.
- `/mcp`, `/oauth`, `/.well-known`, `/dashboard` and the dashboard's sign-in and sign-out aren't reachable through
  `api_request`.
- `execute_sql` runs outside any world and policy. For row changes, prefer `api_request` on the REST routes.

## OAuth 2.1

| Route | |
|---|---|
| `GET /.well-known/oauth-protected-resource[/mcp]` | where the authorization server is |
| `GET /.well-known/oauth-authorization-server` | its metadata |
| `POST /oauth/register` | dynamic client registration (open; public clients) |
| `GET /oauth/authorize` | starts sign-in; sends you to the consent page |
| `POST /oauth/token` | `authorization_code` (PKCE S256 only) and `refresh_token` grants |
| `POST /oauth/revoke` | revoke a token |
| `GET /oauth/grants`, `DELETE /oauth/grants/{id}` | service key: connected apps, and disconnect one |

- Scopes: `agent` (the run tools), `jobs` (the job tools), `member` (a team member's tools, set by the consent page),
  `offline_access` (a refresh token).
- Access tokens (`fbm_`) last an hour. Refresh tokens (`fbmr_`, with `offline_access`) last 30 days and rotate on use.
- A reused authorization code, or a refresh token replayed after it was spent, ends the whole grant.
- Redirect URIs: `https://`, `http://` on localhost, or an app's own scheme.
- The dashboard's **Agents, Connected apps** lists grants and disconnects them.

## The agent skill

The **forkbase-agent** skill teaches an agent the run, check, propose, stop-when-held loop. Install the whole pack
with `curl -fsSL <your forkbase>/skills/install.sh | sh` (see [Skills](skills.md)), so the client works well with the
tools above.
