// Forkbase for Mastra (`@mastra/core` 1): an agent's `generate` or `stream` works in a Forkbase run, with the run's
// tools, its model calls through Forkbase's model gateway, and one proposal at the end.
//
//   import { Agent } from "@mastra/core/agent";
//   import { createClient } from "@chronosdb/forkbase";
//   import { forkbaseMastraModel, generateInForkbase } from "@chronosdb/forkbase/mastra";
//
//   const agent = new Agent({ id: "support", name: "support", instructions: "...", model: forkbaseMastraModel("openai/gpt-5-mini") });
//   const { result, outcome } = await generateInForkbase(fb, { intent: "refund 812" }, agent, "Refund order 812");
//
// Needs `@mastra/core`, `ai` and the providers you use (`@ai-sdk/openai`, `@ai-sdk/anthropic`); tested with
// @mastra/core 1.87.0.

import { RequestContext } from "@mastra/core/request-context";
import { forkbaseModel, forkbaseTools } from "./ai-sdk.mjs";

const KEY = "forkbase";

/** The Forkbase session in a Mastra request context (set by `generateInForkbase` / `streamInForkbase`). */
export function forkbaseSessionOf(requestContext) {
  return requestContext && typeof requestContext.get === "function" ? requestContext.get(KEY) : undefined;
}

/**
 * A Mastra model (a dynamic argument) for a Forkbase `provider/model` id: inside a Forkbase run it is the model at
 * the gateway with the run's token (`forkbaseModel` from `@chronosdb/forkbase/ai-sdk`). Outside one it throws, so an
 * agent built with it only runs through `generateInForkbase` / `streamInForkbase`.
 */
export function forkbaseMastraModel(id, { api } = {}) {
  return ({ requestContext }) => {
    const s = forkbaseSessionOf(requestContext);
    if (!s) throw new Error(`forkbaseMastraModel(${id}): run the agent with generateInForkbase or streamInForkbase`);
    return forkbaseModel(s, id, { api });
  };
}

function prepare(s, options = {}) {
  const requestContext = options.requestContext || new RequestContext();
  requestContext.set(KEY, s);
  return {
    ...options,
    requestContext,
    // the run's tools beside the agent's own, as a toolset of their own
    toolsets: { ...(options.toolsets || {}), forkbase: forkbaseTools(s) },
  };
}

const sessionOpts = (o = {}) => {
  const { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy } = o;
  return { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy };
};

/**
 * `agent.generate(messages, options)` in a new Forkbase run, proposed when it returns and discarded when it throws.
 * Answers `{ result, outcome, run, session }`.
 */
export async function generateInForkbase(fb, opts, agent, messages, options = {}) {
  const s = await fb.agents.session(sessionOpts({ intent: typeof messages === "string" ? messages : undefined, ...opts }));
  let result;
  try {
    result = await agent.generate(messages, prepare(s, options));
  } catch (e) {
    await s.finish({ error: e });
    throw e;
  }
  if (result && result.error) {
    const outcome = await s.finish({ error: result.error });
    return { result, outcome, run: s.run.id, session: s };
  }
  const outcome = await s.finish();
  return { result, outcome, run: s.run.id, session: s };
}

/**
 * `agent.stream(messages, options)` in a new Forkbase run. Answers `{ stream, outcome, run, session }`: read the
 * stream as usual; `outcome` resolves once it has finished and the run is proposed (or discarded after an error).
 */
export async function streamInForkbase(fb, opts, agent, messages, options = {}) {
  const s = await fb.agents.session(sessionOpts({ intent: typeof messages === "string" ? messages : undefined, ...opts }));
  let settle;
  const outcome = new Promise((ok) => (settle = ok));
  const done = (error) => s.finish(error ? { error } : undefined).then(settle, (e) => settle({ status: "error", error: String(e) }));
  let stream;
  try {
    stream = await agent.stream(messages, {
      ...prepare(s, options),
      onFinish: async (r) => {
        if (options.onFinish) await options.onFinish(r);
        await done(r && r.error);
      },
      onError: async (e) => {
        if (options.onError) await options.onError(e);
        await done(e && e.error ? e.error : e);
      },
      onAbort: async (e) => {
        if (options.onAbort) await options.onAbort(e);
        await done(new Error("aborted"));
      },
    });
  } catch (e) {
    await s.finish({ error: e });
    throw e;
  }
  return { stream, outcome, run: s.run.id, session: s };
}
