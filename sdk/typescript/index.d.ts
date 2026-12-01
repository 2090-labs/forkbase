// Chronobase for TypeScript and JavaScript.

export class ChronobaseError extends Error {
  status: number;
  code: string;
  body: unknown;
}

export interface SqlResult {
  columns: string[];
  rows: unknown[][];
  [k: string]: unknown;
}

export interface ProposeOutcome {
  status: "merged" | "held" | "conflict" | string;
  reasons?: string[];
  [k: string]: unknown;
}

export interface RunData {
  id: string;
  status: string;
  agent?: string;
  intent?: string;
  token?: string;
  database_url?: string;
  [k: string]: unknown;
}

export interface RunOptions {
  /** With the service key: whose run it is. */
  agent?: string;
  ttlSeconds?: number;
  meta?: Record<string, unknown>;
  /** A signed-in user's access token (or `{ user_token }`): the run sees what that user may see. */
  actAs?: string | { user_token: string };
  policy?: Record<string, unknown>;
}

/** A run: a world of its own where an agent reads and writes; nothing reaches the data until `propose()`. */
export class Run {
  id: string;
  status: string;
  token?: string;
  databaseUrl?: string;
  data: RunData;
  sql(query: string, params?: unknown[]): Promise<SqlResult>;
  changes(opts?: { limit?: number }): Promise<any>;
  propose(): Promise<ProposeOutcome>;
  discard(): Promise<any>;
  refresh(): Promise<this>;
}

export interface Agents {
  create(name: string, opts?: { policy?: Record<string, unknown> }): Promise<any>;
  list(): Promise<any>;
  run(intent: string, opts?: RunOptions): Promise<Run>;
  withRun<T>(intent: string, fn: (run: Run) => Promise<T> | T, opts?: RunOptions): Promise<{ run: Run; result: T; outcome: ProposeOutcome }>;
  get(id: string): Promise<Run>;
  listRuns(opts?: { status?: string; limit?: number }): Promise<any>;
  approve(id: string): Promise<any>;
  reject(id: string, reason?: string): Promise<any>;
  undo(id: string, opts?: { skipChanged?: boolean }): Promise<any>;
}

export interface Jobs {
  deploy(fn: {
    name: string;
    files?: Record<string, string>;
    source?: string;
    entry?: string;
    env?: Record<string, string>;
    timeout_s?: number;
    memory_mb?: number;
    max_attempts?: number;
    concurrency?: number;
    agent?: string;
    [k: string]: unknown;
  }): Promise<any>;
  functions(): Promise<any>;
  invoke(name: string, payload?: unknown, opts?: { delayS?: number; runAt?: number | Date; idempotencyKey?: string; wait?: number }): Promise<any>;
  get(id: string): Promise<any>;
  list(opts?: { fn?: string; status?: string; before?: number; limit?: number }): Promise<any>;
  cancel(id: string): Promise<any>;
  retry(id: string): Promise<any>;
  schedule(fn: string, cron: string, payload?: unknown): Promise<any>;
}

export class ChronobaseClient {
  url: string;
  key: string;
  agents: Agents;
  jobs: Jobs;
  constructor(url: string, key: string, options?: ClientOptions);
  request(method: string, path: string, body?: unknown): Promise<any>;
  /** A supabase-js client for tables, auth, storage and realtime (needs `@supabase/supabase-js`). */
  supabase(options?: unknown): Promise<any>;
}

export interface ClientOptions {
  fetch?: typeof fetch;
  headers?: Record<string, string>;
}

export function createClient(url: string, key: string, options?: ClientOptions): ChronobaseClient;

// ---- inside a job ----

/** Thrown by `sleep` to end this attempt until the sleep is over. */
export class Suspend extends Error {
  until: number;
}
export function step<T>(name: string, fn: () => T | Promise<T>): Promise<T>;
export function sleep(name: string, seconds: number): Promise<void>;
export function sql(query: string, params?: unknown[]): Promise<SqlResult>;
export interface Context<P = any> {
  payload: P;
  job: { id: string; attempt: number; function: string };
  run: { id: string; database_url: string; token: string } | null;
  url: string;
  step: typeof step;
  sleep: typeof sleep;
  sql: typeof sql;
}
export function context<P = any>(payload?: P): Context<P>;
