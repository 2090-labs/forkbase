<!-- Generated from docs/frameworks/claude-agent-sdk.md by docs/build-llms.sh: edit that file, not this one. -->

# Claude Agent SDK

Run a [Claude Agent SDK](https://docs.claude.com/en/api/agent-sdk/overview) agent (TypeScript or Python) in a
Forkbase run: what it writes stays in the run until its turn is done and the run's policy merges it, holds it for a
person, or refuses it. The agent's tools are the run's, over the run's [MCP endpoint](../mcp.md), and its model calls
go through Forkbase's [model gateway](../gateway.md) with the run's token.

```bash
npm install @chronosdb/forkbase @anthropic-ai/claude-agent-sdk     # tested with 0.3.337
pip install "forkbase[claude-agent-sdk]"                          # claude-agent-sdk 0.2, tested with 0.2.190
```

```ts
import { createClient } from "@chronosdb/forkbase";
import { withForkbaseQuery } from "@chronosdb/forkbase/claude-agent-sdk";

const fb = createClient("http://127.0.0.1:8000", agentToken);   // an agent's fba_ token: its policy decides the merge
const { result, outcome } = await withForkbaseQuery(fb, { intent: "close stale tickets", user: { id: "kim" } }, {
  prompt: "Close every ticket untouched for 30 days",
  model: "anthropic/claude-sonnet-5-5",
});
result.result;     // the agent's answer
outcome.status;    // "merged", "held" (with reasons), or "conflict"
```

```python
from forkbase import create_client
from forkbase.integrations.claude_agent_sdk import run_in_forkbase

fb = create_client("http://127.0.0.1:8000", agent_token)
out = await run_in_forkbase("Close every ticket untouched for 30 days", fb, model="anthropic/claude-sonnet-5-5",
                            intent="close stale tickets", user={"id": "kim"})
out["result"].result, out["outcome"]
```

## `withForkbaseQuery(fb, opts, { prompt, model, options })` / `run_in_forkbase(prompt, client, *, model, ...)`

One `query()` in a new run (from [`agents.session()`](../sdks.md)). `opts` (Python: keyword arguments) are the
session's: `intent`, `user`, `thread`, `parent`, `tools`, `policy`, `ttlSeconds`/`ttl_seconds`. `options` are the
SDK's own (`Options` / `ClaudeAgentOptions`): a system prompt, `maxTurns`, your own MCP servers and hooks. A turn
that ends with a `success` result is proposed; an error result or an exception discards the run. It answers
`{ result, messages, outcome, run, session }`.

| | |
|---|---|
| The model | a Forkbase `provider/model` id (`anthropic/claude-sonnet-5-5`), and every model the CLI uses (its background small model too) is set to it. `ANTHROPIC_BASE_URL` is the gateway, `ANTHROPIC_API_KEY` the run's token, `ANTHROPIC_AUTH_TOKEN` is removed, and non-essential traffic is off |
| The tools | the run's MCP server, named `forkbase` (`mcp__forkbase__sql_query`, `...__sql_execute`, memory, the queued actions). Claude Code's built-in tools are off (`tools: []`), no settings files are read (`settingSources: []`), no other MCP servers load (`strictMcpConfig`), and a `PreToolUse` hook denies any tool that isn't the run's or in your `allowedTools` |
| Your tools | MCP servers you pass in `options.mcpServers` and allow in `options.allowedTools` are added; their calls are added to the ledger as `tool` entries by a `PostToolUse` hook |
| Memory | `memory_add`, `memory_search` and `memory_profile` without a `scope` are scoped to the run's user (the session's `user.id`, or the `sub` of the user it acts as) and thread |

`forkbaseOptions(session, { model, extra })` (Python: `forkbase_options(session, model=..., options=...)`) gives the
options alone, to call `query()` or `ClaudeSDKClient` yourself in a session you finish.

Claude Code keeps sessions and transcripts in `~/.claude`; set `CLAUDE_CONFIG_DIR` in the agent's environment to keep
them elsewhere.

## An example

[`examples/claude-agent-ops`](https://github.com/2090-labs/forkbase/tree/main/examples/claude-agent-ops): an ops
agent closes stale tickets in a run, with the run's tools only; the policy merges up to five rows.
