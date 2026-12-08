<!-- Generated from docs/frameworks/mastra.md by docs/build-llms.sh: edit that file, not this one. -->

# Mastra

Run a [Mastra](https://mastra.ai) agent's `generate` or `stream` (`@mastra/core` 1) in a Forkbase run: what its tools
write stays in the run until the call is done and the run's policy merges it, holds it for a person, or refuses it.
The run's tools are added to the agent's own, and model calls go through Forkbase's [model gateway](../gateway.md)
with the run's token.

```bash
npm install @chronosdb/forkbase @mastra/core ai @ai-sdk/openai      # and @ai-sdk/anthropic for anthropic/ models
```

```ts
import { Agent } from "@mastra/core/agent";
import { createClient } from "@chronosdb/forkbase";
import { forkbaseMastraModel, generateInForkbase, streamInForkbase } from "@chronosdb/forkbase/mastra";

const fb = createClient("http://127.0.0.1:8000", agentToken);   // an agent's fba_ token: its policy decides the merge
const support = new Agent({
  id: "support",
  name: "support",
  instructions: "Refund orders with sql_execute.",
  model: forkbaseMastraModel("openai/gpt-5-mini"),
});

const { result, outcome } = await generateInForkbase(fb, { intent: "refund 812", user: { id: "dana" } }, support,
  "Order 812 arrived broken, refund it.", { maxSteps: 5 });

const { stream, outcome: later } = await streamInForkbase(fb, { intent: "refund 813" }, support, "Refund 813");
for await (const t of stream.textStream) process.stdout.write(t);
(await later).status;   // "merged", "held" (with reasons), or "conflict"
```

| | |
|---|---|
| `forkbaseMastraModel(id, { api })` | a dynamic model for a Forkbase `provider/model` id: in a run, the model at the gateway with the run's token (`forkbaseModel` from [`@chronosdb/forkbase/ai-sdk`](ai-sdk.md)). Outside a run it throws |
| `generateInForkbase(fb, opts, agent, messages, options)` | `agent.generate` in a new run: proposed when it returns, discarded when it throws or returns an error. Answers `{ result, outcome, run, session }` |
| `streamInForkbase(fb, opts, agent, messages, options)` | `agent.stream` in a new run. Answers `{ stream, outcome, run, session }`; `outcome` resolves once the stream finishes and the run is proposed (or discarded on an error or abort). Your `onFinish`, `onError` and `onAbort` still run |
| The tools | the run's tools (`sql_query`, `sql_execute`, `describe_schema`, memory, the queued actions) as the toolset `forkbase`, beside the agent's own tools and your `toolsets` |
| `forkbaseSessionOf(requestContext)` | the run's session inside your own tools and workflow steps (`requestContext` is set for the call), to log entries or call the run's tools |

`opts` are the session's: `intent`, `user`, `thread`, `parent`, `tools`, `policy`, `ttlSeconds`.

## Memory

`@mastra/memory` (tested with 1.42.0) stores in Forkbase with `forkbaseStore(fb)`:

```ts
import { Memory } from "@mastra/memory";
import { openai } from "@ai-sdk/openai";
import { forkbaseStore, ForkbaseVector } from "@chronosdb/forkbase/mastra";

const memory = new Memory({
  storage: forkbaseStore(fb),                         // threads, messages, working memory
  vector: new ForkbaseVector(createClient(url, serviceKey)),   // semantic recall (or false)
  embedder: openai.embedding("text-embedding-3-small"),   // your embedding model: its calls go to the provider directly
  options: { lastMessages: 20, workingMemory: { enabled: true, scope: "resource" } },
});
const support = new Agent({ id: "support", name: "support", memory, model: forkbaseMastraModel("openai/gpt-5-mini"), instructions: "..." });

await generateInForkbase(fb, { intent: "help ana", user: { id: "ana" } }, support, "I like window seats",
  { memory: { thread: "t-1", resource: "ana" } });
```

| | |
|---|---|
| Threads and messages | Forkbase's conversation store ([`/agents/v1/conversations`](../agents.md#a-frameworks-conversations-conversations)), on main and outside the runs, so a conversation is read the same way in every run. They are kept per caller: with an agent's `fba_` token, per agent |
| Working memory | resource-scoped working memory (`scope: "resource"`, Mastra's default) is one [Forkbase memory](../memory.md) per resource: `kind: "working_memory"`, scope `user_id` = the resource id. Written inside a run (`updateWorkingMemory`), it is staged with the run and applied when the run merges, with its versions, review and undo; a refused run's update never lands. Read outside a run, it is main's. At most 2,000 characters. Thread-scoped working memory stays in the thread's metadata |
| `ForkbaseVector(fb)` | Mastra's vector API on [vector collections](../vectors.md): an index is a collection (its name lowercased, other characters as `_`), metrics `cosine`, `euclidean` (`l2`) and `dotproduct` (`inner_product`). Filters are metadata equality, `$eq` and `$and`. Collections take the service key or a member's key, so this client is a separate one |

`forkbaseStore` has the memory domain only: give Mastra's other domains (workflows, scores, observability) their own
store if you use them.
