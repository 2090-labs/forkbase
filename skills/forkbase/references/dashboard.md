<!-- Generated from docs/dashboard.md by docs/build-llms.sh: edit that file, not this one. -->

# Dashboard

`/dashboard/` is built into the binary. Open `http://127.0.0.1:8000/dashboard/` and sign in with your email and
password: the installer and `forkbase init` ask for them; on Docker or a server set `FORKBASE_OWNER_EMAIL` and
`FORKBASE_OWNER_PASSWORD` (or `FORKBASE_OWNER_PASSWORD_FILE`) and the start makes that admin; or make them later with
`forkbase owner --email you@company.com` (the password is read from standard input). That sign-in lasts 12 hours, or 30 days with **Remember**; signing out ends it. Until
someone has a password the page asks for a key instead: the `service_role` key (`forkbase keys`), or a team member's
own key (below). A key stays in that browser tab unless you tick **Remember**.

An admin sets or changes anyone's password under **Settings, Team** (or `PUT /platform/v1/members/{id}/password`);
it ends that person's other sign-ins. Ten wrong passwords lock an address for 15 minutes.

| Page | What you do there |
|---|---|
| **Overview** | tables, users, buckets, runs waiting for review; requests, errors, latency and agent runs over the last hour, day or week; database and storage size; recent runs; connect a coding agent |
| **Table editor** | browse rows with several filters; edit a cell in place (double-click) or a whole row; JSON values in a viewer; follow a foreign key to its row; drag a column's edge to size it; import and export CSV. **Structure**: make, change and delete tables and columns without SQL, open or close a table to the API |
| **API docs** | each table's REST calls in JavaScript, Python and curl with the project's URL and keys; auth and storage; turn realtime on per table |
| **API docs, GraphQL** | a GraphiQL-style page for [`/graphql/v1`](graphql.md): a query editor, variables, the answer, and a schema explorer; as the anon key or (admins) the service key |
| **SQL editor** | run SQL as the database owner; a result per statement; ⌘↵ runs; [snippets](#sql-snippets) saved on the server, in folders, shared with the team or not; an [assistant](#sql-assistant) that writes, explains and fixes SQL |
| **Database** | a schema diagram (tables, their keys and the foreign keys between them); indexes, views, functions, triggers, enums and roles per schema, each with its definition |
| **Database, Backups** | chronos mode: checkpoints, restore main to a checkpoint or a time, back up the engine's folder while it serves. postgres mode: download a `pg_dump` |
| **Database, Connection** | the database URL (with where its password is, never the password), host, port, pooler; the HTTP URLs and keys |
| **Auth, Users** | people: make, invite, confirm, disable, sign out, delete |
| **Auth, Policies** | row level security per table: turn it on, write policies from templates, see the SQL |
| **Auth, Sign-in methods / URLs / Third-party / Phone / Email / Email templates** | the auth settings (social providers, texting by Twilio, MessageBird or Vonage), saved in the database over `forkbase.toml`'s and applied without a restart |
| **Auth, Single sign-on** | SAML and OIDC identity providers and their email domains, and the addresses to give them |
| **Storage** | buckets and files: upload, download, signed links |
| **Realtime** | connected clients and what each listens to, open channels, the last 200 messages (where they went, never what they said), which tables send changes |
| **Agents, Approvals** | the inbox of held runs, the oldest open beside the list: the rows it changes (before and after, the changed columns only), the reasons, SQL and counts, and a **Memory** tab with the memories it adds, changes and forgets; approve or reject. A decided run lists the memory it changed |
| **Agents, Runs** | every run and its outcome |
| **Agents, Evals** | eval suites kept on the server: run one against the deployed code or a version, watch its cases, see what failed and its trials; compare two runs case by case (now failing, now passing, a different outcome, cost and time) |
| **Agents, Tools** | upstream MCP servers and their tools: sync, review a tool's definition, approve it as read or write, give tools to agents |
| **Agents, Chat** | talk to a declared agent with `chat:` as one of your people (by user id): threads, each turn streamed, held replies marked |
| **Agents, Worlds** | open worlds; undo a merged run |
| **Agents, Memory** | [memories](memory.md) by person, thread, agent, app and kind, newest first or the best matches for words; each memory's details and its history (who changed it, in which run), restore a version, forget, restore, delete for good; erase a person; export what is listed as JSON; the embedding model |
| **Agents, Agents / Webhooks** | agents and their tokens, webhook endpoints |
| **Agents, Policies** | the merge policies: edit their files, try one against an open or held run before saving, delete |
| **Agents, Guardrails** | each policy's guardrails as a form (personal data, keys, words, prompt injection, tool arguments, checks, limits), try them on text, and what they found in the last day; an agent's page shows its own |
| **Agents, Connected apps** | MCP clients that were granted access; disconnect them |
| **Agents, Accounts** | People's linked accounts: provider, scopes, status, last use; test, unlink, make a link for a person |
| **Jobs** | jobs with each attempt's output (live while it runs) and a timeline of its steps; functions (deploy, run); schedules; triggers |
| **Reports** | [charts per area](#reports): API, auth, storage, realtime, database, jobs and agents, over the last hour, day or week |
| **Logs** | API requests (time range, status and method facets, a histogram, each request's detail, live tail), sign-in events, agent events |
| **Settings** | API keys, signing keys; **Team** (members and roles); **Audit log** |

⌘K searches pages and tables.

The OAuth consent page for [MCP](mcp.md) clients is a dashboard page too (`/dashboard/oauth/`).

## Team

Give each person who uses the dashboard a key of their own, with a role, so approvals and changes name who made them.
**Settings, Team** adds a member (an email, a role) and shows their key once; send it to them privately. The service
key stays for your servers and acts as the owner.

| Role | May |
|---|---|
| viewer | read every page, and try a merge policy against a run; change nothing |
| operator | a viewer who also approves, rejects, undoes and discards agents' runs, cancels, retries and runs jobs, and runs eval suites |
| admin | everything the service key does, the team included |

Members below admin never see the service key. SQL, the team, `pg_dump`, signing keys and MCP are admin-only, reads
included. A member key (`fbtm_...`) works on every API the dashboard calls, as `apikey` or `Authorization: Bearer`.
A new key, turning a member off or removing them takes effect within 5 seconds on every server (at once on the one that
made the change). An admin can't lower, turn off or remove themself.

**Audit log** (Settings) lists every write a member made, with what their role refused, and the service key's
changes to the team, backups, policies, approval links, auth settings and runs: who, when, the route, the result.

## Projects

One install holds many projects, like an organisation's projects in Supabase. The server you started is the `main`
project; **Settings, Projects** (or the project switcher at the top) makes more. Each project is a Forkbase server of
its own with its own database, keys, auth users, storage, agents and jobs, run by the main server in
`<data>/projects/<name>/`:

- **Database**: a Chronos engine of its own, or, when the main server runs on Postgres, a database `fb_<name>` made on
  that Postgres server with the same credentials.
- **URL**: `<server>/p/<name>`: its REST, auth, storage, agents and realtime APIs (the WebSocket too), and
  `auth.external_url`. The host's service key works there, and so do the project's own keys.
- **Domain and port** (a project's **Settings** in its row menu, or `forkbase project set`): with a domain, requests
  for that host name go to the project at `/`, so `https://api.shop.example.com/rest/v1/...` works once its DNS points
  at this server (behind your TLS proxy). The project's keys and `auth.external_url` stay as they were. With a port (`8100`, or
  `0.0.0.0:8100`), the project's own server also listens there, without the main server in front: use the project's
  own keys on it. A bare port listens on the main server's address. Either change restarts the project.
- **Sign-in and team** are the install's: one login sees every project. A member's role holds in each one unless
  **Settings, Team** sets another for a project (viewer, operator, admin, or no access, which also hides it from
  their project list). The audit log records the project's path (`/p/shop/...`).
- **Moving a project** to another install: **Export** in its row menu (or `forkbase project export`) downloads a
  `.tar.gz` of its folder (data, keys, secrets, files) and, on Postgres, a `pg_dump` of its database; the project stops
  for the moment it takes. **Import** on the other install (or `forkbase project import`) makes the project from it,
  under its own name or another, with its data, users, secrets and files. Its API keys name its URL, so a project at
  a new URL has new keys (**Settings, API keys** in it, or `forkbase keys`): give apps those with the new URL. Postgres
  projects need `pg_dump` and `pg_restore` on both servers; the archive's database type must be one the importing
  server can run. Admins only: the archive holds the project's secrets.
- A project that stops is started again (waiting 1 s, then up to a minute between tries); all of them stop with the
  main server. Deleting one stops it and deletes its folder and, on Postgres, drops its database.

Names are 2 to 32 lowercase letters, digits and dashes; at most 50 projects. Making, restarting and deleting are for
admins. The CLI: [`forkbase project`](cli.md#forkbase-project).

## SQL snippets

The SQL editor saves snippets on the server, so they follow you to any browser. Each has a name, its SQL, an optional
folder and an owner: the member who saved it, or the service key. **Share with team** lets every member read it;
only its owner renames, changes, shares or deletes it, and anyone else saves a copy. Snippets an older dashboard kept
in the browser are offered once: **Move to the server** uploads them, **Not now** asks again next session.

Over HTTP (an admin's key or the service key, as for SQL):

| Route | |
|---|---|
| `GET /platform/v1/snippets?folder=&q=` | your own snippets and those shared with the team, most recently changed first; `q` finds by name or SQL. `{snippets, folders}` |
| `POST /platform/v1/snippets` | `{"name", "sql", "folder"?, "shared"?}` saves one (201, id `snp_...`). At most 2,000 per owner |
| `GET /platform/v1/snippets/{id}` | one |
| `PATCH /platform/v1/snippets/{id}` | `{"name"?, "sql"?, "folder"?, "shared"?}`; a null `folder` takes it out of its folder. Owner only (403 otherwise) |
| `DELETE /platform/v1/snippets/{id}` | owner only (204) |

A snippet is `{id, name, sql, folder, owner: {kind: member, id, email} | {kind: service}, shared, mine, created_at,
updated_at}` (times in milliseconds). Unknown fields are refused.

## SQL assistant

The assistant button in the SQL editor opens a panel: describe a query and it writes the SQL (**Insert** at the
cursor or **Replace** the editor), **Explain** the selected SQL, or **Fix** the last error. It never runs anything;
you read the SQL and run it yourself.

It uses a model connection of the [gateway](gateway.md) (kind `anthropic`, `openai` or `openai_compatible`; add one
under **Settings, Connections**). With several, set `gateway.assistant_model` to `connection/model`; with one
Anthropic connection the default model is `claude-sonnet-5-5`. The model is sent the served schemas: tables, columns
and their types, primary and foreign keys and row level security policies, cut to about 24 KB. No rows are sent.
Calls aren't counted against any agent run.

| Route | |
|---|---|
| `GET /platform/v1/sql/assist` | whether a model is ready: `{ready, model, connection, kind}`, or `{ready: false, code, message}` |
| `POST /platform/v1/sql/assist` | `{"prompt", "mode": "generate"\|"explain"\|"fix", "sql"?, "error"?, "model"?, "stream"?}`. `{sql, explanation, model, mode}`; with `"stream": true` or `Accept: text/event-stream`, server-sent events `model`, `delta` (text as it comes), `done` (`{sql, explanation}`) or `error` |

With no model connection it answers 400 `no_model_connection`, saying where to add one; a provider's failure is 502
`model_failed`. Admins and the service key only.

## Reports

**Reports** has a page per area, each over the last hour, day or week (`range=1h|24h|7d`), from what the server
already records:

| Kind | Shows |
|---|---|
| `api` | requests, 4xx and 5xx, p50, p95 and p99 latency over time; per route group (`rest`, `auth`, `storage`, `realtime`, `agents`, `jobs`, `functions`, `platform`, ...) with its status codes |
| `auth` | sign-ups, sign-ins and failed sign-ins over time, by provider (`email`, `google`, `github`, ...), the reasons sign-ins failed, users and active users |
| `storage` | uploads, downloads, bytes uploaded and egress over time; bytes and files stored, per bucket |
| `realtime` | connections opened, messages sent and received, the most open at once; open connections and channels now |
| `database` | database size, the 25 largest tables, connections by state, cache hit ratio, and the slowest queries when `pg_stat_statements` is installed (left out with a note otherwise) |
| `jobs` (also `agents`) | job attempts, failures and durations (p50, p95) by function, queued and running now; agent runs by outcome and by agent |

`GET /platform/v1/reports/{kind}?range=` answers `{kind, range, step_ms, ..., notes}`; `notes` says what couldn't be
read and why. API, storage and realtime counts are kept in memory a minute at a time for a week, per server, and
start again when it restarts; auth, database, jobs and agents come from the database. Failed social sign-ins that
never reach Forkbase's callback aren't counted.

## Version graph

`/dashboard/graph/` draws the project's history on one time axis: main as the trunk, dev branches below it, agent
runs above it as short forks (merged, held for review, open, rejected, undone or discarded), and app migrations and
backups as marks on main. A deleted branch stays in the graph, crossed out where it was deleted. Every time and link
comes from the server: a run's held, merged and undone times, which branch a migration was merged from, when the
project was made. Zoom with the wheel or `+`/`-`, pan by dragging or with the arrow keys, step through events
with `J`/`K`, and filter by kind, outcome or agent. Click a run to review its rows, approve, reject or undo it; click
a branch to switch to it. The top bar's project / branch switcher and the agents chip link here.

## `/platform/v1`

What the dashboard calls besides the public APIs. Service key or a member key.

| Route | |
|---|---|
| `GET /platform/v1/project` | mode, versions, instance, `created_at` (when its database was set up, ms), uptime, counts |
| `GET /platform/v1/tables` | served tables, columns, primary and foreign keys |
| `POST /platform/v1/sql` | `{"query": "..."}`: runs as the database owner, up to 1,000 rows a statement, 60 s, on its own connection; errors keep Postgres's code and position |
| `GET /platform/v1/logs?after=&limit=` | the last 5,000 requests, from memory: method, path, status, time, size, user agent (no query strings, no bodies) |
| `GET /platform/v1/stats?range=1h\|24h\|7d` | requests, 4xx, 5xx and latency (median, p95) by time, counted a minute at a time for a week in memory; agent runs by outcome; database and storage size |
| `GET /platform/v1/settings` | every setting the server runs with, each with its source (`file`, `env`, `default`) and the variables that set it; secrets only say whether they are set |
| `GET /platform/v1/database?schema=` | a schema's indexes, views, functions, triggers and enums, and the database's roles (each with its definition) |
| `GET /platform/v1/connection` | mode, the HTTP URLs, the database URL with its password left out, host, port, pooler |
| `GET /platform/v1/backups` | chronos: checkpoints and the backups in `<data>/backups`; postgres: whether `pg_dump` is here |
| `POST /platform/v1/backups` | chronos: back up the engine's folder into `<data>/backups/<time>` while it serves; `{"kind": "pre-upgrade"}` names it as made before an upgrade |
| `GET /platform/v1/upgrade` | the running, installed and newest Forkbase, the `[upgrades]` settings and the last upgrade (**Settings > Upgrades**); `?refresh=1` looks now |
| `POST /platform/v1/upgrade` | admins: `{"version"?, "backup"?}` upgrades this install in the background and restarts on it ([Upgrades](self-hosting.md#upgrades)) |
| `POST /platform/v1/backups/checkpoints` | chronos: `{"name"}` marks main as it is |
| `POST /platform/v1/backups/restore` | chronos: `{"checkpoint"}` or `{"at": "10 minutes ago"}`, with `"confirm": true`. main and Forkbase's own tables go back; history keeps what it replaced |
| `GET /platform/v1/backups/dump` | postgres: a `pg_dump --format=custom` of the database, streamed (admin) |
| `GET /platform/v1/me` | who is calling: a member (id, email, role, `projects`: their role per project where it differs) or the service key |
| `GET`, `POST /platform/v1/members`; `PATCH`, `DELETE /members/{id}`; `POST /members/{id}/key` | the team (admin). A new key is shown once |
| `GET /platform/v1/audit?limit=&before=&actor=` | the audit log, newest first |
| `GET /platform/v1/projects` | the main project and every other: database, state, size, URL |
| `POST /platform/v1/projects` | `{"name", "database"}` makes one and starts it (admin) |
| `POST /platform/v1/projects/{name}/restart`, `DELETE /platform/v1/projects/{name}` | restart or delete one (admin) |
| `/platform/v1/snippets`, `/platform/v1/sql/assist`, `/platform/v1/reports/{kind}` | [snippets](#sql-snippets), [the assistant](#sql-assistant), [reports](#reports) |
| `GET /platform/v1/vault/secrets`; `POST`; `GET`, `PATCH`, `DELETE /vault/secrets/{id}`; `POST /vault/secrets/{id}/reveal`; `GET /vault/keys`, `POST /vault/keys/rotate` | the [vault](vault.md): secrets without their values; changes, reveals and key rotation for admins, audited |
| `GET /platform/v1/advisors?type=security\|performance` | the [advisors](advisors.md)' lints, each with SQL that fixes it |
| `PATCH /platform/v1/projects/{name}` | `{"domain", "listen"}`: a string sets one, `null` takes it away, a key left out stays; restarts the project (admin) |
| `GET /platform/v1/projects/{name}/export` | the project as a `.tar.gz` (admin) |
| `POST /platform/v1/projects/import?name=` | the body is an export archive; makes the project and starts it (admin) |
| `GET`, `PUT /platform/v1/members/{id}/projects` | `{"projects": {"shop": "viewer" \| "operator" \| "admin" \| "none"}}`: a member's role per project; `PUT` replaces them all, a project left out uses their own role (admin) |
| `GET /realtime/v1/inspect` | connected clients, channels, recent messages (metadata only), tables sending changes |

## Safety

The pages hold no data of their own, send a strict Content-Security-Policy, and call only this origin. Anyone with
the service key or an admin's key has full control: don't expose `/dashboard` to the internet without a reason, and keep the key out of
shared machines.

## Building it

From source, build the dashboard before the binary (Node 20+):

```bash
cd dashboard && npm ci && npm run build && cd ..
cargo build --profile dist -p forkbase
```

A binary built without it serves a page saying so. `FORKBASE_DASHBOARD_OUT` points the build at another export
folder.
