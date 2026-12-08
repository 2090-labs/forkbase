// The LangGraph.js adapter (@chronosdb/forkbase/langgraph) against a running Forkbase; run by js_frameworks.rs.
// Prints the ids of its runs as JSON on the last line.
import assert from "node:assert/strict";
const { createClient, ForkbaseError } = await import(process.env.INDEX);
const { ForkbaseSaver, ForkbaseStore, forkbaseSession, withForkbaseRun } = await import(process.env.LANGGRAPH);
const { Annotation, Command, END, START, StateGraph, interrupt } = await import(process.env.LG);

const fb = createClient(process.env.URL, process.env.AGENT);
const saver = new ForkbaseSaver(fb);
const store = new ForkbaseStore(fb);

const S = Annotation.Root({ ticket: Annotation(), note: Annotation(), fail: Annotation() });
const sql = (config, q) => forkbaseSession(config).run.sql(q);

async function close(state, config) {
  await sql(config, `insert into closed (id) values (${state.ticket})`);
  if (state.fail) throw new Error("the model gave up");
  return { note: "closed" };
}

async function remember(_state, config) {
  const st = config.store;
  await st.put(["users", "dana", "prefs"], "tone", { content: "Dana likes short answers" });
  await st.put(["users", "dana", "prefs"], "limits", { max_words: 50, lang: "en" });
  const got = await st.get(["users", "dana", "prefs"], "limits");
  assert.deepEqual(got && got.value, { max_words: 50, lang: "en" });
  await st.put(["users", "dana", "prefs"], "limits", { max_words: 80, lang: "en" });
  return {};
}

function approve(state) {
  const ok = interrupt({ close: state.ticket });
  assert.equal(ok, true);
  return { note: "approved" };
}

async function after(state, config) {
  await sql(config, `insert into closed (id) values (${state.ticket + 100})`);
  return { note: "done" };
}

function build(...steps) {
  const g = new StateGraph(S);
  let prev = START;
  for (const [name, fn] of steps) {
    g.addNode(name, fn);
    g.addEdge(prev, name);
    prev = name;
  }
  g.addEdge(prev, END);
  return g.compile({ checkpointer: saver, store });
}

const history = async (app, cfg) => {
  const out = [];
  for await (const h of app.getStateHistory(cfg)) out.push(h);
  return out;
};
const runsOf = async (app, cfg) => new Set((await history(app, cfg)).map((h) => h.metadata && h.metadata.forkbase_run));
const report = {};

// 1. the saver alone (no run): history kept on main, listed, read back, deleted
{
  const plain = new StateGraph(S).addNode("n", () => ({ note: "plain" })).addEdge(START, "n").addEdge("n", END).compile({ checkpointer: saver });
  const cfg = { configurable: { thread_id: "lgjs-plain" } };
  assert.equal((await plain.invoke({ ticket: 0 }, cfg)).note, "plain");
  const state = await plain.getState(cfg);
  assert.equal(state.values.note, "plain");
  assert.equal(state.next.length, 0);
  const hist = await history(plain, cfg);
  assert.ok(hist.length >= 3, `${hist.length} checkpoints`);
  assert.ok(hist.every((h) => !("forkbase_run" in (h.metadata || {}))));
  const first = [];
  for await (const t of saver.list(cfg, { limit: 1 })) first.push(t);
  assert.equal(first[0].checkpoint.id, state.config.configurable.checkpoint_id);
  const loops = [];
  for await (const t of saver.list(cfg, { filter: { source: "loop" } })) loops.push(t);
  assert.ok(loops.length >= 1);
  await saver.deleteThread("lgjs-plain");
  assert.equal(await saver.getTuple(cfg), undefined);
}

// 2. one run per thread: a graph that finishes merges its run; store writes staged in it
{
  const app = withForkbaseRun(build(["close", close], ["remember", remember]), fb, { intent: "close ticket 1" });
  const cfg = { configurable: { thread_id: "lgjs-merge" } };
  const out = await app.invoke({ ticket: 1 }, cfg);
  assert.equal(out.note, "closed");
  assert.equal(app.outcomes["lgjs-merge"].status, "merged");
  const runs = await runsOf(app, cfg);
  assert.equal(runs.size, 1);
  assert.ok([...runs][0]);
  report.merged = [...runs][0];
  // the store, read outside the run once merged
  assert.deepEqual((await store.get(["users", "dana", "prefs"], "limits")).value, { max_words: 80, lang: "en" });
  assert.deepEqual((await store.get(["users", "dana", "prefs"], "tone")).value, { content: "Dana likes short answers" });
  const found = await store.search(["users", "dana"], { filter: { max_words: { $gte: 60 } } });
  assert.deepEqual(found.map((i) => i.key), ["limits"]);
  await assert.rejects(store.put(["users", "dana", "prefs"], "x", { content: "outside" }), (e) => e instanceof ForkbaseError && e.code === "run_required");
}

// 3. an interrupt keeps the run open; the resume continues it, then it merges
const hitl = withForkbaseRun(build(["close", close], ["approve", approve], ["after", after]), fb, { intent: (i) => `close ticket ${i.ticket}` });
{
  const cfg = { configurable: { thread_id: "lgjs-hitl" } };
  await hitl.invoke({ ticket: 2 }, cfg);
  assert.ok(!("lgjs-hitl" in hitl.outcomes));
  assert.deepEqual((await hitl.getState(cfg)).next, ["approve"]);
  const first = hitl.session("lgjs-hitl").run.id;
  const out = await hitl.invoke(new Command({ resume: true }), cfg);
  assert.equal(out.note, "done");
  assert.equal(hitl.outcomes["lgjs-hitl"].status, "merged");
  assert.deepEqual([...(await runsOf(hitl, cfg))], [first]);
  report.hitl = first;
}

// 4. time travel: rewinding to before "close" ran puts the run's data back, so the replay inserts the same key again
{
  const cfg = { configurable: { thread_id: "lgjs-tt" } };
  await hitl.invoke({ ticket: 3 }, cfg);
  const before = (await history(hitl, cfg)).find((h) => h.next.length === 1 && h.next[0] === "close");
  assert.ok(before, "a checkpoint before close");
  await hitl.invoke(null, before.config);
  assert.deepEqual((await hitl.getState(cfg)).next, ["approve"]);
  await hitl.invoke(new Command({ resume: true }), cfg);
  assert.equal(hitl.outcomes["lgjs-tt"].status, "merged");
  const runs = await runsOf(hitl, cfg);
  assert.equal(runs.size, 1);
  report.tt = [...runs][0];
}

// 5. an exception discards the run
{
  const app = withForkbaseRun(build(["close", close]), fb, { intent: "breaks" });
  const cfg = { configurable: { thread_id: "lgjs-fail" } };
  await assert.rejects(app.invoke({ ticket: 4, fail: true }, cfg), /the model gave up/);
  assert.equal(app.outcomes["lgjs-fail"].status, "discarded");
  report.discarded = (await history(app, cfg))[0].metadata.forkbase_run;
}

// 6. stream
{
  const app = withForkbaseRun(build(["close", close]), fb, { intent: "stream" });
  const chunks = [];
  for await (const c of await app.stream({ ticket: 6 }, { configurable: { thread_id: "lgjs-stream" }, streamMode: "updates" })) chunks.push(c);
  assert.ok(chunks.length > 0);
  assert.equal(app.outcomes["lgjs-stream"].status, "merged");
}
console.log(JSON.stringify(report));
