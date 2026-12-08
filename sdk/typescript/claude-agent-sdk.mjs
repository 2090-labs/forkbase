// Forkbase for the Claude Agent SDK (`@anthropic-ai/claude-agent-sdk`): an agent's turn works in a Forkbase run, with
// the run's tools as its only tools, its model calls through Forkbase's model gateway, and one proposal at the end.
//
//   import { createClient } from "@chronosdb/forkbase";
//   import { forkbaseOptions, withForkbaseQuery } from "@chronosdb/forkbase/claude-agent-sdk";
//
// Tested with @anthropic-ai/claude-agent-sdk 0.3.337.

const MCP_PREFIX = "mcp__forkbase__";

/**
 * Options for `query()` that put the agent in the session's run:
 * - the model at the gateway (`ANTHROPIC_BASE_URL` = `<forkbase>/llm`, the run's token as the key), every model the
 *   CLI uses (its background small model too) set to `model`;
 * - the run's MCP endpoint as the server `forkbase`, the only tools: no built-in file, shell or web tools
 *   (`tools: []`), no settings files (`settingSources: []`), no other MCP servers (`strictMcpConfig`), and anything
 *   not pre-approved is denied (`permissionMode: "dontAsk"`, a `PreToolUse` hook);
 * - `PostToolUse` entries for tools that aren't the run's (yours, from `mcpServers`/`allowedTools` in `extra`).
 *
 * `extra` is merged over the result (its `hooks`, `mcpServers` and `allowedTools` are added, not replaced).
 */
export function forkbaseOptions(session, { model, env = process.env, extra = {} } = {}) {
  if (!model) throw new TypeError("forkbaseOptions: a model, as Forkbase's provider/model id (anthropic/claude-...)");
  const allowed = [`${MCP_PREFIX}*`, ...(extra.allowedTools || [])];
  const ours = (name) => name.startsWith(MCP_PREFIX);
  const allowedByUser = (name) => (extra.allowedTools || []).some((p) => (p.endsWith("*") ? name.startsWith(p.slice(0, -1)) : p === name));
  const deny = async (input) => {
    if (ours(input.tool_name) || allowedByUser(input.tool_name)) return {};
    return {
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "deny",
        permissionDecisionReason: `${input.tool_name} is outside the Forkbase run; only its tools are allowed`,
      },
    };
  };
  const ledger = async (input) => {
    if (ours(input.tool_name)) return {}; // the server records the run's own tools
    try {
      await session.log({ kind: "tool", name: input.tool_name, summary: input.tool_name, durationMs: input.duration_ms, detail: { tool_use_id: input.tool_use_id } });
    } catch {
      // the ledger is a record; a refused entry doesn't stop the agent
    }
    return {};
  };
  const hooks = { ...(extra.hooks || {}) };
  hooks.PreToolUse = [{ hooks: [deny] }, ...(hooks.PreToolUse || [])];
  hooks.PostToolUse = [{ hooks: [ledger] }, ...(hooks.PostToolUse || [])];
  const { hooks: _h, mcpServers: extraServers, allowedTools: _a, env: extraEnv, ...rest } = extra;
  const childEnv = { ...env, ...(extraEnv || {}) };
  delete childEnv.ANTHROPIC_AUTH_TOKEN; // the run's token goes as x-api-key; a bearer token would be sent instead
  return {
    model,
    fallbackModel: undefined,
    tools: [],
    allowedTools: allowed,
    permissionMode: "dontAsk",
    settingSources: [],
    strictMcpConfig: true,
    ...rest,
    env: {
      ...childEnv,
      ANTHROPIC_BASE_URL: session.llm.anthropic.baseURL,
      ANTHROPIC_API_KEY: session.llm.anthropic.apiKey,
      ANTHROPIC_MODEL: model,
      ANTHROPIC_DEFAULT_HAIKU_MODEL: model,
      ANTHROPIC_DEFAULT_SONNET_MODEL: model,
      ANTHROPIC_DEFAULT_OPUS_MODEL: model,
      ANTHROPIC_SMALL_FAST_MODEL: model,
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    },
    mcpServers: { ...(extraServers || {}), forkbase: { type: "http", url: session.mcp.url, headers: session.mcp.headers } },
    hooks,
  };
}

/**
 * Runs one `query()` in a new Forkbase run and proposes it when the agent's turn ends with success; an error result
 * or a throw discards it. Answers `{ result, messages, outcome, run, session }` (`result`: the SDK's result message).
 *
 *   const { result, outcome } = await withForkbaseQuery(fb, { intent: "close stale tickets" }, {
 *     prompt: "Close tickets untouched for 30 days", model: "anthropic/claude-sonnet-5-5" });
 */
export async function withForkbaseQuery(fb, opts, { prompt, model, options = {} }) {
  const { query } = await import("@anthropic-ai/claude-agent-sdk");
  const { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy } = opts || {};
  const s = await fb.agents.session({ intent: intent || (typeof prompt === "string" ? prompt : undefined), agent, user, thread, parent, tools, ttlSeconds, meta, policy });
  const messages = [];
  let result;
  try {
    for await (const m of query({ prompt, options: forkbaseOptions(s, { model, extra: options }) })) {
      messages.push(m);
      if (m.type === "result") result = m;
    }
  } catch (e) {
    await s.finish({ error: e });
    throw e;
  }
  if (!result || result.subtype !== "success" || result.is_error) {
    const why = result ? result.subtype === "success" ? result.result : result.subtype : "no result";
    const outcome = await s.finish({ error: new Error(`the agent's turn failed: ${why}`) });
    return { result, messages, outcome, run: s.run.id, session: s };
  }
  const outcome = await s.finish();
  return { result, messages, outcome, run: s.run.id, session: s };
}
