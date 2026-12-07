// Forkbase for TypeScript and JavaScript, with no dependencies (fetch is built in from Node 18, and in browsers,
// Deno and Bun).
//
// - `createClient(url, key)`: agents' runs (each a world of its own; propose; review) and jobs. The key is the
//   service_role key (servers only) or an agent's `fba_` token. Tables, auth, storage and realtime speak Supabase's
//   APIs: `client.supabase()` gives a supabase-js client for them (install `@supabase/supabase-js`).
// - `client.chat`: threads with a declared agent, as a person (their access token, with the anon key) or for one
//   (`userId`, with the service key).
// - Inside a job (a function Forkbase runs), `step`, `sleep`, `sql` and `context` are the job's own helpers.

export class ForkbaseError extends Error {
  constructor(status, code, message, body) {
    super(message);
    this.name = "ForkbaseError";
    this.status = status;
    this.code = code;
    this.body = body;
  }
}

const enc = encodeURIComponent;

async function request(base, token, method, path, body, fetchImpl = globalThis.fetch, extra = {}) {
  const headers = { authorization: `Bearer ${token}`, ...extra };
  if (token && !String(token).startsWith("fb")) headers.apikey = token;
  if (body !== undefined) headers["content-type"] = "application/json";
  const res = await fetchImpl(base + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await res.text();
  let data = text;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {}
  return { status: res.status, ok: res.ok, data };
}

function fail(method, path, r) {
  const d = r.data && typeof r.data === "object" ? r.data : {};
  return new ForkbaseError(r.status, d.code || d.error || "error", `${method} ${path}: ${r.status} ${d.message || d.error_description || r.data || ""}`.trim(), r.data);
}

// the body's fields with null and undefined left out
function compact(o) {
  const out = {};
  for (const [k, v] of Object.entries(o)) if (v !== undefined && v !== null) out[k] = v;
  return out;
}

function query(o) {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(o)) if (v !== undefined && v !== null && v !== false) q.set(k, String(v));
  return q.size ? `?${q}` : "";
}

/**
 * `/memory/v1`: facts an agent learns about people and work, found again later, corrected and forgotten, each change
 * a version. `client.memory` acts with the client's key (service key: everything; an agent's `fba_` token: reads);
 * `run.memory` acts as the run, whose adds, changes and forgets are staged until the run merges.
 * A `scope` is `{ user_id?, thread?, agent?, app? }`, at least one.
 */
export class Memory {
  constructor(client, token) {
    this._c = client;
    this._token = token;
  }
  _do(method, path, body) {
    return this._c._do(method, `/memory/v1${path}`, body, typeof this._token === "function" ? this._token() : this._token);
  }
  /**
   * Remembers one fact. `dedup`: `add` (default), `skip` (only if no near memory says the same) or `check` (write
   * nothing). Answers `{ written, memory, version, near, suggestion }` (`staged: true` in a run).
   */
  add(content, { scope, kind, source, tags, entities, importance, embedding, dedup } = {}) {
    return this._do("POST", "/memories", compact({ content, scope, kind, source, tags, entities, importance, embedding, dedup }));
  }
  /** The best memories for `query` (words) and/or `embedding` in a scope: `{ memories }`, each with `score` and `signals`. */
  search(query, { scope, k, tags, entities, kind, since, until, minImportance, includeForgotten, asOf, embedding } = {}) {
    return this._do(
      "POST",
      "/search",
      compact({ query, scope, k, tags, entities, kind, since, until, min_importance: minImportance, include_forgotten: includeForgotten || undefined, as_of: asOf, embedding }),
    );
  }
  /** A scope's active memories, most important first: `{ memories }`. */
  profile(scope, { kind, limit, asOf } = {}) {
    return this._do("GET", `/profile${query({ ...scope, kind, limit, as_of: asOf })}`);
  }
  /** A scope's memories, newest first: `{ memories, next }`; pass `next` as `before` for the next page. */
  list(scope = {}, { kind, limit, before, includeForgotten, asOf } = {}) {
    return this._do("GET", `/memories${query({ ...scope, kind, limit, before, include_forgotten: includeForgotten, as_of: asOf })}`);
  }
  /** One memory (as it was at `asOf`, milliseconds, when given). */
  get(id, { asOf } = {}) {
    return this._do("GET", `/memories/${enc(id)}${query({ as_of: asOf })}`);
  }
  /** Changes `content`, `embedding`, `tags`, `entities`, `importance`, `kind` or `source`: `{ memory, version, vector_dropped }`. */
  update(id, fields) {
    return this._do("PATCH", `/memories/${enc(id)}`, fields);
  }
  /** Hides a memory (kept in history, restorable); `hard: true` deletes it. */
  forget(id, { reason, hard } = {}) {
    return this._do("POST", `/memories/${enc(id)}/forget`, compact({ reason, hard }));
  }
  /** Brings back a version's content and fields; with no version, makes a forgotten memory active again. */
  restore(id, { version } = {}) {
    return this._do("POST", `/memories/${enc(id)}/restore`, compact({ version }));
  }
  /** Every version, newest first: `{ id, versions: [{ version, op, memory, run, actor, at }] }` (service key). */
  history(id, { limit } = {}) {
    return this._do("GET", `/memories/${enc(id)}/history${query({ limit })}`);
  }
  /** Asks `model` (`connection/model`) for the durable facts in `messages` and adds each: `{ facts }`. */
  extract(messages, { scope, model, dedup } = {}) {
    return this._do("POST", "/extract", compact({ messages, scope, model, dedup }));
  }
  /** Erases everything remembered about a person, history included (service key). */
  eraseUser(userId) {
    return this._do("DELETE", `/users/${enc(userId)}`);
  }
  /** `{ model, dimension }`: the embedding model. */
  settings() {
    return this._do("GET", "/settings");
  }
  /** Sets the embedding model (`connection/model`, or null for words only) and optionally its `dimension`. */
  setSettings({ model, dimension }) {
    return this._do("PUT", "/settings", { model: model ?? null, ...(dimension ? { dimension } : {}) });
  }
}

/** A run: a world of its own where an agent reads and writes; nothing reaches the data until `propose()`. */
export class Run {
  constructor(client, data) {
    this._client = client;
    this._set(data);
    /** Memory as this run: its writes are staged and merge with it. */
    this.memory = new Memory(client, () => {
      if (!this.token) throw new Error("run.memory: this run has no token (a run from agents.run() has one)");
      return this.token;
    });
  }
  _set(data) {
    this.data = data;
    this.id = data.id;
    this.status = data.status;
    if (data.token) this.token = data.token;
    if (data.database_url) this.databaseUrl = data.database_url;
  }
  async _call(method, path, body) {
    return this._client._do(method, `/agents/v1/runs/${enc(this.id)}${path}`, body, this.token);
  }
  /** One SQL statement in this run's world: `{ columns, rows, ... }`. */
  sql(query, params = []) {
    return this._call("POST", "/sql", { sql: query, params });
  }
  /** The rows this run inserted, updated and deleted. */
  changes({ limit } = {}) {
    return this._call("GET", `/changes${limit ? `?limit=${limit}` : ""}`);
  }
  /**
   * Asks to merge: `{ status: "merged" }`, `{ status: "held", reasons }` (a person reviews it) or
   * `{ status: "conflict" }` (the data changed underneath; start a new run). Never throws for those three.
   * A run already decided answers `{ status: <its status now>, code: "not_open" }`; any other refusal throws.
   */
  async propose() {
    const r = await this._client._raw("POST", `/agents/v1/runs/${enc(this.id)}/propose`, undefined, this.token);
    const code = r.data && r.data.code;
    if (r.status === 409 && (code === "conflict" || code === "stale_reads")) return { ...r.data, status: "conflict" };
    if (r.status === 409 && code === "not_open") {
      const status = r.data.run_status || (await this.refresh()).status;
      this.status = status;
      return { ...r.data, status };
    }
    if (!r.ok) throw fail("POST", "propose", r);
    this.status = r.data.status;
    return r.data;
  }
  /** Drops the world and everything in it. */
  discard() {
    return this._call("POST", "/discard");
  }
  /** The run as it is now (status, outcome). */
  async refresh() {
    this._set({ ...(await this._client._do("GET", `/agents/v1/runs/${enc(this.id)}`, undefined, this.token)), token: this.token, database_url: this.databaseUrl });
    return this;
  }
}

class Agents {
  constructor(c) {
    this._c = c;
  }
  /** Makes an agent (service key): `{ name, token, ... }`, its `fba_` token shown once. */
  create(name, { policy } = {}) {
    return this._c._do("POST", "/agents/v1/agents", { name, policy });
  }
  list() {
    return this._c._do("GET", "/agents/v1/agents");
  }
  /** Starts a run. With the service key, `agent` names whose run it is. */
  async run(intent, { agent, ttlSeconds, meta, actAs, policy } = {}) {
    const body = { intent };
    if (agent) body.agent = agent;
    if (ttlSeconds) body.ttl_seconds = ttlSeconds;
    if (meta) body.meta = meta;
    if (actAs) body.act_as = typeof actAs === "string" ? { user_token: actAs } : actAs;
    if (policy) body.policy = policy;
    return new Run(this._c, await this._c._do("POST", "/agents/v1/runs", body));
  }
  /**
   * Runs `fn(run)` in a new run, then proposes it; if `fn` throws, discards the run and throws again.
   * Returns `{ run, result, outcome }`, `outcome` being what `propose()` answered.
   */
  async withRun(intent, fn, opts = {}) {
    const run = await this.run(intent, opts);
    let result;
    try {
      result = await fn(run);
    } catch (e) {
      await run.discard().catch(() => {});
      throw e;
    }
    const outcome = await run.propose();
    return { run, result, outcome };
  }
  async get(id) {
    return new Run(this._c, await this._c._do("GET", `/agents/v1/runs/${enc(id)}`));
  }
  listRuns({ status, limit } = {}) {
    const q = new URLSearchParams();
    if (status) q.set("status", status);
    if (limit) q.set("limit", String(limit));
    return this._c._do("GET", `/agents/v1/runs${q.size ? `?${q}` : ""}`);
  }
  /** Approves a held run (service key: a person's decision, not an agent's). */
  approve(id) {
    return this._c._do("POST", `/agents/v1/runs/${enc(id)}/approve`);
  }
  reject(id, reason) {
    return this._c._do("POST", `/agents/v1/runs/${enc(id)}/reject`, { reason });
  }
  /** Undoes a merged run's changes, row by row. */
  undo(id, { skipChanged } = {}) {
    return this._c._do("POST", `/agents/v1/runs/${enc(id)}/undo`, { skip_changed: !!skipChanged });
  }
}

class Jobs {
  constructor(c) {
    this._c = c;
  }
  /** Deploys a function: `{ name, files: { "index.ts": "..." } | source, entry, env, timeout_s, memory_mb, max_attempts, concurrency, agent }`. */
  deploy(fn) {
    return this._c._do("POST", "/jobs/v1/functions", fn);
  }
  functions() {
    return this._c._do("GET", "/jobs/v1/functions");
  }
  /** Starts a job: `{ delayS, runAt, idempotencyKey, wait }` (`wait`: seconds, up to 60, to wait for it to end). */
  invoke(name, payload = null, { delayS, runAt, idempotencyKey, wait } = {}) {
    const body = { payload };
    if (delayS !== undefined) body.delay_s = delayS;
    if (runAt !== undefined) body.run_at = runAt instanceof Date ? runAt.getTime() : runAt;
    if (idempotencyKey) body.idempotency_key = idempotencyKey;
    return this._c._do("POST", `/jobs/v1/functions/${enc(name)}/invoke${wait ? `?wait=${wait}` : ""}`, body);
  }
  get(id) {
    return this._c._do("GET", `/jobs/v1/jobs/${enc(id)}`);
  }
  list({ fn, status, before, limit } = {}) {
    const q = new URLSearchParams();
    if (fn) q.set("function", fn);
    if (status) q.set("status", status);
    if (before) q.set("before", String(before));
    if (limit) q.set("limit", String(limit));
    return this._c._do("GET", `/jobs/v1/jobs${q.size ? `?${q}` : ""}`);
  }
  cancel(id) {
    return this._c._do("POST", `/jobs/v1/jobs/${enc(id)}/cancel`);
  }
  retry(id) {
    return this._c._do("POST", `/jobs/v1/jobs/${enc(id)}/retry`);
  }
  /** A cron schedule (UTC) for a function. */
  schedule(fn, cron, payload = null) {
    return this._c._do("POST", "/jobs/v1/schedules", { function: fn, cron, payload });
  }
}

class Chat {
  constructor(c) {
    this._c = c;
  }
  // as a person (`token`: their access token, with the client's anon key) or for one (`userId`, with the service key)
  async _call(method, path, body, who = {}, accept) {
    const { token, userId } = who;
    const headers = { apikey: this._c.key, authorization: `Bearer ${token || this._c.key}`, ...this._c._headers };
    if (accept) headers.accept = accept;
    let p = path;
    if (userId && method === "GET") p += `${p.includes("?") ? "&" : "?"}user_id=${enc(userId)}`;
    if (userId && method === "DELETE") p += `${p.includes("?") ? "&" : "?"}user_id=${enc(userId)}`;
    if (userId && body && typeof body === "object") body = { ...body, user_id: userId };
    if (body !== undefined) headers["content-type"] = "application/json";
    const res = await this._c._fetch(this._c.url + p, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    if (accept && res.ok) return res;
    const text = await res.text();
    let data = text;
    try {
      data = text ? JSON.parse(text) : null;
    } catch {}
    if (!res.ok) throw fail(method, p, { status: res.status, data });
    return data;
  }
  /** Starts a thread with a declared agent whose file says `chat:`. */
  createThread(agent, { title, ...who } = {}) {
    return this._call("POST", "/chat/v1/threads", { agent, title }, who);
  }
  threads({ agent, ...who } = {}) {
    return this._call("GET", `/chat/v1/threads${agent ? `?agent=${enc(agent)}` : ""}`, undefined, who);
  }
  /** A thread with its messages. */
  thread(id, who = {}) {
    return this._call("GET", `/chat/v1/threads/${enc(id)}`, undefined, who);
  }
  deleteThread(id, who = {}) {
    return this._call("DELETE", `/chat/v1/threads/${enc(id)}`, undefined, who);
  }
  /**
   * Sends a message. Without `onEvent`: `{ message, reply }` at once (the reply is `working`; read it from the thread).
   * With `onEvent(name, data)`: the turn streams (`message`, `text`, `tool`, `done`) and this resolves with the reply
   * as `done` gave it (`done`, `held`, `failed`, ...).
   */
  async send(threadId, content, { onEvent, ...who } = {}) {
    const path = `/chat/v1/threads/${enc(threadId)}/messages`;
    if (!onEvent) return this._call("POST", path, { content }, who);
    const res = await this._call("POST", path, { content }, who, "text/event-stream");
    return readEvents(res, onEvent);
  }
}

/** Reads an SSE body, calling `onEvent(name, data)`; resolves with the `done` event's data. */
async function readEvents(res, onEvent) {
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  let last = null;
  for (;;) {
    const { value, done } = await reader.read();
    if (value) buf += dec.decode(value, { stream: true });
    let i;
    while ((i = buf.indexOf("\n\n")) >= 0) {
      const block = buf.slice(0, i);
      buf = buf.slice(i + 2);
      let name = "message";
      let data = "";
      for (const line of block.split("\n")) {
        if (line.startsWith("event:")) name = line.slice(6).trim();
        else if (line.startsWith("data:")) data += line.slice(5).trimStart();
      }
      if (!data) continue;
      let v = data;
      try {
        v = JSON.parse(data);
      } catch {}
      onEvent(name, v);
      if (name === "done") last = v;
      if (name === "error") throw new ForkbaseError(500, "stream", v && v.message ? v.message : String(v), v);
    }
    if (done) return last;
  }
}

export class ForkbaseClient {
  constructor(url, key, { fetch: fetchImpl, headers } = {}) {
    if (!url) throw new Error("createClient: the server's URL");
    if (!key) throw new Error("createClient: a key (service_role, an agent's fba_ token, or anon for chat)");
    this.url = String(url).replace(/\/+$/, "");
    this.key = key;
    this._fetch = fetchImpl || globalThis.fetch.bind(globalThis);
    this._headers = headers || {};
    this.agents = new Agents(this);
    this.jobs = new Jobs(this);
    this.chat = new Chat(this);
    this.memory = new Memory(this);
  }
  _raw(method, path, body, token) {
    return request(this.url, token || this.key, method, path, body, this._fetch, this._headers);
  }
  async _do(method, path, body, token) {
    const r = await this._raw(method, path, body, token);
    if (!r.ok) throw fail(method, path, r);
    return r.data;
  }
  /** Any route: `request("GET", "/platform/v1/project")`. */
  request(method, path, body) {
    return this._do(method, path, body);
  }
  /** A supabase-js client for tables, auth, storage and realtime (needs `@supabase/supabase-js`). */
  async supabase(options) {
    const { createClient } = await import("@supabase/supabase-js");
    return createClient(this.url, this.key, options);
  }
}

/** A client for a Forkbase server. */
export function createClient(url, key, options) {
  return new ForkbaseClient(url, key, options);
}

// ---- inside a job ----------------------------------------------------------------------------------------------

const env = (typeof process !== "undefined" && process.env) || {};

/** Thrown by `sleep` to end this attempt until the sleep is over; Forkbase starts the job again then. */
export class Suspend extends Error {
  constructor(until) {
    super(`sleeping until ${new Date(until).toISOString()}`);
    this.until = until;
  }
}

function inJob(what) {
  if (!env.FORKBASE_JOB_TOKEN) throw new Error(`${what}() works inside a Forkbase job`);
}

async function self(method, path, body) {
  const r = await request(env.FORKBASE_URL, env.FORKBASE_JOB_TOKEN, method, path, body);
  if (!r.ok && r.status !== 404) throw fail(method, path, r);
  return r;
}

/** Runs `fn` once per job: on a retry, a step that finished returns what it returned then. Results must be JSON. */
export async function step(name, fn) {
  inJob("step");
  const path = `/jobs/v1/self/steps/${enc(name)}`;
  const got = await self("GET", path);
  if (got.status === 200) return got.data.result;
  const result = await fn();
  await self("PUT", path, { result: result === undefined ? null : result });
  return result;
}

/** Ends this attempt and starts the job again after `seconds` (no process waits meanwhile). Steps before it stay done. */
export async function sleep(name, seconds) {
  inJob("sleep");
  const path = `/jobs/v1/self/steps/${enc(`sleep:${name}`)}`;
  const got = await self("GET", path);
  let until;
  if (got.status === 200) until = got.data.result.until;
  else {
    until = Date.now() + Math.max(0, seconds) * 1000;
    await self("PUT", path, { result: { until } });
  }
  if (Date.now() < until) throw new Suspend(until);
}

/** SQL in the job's world (functions deployed with an agent): `{ columns, rows, ... }`. */
export async function sql(query, params = []) {
  const run = env.FORKBASE_RUN_ID;
  if (!run) throw new Error("sql() needs a function deployed with an agent: its jobs work in a world");
  const r = await request(env.FORKBASE_URL, env.FORKBASE_RUN_TOKEN, "POST", `/agents/v1/runs/${enc(run)}/sql`, { sql: query, params });
  if (!r.ok) throw fail("POST", "sql", r);
  return r.data;
}

/** The job: its payload (the runner passes it), ids, attempt, its world (or null), and the helpers above. */
let jobPayload = null;

/** A function called over HTTP answers with this to set the status and headers: `return respond({ made: 1 }, { status: 201 })`. */
export function respond(body, { status = 200, headers = {} } = {}) {
  return { $forkbase_response: { status, headers, body: body === undefined ? null : body } };
}

/** Calls this server as the app's caller (a call over HTTP): their key and token, their grants and row-level security. */
async function callAsCaller(method, path, body) {
  const key = env.FORKBASE_CALLER_APIKEY;
  if (!key) throw new Error("ctx.call() works in a call over HTTP from an app (the service key's calls have no caller to act as)");
  const headers = { apikey: key, authorization: `Bearer ${env.FORKBASE_CALLER_TOKEN || key}` };
  if (body !== undefined) headers["content-type"] = "application/json";
  const res = await fetch(env.FORKBASE_URL + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await res.text();
  let data = text;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {}
  const r = { status: res.status, ok: res.ok, data };
  if (!r.ok) throw fail(method, path, r);
  return r.data;
}

let jobRequest = null;

export function context(payload, request) {
  inJob("context");
  if (payload !== undefined) jobPayload = payload;
  if (request !== undefined) jobRequest = request;
  const run = env.FORKBASE_RUN_ID ? { id: env.FORKBASE_RUN_ID, database_url: env.DATABASE_URL, token: env.FORKBASE_RUN_TOKEN } : null;
  return {
    payload: jobPayload,
    job: { id: env.FORKBASE_JOB_ID, attempt: Number(env.FORKBASE_ATTEMPT), function: env.FORKBASE_FUNCTION },
    run,
    request: jobRequest ? { method: jobRequest.method, path: jobRequest.path, query: jobRequest.query, headers: jobRequest.headers } : null,
    caller: jobRequest ? jobRequest.caller : null,
    call: callAsCaller,
    url: env.FORKBASE_URL,
    step,
    sleep,
    sql,
  };
}
