# forkbase

Forkbase for TypeScript and JavaScript: agents' runs (a world per run, propose, review) and jobs, with no
dependencies (Node 18+, browsers, Deno, Bun). Tables, auth, storage and realtime speak Supabase's APIs:
`client.supabase()` returns a supabase-js client for them (install `@supabase/supabase-js`).

```ts
import { createClient } from "@chronosdb/forkbase";

const fb = createClient("https://api.example.com", process.env.FORKBASE_AGENT_TOKEN!);
const { outcome } = await fb.agents.withRun("close stale carts", async (run) => {
  await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'");
});
if (outcome.status === "held") console.log("a person reviews it:", outcome.reasons);
```

- `fb.agents.session({ intent, user?, thread?, tools? })`: the agent toolkit. The run's tools as OpenAI, Responses
  and Anthropic definitions (`s.tools.openai()`, `.responses()`, `.anthropic()`), `s.tools.call(name, args)` and
  `runOpenAI` / `runResponses` / `runAnthropic` to answer a model's tool calls in the run, `s.llm` for the provider's
  SDK (calls metered on the run), `s.mcp` (the run's MCP endpoint), `s.log`, `s.checkpoint`, `s.restore`,
  `s.finish()` (propose; `{ error }` discards).
- The Vercel AI SDK (`ai` 7, `@ai-sdk/openai`, `@ai-sdk/anthropic`): `@chronosdb/forkbase/ai-sdk` has
  `forkbaseModel(session, "openai/gpt-5-mini")` (the model at the gateway with the run's token), `forkbaseTools(session)`,
  `withForkbaseRun(fb, opts, fn)` and `forkbaseChatResponse(fb, opts, streamTextOptions)` for chat routes (the run's
  outcome streamed as `data-forkbase` parts). See `docs/frameworks/ai-sdk.md`.
- The Claude Agent SDK (`@anthropic-ai/claude-agent-sdk`): `@chronosdb/forkbase/claude-agent-sdk` has
  `withForkbaseQuery(fb, opts, { prompt, model, options })` (one `query()` in a run, the run's MCP tools only, the
  model through the gateway) and `forkbaseOptions(session, { model })`. See `docs/frameworks/claude-agent-sdk.md`.
- Mastra (`@mastra/core` 1): `@chronosdb/forkbase/mastra` has `forkbaseMastraModel(id)`,
  `generateInForkbase(fb, opts, agent, messages)` and `streamInForkbase(...)`; `forkbaseStore(fb)` and
  `ForkbaseVector` for `@mastra/memory` (threads and messages in Forkbase, working memory in Forkbase memory, staged
  with the run). See `docs/frameworks/mastra.md`.
- LangGraph.js (`@langchain/langgraph` 1): `@chronosdb/forkbase/langgraph` has `ForkbaseSaver` (checkpoints on
  Forkbase threads), `ForkbaseStore` (the store on Forkbase memory) and `withForkbaseRun(graph, fb, opts)` (one run per
  thread: proposed when the graph ends, kept open across an interrupt, rewound by time travel). See
  `docs/frameworks/langgraph.md`.
- The OpenAI Agents SDK (`@openai/agents`): `@chronosdb/forkbase/openai-agents` has `runInForkbase(agent, input, fb,
  opts)` (the run's tools on every agent, the models through the gateway, handoffs and your tools in the ledger),
  `forkbaseRunner(session)` and `forkbaseAgent(agent, session)`. See `docs/frameworks/openai-agents.md`.
- `fb.agents`: `run(intent)`, `withRun(intent, fn)` (proposes on success, discards on a throw), `get`, `listRuns`;
  with the service key also `create`, `approve`, `reject`, `undo`.
- `run`: `sql(query, params)`, `changes()`, `propose()` (`merged`, `held` or `conflict`; never throws for those),
  `discard()`, `refresh()`.
- `fb.jobs` (service key): `deploy`, `functions`, `invoke(name, payload, { wait, delayS, runAt, idempotencyKey })`,
  `get`, `list`, `cancel`, `retry`, `schedule`.
- Inside a job: `step(name, fn)`, `sleep(name, seconds)`, `sql(query, params)`, `context()`. The job runtime ships
  this module, so functions import it without installing it.

Errors are `ForkbaseError` with `status`, `code` and `body`.
