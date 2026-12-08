// Forkbase for the Vercel AI SDK (`ai` 7): a generateText / streamText call works in a Forkbase run, with the run's
// tools, its model calls through Forkbase's model gateway, and one proposal at the end.
//
//   import { createClient } from "@chronosdb/forkbase";
//   import { withForkbaseRun, forkbaseModel, forkbaseTools, forkbaseChatResponse } from "@chronosdb/forkbase/ai-sdk";
//
// Needs `ai` and the providers you use (`@ai-sdk/openai`, `@ai-sdk/anthropic`); tested with ai 7.1.1,
// @ai-sdk/openai 4.0.130 and @ai-sdk/anthropic 4.0.115.

import { createUIMessageStream, createUIMessageStreamResponse, jsonSchema, streamText, tool } from "ai";

const anthropicSdk = await import("@ai-sdk/anthropic").catch(() => null);
const openaiSdk = await import("@ai-sdk/openai").catch(() => null);

/**
 * A model for Forkbase's `provider/model` id ("openai/gpt-5-mini", "anthropic/claude-haiku-5-5"), called through the
 * model gateway with the session's run token: the provider's key stays in Forkbase and each call is in the run's
 * ledger. Anthropic models speak Messages (`@ai-sdk/anthropic`); every other speaks OpenAI Chat Completions
 * (`@ai-sdk/openai`), or Responses with `{ api: "responses" }`.
 */
export function forkbaseModel(session, id, { api = "chat" } = {}) {
  if (typeof id !== "string" || !id.includes("/")) throw new TypeError(`forkbaseModel: a provider/model id, not ${id}`);
  if (id.startsWith("anthropic/")) {
    if (!anthropicSdk) throw new Error("forkbaseModel: install @ai-sdk/anthropic for anthropic/ models");
    const p = anthropicSdk.createAnthropic({ baseURL: `${session.llm.anthropic.baseURL}/v1`, apiKey: session.llm.anthropic.apiKey });
    return p(id);
  }
  if (!openaiSdk) throw new Error("forkbaseModel: install @ai-sdk/openai");
  const p = openaiSdk.createOpenAI({ baseURL: session.llm.openai.baseURL, apiKey: session.llm.openai.apiKey });
  return api === "responses" ? p.responses(id) : p.chat(id);
}

/** The session's tools as AI SDK tools, each run in the session's run. A failing tool throws (the model sees the error). */
export function forkbaseTools(session) {
  const out = {};
  for (const t of session.tools.list) {
    out[t.name] = tool({
      description: t.description || t.name,
      inputSchema: jsonSchema(t.inputSchema || { type: "object", properties: {} }),
      execute: (input) => session.tools.call(t.name, input ?? {}),
    });
  }
  return out;
}

const sessionOpts = (o = {}) => {
  const { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy } = o;
  return { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy };
};

/**
 * Runs `fn(session)` in a new Forkbase run and proposes it when `fn` returns; a throw discards the run and goes on.
 * Answers `{ result, outcome, run }` (`outcome`: `merged`, `held` with `reasons`, or `conflict`).
 *
 *   const { result, outcome } = await withForkbaseRun(fb, { intent: "refund order 812" }, (s) =>
 *     generateText({ model: forkbaseModel(s, "openai/gpt-5-mini"), tools: forkbaseTools(s), stopWhen: stepCountIs(5), prompt }));
 */
export async function withForkbaseRun(fb, opts, fn) {
  const s = await fb.agents.session(sessionOpts(opts));
  let result;
  try {
    result = await fn(s);
  } catch (e) {
    await s.finish({ error: e });
    throw e;
  }
  const outcome = await s.finish();
  return { result, outcome, run: s.run.id, session: s };
}

/**
 * A chat route's answer (Next.js, Hono, ...): `streamText` in a new Forkbase run, streamed as UI messages. The run's
 * tools are added to `tools`, a string `model` is a `forkbaseModel`. When the model is done the run is proposed and
 * a `data-forkbase` part tells the UI what happened: `{ run, status, reasons? }` (`merged`, `held`, `conflict`, or
 * `discarded` after an error).
 *
 *   export const POST = async (req) => {
 *     const { messages } = await req.json();
 *     return forkbaseChatResponse(fb, { intent: "support chat", user: { token } }, {
 *       model: "openai/gpt-5-mini", messages: await convertToModelMessages(messages), stopWhen: stepCountIs(5) });
 *   };
 */
export async function forkbaseChatResponse(fb, opts, { model, api, tools, onEnd, ...rest }, init = {}) {
  const s = await fb.agents.session(sessionOpts(opts));
  const stream = createUIMessageStream({
    execute: async ({ writer }) => {
      writer.write({ type: "data-forkbase", data: { run: s.run.id, status: "open" } });
      const result = streamText({
        ...rest,
        model: typeof model === "string" ? forkbaseModel(s, model, { api }) : model,
        tools: { ...forkbaseTools(s), ...(tools || {}) },
        onEnd,
      });
      // read in order, so the run's outcome follows the model's last part
      for await (const chunk of result.toUIMessageStream({ sendFinish: false })) writer.write(chunk);
      let outcome;
      try {
        await result.finishReason;
      } catch (e) {
        outcome = await s.finish({ error: e });
        writer.write({ type: "data-forkbase", data: { run: s.run.id, ...outcome } });
        return;
      }
      outcome = await s.finish();
      writer.write({ type: "data-forkbase", data: { run: s.run.id, ...outcome } });
      writer.write({ type: "finish" });
    },
  });
  return createUIMessageStreamResponse({ stream, ...init });
}
