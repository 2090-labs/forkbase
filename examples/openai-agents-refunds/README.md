# OpenAI Agents refunds

Two agents from the [OpenAI Agents SDK](https://github.com/openai/openai-agents-python) (Python, or [JavaScript](https://github.com/openai/openai-agents-js)) working in one Forkbase run:

- `triage` finds the order with the run's read-only `sql_query` tool, checks `refund_rules` (its own function tool)
  and hands off to `refunds`.
- `refunds` sets the order to `refunded` with `sql_execute` in the run's own world and remembers how the customer
  wants to be answered (`memory_add`, staged with the run).
- When the agents are done the run is proposed: the `refunds` policy (only `orders`, one row) merges it. Every model
  call goes through Forkbase's model gateway with the run's token, so the OpenAI key stays in Forkbase and the run's
  ledger shows each call, the tool calls and the handoff.

Tracing to OpenAI is off for the run (the SDK would send its key, here the run's token, to api.openai.com).
See [docs/frameworks/openai-agents.md](../../docs/frameworks/openai-agents.md).

## Run it

Copy `policies/refunds.toml` into the `policies/` folder beside your `forkbase.toml`, start Forkbase
(`forkbase start`), add an OpenAI connection (Settings, Connections in the dashboard), and put the service key
(`forkbase keys`) in `SERVICE`:

```bash
curl -s localhost:8000/platform/v1/sql -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d "{\"query\": $(jq -Rs . < setup.sql)}"
curl -s localhost:8000/agents/v1/agents -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d '{"name": "refunds", "policy": "refunds"}'   # prints its fba_ token

pip install -r requirements.txt
FORKBASE_AGENT=fba_... python refunds.py "Order 812 arrived broken, refund it"
```

Or the same agents in JavaScript, with the OpenAI Agents SDK for JavaScript (`refunds.mjs`):

```bash
npm install
FORKBASE_AGENT=fba_... node refunds.mjs "Order 812 arrived broken, refund it"
```

`REFUNDS_MODEL` picks another of the connection's models (default `openai/gpt-5-mini`).
