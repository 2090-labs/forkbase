// Forkbase for the OpenAI Agents SDK (`@openai/agents`): an agent run works in a Forkbase run, with the run's tools,
// its model calls through Forkbase's model gateway, and one proposal at the end.
//
//   import { Agent } from "@openai/agents";
//   import { createClient } from "@chronosdb/forkbase";
//   import { runInForkbase } from "@chronosdb/forkbase/openai-agents";
//
//   const fb = createClient(url, agentToken);
//   const agent = new Agent({ name: "refunds", instructions: "...", model: "openai/gpt-5-mini" });
//   const result = await runInForkbase(agent, "Refund order 812", fb, { intent: "refund order 812" });
//   result.finalOutput;
//   result.forkbase.outcome;   // { status: "merged" }, "held" with reasons, "conflict", or "discarded"
//
// - The model: every agent's model name (`"openai/gpt-5-mini"`, `"anthropic/claude-haiku-5-5"`: Forkbase's
//   `provider/model` ids) is called through the model gateway with the run's token, on Chat Completions (or
//   `api: "responses"`). An agent whose `model` is a `Model` object keeps it, and its calls bypass Forkbase.
// - The tools: the run's tools (`sql_query`, `sql_execute`, `describe_schema`, the queued actions, memory) are added
//   to every agent of the run (handoffs included) as function tools. `tools: ["sql"]` keeps some groups.
// - The ledger: model calls are recorded by the gateway, the run's tools by the server; the agents' own function tools
//   and each handoff are added as `tool` and `handoff` entries.
// - Tracing: off for the run by default (`trace: false`); the SDK's exporter sends to api.openai.com. Never put an
//   `fbr_` token in `OPENAI_API_KEY`.
// - The end: a finished run is proposed; an exception discards it and is thrown on. A run that stops for tool
//   approvals (`result.interruptions`) stays open: resume with `runInForkbase(agent, result.state, fb, { session })`.
//
// The same behaviour as the Python adapter (`forkbase.integrations.openai_agents`). Tested with @openai/agents 0.23.1.

import { Agent, OpenAIProvider, Runner, tool } from "@openai/agents";
import { ForkbaseError } from "./index.mjs";

const SCHEMA = { type: "object", properties: {}, required: [], additionalProperties: true };

/** The session's tools as the SDK's function tools, each run in the session's run (a failure goes back to the model). */
export function forkbaseTools(session) {
  return session.tools.list.map((t) =>
    tool({
      name: t.name,
      description: t.description || t.name,
      parameters: { ...SCHEMA, ...(t.inputSchema || {}), additionalProperties: true, required: (t.inputSchema && t.inputSchema.required) || [] },
      strict: false,
      async execute(args) {
        try {
          const parsed = typeof args === "string" ? (args ? JSON.parse(args) : {}) : args || {};
          const out = await session.tools.call(t.name, parsed);
          return typeof out === "string" ? out : JSON.stringify(out);
        } catch (e) {
          if (e instanceof ForkbaseError) return `Error: ${e.message}`;
          if (e instanceof SyntaxError) return `Error: the arguments aren't JSON: ${e.message}`;
          throw e;
        }
      },
    }),
  );
}

/** A model provider for the SDK: Forkbase's model gateway with the run's token. */
export function forkbaseModelProvider(session, { api = "chat_completions" } = {}) {
  const gw = session.llm.openai;
  return new OpenAIProvider({ baseURL: gw.baseURL, apiKey: gw.apiKey, useResponses: api === "responses" });
}

// every agent reachable by handoffs gets the run's tools (cloned: the caller's agents stay as they were)
function withTools(agent, tools, seen) {
  if (seen.has(agent)) return seen.get(agent);
  const names = new Set(tools.map((t) => t.name));
  const copy = agent.clone({ tools: [...agent.tools.filter((t) => !names.has(t.name)), ...tools] });
  seen.set(agent, copy);
  copy.handoffs = agent.handoffs.map((h) => (h instanceof Agent ? withTools(h, tools, seen) : h));
  return copy;
}

/** The agent with the session's run tools added to it and to every agent it hands off to (copies). */
export function forkbaseAgent(agent, session) {
  return withTools(agent, forkbaseTools(session), new Map());
}

/**
 * A `Runner` for the session: its model provider is the gateway, tracing is off unless `trace`, and it adds the agents'
 * own tool calls and handoffs to the run's ledger. `config` is more of the Runner's config.
 */
export function forkbaseRunner(session, { api = "chat_completions", trace = false, config = {} } = {}) {
  const runner = new Runner({ ...config, modelProvider: forkbaseModelProvider(session, { api }), tracingDisabled: config.tracingDisabled || !trace });
  const ours = new Set(session.tools.list.map((t) => t.name));
  const started = new Map();
  const log = async (entry) => {
    try {
      await session.log(entry);
    } catch {
      // the ledger is a record; a refused entry doesn't stop the agent
    }
  };
  const callId = (details) => (details && details.toolCall && (details.toolCall.callId || details.toolCall.id)) || "";
  runner.on("agent_tool_start", (_ctx, agent, t, details) => {
    started.set(`${agent.name}:${t.name}:${callId(details)}`, Date.now());
  });
  runner.on("agent_tool_end", (_ctx, agent, t, _result, details) => {
    const key = `${agent.name}:${t.name}:${callId(details)}`;
    const began = started.get(key);
    started.delete(key);
    if (ours.has(t.name)) return; // the server records the run's own tools
    const entry = { kind: "tool", name: t.name, summary: `${agent.name}: ${t.name}`, detail: { agent: agent.name } };
    if (began !== undefined) entry.durationMs = Date.now() - began;
    runner._forkbaseLog.push(log(entry));
  });
  runner.on("agent_handoff", (_ctx, from, to) => {
    runner._forkbaseLog.push(log({ kind: "handoff", summary: `${from.name} to ${to.name}`, detail: { from: from.name, to: to.name } }));
  });
  runner._forkbaseLog = [];
  return runner;
}

/**
 * Runs `agent` in a Forkbase run and proposes it at the end. Answers the SDK's result with
 * `result.forkbase = { run, outcome, session }`. `session` continues an open one (after interruptions). `options` go
 * to `Runner.run` (not `stream`: use `forkbaseRunner` and `forkbaseAgent` for a streamed run, then `session.finish()`).
 */
export async function runInForkbase(
  agent,
  input,
  client,
  { intent, user, thread, parent, tools, policy, ttlSeconds, session, api = "chat_completions", trace = false, runConfig, ...options } = {},
) {
  if (options.stream) throw new TypeError("runInForkbase: not streamed; use forkbaseRunner(session) and forkbaseAgent(agent, session)");
  let s = session;
  if (!s) {
    s = await client.agents.session({
      intent: intent || (typeof input === "string" ? input : undefined) || agent.name,
      user,
      thread,
      parent,
      tools,
      policy,
      ttlSeconds,
    });
  }
  const runner = forkbaseRunner(s, { api, trace, config: runConfig });
  let result;
  try {
    result = await runner.run(forkbaseAgent(agent, s), input, options);
  } catch (e) {
    await Promise.allSettled(runner._forkbaseLog);
    await s.finish({ error: e });
    throw e;
  }
  await Promise.allSettled(runner._forkbaseLog);
  // waiting for approvals: the run stays open for the resume
  const outcome = result.interruptions && result.interruptions.length ? null : await s.finish();
  result.forkbase = { run: s.run.id, outcome, session: s };
  return result;
}
