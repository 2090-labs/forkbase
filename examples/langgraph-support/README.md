# LangGraph support agent

A support agent built with [LangGraph](https://github.com/langchain-ai/langgraph) that works in a Forkbase run:

- `look_up`: the model (through Forkbase's model gateway, so the provider key stays in Forkbase) finds the order with
  the run's read-only `sql_query` tool.
- `approve`: a LangGraph `interrupt()` asks a person before a refund. The run stays open while it waits.
- `refund`: updates the order in the run's own world. Nothing reaches `orders` yet.
- `answer`: remembers how the customer likes to be answered (`ForkbaseStore`, Forkbase memory), staged with the run.
- The graph ends, the run is proposed: the `support` policy (only `orders`, one row) merges it, and the memory with it.

Every step is in the run's ledger in the dashboard: the model calls and their cost, the SQL, each LangGraph checkpoint.
Answer "no" and nothing changes; rewind the thread to before `refund` (`app.invoke(None, earlier.config)`) and the
refund is undone in the run too. See [docs/frameworks/langgraph.md](../../docs/frameworks/langgraph.md).

## Run it

Copy `policies/support.toml` into the `policies/` folder beside your `forkbase.toml`, start Forkbase
(`forkbase start`), and put its service key (`forkbase keys`) in `SERVICE`:

```bash
curl -s localhost:8000/platform/v1/sql -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d "{\"query\": $(jq -Rs . < setup.sql)}"
# an OpenAI connection for the model gateway (Settings, Connections in the dashboard), then the agent:
curl -s localhost:8000/agents/v1/agents -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d '{"name": "support", "policy": "support"}'   # prints its fba_ token

pip install -r requirements.txt
FORKBASE_AGENT=fba_... python support.py "Refund order 812, it arrived broken"
```

Or the same agent in JavaScript, with LangGraph.js (`support.mjs`):

```bash
npm install
FORKBASE_AGENT=fba_... node support.mjs "Refund order 812, it arrived broken"
```

`SUPPORT_MODEL` picks another of the connection's models (default `openai/gpt-5-mini`).
