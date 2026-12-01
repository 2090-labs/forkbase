<!-- Generated from docs/dashboard.md by docs/build-llms.sh: edit that file, not this one. -->

# Dashboard

`/dashboard/` is built into the binary. Open `http://127.0.0.1:8000/dashboard/` and sign in with the
`service_role` key (`forkbase keys`). The key stays in that browser tab unless you tick **Remember**.

| Page | What you do there |
|---|---|
| **Overview** | tables, users, buckets, runs waiting for review; recent runs; connect a coding agent |
| **Table editor** | browse, filter, insert and edit rows (through `/rest/v1`) |
| **SQL editor** | run SQL as the database owner; a result per statement; snippets kept in the browser; ⌘↵ runs |
| **Auth, Users** | people: make, invite, confirm, disable, sign out, delete |
| **Storage** | buckets and files: upload, download, signed links |
| **Agents, Approvals** | the inbox of held runs: intent, reasons, the rows, SQL and counts; approve or reject |
| **Agents, Runs** | every run and its outcome |
| **Agents, Worlds** | open worlds; undo a merged run |
| **Agents, Agents / Policies / Webhooks** | agents and their tokens, the merge policies, webhook endpoints |
| **Agents, Connected apps** | MCP clients that were granted access; disconnect them |
| **Jobs** | jobs with their attempts and steps; functions (deploy, run); schedules; triggers |
| **Logs** | API requests, sign-in events, agent events |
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
| `GET /platform/v1/logs?after=&limit=` | the last 1,000 requests, from memory (paths only, no bodies) |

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
