// Forkbase for LangGraph.js: each graph invocation works in a Forkbase run, its checkpoints are kept by Forkbase, and
// rewinding a thread rewinds the run's data with it.
//
//   import { createClient } from "@chronosdb/forkbase";
//   import { ForkbaseSaver, ForkbaseStore, withForkbaseRun, forkbaseSession } from "@chronosdb/forkbase/langgraph";
//
//   const fb = createClient(url, agentToken);
//   const graph = builder.compile({ checkpointer: new ForkbaseSaver(fb), store: new ForkbaseStore(fb) });
//   const app = withForkbaseRun(graph, fb, { intent: "answer support tickets" });
//   await app.invoke({ messages: [...] }, { configurable: { thread_id: "t_812" } });
//
// - `ForkbaseSaver`: LangGraph's checkpointer on `/agents/v1/threads` (kept on main, so a thread's history outlives its
//   runs). Inside a run it also names the run's data at each checkpoint, so time travel restores it.
// - `ForkbaseStore`: LangGraph's long-term store on Forkbase memory. A namespace's `["users", id]`, `["threads", t]`,
//   `["agents", a]` and `["apps", a]` labels are the memory's scope; writes inside a run are staged until it merges.
// - `withForkbaseRun(graph, client, opts)`: one Forkbase run per thread until the graph finishes. Nodes find the
//   session with `forkbaseSession(config)`. A graph that stops at an `interrupt` keeps its run open and a resume
//   continues it; a finished graph proposes the run (`app.outcomes[threadId]`); an exception discards it. Invoking
//   from an earlier `checkpoint_id` restores the run's data to that checkpoint before the graph replays.
//
// The same checkpoints as the Python adapter (`forkbase.integrations.langgraph`): a thread written by one can be read
// by the other only when both use the same serializer. Tested with @langchain/langgraph 1.7.7 and
// @langchain/langgraph-checkpoint 1.2.3.

import { AsyncLocalStorage } from "node:async_hooks";
import { BaseCheckpointSaver, BaseStore, WRITES_IDX_MAP, compareWritesSortKeys, getCheckpointId, writesSortKey } from "@langchain/langgraph-checkpoint";
import { ForkbaseError } from "./index.mjs";

// the session of the invocation running now (set by withForkbaseRun), for the saver, the store and the nodes
const current = new AsyncLocalStorage();
// open sessions by run id: a node's config names its run (`configurable.forkbase_run`)
const byRun = new Map();

/** The Forkbase session of the graph invocation running now (from a node's `config`, or the current one). */
export function forkbaseSession(config) {
  const id = config && config.configurable && config.configurable.forkbase_run;
  return (id && byRun.get(id)) || current.getStore() || null;
}

const enc = encodeURIComponent;
const b64 = (bytes) => Buffer.from(bytes).toString("base64");
const unb64 = (s) => new Uint8Array(Buffer.from(s, "base64"));
// metadata as JSON for listing and filtering; anything JSON can't hold becomes its text
const plain = (v) => JSON.parse(JSON.stringify(v ?? {}, (_k, x) => (typeof x === "bigint" ? String(x) : x)));

/**
 * LangGraph's checkpointer, kept by Forkbase. `client` is a Forkbase client with an agent's `fba_` token (each agent
 * sees its own threads) or the service key.
 */
export class ForkbaseSaver extends BaseCheckpointSaver {
  constructor(client, { serde } = {}) {
    super(serde);
    this._c = client;
  }
  // always the client's key: the thread is its owner's, whether read inside a run or outside one
  _do(method, path, body) {
    return this._c._do(method, `/agents/v1/threads${path}`, body);
  }
  async _enc(v) {
    const [type, data] = await this.serde.dumpsTyped(v);
    return { type, data: b64(typeof data === "string" ? new TextEncoder().encode(data) : data) };
  }
  _dec(v) {
    return this.serde.loadsTyped(v.type, unb64(v.data));
  }
  async _tuple(thread, ns, v) {
    const saved = v.checkpoint;
    const writes = [...(v.writes || [])].sort((a, b) =>
      compareWritesSortKeys(writesSortKey(a.task_path || "", a.task_id, a.idx), writesSortKey(b.task_path || "", b.task_id, b.idx)),
    );
    const t = {
      config: { configurable: { thread_id: thread, checkpoint_ns: ns, checkpoint_id: v.id } },
      checkpoint: await this._dec(saved.checkpoint),
      metadata: await this._dec(saved.metadata),
      pendingWrites: await Promise.all(writes.map(async (w) => [w.task_id, w.channel, await this._dec(w.value)])),
    };
    if (v.parent_id) t.parentConfig = { configurable: { thread_id: thread, checkpoint_ns: ns, checkpoint_id: v.parent_id } };
    return t;
  }
  async getTuple(config) {
    const c = config.configurable || {};
    const thread = c.thread_id;
    const ns = c.checkpoint_ns ?? "";
    const cid = getCheckpointId(config) || "latest";
    let v;
    try {
      v = await this._do("GET", `/${enc(thread)}/checkpoints/${enc(cid)}?ns=${enc(ns)}`);
    } catch (e) {
      if (e instanceof ForkbaseError && e.status === 404) return undefined;
      throw e;
    }
    return this._tuple(thread, ns, v);
  }
  async *list(config, { filter, before, limit } = {}) {
    const c = (config && config.configurable) || {};
    if (!c.thread_id) throw new TypeError("ForkbaseSaver.list needs a config with a thread_id");
    const q = new URLSearchParams({ limit: String(filter ? 1000 : limit || 1000) });
    if (c.checkpoint_ns !== undefined) q.set("ns", c.checkpoint_ns);
    const b = before && getCheckpointId(before);
    if (b) q.set("before", b);
    const only = getCheckpointId(config);
    const { checkpoints } = await this._do("GET", `/${enc(c.thread_id)}/checkpoints?${q}`);
    let n = 0;
    for (const v of checkpoints) {
      if (filter && Object.entries(filter).some(([k, x]) => JSON.stringify((v.metadata || {})[k]) !== JSON.stringify(x))) continue;
      if (only && v.id !== only) continue;
      const full = await this._do("GET", `/${enc(c.thread_id)}/checkpoints/${enc(v.id)}?ns=${enc(v.ns)}`);
      yield await this._tuple(c.thread_id, v.ns, full);
      n += 1;
      if (limit && n >= limit) return;
    }
  }
  async put(config, checkpoint, metadata) {
    const c = config.configurable || {};
    const thread = c.thread_id;
    const ns = c.checkpoint_ns ?? "";
    if (thread === undefined) throw new TypeError("ForkbaseSaver.put: the config needs configurable.thread_id");
    const session = forkbaseSession(config);
    let meta = metadata || {};
    if (session) {
      meta = { ...meta, forkbase_run: session.run.id };
      // the run's data as it is now, named as the checkpoint: time travel restores it
      await session.checkpoint(checkpoint.id);
    }
    const body = {
      ns,
      parent_id: c.checkpoint_id ?? null,
      checkpoint: { checkpoint: await this._enc(checkpoint), metadata: await this._enc(meta) },
      metadata: plain(meta),
    };
    if (session) body.run = session.run.id;
    await this._do("PUT", `/${enc(thread)}/checkpoints/${enc(checkpoint.id)}`, body);
    return { configurable: { thread_id: thread, checkpoint_ns: ns, checkpoint_id: checkpoint.id } };
  }
  async putWrites(config, writes, taskId, taskPath = "") {
    const c = config.configurable || {};
    if (c.checkpoint_id === undefined) throw new TypeError("ForkbaseSaver.putWrites: the config needs configurable.checkpoint_id");
    const rows = await Promise.all(
      writes.map(async ([channel, value], idx) => ({ idx: WRITES_IDX_MAP[channel] ?? idx, channel, value: await this._enc(value) })),
    );
    if (!rows.length) return;
    await this._do("PUT", `/${enc(c.thread_id)}/checkpoints/${enc(c.checkpoint_id)}/writes`, {
      ns: c.checkpoint_ns ?? "",
      task_id: taskId,
      task_path: taskPath || "",
      writes: rows,
    });
  }
  async deleteThread(threadId) {
    await this._do("DELETE", `/${enc(threadId)}`);
  }
}

const SCOPE_LABELS = { users: "user_id", threads: "thread", agents: "agent", apps: "app" };
const NS_TAG = "lg:ns=";
const KEY_TAG = "lg:key=";
const JSON_TAG = "lg:json";

function scopeOf(namespace) {
  const scope = {};
  for (let i = 0; i < namespace.length - 1; i++) {
    const k = SCOPE_LABELS[namespace[i]];
    if (k && !(k in scope)) scope[k] = namespace[i + 1];
  }
  return Object.keys(scope).length ? scope : { app: "langgraph" };
}

const tagsOf = (m) => (Array.isArray(m.tags) ? m.tags : []);
const OPS = {
  $eq: (a, b) => JSON.stringify(a) === JSON.stringify(b),
  $ne: (a, b) => JSON.stringify(a) !== JSON.stringify(b),
  $gt: (a, b) => a != null && a > b,
  $gte: (a, b) => a != null && a >= b,
  $lt: (a, b) => a != null && a < b,
  $lte: (a, b) => a != null && a <= b,
};

function matches(value, filter) {
  for (const [k, want] of Object.entries(filter || {})) {
    const got = value[k];
    const keys = want && typeof want === "object" && !Array.isArray(want) ? Object.keys(want) : [];
    if (keys.length && keys.every((o) => o in OPS)) {
      if (!keys.every((o) => OPS[o](got, want[o]))) return false;
    } else if (JSON.stringify(got) !== JSON.stringify(want)) return false;
  }
  return true;
}

/**
 * LangGraph's long-term store on Forkbase memory. Reads use the client's key; writes need a run (inside
 * `withForkbaseRun`), where they are staged until it merges. `search` with a `query` is memory's search; without one it
 * lists the scope. Namespaces can't be listed (`listNamespaces` throws).
 */
export class ForkbaseStore extends BaseStore {
  constructor(client, { scan = 500 } = {}) {
    super();
    this._c = client;
    this._scan = scan;
  }
  _memory(write = false) {
    const s = current.getStore();
    if (s) return s.run.memory;
    if (write) throw new ForkbaseError(403, "run_required", "ForkbaseStore writes inside a Forkbase run (withForkbaseRun)");
    return this._c.memory;
  }
  async _all(namespace) {
    const r = await this._memory().list(scopeOf(namespace), { limit: this._scan });
    return r.memories || [];
  }
  async _find(namespace, key) {
    const ns = NS_TAG + namespace.join(".");
    const k = KEY_TAG + key;
    return (await this._all(namespace)).find((m) => tagsOf(m).includes(ns) && tagsOf(m).includes(k)) || null;
  }
  _value(m) {
    if (tagsOf(m).includes(JSON_TAG)) {
      try {
        return JSON.parse(m.content);
      } catch {
        // not JSON after all: the text
      }
    }
    return { content: m.content };
  }
  _item(m, score) {
    const tags = tagsOf(m);
    const key = (tags.find((t) => t.startsWith(KEY_TAG)) || KEY_TAG + m.id).slice(KEY_TAG.length);
    const nsTag = tags.find((t) => t.startsWith(NS_TAG));
    const item = {
      value: this._value(m),
      key,
      namespace: nsTag ? nsTag.slice(NS_TAG.length).split(".") : [],
      createdAt: new Date(m.created_at || 0),
      updatedAt: new Date(m.updated_at || 0),
    };
    if (score !== undefined) item.score = score;
    return item;
  }
  async _op(op) {
    if ("namespacePrefix" in op) {
      const prefix = NS_TAG + op.namespacePrefix.join(".");
      const limit = op.limit ?? 10;
      const offset = op.offset ?? 0;
      const hits = op.query
        ? ((await this._memory().search(op.query, { scope: scopeOf(op.namespacePrefix), k: Math.min(100, limit + offset + 20) })).memories || [])
        : await this._all(op.namespacePrefix);
      const out = [];
      for (const m of hits) {
        const ns = tagsOf(m).find((t) => t.startsWith(NS_TAG)) || "";
        if (!(ns === prefix || ns.startsWith(prefix + ".")) || !matches(this._value(m), op.filter)) continue;
        out.push(this._item(m, op.query ? m.score : undefined));
      }
      return out.slice(offset, offset + limit);
    }
    if ("matchConditions" in op) throw new Error("ForkbaseStore can't list namespaces: memory is read by scope");
    if ("value" in op) {
      const mem = this._memory(true);
      const old = await this._find(op.namespace, op.key);
      if (op.value === null) {
        if (old) await mem.forget(old.id, { reason: "deleted from the LangGraph store" });
        return undefined;
      }
      const v = op.value;
      const isPlain = typeof v.content === "string" && Object.keys(v).length === 1;
      const content = isPlain ? v.content : JSON.stringify(sortKeys(v));
      if (old) await mem.update(old.id, { content });
      else {
        const tags = [NS_TAG + op.namespace.join("."), KEY_TAG + op.key, ...(isPlain ? [] : [JSON_TAG])];
        await mem.add(content, { scope: scopeOf(op.namespace), kind: "langgraph", tags, dedup: "add" });
      }
      return undefined;
    }
    if ("key" in op && "namespace" in op) {
      const m = await this._find(op.namespace, op.key);
      return m ? this._item(m) : null;
    }
    throw new Error(`ForkbaseStore: unknown operation ${JSON.stringify(op)}`);
  }
  async batch(operations) {
    const out = [];
    for (const op of operations) out.push(await this._op(op));
    return out;
  }
}

// the same text for the same value, whatever the keys' order (as the Python store writes it)
function sortKeys(v) {
  if (Array.isArray(v)) return v.map(sortKeys);
  if (v && typeof v === "object" && !(v instanceof Date)) return Object.fromEntries(Object.keys(v).sort().map((k) => [k, sortKeys(v[k])]));
  return v;
}

/** A compiled graph wrapped so each thread works in one Forkbase run (see `withForkbaseRun`). */
export class ForkbaseGraph {
  constructor(graph, client, { intent, agent, user, tools, policy, ttlSeconds } = {}) {
    this.graph = graph;
    this._c = client;
    this._opts = { agent, user, tools, policy, ttlSeconds };
    this._intent = intent;
    this._open = new Map(); // thread id -> its open session
    this._last = new Map(); // thread id -> the last run's id (the next run's parent)
    /** The outcome of each thread's last run once proposed: `merged`, `held` (with `reasons`), `conflict`, or `discarded`. */
    this.outcomes = {};
    // everything else (getState, getStateHistory, updateState, ...) is the graph's
    return new Proxy(this, {
      get(target, name, receiver) {
        if (name in target) return Reflect.get(target, name, receiver);
        const v = target.graph[name];
        return typeof v === "function" ? v.bind(target.graph) : v;
      },
    });
  }
  /** The open session of a thread (stopped at an interrupt), if any. */
  session(threadId) {
    return this._open.get(threadId) || null;
  }
  async _session(config, input) {
    const c = config.configurable;
    const thread = c.thread_id;
    if (!thread) throw new TypeError("withForkbaseRun: the config needs configurable.thread_id");
    let s = this._open.get(thread);
    if (!s) {
      const intent = typeof this._intent === "function" ? this._intent(input) : this._intent || `LangGraph thread ${thread}`;
      s = await this._c.agents.session({ intent, thread, parent: this._last.get(thread), ...this._opts });
      this._open.set(thread, s);
      byRun.set(s.run.id, s);
    } else if ((input === null || input === undefined) && c.checkpoint_id) {
      // time travel: put the run's data back as it was at that checkpoint before the graph replays from it
      const latest = await this.graph.checkpointer.getTuple({ configurable: { thread_id: thread, checkpoint_ns: c.checkpoint_ns ?? "" } });
      if (latest && latest.config.configurable.checkpoint_id !== c.checkpoint_id) await s.restore(c.checkpoint_id);
    }
    c.forkbase_run = s.run.id;
    return [thread, s];
  }
  async _after(thread, s, config) {
    const { checkpoint_id: _id, forkbase_run: _run, ...rest } = config.configurable;
    const state = await this.graph.getState({ configurable: rest });
    if ((state.tasks || []).some((t) => t.interrupts && t.interrupts.length)) return; // the run stays open for the resume
    this._close(thread, s);
    this.outcomes[thread] = await s.finish();
  }
  async _fail(thread, s, err) {
    this._close(thread, s);
    this.outcomes[thread] = await s.finish({ error: err });
  }
  _close(thread, s) {
    this._open.delete(thread);
    byRun.delete(s.run.id);
    this._last.set(thread, s.run.id);
  }
  _config(config) {
    return { ...(config || {}), configurable: { ...((config && config.configurable) || {}) } };
  }
  async invoke(input, config, ...rest) {
    config = this._config(config);
    const [thread, s] = await this._session(config, input);
    let out;
    try {
      out = await current.run(s, () => this.graph.invoke(input, { durability: "sync", ...config }, ...rest));
    } catch (e) {
      await this._fail(thread, s, e);
      throw e;
    }
    await this._after(thread, s, config);
    return out;
  }
  /** The graph's stream, in the thread's run: the run is proposed once the stream ends. */
  async stream(input, config, ...rest) {
    config = this._config(config);
    const [thread, s] = await this._session(config, input);
    let inner;
    try {
      inner = await current.run(s, () => this.graph.stream(input, { durability: "sync", ...config }, ...rest));
    } catch (e) {
      await this._fail(thread, s, e);
      throw e;
    }
    const self = this;
    return (async function* () {
      try {
        for await (const chunk of inner) yield chunk;
      } catch (e) {
        await self._fail(thread, s, e);
        throw e;
      }
      await self._after(thread, s, config);
    })();
  }
}

/**
 * Wraps a compiled graph so each thread works in one Forkbase run until the graph finishes: the run is proposed then
 * (`app.outcomes[threadId]`), discarded on an exception, and kept open across an `interrupt` so the resume continues
 * it. `intent` is a string or a function of the input. The graph should use `ForkbaseSaver` for time travel to rewind
 * the run's data.
 */
export function withForkbaseRun(graph, client, opts = {}) {
  return new ForkbaseGraph(graph, client, opts);
}
