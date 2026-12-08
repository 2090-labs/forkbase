<!-- Generated from docs/frameworks.md by docs/build-llms.sh: edit that file, not this one. -->

# Frameworks

Forkbase works with the agent framework you already use. An adapter puts the framework's work in a Forkbase run:

- what the agent's tools write stays in the run's own world;
- when the agent is done, the run's policy merges it, holds it for a person, or refuses it;
- the run's ledger shows every model call, tool call and handoff.

Each adapter ships inside the SDK, with no extra package. Install the framework beside it.

| Framework | Language | Import | What it does |
|---|---|---|---|
| [LangGraph](frameworks/langgraph.md) | Python, JavaScript | `forkbase.integrations.langgraph`, `@chronosdb/forkbase/langgraph` | one run per thread; checkpoints on Forkbase; time travel rewinds the data; the store on Forkbase memory |
| [OpenAI Agents SDK](frameworks/openai-agents.md) | Python, JavaScript | `forkbase.integrations.openai_agents`, `@chronosdb/forkbase/openai-agents` | one run per `Runner.run`; the run's tools on every agent, handoffs included; tool approvals keep the run open |
| [Vercel AI SDK](frameworks/ai-sdk.md) | JavaScript | `@chronosdb/forkbase/ai-sdk` | `generateText` and `streamText` in a run; chat routes that stream the run's outcome |
| [Claude Agent SDK](frameworks/claude-agent-sdk.md) | Python, JavaScript | `forkbase.integrations.claude_agent_sdk`, `@chronosdb/forkbase/claude-agent-sdk` | one `query()` in a run, with the run's MCP tools as its only tools |
| [Mastra](frameworks/mastra.md) | JavaScript | `@chronosdb/forkbase/mastra` | `generate` and `stream` in a run; Mastra memory (threads, messages, working memory, vectors) on Forkbase |

## The same in every adapter

| | |
|---|---|
| The run | started with [`agents.session()`](sdks.md): `intent`, `user` (a person's token acts as them; an id scopes memory), `thread`, `parent`, `tools` (the groups `sql`, `memory`, `actions`, `mcp`, `accounts`), `policy`, `ttl` |
| The tools | the run's own: `describe_schema`, `sql_query` (read-only), `sql_execute`, the queued actions (`email_send`, `slack_post`, `http_request`, sent only after the merge), memory. A refused call goes back to the model as an error |
| The model | a Forkbase `provider/model` id (`openai/gpt-5-mini`, `anthropic/claude-haiku-5-5`) called through the [model gateway](gateway.md) with the run's token: the provider's key stays in Forkbase, each call is metered on the run |
| The ledger | model calls are recorded by the gateway and the run's tools by the server; the framework's own tools and handoffs are added by the adapter |
| The end | a finished agent proposes the run (`merged`, `held` with `reasons`, or `conflict`); an exception discards it; a run waiting for a person (an interrupt, a tool approval) stays open until it's resumed or its TTL runs out |

## Without a framework

Any agent can work in a run without an adapter:

- the [MCP endpoint](mcp.md) with the run's token;
- the session's tools in OpenAI or Anthropic format (`s.tools.openai()`, `s.tools.runOpenAI(message)`; see [SDKs](sdks.md));
- the run's `database_url` with any Postgres driver (see [Agents](agents.md)).
