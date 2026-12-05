// Forkbase for TypeScript and JavaScript.

export class ForkbaseError extends Error {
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
  /** `"not_open"`: the run was already decided, and `status` is where it is now. */
  code?: string;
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
  /** A merge policy's name. */
  policy?: string;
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
  create(name: string, opts?: { policy?: string }): Promise<any>;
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

/** Whom a chat call is for: a person's access token (with the anon key), or their id (with the service key). */
export interface ChatWho {
  token?: string;
  userId?: string;
}

export interface ChatMessage {
  id: string;
  thread_id: string;
  seq: number;
  role: "user" | "assistant";
  content: string;
  /** An assistant message's: working, done, held (its changes wait for review), rejected, failed, expired. */
  status: string;
  job_id: string | null;
  run_id: string | null;
  error: string | null;
  created_at: number;
  updated_at: number;
}

export interface ChatThread {
  id: string;
  agent: string;
  user_id: string;
  title: string | null;
  created_at: number;
  updated_at: number;
  messages?: ChatMessage[];
}

export interface Chat {
  createThread(agent: string, opts?: ChatWho & { title?: string }): Promise<ChatThread>;
  threads(opts?: ChatWho & { agent?: string }): Promise<{ threads: ChatThread[] }>;
  thread(id: string, who?: ChatWho): Promise<ChatThread>;
  deleteThread(id: string, who?: ChatWho): Promise<null>;
  /** Without `onEvent`, `{message, reply}` at once; with it, the turn streams and this resolves with the reply. */
  send(threadId: string, content: string, opts?: ChatWho): Promise<{ message: ChatMessage; reply: ChatMessage }>;
  send(threadId: string, content: string, opts: ChatWho & { onEvent: (name: "message" | "text" | "tool" | "done" | "error", data: any) => void }): Promise<ChatMessage>;
}

export class ForkbaseClient {
  url: string;
  key: string;
  agents: Agents;
  jobs: Jobs;
  chat: Chat;
  constructor(url: string, key: string, options?: ClientOptions);
  request(method: string, path: string, body?: unknown): Promise<any>;
  /** A supabase-js client for tables, auth, storage and realtime (needs `@supabase/supabase-js`). */
  supabase(options?: unknown): Promise<any>;
}

export interface ClientOptions {
  fetch?: typeof fetch;
  headers?: Record<string, string>;
}

export function createClient(url: string, key: string, options?: ClientOptions): ForkbaseClient;

// ---- inside a job ----

/** Thrown by `sleep` to end this attempt until the sleep is over. */
export class Suspend extends Error {
  until: number;
}
export function step<T>(name: string, fn: () => T | Promise<T>): Promise<T>;
export function sleep(name: string, seconds: number): Promise<void>;
export function sql(query: string, params?: unknown[]): Promise<SqlResult>;
/** Who called a function over HTTP. */
export interface Caller {
  role: "anon" | "authenticated" | "service_role";
  user_id: string | null;
  email: string | null;
  claims: Record<string, unknown> | null;
}
/** The request of a call over HTTP (the caller's keys and cookies left out). */
export interface FunctionRequest {
  method: string;
  /** after `/functions/v1/<name>`: "/" or "/a/b" */
  path: string;
  query: Record<string, string>;
  headers: Record<string, string>;
}
/** The answer of a function called over HTTP, with a status and headers. */
export function respond(body: unknown, init?: { status?: number; headers?: Record<string, string> }): { $forkbase_response: unknown };
export interface Context<P = any> {
  payload: P;
  job: { id: string; attempt: number; function: string };
  run: { id: string; database_url: string; token: string } | null;
  /** A call over HTTP's request; null for other jobs. */
  request: FunctionRequest | null;
  /** A call over HTTP's caller; null for other jobs. */
  caller: Caller | null;
  /** Calls this server as the caller: `ctx.call("GET", "/rest/v1/todos?select=*")`, under their row-level security. */
  call<T = any>(method: string, path: string, body?: unknown): Promise<T>;
  url: string;
  step: typeof step;
  sleep: typeof sleep;
  sql: typeof sql;
}
export function context<P = any>(payload?: P, request?: unknown): Context<P>;
