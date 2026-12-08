// Forkbase for Mastra. See mastra.mjs and docs/frameworks/mastra.md.
import type { Agent } from "@mastra/core/agent";
import type { RequestContext } from "@mastra/core/request-context";
import type { ForkbaseClient, Session, SessionOptions } from "./index.js";
import type { ForkbaseOutcome } from "./ai-sdk.js";

/** The Forkbase session in a Mastra request context. */
export function forkbaseSessionOf(requestContext: RequestContext | undefined): Session | undefined;

/** A Mastra model for a Forkbase `provider/model` id: the gateway with the run's token, inside a Forkbase run. */
export function forkbaseMastraModel(id: string, opts?: { api?: "chat" | "responses" }): (ctx: { requestContext: RequestContext }) => any;

/** `agent.generate` in a new run: proposed when it returns, discarded when it throws. */
export function generateInForkbase(
  fb: ForkbaseClient,
  opts: SessionOptions,
  agent: Agent<any, any, any>,
  messages: any,
  options?: Record<string, any>,
): Promise<{ result: any; outcome: ForkbaseOutcome; run: string; session: Session }>;

/** `agent.stream` in a new run; `outcome` resolves once the stream has finished and the run is proposed. */
export function streamInForkbase(
  fb: ForkbaseClient,
  opts: SessionOptions,
  agent: Agent<any, any, any>,
  messages: any,
  options?: Record<string, any>,
): Promise<{ stream: any; outcome: Promise<ForkbaseOutcome>; run: string; session: Session }>;
