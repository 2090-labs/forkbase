# Claude Agent SDK ops agent

An ops agent on the [Claude Agent SDK](https://docs.claude.com/en/api/agent-sdk/overview) that closes stale support
tickets, working in a Forkbase run:

- `ops.mjs` runs one `query()` with `withForkbaseQuery`. The agent's only tools are the run's, over its MCP endpoint
  (`sql_query`, `sql_execute`, memory): no shell, file or web tools, no settings files, and anything else is denied.
- Its model calls go through Forkbase's model gateway with the run's token, so they land in the run's ledger.
- The `update`s happen in the run's own world. When the turn ends the run is proposed: the `ops` policy (only
  `tickets`, at most five rows, no deletes) merges it, or holds it for a person.
- `memory_add` without a scope is scoped to the run's thread (`ops-weekly`) by the server.

See [docs/frameworks/claude-agent-sdk.md](../../docs/frameworks/claude-agent-sdk.md).

## Run it

Copy `policies/ops.toml` into the `policies/` folder beside your `forkbase.toml`, start Forkbase (`forkbase start`),
add an Anthropic connection (Settings, Connections in the dashboard), and put the service key (`forkbase keys`) in
`SERVICE`:

```bash
curl -s localhost:8000/platform/v1/sql -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d "{\"query\": $(jq -Rs . < setup.sql)}"
curl -s localhost:8000/agents/v1/agents -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d '{"name": "ops", "policy": "ops"}'   # prints its fba_ token

npm install
FORKBASE_AGENT=fba_... npm start
```

Tickets 4101 and 4103 are stale; the run closes them and merges. `OPS_MODEL` picks another of the connection's models.
