# forkbase

Forkbase for Python (3.9+, standard library only): agents' runs (a world per run, propose, review) and jobs.
Tables, auth, storage and realtime speak Supabase's APIs: `client.supabase()` returns a supabase-py client for them
(`pip install "forkbase[supabase]"`).

```python
from forkbase import create_client

fb = create_client("https://api.example.com", agent_token)
scope = fb.agents.with_run("close stale carts")
with scope as run:
    run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
print(scope.outcome["status"])  # merged | held | conflict
```

- `fb.agents.session(intent=, user=, thread=, tools=)`: the agent toolkit, a context manager (`with` / `async with`:
  propose on success, discard on an exception). The run's tools as OpenAI, Responses and Anthropic definitions,
  `s.tools.call(name, args)` (`acall`) and `run_openai` / `run_responses` / `run_anthropic` to answer a model's tool
  calls in the run, `s.llm` for the provider's SDK, `s.mcp`, `s.log`, `s.checkpoint`, `s.restore`, `s.finish()`.
- `fb.agents`: `run(intent)`, `with_run(intent)` (proposes on success, discards on an exception), `get`, `list_runs`;
  with the service key also `create`, `approve`, `reject`, `undo`.
- `run`: `sql(query, params)`, `changes()`, `propose()`, `discard()`, `refresh()`.
- `fb.jobs` (service key): `deploy`, `functions`, `invoke(name, payload, wait=..., delay_s=..., run_at=...,
  idempotency_key=...)`, `get`, `list`, `cancel`, `retry`, `schedule`.
- LangGraph (`pip install "forkbase[langgraph]"`): `forkbase.integrations.langgraph` has `ForkbaseSaver` (the
  checkpointer), `ForkbaseStore` (the store, on Forkbase memory) and `with_forkbase_run(graph, fb, intent=...)` (one
  run per thread; time travel rewinds the run's data). See `docs/frameworks/langgraph.md`.
- The OpenAI Agents SDK (`pip install "forkbase[openai-agents]"`): `forkbase.integrations.openai_agents` has
  `run_in_forkbase(agent, input, fb, intent=...)` (`Runner.run` in a run: the run's tools on every agent, the model
  through the gateway, tracing to OpenAI off, proposed at the end). See `docs/frameworks/openai-agents.md`.
- The Claude Agent SDK (`pip install "forkbase[claude-agent-sdk]"`): `forkbase.integrations.claude_agent_sdk` has
  `run_in_forkbase(prompt, fb, model=..., intent=...)` (one `query()` in a run, the run's MCP tools only, the model
  through the gateway) and `forkbase_options(session, model=...)`. See `docs/frameworks/claude-agent-sdk.md`.
- Inside a job: `step(name, fn)`, `sleep(name, seconds)`, `sql(query, params)`, `context()`. The job runtime ships
  this module, so functions import it without installing it.

Errors are `ForkbaseError` with `status`, `code` and `body`.
