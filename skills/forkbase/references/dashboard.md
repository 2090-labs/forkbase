<!-- Generated from docs/dashboard.md by docs/build-llms.sh: edit that file, not this one. -->

# Dashboard

`/dashboard/` is built into the binary. Open `http://127.0.0.1:8000/dashboard/` and sign in with the
`service_role` key (`forkbase keys`). The key stays in that browser tab unless you tick **Remember**.

| Page | What you do there |
|---|---|
| **Overview** | tables, users, buckets, runs waiting for review; requests, errors, latency and agent runs over the last hour, day or week; database and storage size; recent runs; connect a coding agent |
| **Table editor** | browse rows with several filters; edit a cell in place (double-click) or a whole row; JSON values in a viewer; follow a foreign key to its row; drag a column's edge to size it; import and export CSV. **Structure**: make, change and delete tables and columns without SQL, open or close a table to the API |
| **API docs** | each table's REST calls in JavaScript, Python and curl with the project's URL and keys; auth and storage; turn realtime on per table |
| **SQL editor** | run SQL as the database owner; a result per statement; snippets kept in the browser; ⌘↵ runs |
| **Auth, Users** | people: make, invite, confirm, disable, sign out, delete |
| **Auth, Policies** | row level security per table: turn it on, write policies from templates, see the SQL |
| **Auth, Sign-in methods / URLs / Google and GitHub / Email / Email templates** | the auth settings, saved in the database over `forkbase.toml`'s and applied without a restart |
| **Storage** | buckets and files: upload, download, signed links |
| **Agents, Approvals** | the inbox of held runs, the oldest open beside the list: the rows it changes (before and after, the changed columns only), the reasons, SQL and counts; approve or reject |
| **Agents, Runs** | every run and its outcome |
| **Agents, Worlds** | open worlds; undo a merged run |
| **Agents, Agents / Webhooks** | agents and their tokens, webhook endpoints |
| **Agents, Policies** | the merge policies: edit their files, try one against an open or held run before saving, delete |
| **Agents, Connected apps** | MCP clients that were granted access; disconnect them |
| **Jobs** | jobs with their attempts and steps; functions (deploy, run); schedules; triggers |
| **Logs** | API requests (time range, status and method facets, a histogram, each request's detail, live tail), sign-in events, agent events |
| **Settings** | API keys, signing keys |

⌘K searches pages and tables.

The OAuth consent page for [MCP](mcp.md) clients is a dashboard page too (`/dashboard/oauth/`).

## `/platform/v1`

What the dashboard calls besides the public APIs. Service key only.

| Route | |
|---|---|
| `GET /platform/v1/project` | mode, versions, instance, uptime, counts |
| `GET /platform/v1/tables` | served tables, columns, primary and foreign keys |
| `POST /platform/v1/sql` | `{"query": "..."}`: runs as the database owner, up to 1,000 rows a statement, 60 s, on its own connection; errors keep Postgres's code and position |
| `GET /platform/v1/logs?after=&limit=` | the last 5,000 requests, from memory: method, path, status, time, size, user agent (no query strings, no bodies) |
| `GET /platform/v1/stats?range=1h\|24h\|7d` | requests, 4xx, 5xx and latency (median, p95) by time, counted a minute at a time for a week in memory; agent runs by outcome; database and storage size |

## Safety

The pages hold no data of their own, send a strict Content-Security-Policy, and call only this origin. Anyone with
the service key has full control: don't expose `/dashboard` to the internet without a reason, and keep the key out of
shared machines.

## Building it

From source, build the dashboard before the binary (Node 20+):

```bash
cd dashboard && npm ci && npm run build && cd ..
cargo build --profile dist -p forkbase
```

A binary built without it serves a page saying so. `FORKBASE_DASHBOARD_OUT` points the build at another export
folder.
