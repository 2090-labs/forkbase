// Forkbase for Mastra (`@mastra/core` 1): an agent's `generate` or `stream` works in a Forkbase run, with the run's
// tools, its model calls through Forkbase's model gateway, and one proposal at the end.
//
//   import { Agent } from "@mastra/core/agent";
//   import { createClient } from "@chronosdb/forkbase";
//   import { forkbaseMastraModel, generateInForkbase } from "@chronosdb/forkbase/mastra";
//
//   const agent = new Agent({ id: "support", name: "support", instructions: "...", model: forkbaseMastraModel("openai/gpt-5-mini") });
//   const { result, outcome } = await generateInForkbase(fb, { intent: "refund 812" }, agent, "Refund order 812");
//
// Needs `@mastra/core`, `ai` and the providers you use (`@ai-sdk/openai`, `@ai-sdk/anthropic`); tested with
// @mastra/core 1.87.0.

import { AsyncLocalStorage } from "node:async_hooks";
import { MessageList } from "@mastra/core/agent";
import { RequestContext } from "@mastra/core/request-context";
import { MastraCompositeStore, MemoryStorage } from "@mastra/core/storage";
import { MastraVector } from "@mastra/core/vector";
import { forkbaseModel, forkbaseTools } from "./ai-sdk.mjs";

// the Forkbase session of the agent call running now, for the memory storage's working memory
const runSession = new AsyncLocalStorage();

const KEY = "forkbase";

/** The Forkbase session in a Mastra request context (set by `generateInForkbase` / `streamInForkbase`). */
export function forkbaseSessionOf(requestContext) {
  return requestContext && typeof requestContext.get === "function" ? requestContext.get(KEY) : undefined;
}

/**
 * A Mastra model (a dynamic argument) for a Forkbase `provider/model` id: inside a Forkbase run it is the model at
 * the gateway with the run's token (`forkbaseModel` from `@chronosdb/forkbase/ai-sdk`). Outside one it throws, so an
 * agent built with it only runs through `generateInForkbase` / `streamInForkbase`.
 */
export function forkbaseMastraModel(id, { api } = {}) {
  return ({ requestContext }) => {
    const s = forkbaseSessionOf(requestContext);
    if (!s) throw new Error(`forkbaseMastraModel(${id}): run the agent with generateInForkbase or streamInForkbase`);
    return forkbaseModel(s, id, { api });
  };
}

function prepare(s, options = {}) {
  const requestContext = options.requestContext || new RequestContext();
  requestContext.set(KEY, s);
  return {
    ...options,
    requestContext,
    // the run's tools beside the agent's own, as a toolset of their own
    toolsets: { ...(options.toolsets || {}), forkbase: forkbaseTools(s) },
  };
}

const sessionOpts = (o = {}) => {
  const { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy } = o;
  return { intent, agent, user, thread, parent, tools, ttlSeconds, meta, policy };
};

/**
 * `agent.generate(messages, options)` in a new Forkbase run, proposed when it returns and discarded when it throws.
 * Answers `{ result, outcome, run, session }`.
 */
export async function generateInForkbase(fb, opts, agent, messages, options = {}) {
  const s = await fb.agents.session(sessionOpts({ intent: typeof messages === "string" ? messages : undefined, ...opts }));
  let result;
  try {
    result = await runSession.run(s, () => agent.generate(messages, prepare(s, options)));
  } catch (e) {
    await s.finish({ error: e });
    throw e;
  }
  if (result && result.error) {
    const outcome = await s.finish({ error: result.error });
    return { result, outcome, run: s.run.id, session: s };
  }
  const outcome = await s.finish();
  return { result, outcome, run: s.run.id, session: s };
}

/**
 * `agent.stream(messages, options)` in a new Forkbase run. Answers `{ stream, outcome, run, session }`: read the
 * stream as usual; `outcome` resolves once it has finished and the run is proposed (or discarded after an error).
 */
export async function streamInForkbase(fb, opts, agent, messages, options = {}) {
  const s = await fb.agents.session(sessionOpts({ intent: typeof messages === "string" ? messages : undefined, ...opts }));
  let settle;
  const outcome = new Promise((ok) => (settle = ok));
  const done = (error) => s.finish(error ? { error } : undefined).then(settle, (e) => settle({ status: "error", error: String(e) }));
  let stream;
  try {
    stream = await runSession.run(s, () => agent.stream(messages, {
      ...prepare(s, options),
      onFinish: async (r) => {
        if (options.onFinish) await options.onFinish(r);
        await done(r && r.error);
      },
      onError: async (e) => {
        if (options.onError) await options.onError(e);
        await done(e && e.error ? e.error : e);
      },
      onAbort: async (e) => {
        if (options.onAbort) await options.onAbort(e);
        await done(new Error("aborted"));
      },
    }));
  } catch (e) {
    await s.finish({ error: e });
    throw e;
  }
  return { stream, outcome, run: s.run.id, session: s };
}

// ---------------------------------------------------------------------------------------------------------------
// Memory: a Mastra storage whose memory domain keeps threads and messages in Forkbase's conversation store (on
// main, per agent, outside the runs) and resource working memory in Forkbase memory (Part A: staged in the run,
// applied when it merges, reviewable and undoable), and a `MastraVector` on Forkbase's vector collections.

const WORKING_MEMORY = "working_memory";

const enc = encodeURIComponent;
const ms = (d) => (d instanceof Date ? d.getTime() : typeof d === "number" ? d : d ? new Date(d).getTime() : undefined);
const date = (n) => new Date(n);

function notFound(e) {
  return e && (e.status === 404 || /\b404\b|not[_ ]found/i.test(String(e.message || e)));
}

function threadOf(t) {
  return {
    id: t.id,
    resourceId: t.resource_id,
    title: t.title ?? undefined,
    metadata: t.metadata ?? undefined,
    createdAt: date(t.created_at),
    updatedAt: date(t.updated_at),
  };
}

function messageOf(m) {
  let content = m.content;
  if (typeof content === "string") content = { format: 2, content, parts: [{ type: "text", text: content }] };
  return {
    id: m.id,
    threadId: m.thread_id,
    ...(m.resource_id ? { resourceId: m.resource_id } : {}),
    role: m.role,
    ...(m.kind ? { type: m.kind } : {}),
    content,
    createdAt: date(m.created_at),
  };
}

function rowOf(m) {
  if (!m.threadId) throw new Error(`Forkbase memory storage: message ${m.id} has no threadId`);
  return {
    id: m.id,
    thread_id: m.threadId,
    resource_id: m.resourceId ?? null,
    role: m.role,
    kind: m.type ?? null,
    content: m.content,
    created_at: ms(m.createdAt) ?? Date.now(),
  };
}

function metadataMatches(content, filter) {
  if (!filter || Object.keys(filter).length === 0) return true;
  const md = (content && typeof content === "object" && content.metadata) || {};
  return Object.entries(filter).every(([k, v]) => md[k] === v);
}

function byCreated(direction) {
  const d = direction === "DESC" ? -1 : 1;
  return (a, b) => d * (ms(a.createdAt) - ms(b.createdAt) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
}

/**
 * The memory domain of a Mastra storage on Forkbase: `new MastraCompositeStore({ id, domains: { memory: new
 * ForkbaseMemoryStorage(fb) } })`, or `forkbaseStore(fb)`. Threads and messages are stored with `fb`'s key (an
 * agent's `fba_` token keeps them per agent). Resource working memory reads and writes go through the Forkbase run
 * the call is in (`generateInForkbase` / `streamInForkbase`), else through `fb`.
 */
export class ForkbaseMemoryStorage extends MemoryStorage {
  constructor(fb) {
    super();
    if (!fb || typeof fb.request !== "function") throw new TypeError("ForkbaseMemoryStorage: a Forkbase client (createClient)");
    this.fb = fb;
  }

  async init() {}

  _req(method, path, body) {
    return this.fb.request(method, `/agents/v1/conversations${path}`, body);
  }

  async _query(q) {
    return this._req("POST", "/messages/query", q);
  }

  /** Every message `q` matches, oldest first (the server answers at most 1,000 a call). */
  async _all(q) {
    const out = [];
    for (let offset = 0; ; offset += 1000) {
      const r = await this._query({ ...q, limit: 1000, offset, dir: "asc" });
      out.push(...r.messages);
      if (r.messages.length < 1000) return out;
    }
  }

  // threads

  async getThreadById({ threadId, resourceId }) {
    try {
      const t = threadOf(await this._req("GET", `/threads/${enc(threadId)}`));
      return resourceId !== undefined && t.resourceId !== resourceId ? null : t;
    } catch (e) {
      if (notFound(e)) return null;
      throw e;
    }
  }

  async saveThread({ thread }) {
    const t = await this._req("PUT", `/threads/${enc(thread.id)}`, {
      resource_id: thread.resourceId,
      title: thread.title ?? null,
      metadata: thread.metadata ?? null,
      created_at: ms(thread.createdAt) ?? null,
      updated_at: ms(thread.updatedAt) ?? null,
    });
    return threadOf(t);
  }

  async updateThread({ id, title, metadata }) {
    const old = await this.getThreadById({ threadId: id });
    if (!old) throw new Error(`Thread ${id} not found`);
    return this.saveThread({
      thread: { ...old, title: title ?? old.title, metadata: { ...(old.metadata || {}), ...(metadata || {}) }, updatedAt: new Date() },
    });
  }

  async deleteThread({ threadId }) {
    await this._req("DELETE", `/threads/${enc(threadId)}`);
  }

  async listThreads({ perPage: perPageInput, page = 0, orderBy, filter } = {}) {
    const { field, direction } = this.parseOrderBy(orderBy, "DESC");
    const order = field === "updatedAt" ? "updated_at" : "created_at";
    const dir = direction === "ASC" ? "asc" : "desc";
    const resource = filter?.resourceId ? `&resource_id=${enc(filter.resourceId)}` : "";
    const metadata = filter?.metadata && Object.keys(filter.metadata).length ? filter.metadata : null;
    const perPage = perPageInput === false ? Infinity : perPageInput ?? 100;
    if (page < 0) throw new Error("page must be >= 0");
    const fetch = async (limit, offset) =>
      this._req("GET", `/threads?order=${order}&dir=${dir}&limit=${limit}&offset=${offset}${resource}`);
    if (!metadata && perPage !== Infinity) {
      if (perPage === 0) return { threads: [], total: 0, page, perPage: 0, hasMore: false };
      const r = await fetch(Math.min(perPage, 1000), page * perPage);
      return { threads: r.threads.map(threadOf), total: r.total, page, perPage, hasMore: (page + 1) * perPage < r.total };
    }
    let all = [];
    for (let offset = 0; ; offset += 1000) {
      const r = await fetch(1000, offset);
      all.push(...r.threads);
      if (r.threads.length < 1000) break;
    }
    all = all.map(threadOf).filter((t) => !metadata || Object.entries(metadata).every(([k, v]) => (t.metadata || {})[k] === v));
    const start = perPage === Infinity ? 0 : page * perPage;
    const threads = perPage === Infinity ? all : all.slice(start, start + perPage);
    return { threads, total: all.length, page, perPage: perPageInput === false ? false : perPage, hasMore: start + threads.length < all.length };
  }

  // messages

  async _withContext(include, resourceId) {
    const out = [];
    for (const it of include || []) {
      const [target] = (await this._query({ ids: [it.id] })).messages;
      if (!target || (resourceId !== undefined && target.resource_id !== resourceId)) continue;
      const scope = { threads: [target.thread_id], ...(resourceId !== undefined ? { resource_id: resourceId } : {}) };
      const before = it.withPreviousMessages ?? 0;
      const after = it.withNextMessages ?? 0;
      // the same millisecond can hold several messages: take a margin and cut at the target
      const prev = before ? (await this._query({ ...scope, to: target.created_at, dir: "desc", limit: before + 50 })).messages.reverse() : [];
      const next = after ? (await this._query({ ...scope, from: target.created_at, dir: "asc", limit: after + 50 })).messages : [];
      const cmp = (a, b) => a.created_at - b.created_at || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
      const earlier = prev.filter((m) => cmp(m, target) < 0).sort(cmp).slice(-before || prev.length);
      const later = next.filter((m) => cmp(m, target) > 0).sort(cmp).slice(0, after);
      out.push(...(before ? earlier : []), target, ...later);
    }
    return out;
  }

  async _list({ threads, resourceId, include, filter, perPage: perPageInput, page = 0, orderBy }) {
    const { direction } = this.parseOrderBy(orderBy, "ASC");
    const perPage = perPageInput === false ? Infinity : perPageInput ?? 40;
    if (page < 0) throw new Error("page must be >= 0");
    const shown = perPageInput === false ? false : perPage;
    if (perPage === 0 && !(include && include.length)) return { messages: [], total: 0, page, perPage: shown, hasMore: false };
    const q = {
      ...(threads ? { threads } : {}),
      ...(resourceId !== undefined ? { resource_id: resourceId } : {}),
      ...(filter?.dateRange?.start ? { from: ms(filter.dateRange.start), from_exclusive: !!filter.dateRange.startExclusive } : {}),
      ...(filter?.dateRange?.end ? { to: ms(filter.dateRange.end), to_exclusive: !!filter.dateRange.endExclusive } : {}),
    };
    const metadata = filter?.metadata && Object.keys(filter.metadata).length ? filter.metadata : null;
    let pageRows, total;
    if (perPage === 0) {
      [pageRows, total] = [[], 0];
    } else if (metadata || perPage === Infinity) {
      let all = (await this._all(q)).filter((m) => metadataMatches(m.content, metadata));
      if (direction === "DESC") all = all.reverse();
      total = all.length;
      pageRows = perPage === Infinity ? all : all.slice(page * perPage, page * perPage + perPage);
    } else {
      const r = await this._query({ ...q, dir: direction === "DESC" ? "desc" : "asc", limit: Math.min(perPage, 1000), offset: page * perPage });
      [pageRows, total] = [r.messages, r.total];
    }
    const seen = new Set(pageRows.map((m) => m.id));
    const rows = [...pageRows];
    for (const m of await this._withContext(include, resourceId)) {
      if (!seen.has(m.id)) {
        seen.add(m.id);
        rows.push(m);
      }
    }
    const messages = new MessageList().add(rows.map(messageOf).sort(byCreated(direction)), "memory").get.all.db();
    const hasMore = perPage === 0 || perPage === Infinity ? false : page * perPage + pageRows.length < total;
    return { messages, total, page, perPage: shown, hasMore };
  }

  async listMessages(args) {
    const ids = Array.isArray(args.threadId) ? args.threadId : [args.threadId];
    if (ids.length === 0 || ids.some((id) => !id || !String(id).trim())) {
      throw new Error("threadId must be a non-empty string or array of non-empty strings");
    }
    return this._list({ ...args, threads: ids });
  }

  async listMessagesByResourceId(args) {
    return this._list({ ...args, threads: undefined });
  }

  async listMessagesById({ messageIds }) {
    if (!messageIds || messageIds.length === 0) return { messages: [] };
    const rows = [];
    for (let i = 0; i < messageIds.length; i += 500) rows.push(...(await this._query({ ids: messageIds.slice(i, i + 500) })).messages);
    return { messages: new MessageList().add(rows.map(messageOf), "memory").get.all.db() };
  }

  async saveMessages({ messages }) {
    if (!messages || messages.length === 0) return { messages: [] };
    for (let i = 0; i < messages.length; i += 500) {
      await this._req("POST", "/messages", { messages: messages.slice(i, i + 500).map(rowOf) });
    }
    return { messages: new MessageList().add(messages, "memory").get.all.db() };
  }

  async updateMessages({ messages: updates }) {
    if (!updates || updates.length === 0) return [];
    const { messages: rows } = await this._query({ ids: updates.map((u) => u.id) });
    const byId = new Map(rows.map((r) => [r.id, messageOf(r)]));
    const changed = [];
    for (const u of updates) {
      const m = byId.get(u.id);
      if (!m) continue;
      for (const k of ["role", "type", "createdAt", "resourceId", "threadId"]) if (u[k] !== undefined) m[k] = u[k];
      if (u.content !== undefined) {
        const old = m.content;
        let c = u.content;
        if (c && typeof c === "object" && old && typeof old === "object") {
          c = { ...old, ...c };
          if (old.metadata && u.content.metadata) c.metadata = { ...old.metadata, ...u.content.metadata };
        }
        m.content = c;
      }
      changed.push(m);
    }
    if (changed.length) await this._req("POST", "/messages", { messages: changed.map(rowOf) });
    return changed;
  }

  async deleteMessages(messageIds) {
    for (let i = 0; i < (messageIds || []).length; i += 500) {
      await this._req("POST", "/messages/delete", { ids: messageIds.slice(i, i + 500) });
    }
  }

  async dangerouslyClearAll() {
    for (;;) {
      const { threads } = await this._req("GET", "/threads?limit=1000");
      if (!threads.length) return;
      for (const t of threads) await this._req("DELETE", `/threads/${enc(t.id)}`);
    }
  }

  // resources: working memory in Forkbase memory, one `working_memory` memory per resource (scope user_id)

  _memory(method, path, body) {
    const s = runSession.getStore();
    return s ? s._c._do(method, `/memory/v1${path}`, body, s.run.token) : this.fb.request(method, `/memory/v1${path}`, body);
  }

  async _workingMemory(resourceId) {
    const r = await this._memory("GET", `/memories?user_id=${enc(resourceId)}&kind=${WORKING_MEMORY}&limit=1`);
    return (r.memories || [])[0] || null;
  }

  async getResourceById({ resourceId }) {
    const m = await this._workingMemory(resourceId);
    if (!m) return null;
    return { id: resourceId, workingMemory: m.content, metadata: undefined, createdAt: date(m.created_at), updatedAt: date(m.updated_at) };
  }

  async saveResource({ resource }) {
    if (resource.workingMemory !== undefined) return this.updateResource({ resourceId: resource.id, workingMemory: resource.workingMemory });
    return { ...resource, createdAt: resource.createdAt ?? new Date(), updatedAt: resource.updatedAt ?? new Date() };
  }

  async updateResource({ resourceId, workingMemory, metadata }) {
    const old = await this._workingMemory(resourceId);
    if (workingMemory === undefined || (old && old.content === workingMemory)) {
      const now = new Date();
      return { id: resourceId, workingMemory: old?.content, metadata, createdAt: old ? date(old.created_at) : now, updatedAt: now };
    }
    const m = old
      ? await this._memory("PATCH", `/memories/${enc(old.id)}`, { content: workingMemory })
      : await this._memory("POST", "/memories", {
          content: workingMemory,
          scope: { user_id: resourceId },
          kind: WORKING_MEMORY,
          source: "mastra",
          importance: 0.9,
          dedup: "add",
        });
    const item = m.memory || m;
    const now = new Date();
    return {
      id: resourceId,
      workingMemory,
      metadata,
      createdAt: item.created_at ? date(item.created_at) : now,
      updatedAt: item.updated_at ? date(item.updated_at) : now,
    };
  }
}

/** A Mastra storage on Forkbase (memory domain only): `new Memory({ storage: forkbaseStore(fb) })`. */
export function forkbaseStore(fb, { id = "forkbase" } = {}) {
  return new MastraCompositeStore({ id, domains: { memory: new ForkbaseMemoryStorage(fb) } });
}

const METRICS = { cosine: "cosine", euclidean: "l2", dotproduct: "inner_product" };
const MASTRA_METRICS = { cosine: "cosine", l2: "euclidean", inner_product: "dotproduct" };

/** A Mastra filter as metadata the items must contain: plain values, `$eq` and `$and` of those. */
function containment(filter, out = {}) {
  if (!filter) return out;
  for (const [k, v] of Object.entries(filter)) {
    if (k === "$and" && Array.isArray(v)) {
      for (const f of v) containment(f, out);
    } else if (k.startsWith("$")) {
      throw new Error(`ForkbaseVector: the filter operator ${k} isn't supported (equality, $eq and $and are)`);
    } else if (v !== null && typeof v === "object" && !Array.isArray(v)) {
      const keys = Object.keys(v);
      if (keys.length === 1 && keys[0] === "$eq") out[k] = v.$eq;
      else if (keys.some((x) => x.startsWith("$"))) throw new Error(`ForkbaseVector: the filter on ${k} uses ${keys.join(", ")}; only $eq is supported`);
      else out[k] = v;
    } else {
      out[k] = v;
    }
  }
  return out;
}

/**
 * A `MastraVector` on Forkbase's vector collections (`/vectors/v1`): an index is a collection. Collections are
 * managed with the service key or a member's key, so `fb` is a client with one of those.
 */
export class ForkbaseVector extends MastraVector {
  constructor(fb, { id = "forkbase" } = {}) {
    super({ id });
    if (!fb || typeof fb.request !== "function") throw new TypeError("ForkbaseVector: a Forkbase client (createClient)");
    this.fb = fb;
  }

  _name(indexName) {
    const n = String(indexName).toLowerCase().replace(/[^a-z0-9_]/g, "_");
    return /^[a-z]/.test(n) ? n : `v_${n}`;
  }

  _req(method, path, body) {
    return this.fb.request(method, `/vectors/v1/collections${path}`, body);
  }

  async createIndex({ indexName, dimension, metric = "cosine" }) {
    const name = this._name(indexName);
    try {
      await this._req("POST", "", { name, dimension, metric: METRICS[metric] || metric });
    } catch (e) {
      const c = await this._req("GET", `/${name}`).catch(() => null);
      if (!c) throw e;
      if (c.dimension !== dimension) throw new Error(`index ${indexName} exists with dimension ${c.dimension}, not ${dimension}`);
    }
  }

  async listIndexes() {
    const r = await this._req("GET", "");
    return r.collections.map((c) => c.name);
  }

  async describeIndex({ indexName }) {
    const c = await this._req("GET", `/${this._name(indexName)}`);
    return { dimension: c.dimension, count: c.items ?? 0, metric: MASTRA_METRICS[c.metric] || c.metric };
  }

  async deleteIndex({ indexName }) {
    await this._req("DELETE", `/${this._name(indexName)}`);
  }

  async upsert({ indexName, vectors, metadata = [], ids, deleteFilter }) {
    const name = this._name(indexName);
    if (deleteFilter) await this.deleteVectors({ indexName, filter: deleteFilter });
    const all = vectors.map((v, i) => ({ id: ids?.[i] ?? globalThis.crypto.randomUUID(), embedding: v, metadata: metadata[i] ?? {} }));
    for (let i = 0; i < all.length; i += 500) await this._req("POST", `/${name}/items`, { items: all.slice(i, i + 500) });
    return all.map((x) => x.id);
  }

  async query({ indexName, queryVector, topK = 10, filter, includeVector = false }) {
    if (!queryVector) throw new Error("ForkbaseVector.query: a queryVector (the collection embeds text only with its own model)");
    const f = containment(filter);
    const r = await this._req("POST", `/${this._name(indexName)}/query`, {
      embedding: queryVector,
      k: topK,
      ...(Object.keys(f).length ? { filter: f } : {}),
      include_embedding: includeVector,
    });
    return r.items.map((it) => ({
      id: it.id,
      // higher is nearer: the similarity for cosine and inner product, 1 / (1 + distance) for Euclidean
      score: it.similarity ?? 1 / (1 + it.distance),
      metadata: it.metadata ?? {},
      ...(includeVector && it.embedding ? { vector: it.embedding } : {}),
      ...(it.content ? { document: it.content } : {}),
    }));
  }

  async _matching(name, filter) {
    const f = containment(filter);
    const out = [];
    for (let offset = 0; ; offset += 500) {
      const r = await this._req("GET", `/${name}/items?limit=500&offset=${offset}&include=embedding&filter=${enc(JSON.stringify(f))}`);
      out.push(...r.items);
      if (r.items.length < 500) return out;
    }
  }

  async updateVector({ indexName, id, filter, update }) {
    const name = this._name(indexName);
    const items = id ? [await this._req("GET", `/${name}/items/${enc(id)}`)] : await this._matching(name, filter);
    const changed = items.map((it) => ({
      id: it.id,
      content: it.content ?? undefined,
      embedding: update.vector ?? it.embedding,
      metadata: update.metadata ?? it.metadata ?? {},
    }));
    for (let i = 0; i < changed.length; i += 500) await this._req("POST", `/${name}/items`, { items: changed.slice(i, i + 500) });
  }

  async deleteVector({ indexName, id }) {
    try {
      await this._req("DELETE", `/${this._name(indexName)}/items/${enc(id)}`);
    } catch (e) {
      if (!notFound(e)) throw e;
    }
  }

  async deleteVectors({ indexName, ids, filter }) {
    if (!ids && !filter) throw new Error("ForkbaseVector.deleteVectors: ids or a filter");
    await this._req("POST", `/${this._name(indexName)}/remove`, { ...(ids ? { ids } : {}), ...(filter ? { filter: containment(filter) } : {}) });
  }
}
