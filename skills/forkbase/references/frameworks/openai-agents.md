<!-- Generated from docs/frameworks/openai-agents.md by docs/build-llms.sh: edit that file, not this one. -->

# OpenAI Agents SDK

Run an [OpenAI Agents SDK](https://github.com/openai/openai-agents-python) agent in a Forkbase run: what its tools
write stays in the run until the agents are done and the run's policy merges it, holds it for a person, or refuses
it. Every agent of the run (handoffs included) gets the run's tools, and every model call goes through Forkbase's
[model gateway](../gateway.md) with the run's token.

```bash
pip install "forkbase[openai-agents]"      # openai-agents 0.26, tested with 0.26.2
```

```python
from agents import Agent
from forkbase import create_client
from forkbase.integrations.openai_agents import run_in_forkbase

fb = create_client("http://127.0.0.1:8000", agent_token)   # an agent's fba_ token: its policy decides the merge
refunds = Agent(name="refunds", model="openai/gpt-5-mini", instructions="Refund the order with sql_execute.")
triage = Agent(name="triage", model="openai/gpt-5-mini", handoffs=[refunds], instructions="...")

result = await run_in_forkbase(triage, "Order 812 arrived broken", fb, intent="refund 812", user={"id": "dana"})
result.final_output
result.forkbase["outcome"]      # {"status": "merged"}, "held" with reasons, or "conflict"
```

## `run_in_forkbase(agent, input, client, ...)`

`Runner.run` in a new run (from [`agents.session()`](../sdks.md)); `run_in_forkbase_sync` for code without an event
loop. Arguments: `intent`, `user`, `thread`, `parent`, `tools` (the tool groups to give: `sql`, `memory`,
`actions`, `mcp`), `policy`, `ttl_seconds`, plus the SDK's own (`context`, `max_turns`, `hooks`, `run_config`,
...). It returns the SDK's result with `result.forkbase = {"run", "outcome", "session"}`.

| | |
|---|---|
| The model | each agent's model name is a Forkbase `provider/model` id (`"openai/gpt-5-mini"`), called on Chat Completions through the gateway, or Responses with `api="responses"`. An agent whose `model` is a `Model` object keeps it, and its calls bypass Forkbase |
| The tools | the run's tools are added to a copy of every agent reachable by handoffs (yours stay as they were). A refused call (`sql_query` that writes, a table the policy doesn't allow) goes back to the model as an error |
| The ledger | model calls are recorded by the gateway, the run's tools by the server; your function tools and each handoff are added as `tool` and `handoff` entries |
| The end | a finished run is proposed; an exception (`MaxTurnsExceeded`, a guardrail tripwire) discards it and goes on |
| Approvals | a run that stops for tool approvals (`result.interruptions`) stays open: `run_in_forkbase(agent, result.to_state(), fb, session=result.forkbase["session"])` continues it |

`forkbase_tools(session)` (the run's tools as `FunctionTool`s) and `forkbase_run_config(session)` (a `RunConfig` on
the gateway) are there to build your own `Runner` call.

## Tracing

Tracing is off for the run (`trace=False`). The SDK's default exporter sends traces to api.openai.com with its key,
which here is the run's token. Pass `trace=True` only after replacing the processors
(`set_trace_processors([...])`), and never put an `fbr_` token in `OPENAI_API_KEY`. The run's ledger and the
gateway's OpenTelemetry spans ([Observability](../observability.md)) cover the run either way.

## JavaScript

The same adapter for the [OpenAI Agents SDK for JavaScript](https://github.com/openai/openai-agents-js), in
`@chronosdb/forkbase/openai-agents`:

```bash
npm install @chronosdb/forkbase @openai/agents     # tested with @openai/agents 0.23.1
```

```js
import { Agent } from "@openai/agents";
import { createClient } from "@chronosdb/forkbase";
import { runInForkbase } from "@chronosdb/forkbase/openai-agents";

const fb = createClient("http://127.0.0.1:8000", agentToken);
const refunds = new Agent({ name: "refunds", model: "openai/gpt-5-mini", instructions: "Refund the order with sql_execute." });
const triage = new Agent({ name: "triage", model: "openai/gpt-5-mini", handoffs: [refunds], instructions: "..." });

const result = await runInForkbase(triage, "Order 812 arrived broken", fb, { intent: "refund 812", user: { id: "dana" } });
result.finalOutput;
result.forkbase.outcome;      // { status: "merged" }, "held" with reasons, or "conflict"
```

`runInForkbase(agent, input, client, { intent, user, thread, parent, tools, policy, ttlSeconds, session, api, trace,
runConfig, ...options })` behaves as above. Here `options` are `Runner.run`'s (`maxTurns`, `context`, ...). The
JavaScript names:
- for approvals, `result.state` (approve each of `result.interruptions` on it), then `runInForkbase(agent, result.state, fb, { session: result.forkbase.session })`;
- an exception is `MaxTurnsExceededError`.

For a streamed run, build it from the parts and finish the session yourself:

```js
import { forkbaseAgent, forkbaseRunner } from "@chronosdb/forkbase/openai-agents";

const s = await fb.agents.session({ intent: "refund 812" });
const stream = await forkbaseRunner(s).run(forkbaseAgent(triage, s), "Order 812 arrived broken", { stream: true });
for await (const event of stream) { /* ... */ }
await stream.completed;
await s.finish();             // or s.finish({ error }) to discard it
```

`forkbaseTools(session)` (the run's tools as function tools) and `forkbaseModelProvider(session)` (the gateway as a
model provider) are there too.

## An example

[`examples/openai-agents-refunds`](https://github.com/2090-labs/forkbase/tree/main/examples/openai-agents-refunds):
a triage agent with a function tool hands off to a refunds agent that refunds in the run and remembers the
customer's preference. `refunds.py` in Python, `refunds.mjs` in JavaScript.
