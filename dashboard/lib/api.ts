// Calls to the Forkbase server with the service key the operator signed in with. The key lives in sessionStorage
// (gone when the tab closes) unless "remember" was ticked; it never leaves this origin.

const KEY = "fb.key";
const API = "fb.api";

export class ApiError extends Error {
  status: number;
  body: any;
  constructor(status: number, message: string, body: any) {
    super(message);
    this.status = status;
    this.body = body;
  }
}

const PROJECT = "fb.project";

/** The server signed in to: the main project's address. */
export function serverBase(): string {
  if (typeof window === "undefined") return "";
  return localStorage.getItem(API) || window.location.origin;
}

/** The project the dashboard shows: null for the main one. */
export function currentProject(): string | null {
  if (typeof window === "undefined") return null;
  return localStorage.getItem(PROJECT);
}

export function setProject(name: string | null) {
  if (name && name !== "main") localStorage.setItem(PROJECT, name);
  else localStorage.removeItem(PROJECT);
  localStorage.removeItem(BRANCH);
}

const BRANCH = "fb.branch";

/** The dev branch the dashboard shows (of the main project): null for main itself. */
export function currentBranch(): string | null {
  if (typeof window === "undefined") return null;
  return localStorage.getItem(BRANCH);
}

/** Shows a branch (or main, with null): the whole dashboard reloads on it. */
export function openBranch(name: string | null) {
  if (name && name !== "main") localStorage.setItem(BRANCH, name);
  else localStorage.removeItem(BRANCH);
  window.location.assign("/dashboard/");
}

/** Shows another project: the whole dashboard reloads on it, from its home page. */
export function openProject(name: string) {
  setProject(name);
  window.location.assign("/dashboard/");
}

/** Where the shown project's API is: the server, `<server>/p/<name>` for another project, `<server>/b/<name>` for a branch. */
export function apiBase(): string {
  const p = currentProject();
  if (p) return serverBase() + `/p/${encodeURIComponent(p)}`;
  const b = currentBranch();
  return serverBase() + (b ? `/b/${encodeURIComponent(b)}` : "");
}

/** Calls about the install, not one project: they always go to the main server. */
const SERVER_PATHS = ["/platform/v1/login", "/platform/v1/logout", "/platform/v1/me", "/platform/v1/members", "/platform/v1/audit", "/platform/v1/projects", "/platform/v1/branches"];
const baseFor = (path: string) => (SERVER_PATHS.some((p) => path === p || path.startsWith(p + "/") || path.startsWith(p + "?")) ? serverBase() : apiBase());

export function setApiBase(url: string | null) {
  if (url) localStorage.setItem(API, url.replace(/\/+$/, ""));
  else localStorage.removeItem(API);
}

export function getKey(): string | null {
  if (typeof window === "undefined") return null;
  return sessionStorage.getItem(KEY) || localStorage.getItem(KEY);
}

export function setKey(key: string | null, remember = false) {
  sessionStorage.removeItem(KEY);
  localStorage.removeItem(KEY);
  if (key) (remember ? localStorage : sessionStorage).setItem(KEY, key);
}

export type Opts = {
  method?: string;
  body?: any;
  headers?: Record<string, string>;
  key?: string;
  /** send the body as is (a File, a Blob), not as JSON */
  raw?: boolean;
};

/** The response itself, for headers (Content-Range) and blobs. */
export async function call(path: string, o: Opts = {}): Promise<Response> {
  const key = o.key ?? getKey() ?? "";
  const headers: Record<string, string> = { apikey: key, authorization: `Bearer ${key}`, ...(o.headers || {}) };
  let body: BodyInit | undefined;
  if (o.body !== undefined) {
    if (o.raw) body = o.body;
    else {
      body = JSON.stringify(o.body);
      headers["content-type"] = "application/json";
    }
  }
  let res: Response;
  try {
    res = await fetch(baseFor(path) + path, { method: o.method || "GET", headers, body });
  } catch (e) {
    throw new ApiError(0, `Can't reach the server at ${serverBase()}. Is forkbase running?`, null);
  }
  if (!res.ok) {
    const text = await res.text();
    let b: any = text;
    try {
      b = JSON.parse(text);
    } catch {}
    const msg = (b && (b.message || b.msg || b.error_description || b.error)) || text || res.statusText;
    throw new ApiError(res.status, typeof msg === "string" ? msg : JSON.stringify(msg), b);
  }
  return res;
}

export async function api<T = any>(path: string, o: Opts = {}): Promise<T> {
  const res = await call(path, o);
  if (res.status === 204) return undefined as T;
  const t = await res.text();
  if (!t) return undefined as T;
  try {
    return JSON.parse(t) as T;
  } catch {
    return t as unknown as T;
  }
}

/**
 * JSON.parse for a list of rows, where a row's own value that a JS number can't hold exactly (a bigint past 2^53, a
 * numeric with more digits than a double keeps) stays exact, as its decimal string. Only the rows' top-level values
 * are touched: numbers inside a json or jsonb value keep their JSON type.
 */
export function parseLossless(text: string): any {
  let out = "";
  let depth = 0;
  let i = 0;
  let inStr = false;
  while (i < text.length) {
    const ch = text[i];
    if (inStr) {
      out += ch;
      if (ch === "\\") {
        out += text[i + 1] ?? "";
        i += 2;
        continue;
      }
      if (ch === '"') inStr = false;
      i++;
      continue;
    }
    if (ch === '"') inStr = true;
    else if (ch === "[" || ch === "{") depth++;
    else if (ch === "]" || ch === "}") depth--;
    else if (ch === "-" || (ch >= "0" && ch <= "9")) {
      let j = i + 1;
      while (j < text.length && /[0-9.eE+-]/.test(text[j])) j++;
      const lit = text.slice(i, j);
      out += depth === 2 && !exact(lit) ? `"${lit}"` : lit;
      i = j;
      continue;
    }
    out += ch;
    i++;
  }
  return JSON.parse(out);
}

/** Whether a JSON number literal survives a JS number unchanged (1.50 and 1.5 count as the same value). */
function exact(lit: string): boolean {
  const n = Number(lit);
  if (!Number.isFinite(n)) return false;
  if (/^-?\d+$/.test(lit)) return Number.isSafeInteger(n);
  const digits = lit.replace(/^-/, "").replace(/[eE].*$/, "").replace(".", "").replace(/^0+/, "").replace(/0+$/, "");
  return digits.length <= 15;
}

// ---- shapes ----

export type Project = {
  name: string;
  version: string;
  mode: "postgres" | "chronos";
  instance: string;
  uptime_s: number;
  /** null for a member below admin: the service key is for admins */
  keys: { anon: string; service_role: string | null };
  /** who signed in: the service key (the owner) or a member, with their role */
  me: Me;
  database: { kind: string; version: string; ok: boolean };
  engine: { version: string | null; ok: boolean } | null;
  agents: boolean;
  schemas: string[];
  counts: { tables: number; users: number | null; buckets: number | null; agents: number | null; held: number | null; functions: number | null };
};

export type Role = "owner" | "admin" | "operator" | "viewer";
export type Me = { kind: "service" | "member"; role: Role; email?: string; id?: string };

export type Column = { name: string; type: string; nullable: boolean; has_default: boolean; pk: boolean };
export type Table = {
  schema: string;
  name: string;
  view: boolean;
  pk: string[];
  fks: { column: string; schema: string; table: string; ref_column: string }[];
  columns: Column[];
};

export type SqlResult = {
  columns: string[];
  rows: (string | null)[][];
  row_count: number;
  truncated: boolean;
  count: number | null;
};

export type User = {
  id: string;
  email: string | null;
  name: string | null;
  email_verified: boolean;
  email_verified_at: string | null;
  disabled: boolean;
  has_password: boolean;
  created_at: string;
  updated_at: string;
  last_sign_in_at: string | null;
  app_metadata: any;
  user_metadata: any;
  identities?: { provider: string; email: string | null; created_at: string; last_use_at: string }[];
  is_anonymous?: boolean;
  factors?: Factor[];
};

export type Factor = {
  id: string;
  friendly_name: string | null;
  factor_type: string;
  status: "verified" | "unverified";
  created_at: string;
  updated_at: string;
};

export type Bucket = {
  id: string;
  name: string;
  public: boolean;
  file_size_limit: number | null;
  allowed_mime_types: string[] | null;
  created_at: string;
  updated_at: string;
};

export type StorageItem = {
  name: string;
  id: string | null;
  created_at: string | null;
  updated_at: string | null;
  metadata: { size?: number; mimetype?: string } | null;
};

export type Run = {
  id: string;
  agent_id: string | null;
  status: string;
  world: string;
  policy: string | null;
  intent: string | null;
  act_as: string | null;
  meta: any;
  outcome: any;
  held_version: number | null;
  decided_by: string | null;
  created_at: number;
  updated_at: number;
  expires_at: number;
  /** Before the merge: the actions it queued, checked; after: what Forkbase sent. */
  actions?: RunAction[];
  /** What its model calls through /llm/v1 (and those it reported) used and cost. */
  usage?: RunUsage;
};

export type RunUsage = { calls: number; input_tokens: number; output_tokens: number; cost_usd: number; unmetered: number; unpriced: number };

export type RunAction = { id?: string; channel: string; summary: string | null; status?: string; attempts?: number; problem?: string | null; error?: string | null };

export type Agent = { id: string; name: string; policy: string | null; disabled: boolean; created_at: number };
export type Change = { key: string; before: Record<string, any> | null; after: Record<string, any> | null; columns?: string[] | null };
export type AgentEvent = { id: string; type: string; run: string | null; data: any; created_at: number };
export type AuthEvent = { id: string; at: string; kind: string; user_id: string | null; email: string | null; ip: string | null; user_agent: string | null; detail: any };
export type Req = { seq: number; at: number; method: string; path: string; status: number; ms: number; ua?: string | null; bytes?: number | null };

export type Fn = {
  id: string;
  name: string;
  runtime: "node" | "python" | "agent";
  version: number;
  entry: string;
  agent: string | null;
  propose: boolean;
  timeout_s: number;
  memory_mb: number;
  max_attempts: number;
  concurrency: number;
  env: string[];
  disabled: boolean;
  /** who may call it at /functions/v1/<name>; null: only the service key */
  http: "public" | "user" | null;
  created_at: number;
  updated_at: number;
  last_24h?: Record<string, number>;
  last_job_at?: number | null;
  files?: Record<string, string>;
  warning?: string;
};
export type Attempt = { n: number; status: string; error: string | null; exit_code: number | null; logs: string | null; started_at: number; ended_at: number | null };
export type Job = {
  id: string;
  function: string;
  version: number;
  status: "queued" | "running" | "succeeded" | "failed" | "canceled";
  payload: any;
  result: any;
  error: string | null;
  attempts: number;
  max_attempts: number;
  run_at: number;
  source: string;
  run: string | null;
  merge: any;
  cancel: boolean;
  created_at: number;
  updated_at: number;
  finished_at: number | null;
  depth: number;
  /** live, or a trial: dry (tried by hand), eval (an eval case), replay. A trial never merges or sends anything. */
  mode?: "live" | "dry" | "eval" | "replay";
  attempt_log?: Attempt[];
  steps?: { name: string; result: any; attempt: number; created_at: number }[];
};
export type Schedule = { id: string; function: string; cron: string; payload: any; enabled: boolean; next_at: number; last_at: number | null; created_at: number };
export type Trigger = { id: string; function: string; kind: "table" | "event"; table?: string; ops?: string[]; event?: string; enabled: boolean; created_at: number };
export type Runtimes = { node: { bin: string; version: string } | null; python: { bin: string; version: string } | null; worker: boolean; workers: number };

/** `"schema"."name"` for SQL. */
export function qname(t: { schema: string; name: string }) {
  const q = (s: string) => `"${s.replace(/"/g, '""')}"`;
  return `${q(t.schema)}.${q(t.name)}`;
}

/** Runs SQL as the database's own user (the SQL editor's endpoint): one result a statement. */
export async function runSql(query: string): Promise<SqlResult[]> {
  const r = await api<{ results: SqlResult[] }>("/platform/v1/sql", { method: "POST", body: { query } });
  return r.results;
}

/** A result's rows as objects by column name. */
export function objects(r: SqlResult | undefined): Record<string, string | null>[] {
  if (!r) return [];
  return r.rows.map((row) => Object.fromEntries(r.columns.map((c, i) => [c, row[i]])));
}

/** A Postgres text[] as the simple query protocol sends it (`{a,"b c"}`), as a list. */
export function pgArray(v: string | null): string[] {
  if (!v || v === "{}") return [];
  const out: string[] = [];
  let cur = "";
  let q = false;
  for (let i = 1; i < v.length - 1; i++) {
    const ch = v[i];
    if (q) {
      if (ch === "\\") cur += v[++i];
      else if (ch === '"') q = false;
      else cur += ch;
    } else if (ch === '"') q = true;
    else if (ch === ",") {
      out.push(cur);
      cur = "";
    } else cur += ch;
  }
  out.push(cur);
  return out;
}

/** Auth settings, as `/auth/v1/admin/settings` gives them. */
export type Setting = { set: boolean; value?: any; file?: any; secret?: boolean; has?: boolean; file_has?: boolean };
export type AuthSettings = {
  settings: Record<string, Setting>;
  external_url: string;
  callbacks: Record<string, string>;
  providers_on: Record<string, boolean>;
  email_on: boolean;
  google_on: boolean;
  github_on: boolean;
  phone_on: boolean;
  /** What texting still needs, or null when it can send. */
  sms_ready: string | null;
  saml: { entity_id: string; acs_url: string; metadata_url: string };
  oidc_redirect_uri: string;
  captcha_on?: boolean;
  hooks_on?: { custom_access_token: boolean; send_email: boolean; send_sms: boolean; before_user_created: boolean };
};
export type SsoDomain = { id: string; domain: string; created_at: string; updated_at: string };
export type SsoProvider = {
  id: string;
  type: "saml" | "oidc";
  resource_id: string | null;
  disabled: boolean;
  domains: SsoDomain[];
  created_at: string;
  updated_at: string;
  saml?: { entity_id: string; metadata_url: string | null; metadata_xml: string; attribute_mapping: { keys?: Record<string, any> }; name_id_format: string | null };
  oidc?: { issuer: string; client_id: string; scopes: string | null; has_client_secret: boolean; email_domain_verified: boolean };
};
