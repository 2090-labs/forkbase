// Chronobase for TypeScript and JavaScript, with no dependencies (fetch is built in from Node 18, and in browsers,
// Deno and Bun).
//
// - `createClient(url, key)`: agents' runs (each a world of its own; propose; review) and jobs. The key is the
//   service_role key (servers only) or an agent's `cba_` token. Tables, auth, storage and realtime speak Supabase's
//   APIs: `client.supabase()` gives a supabase-js client for them (install `@supabase/supabase-js`).
// - Inside a job (a function Chronobase runs), `step`, `sleep`, `sql` and `context` are the job's own helpers.

export class ChronobaseError extends Error {
  constructor(status, code, message, body) {
    super(message);
    this.name = "ChronobaseError";
    this.status = status;
    this.code = code;
    this.body = body;
  }
}

const enc = encodeURIComponent;

async function request(base, token, method, path, body, fetchImpl = globalThis.fetch, extra = {}) {
  const headers = { authorization: `Bearer ${token}`, ...extra };
  if (token && !String(token).startsWith("cb")) headers.apikey = token;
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
  return new ChronobaseError(r.status, d.code || d.error || "error", `${method} ${path}: ${r.status} ${d.message || d.error_description || r.data || ""}`.trim(), r.data);
}

/** A run: a world of its own where an agent reads and writes; nothing reaches the data until `propose()`. */
export class Run {
  constructor(client, data) {
    this._client = client;
    this._set(data);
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
   */
  async propose() {
    const r = await this._client._raw("POST", `/agents/v1/runs/${enc(this.id)}/propose`, undefined, this.token);
    if (r.status === 409) return { status: "conflict", ...(r.data || {}) };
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
  /** Makes an agent (service key): `{ name, token, ... }`, its `cba_` token shown once. */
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

export class ChronobaseClient {
  constructor(url, key, { fetch: fetchImpl, headers } = {}) {
    if (!url) throw new Error("createClient: the server's URL");
    if (!key) throw new Error("createClient: a key (service_role, or an agent's cba_ token)");
    this.url = String(url).replace(/\/+$/, "");
    this.key = key;
    this._fetch = fetchImpl || globalThis.fetch.bind(globalThis);
    this._headers = headers || {};
    this.agents = new Agents(this);
    this.jobs = new Jobs(this);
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

/** A client for a Chronobase server. */
export function createClient(url, key, options) {
  return new ChronobaseClient(url, key, options);
}

// ---- inside a job ----------------------------------------------------------------------------------------------

const env = (typeof process !== "undefined" && process.env) || {};

/** Thrown by `sleep` to end this attempt until the sleep is over; Chronobase starts the job again then. */
export class Suspend extends Error {
  constructor(until) {
    super(`sleeping until ${new Date(until).toISOString()}`);
    this.until = until;
  }
}

function inJob(what) {
  if (!env.CHRONOBASE_JOB_TOKEN) throw new Error(`${what}() works inside a Chronobase job`);
}

async function self(method, path, body) {
  const r = await request(env.CHRONOBASE_URL, env.CHRONOBASE_JOB_TOKEN, method, path, body);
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
  const run = env.CHRONOBASE_RUN_ID;
  if (!run) throw new Error("sql() needs a function deployed with an agent: its jobs work in a world");
  const r = await request(env.CHRONOBASE_URL, env.CHRONOBASE_RUN_TOKEN, "POST", `/agents/v1/runs/${enc(run)}/sql`, { sql: query, params });
  if (!r.ok) throw fail("POST", "sql", r);
  return r.data;
}

/** The job: its payload (the runner passes it), ids, attempt, its world (or null), and the helpers above. */
let jobPayload = null;

export function context(payload) {
  inJob("context");
  if (payload !== undefined) jobPayload = payload;
  const run = env.CHRONOBASE_RUN_ID ? { id: env.CHRONOBASE_RUN_ID, database_url: env.DATABASE_URL, token: env.CHRONOBASE_RUN_TOKEN } : null;
  return {
    payload: jobPayload,
    job: { id: env.CHRONOBASE_JOB_ID, attempt: Number(env.CHRONOBASE_ATTEMPT), function: env.CHRONOBASE_FUNCTION },
    run,
    url: env.CHRONOBASE_URL,
    step,
    sleep,
    sql,
  };
}
