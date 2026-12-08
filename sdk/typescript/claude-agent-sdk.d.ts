// Forkbase for the Claude Agent SDK. See claude-agent-sdk.mjs and docs/frameworks/claude-agent-sdk.md.
import type { Options, SDKMessage, SDKResultMessage } from "@anthropic-ai/claude-agent-sdk";
import type { ForkbaseClient, Session, SessionOptions } from "./index.js";
import type { ForkbaseOutcome } from "./ai-sdk.js";

/** Options for `query()` that put the agent in the session's run (the gateway, the run's MCP tools only, hooks). */
export function forkbaseOptions(session: Session, opts: { model: string; env?: Record<string, string | undefined>; extra?: Options }): Options;

/** One `query()` in a new run, proposed when the turn ends with success and discarded otherwise. */
export function withForkbaseQuery(
  fb: ForkbaseClient,
  opts: SessionOptions,
  args: { prompt: string | AsyncIterable<any>; model: string; options?: Options },
): Promise<{ result: SDKResultMessage | undefined; messages: SDKMessage[]; outcome: ForkbaseOutcome; run: string; session: Session }>;
