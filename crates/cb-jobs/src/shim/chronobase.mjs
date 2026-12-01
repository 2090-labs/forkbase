// The `chronobase` module a function imports: its job's context, a step journal (a step that finished in an earlier
// attempt returns its saved result instead of running again), durable sleeps, and SQL in its world.
import { readFileSync } from "node:fs";

const env = process.env;
const enc = encodeURIComponent;

/** Thrown by `sleep` to end this attempt until the sleep is over; Chronobase starts the job again then. */
export class Suspend extends Error {
  constructor(until) {
    super(`sleeping until ${new Date(until).toISOString()}`);
    this.until = until;
  }
}

async function call(method, path, body, token = env.CHRONOBASE_JOB_TOKEN) {
  const res = await fetch(env.CHRONOBASE_URL + path, {
    method,
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let data = text;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {}
  if (!res.ok && res.status !== 404) {
    throw new Error(`chronobase: ${method} ${path}: ${res.status} ${(data && data.message) || text}`);
  }
  return { status: res.status, data };
}

/** Runs `fn` once per job: on a retry, a step that finished returns what it returned then. Results must be JSON. */
export async function step(name, fn) {
  const path = `/jobs/v1/self/steps/${enc(name)}`;
  const got = await call("GET", path);
  if (got.status === 200) return got.data.result;
  const result = await fn();
  await call("PUT", path, { result: result === undefined ? null : result });
  return result;
}

/** Ends this attempt and starts the job again after `seconds` (no process waits meanwhile). Steps before it stay done. */
export async function sleep(name, seconds) {
  const path = `/jobs/v1/self/steps/${enc(`sleep:${name}`)}`;
  const got = await call("GET", path);
  let until;
  if (got.status === 200) until = got.data.result.until;
  else {
    until = Date.now() + Math.max(0, seconds) * 1000;
    await call("PUT", path, { result: { until } });
  }
  if (Date.now() < until) throw new Suspend(until);
}

/** SQL in the job's world (functions deployed with an agent): `{ columns, rows, ... }`. */
export async function sql(query, params = []) {
  const run = env.CHRONOBASE_RUN_ID;
  if (!run) throw new Error("sql() needs a function deployed with an agent: its jobs work in a world");
  const r = await call("POST", `/agents/v1/runs/${enc(run)}/sql`, { sql: query, params }, env.CHRONOBASE_RUN_TOKEN);
  if (r.status === 404) throw new Error(`chronobase: run ${run}: ${(r.data && r.data.message) || r.data}`);
  return r.data;
}

/** The job: its payload, ids, attempt, its world (or null), and the helpers above. */
export function context() {
  const run = env.CHRONOBASE_RUN_ID
    ? { id: env.CHRONOBASE_RUN_ID, database_url: env.DATABASE_URL, token: env.CHRONOBASE_RUN_TOKEN }
    : null;
  return {
    payload: JSON.parse(readFileSync(env.CHRONOBASE_PAYLOAD_FILE, "utf8") || "null"),
    job: { id: env.CHRONOBASE_JOB_ID, attempt: Number(env.CHRONOBASE_ATTEMPT), function: env.CHRONOBASE_FUNCTION },
    run,
    url: env.CHRONOBASE_URL,
    step,
    sleep,
    sql,
  };
}
