<!-- Generated from docs/frameworks/langgraph.md by docs/build-llms.sh: edit that file, not this one. -->

# LangGraph

Run a LangGraph graph on Forkbase: each conversation (a `thread_id`) works in a Forkbase run, so what its nodes write
to the database stays in the run until the graph finishes and the run's policy merges it, holds it for a person, or
refuses it. LangGraph's checkpoints are kept by Forkbase, and going back to an earlier checkpoint puts the run's data
back as it was there too.

```bash
pip install "forkbase[langgraph]"      # langgraph 1.2 and langgraph-checkpoint 4.3, tested with 1.2.25 and 4.3.2
```

```python
from forkbase import create_client
from forkbase.integrations.langgraph import ForkbaseSaver, ForkbaseStore, forkbase_session, with_forkbase_run
from langgraph.graph import StateGraph, START, END

fb = create_client("http://127.0.0.1:8000", agent_token)   # an agent's fba_ token: its policy decides the merge

def refund(state, config):
    s = forkbase_session(config)                             # the run this invocation works in
    s.run.sql("update orders set status = 'refunded' where id = $1", [state["order"]])
    return {"note": "refunded"}

builder = StateGraph(State)
builder.add_node("refund", refund)
builder.add_edge(START, "refund")
builder.add_edge("refund", END)
graph = builder.compile(checkpointer=ForkbaseSaver(fb), store=ForkbaseStore(fb))

app = with_forkbase_run(graph, fb, intent="refund an order")
app.invoke({"order": 812}, {"configurable": {"thread_id": "ticket-812"}})
app.outcomes["ticket-812"]     # {"status": "merged"}, or "held" with reasons, or "conflict"
```

## One run per thread

`with_forkbase_run(graph, client, intent=..., agent=None, user=None, tools=None, policy=None, ttl_seconds=None)`
wraps a compiled graph. `invoke`, `ainvoke` and `stream` start a run for the thread (with
[`agents.session()`](../sdks.md), so `thread` is the `thread_id` and each later run's `parent` is the one before)
and decide it when the graph stops:

| The graph | The run |
|---|---|
| reaches `END` | proposed: `merged`, `held` (with `reasons`) or `conflict`, in `app.outcomes[thread_id]` |
| stops at an `interrupt()` | stays open. `app.invoke(Command(resume=...), config)` continues in the same run |
| raises | discarded (`{"status": "discarded", "error"}`), and the exception goes on |

`intent` is a string or a function of the input. A node finds its session with `forkbase_session(config)`: `run.sql`
in the run's world, `tools` (the run's tools in each model API's format), `llm` (the [model gateway](../gateway.md)
with the run's token), `log`. Everything else of the graph (`get_state`, `get_state_history`, `update_state`) is the
graph's own. The wrapper invokes with `durability="sync"`, so each checkpoint is stored before the next step runs.

A graph waiting at an interrupt keeps its run open until the run's TTL (`[agents] run_ttl_s`, one hour by default, or
`ttl_seconds`). An interrupt is a review step inside the graph; for a person to approve the run's changes
themselves, let the policy hold the run instead (see [Agents](../agents.md)).

## The checkpointer: `ForkbaseSaver`

`ForkbaseSaver(client)` keeps LangGraph's checkpoints and pending writes on main through
[`/agents/v1/threads`](../agents.md#a-frameworks-checkpointer-threads), owned by the client's agent (or the service
key), so a thread's history outlives its runs and each agent sees its own threads. Values are stored with LangGraph's
serializer. `list` filters on metadata, `before` and `limit` for one thread; listing every thread isn't offered.

It works without the wrapper too, as any checkpointer. Inside a run it adds `forkbase_run` to each checkpoint's
metadata and names the run's data at that checkpoint.

## Time travel rewinds the data

Invoking from an earlier checkpoint (`app.invoke(None, earlier.config)`, the config of a `get_state_history` entry)
while the thread's run is open restores the run's data to that checkpoint before the graph replays. A node that
inserted a row runs again without a duplicate key, and the run's ledger shows a `restore` entry.

Once the run is decided its changes are on main and stay there: a later invocation from an old checkpoint starts a
new run from main as it is. Starting a run from a past checkpoint, with both timelines kept, waits for the engine
(see [Agents](../agents.md)).

## The store: `ForkbaseStore`

`ForkbaseStore(client)` is LangGraph's long-term store on [Forkbase memory](../memory.md). The namespace's labels give
the memory's scope: `("users", id)` the person, `("threads", t)`, `("agents", a)`, `("apps", a)`; a namespace without
one is the app `langgraph`. Values of the form `{"content": "text"}` are stored as that text, others as JSON.
Memories about a person or a thread merge with the run; shared ones (an agent's or an app's) hold it for a person
unless the policy's `[forkbase.memory]` says otherwise (see [Memory in runs](../memory.md#memory-in-runs)).

| | |
|---|---|
| `put`, `delete` | inside a run only: staged with the run's other changes and merged with it. Outside a run they raise `ForkbaseError` (`run_required`). A delete forgets the memory (kept in its history) |
| `get` | the item by namespace and key, from the scope's newest 500 memories |
| `search(prefix, query=...)` | memory's search within the scope, then the namespace prefix and `filter` (`$eq`, `$ne`, `$gt`, `$gte`, `$lt`, `$lte`) |
| `search(prefix)` without a query | the scope's memories under the prefix, newest first |
| `list_namespaces` | not supported (memory is read by scope) |

Items' `created_at` and `updated_at` are the memory's. TTLs aren't supported.

## asyncio and streaming

`await app.ainvoke(...)`, `app.stream(...)` and the async saver and store methods behave the same; the session follows
the invocation into LangGraph's worker threads.

## JavaScript: LangGraph.js

The same adapter for [LangGraph.js](https://github.com/langchain-ai/langgraphjs), in `@chronosdb/forkbase/langgraph`:

```bash
npm install @chronosdb/forkbase @langchain/langgraph     # tested with @langchain/langgraph 1.7.7, -checkpoint 1.2.3
```

```js
import { createClient } from "@chronosdb/forkbase";
import { ForkbaseSaver, ForkbaseStore, forkbaseSession, withForkbaseRun } from "@chronosdb/forkbase/langgraph";

const fb = createClient("http://127.0.0.1:8000", agentToken);

async function refund(state, config) {
  await forkbaseSession(config).run.sql("update orders set status = 'refunded' where id = $1", [state.order]);
  return { note: "refunded" };
}

const graph = new StateGraph(State).addNode("refund", refund).addEdge(START, "refund").addEdge("refund", END)
  .compile({ checkpointer: new ForkbaseSaver(fb), store: new ForkbaseStore(fb) });
const app = withForkbaseRun(graph, fb, { intent: "refund an order" });
await app.invoke({ order: 812 }, { configurable: { thread_id: "ticket-812" } });
app.outcomes["ticket-812"];   // { status: "merged" }, or "held" with reasons, or "conflict"
```

Everything above holds, with JavaScript names:

- `withForkbaseRun(graph, client, { intent, agent, user, tools, policy, ttlSeconds })`. Its `invoke` and `stream` (an
  async iterable, the run proposed once it ends) decide the run as in the table above, and `app.session(threadId)` is
  a thread's open session.
- `forkbaseSession(config)` finds a node's session. The session follows the invocation through `AsyncLocalStorage`.
- The store is `config.store` in a node (`put`, `get`, `search`, `delete`).

Both savers store LangGraph's serialized values, so a thread is read back by the language that wrote it.

## An example

[`examples/langgraph-support`](https://github.com/2090-labs/forkbase/tree/main/examples/langgraph-support): a support
agent that looks up an order, asks a person before a refund (an interrupt), refunds it in the run and remembers the
customer's preference, with the model called through the gateway. `support.py` in Python, `support.mjs` in JavaScript.
