// Forkbase for the OpenAI Agents SDK. See openai-agents.mjs and docs/frameworks/openai-agents.md.
import type { Agent, FunctionTool, ModelProvider, RunConfig, RunResult, RunState, Runner } from "@openai/agents";
import type { ForkbaseClient, Session, SessionOptions } from "./index.js";
import type { ForkbaseOutcome } from "./ai-sdk.js";

type Api = "chat_completions" | "responses";

/** The session's tools as the SDK's function tools, each run in the session's run. */
export function forkbaseTools(session: Session): FunctionTool<any, any, any>[];

/** A model provider on Forkbase's model gateway with the run's token. */
export function forkbaseModelProvider(session: Session, opts?: { api?: Api }): ModelProvider;

/** The agent, and every agent it hands off to, copied with the session's run tools added. */
export function forkbaseAgent<A extends Agent<any, any>>(agent: A, session: Session): A;

/** A `Runner` on the gateway, tracing off unless `trace`, adding the agents' own tool calls and handoffs to the ledger. */
export function forkbaseRunner(session: Session, opts?: { api?: Api; trace?: boolean; config?: Partial<RunConfig> }): Runner;

export interface RunInForkbaseOptions extends SessionOptions {
  /** Continue an open session (after interruptions). */
  session?: Session;
  api?: Api;
  trace?: boolean;
  runConfig?: Partial<RunConfig>;
  /** More options for `Runner.run` (`maxTurns`, `context`, ...; not `stream`). */
  [option: string]: any;
}

/** `Runner.run` in a Forkbase run, proposed at the end (left open while `interruptions` wait for approval). */
export function runInForkbase<A extends Agent<any, any>>(
  agent: A,
  input: string | any[] | RunState<any, A>,
  client: ForkbaseClient,
  opts?: RunInForkbaseOptions,
): Promise<RunResult<any, A> & { forkbase: { run: string; outcome: ForkbaseOutcome | null; session: Session } }>;
