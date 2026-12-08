// The Mastra memory adapter (`forkbaseStore`, `ForkbaseVector`) against the scripted provider: a conversation kept in
// Forkbase's conversation store across two calls, resource working memory written in a run and applied at its merge,
// and Mastra's vector API on a Forkbase collection.
const { createClient } = await import(process.env.INDEX);
const { forkbaseMastraModel, generateInForkbase, forkbaseStore, ForkbaseVector } = await import(process.env.MASTRA);
const { Agent } = await import(process.env.MASTRA_AGENT);
const { Memory } = await import(process.env.MASTRA_MEMORY);
const fb = createClient(process.env.URL, process.env.AGENT);
const svc = createClient(process.env.URL, process.env.SERVICE);
const ok = (c, what) => { if (!c) throw new Error(what); };
const out = {};

const memory = new Memory({
  storage: forkbaseStore(fb),
  vector: false,
  options: { lastMessages: 10, workingMemory: { enabled: true, scope: "resource" } },
});
const where = { thread: "mt-1", resource: "ana" };
const concierge = new Agent({
  id: "concierge", name: "concierge", memory, model: forkbaseMastraModel("openai/gpt-stub"),
  instructions: 'AGENT concierge\nDO updateWorkingMemory {"memory": "# Ana\\n- prefers window seats"}',
});
const g1 = await generateInForkbase(fb, { intent: "remember ana", user: { id: "ana" } }, concierge, "I like window seats", { memory: where, maxSteps: 4 });
ok(g1.result.text === "done: concierge", "text: " + g1.result.text);
ok(g1.outcome.status === "merged", "outcome: " + JSON.stringify(g1.outcome));
out.first = g1.run;

// the run's working memory reaches main with the merge
let wm = null;
for (let i = 0; i < 100 && !(wm || "").includes("window seats"); i++) {
  wm = await memory.getWorkingMemory({ threadId: "mt-1", resourceId: "ana" });
  if (!(wm || "").includes("window seats")) await new Promise((r) => setTimeout(r, 100));
}
ok((wm || "").includes("window seats"), "working memory: " + wm);

const recall = new Agent({ id: "recall", name: "recall", memory, model: forkbaseMastraModel("openai/gpt-stub"), instructions: "AGENT recall" });
const g2 = await generateInForkbase(fb, { intent: "answer ana", user: { id: "ana" } }, recall, "Where do I like to sit?", { memory: where, maxSteps: 2 });
ok(g2.result.text === "done: recall", "text: " + g2.result.text);
ok(g2.outcome.status === "merged", "outcome 2: " + JSON.stringify(g2.outcome));
out.second = g2.run;

// both turns are in the thread, in order
const { messages } = await memory.recall({ threadId: "mt-1", resourceId: "ana" });
const text = (m) => (m.content?.parts || []).filter((p) => p.type === "text").map((p) => p.text).join("");
const users = messages.filter((m) => m.role === "user").map(text);
ok(JSON.stringify(users) === JSON.stringify(["I like window seats", "Where do I like to sit?"]), "user messages: " + JSON.stringify(users));
ok(messages.filter((m) => m.role === "assistant").map(text).join("|").includes("done: recall"), "assistant messages: " + JSON.stringify(messages));
const listed = await memory.listThreads({ filter: { resourceId: "ana" } });
ok(listed.threads.length === 1 && listed.threads[0].id === "mt-1", "threads: " + JSON.stringify(listed));
out.messages = messages.length;

// Mastra's vector API on a Forkbase collection
const v = new ForkbaseVector(svc);
await v.createIndex({ indexName: "mastra_test", dimension: 3 });
await v.createIndex({ indexName: "mastra_test", dimension: 3 }); // again: already there
const ids = await v.upsert({
  indexName: "mastra_test",
  vectors: [[1, 0, 0], [0, 1, 0], [0.9, 0.1, 0]],
  metadata: [{ thread_id: "t1" }, { thread_id: "t1" }, { thread_id: "t2" }],
  ids: ["a", "b", "c"],
});
ok(ids.join() === "a,b,c", "ids: " + ids);
const near = await v.query({ indexName: "mastra_test", queryVector: [1, 0, 0], topK: 1, filter: { thread_id: "t1" } });
ok(near.length === 1 && near[0].id === "a" && near[0].score > 0.99, "query: " + JSON.stringify(near));
const t2 = await v.query({ indexName: "mastra_test", queryVector: [1, 0, 0], topK: 5, filter: { thread_id: { $eq: "t2" } } });
ok(t2.map((x) => x.id).join() === "c", "query t2: " + JSON.stringify(t2));
await v.updateVector({ indexName: "mastra_test", id: "b", update: { metadata: { thread_id: "t2" } } });
await v.deleteVectors({ indexName: "mastra_test", filter: { thread_id: "t2" } });
const d = await v.describeIndex({ indexName: "mastra_test" });
ok(d.count === 1 && d.dimension === 3 && d.metric === "cosine", "describe: " + JSON.stringify(d));
ok((await v.listIndexes()).includes("mastra_test"), "listIndexes");
await v.deleteIndex({ indexName: "mastra_test" });
ok(!(await v.listIndexes()).includes("mastra_test"), "deleted index");

// deleting the thread takes its messages
await memory.deleteThread("mt-1");
ok((await memory.listThreads({ filter: { resourceId: "ana" } })).threads.length === 0, "thread deleted");
console.log(JSON.stringify(out));
