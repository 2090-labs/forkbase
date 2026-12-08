// Forkbase for LangGraph.js. See langgraph.mjs and docs/frameworks/langgraph.md.
import type { BaseCheckpointSaver, BaseStore, CheckpointTuple, Operation, OperationResults, SerializerProtocol } from "@langchain/langgraph-checkpoint";
import type { ForkbaseClient, Session, SessionOptions } from "./index.js";
import type { ForkbaseOutcome } from "./ai-sdk.js";

/** The Forkbase session of the graph invocation running now (from a node's `config`, or the current one). */
export function forkbaseSession(config?: { configurable?: Record<string, any> }): Session | null;

/** LangGraph's checkpointer, kept by Forkbase on `/agents/v1/threads` (each agent sees its own threads). */
export class ForkbaseSaver extends BaseCheckpointSaver {
  constructor(client: ForkbaseClient, opts?: { serde?: SerializerProtocol });
  getTuple(config: any): Promise<CheckpointTuple | undefined>;
  list(config: any, options?: { limit?: number; before?: any; filter?: Record<string, any> }): AsyncGenerator<CheckpointTuple>;
  put(config: any, checkpoint: any, metadata: any, newVersions?: any): Promise<any>;
  putWrites(config: any, writes: any[], taskId: string, taskPath?: string): Promise<void>;
  deleteThread(threadId: string): Promise<void>;
}

/** LangGraph's long-term store on Forkbase memory: writes inside a run (`withForkbaseRun`), staged until it merges. */
export class ForkbaseStore extends BaseStore {
  constructor(client: ForkbaseClient, opts?: { scan?: number });
  batch<Op extends Operation[]>(operations: Op): Promise<OperationResults<Op>>;
}

export interface ForkbaseRunOptions extends Omit<SessionOptions, "intent" | "thread" | "parent"> {
  /** The run's intent, or a function of the graph's input. */
  intent?: string | ((input: any) => string);
}

/** A compiled graph whose threads each work in one Forkbase run; everything else is the graph's. */
export type ForkbaseGraph<G> = G & {
  readonly graph: G;
  /** The outcome of each thread's last run once proposed (`discarded` after an exception). */
  readonly outcomes: Record<string, ForkbaseOutcome>;
  /** The open session of a thread (stopped at an interrupt), if any. */
  session(threadId: string): Session | null;
};

/**
 * Wraps a compiled graph so each thread works in one Forkbase run until the graph finishes: proposed then, discarded on
 * an exception, kept open across an `interrupt`. Invoking from an earlier checkpoint restores the run's data there.
 */
export function withForkbaseRun<G>(graph: G, client: ForkbaseClient, opts?: ForkbaseRunOptions): ForkbaseGraph<G>;
