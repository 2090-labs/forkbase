// The Mastra adapter (`@chronosdb/forkbase/mastra`) against the scripted provider: generate and stream, each in a run.
const { createClient } = await import(process.env.INDEX);
const { forkbaseMastraModel, generateInForkbase, streamInForkbase } = await import(process.env.MASTRA);
const { Agent } = await import(process.env.MASTRA_AGENT);
const fb = createClient(process.env.URL, process.env.AGENT);
const ok = (c, what) => { if (!c) throw new Error(what); };
const out = {};
const agent = new Agent({
  id: "closer",
  name: "closer",
  model: forkbaseMastraModel("openai/gpt-stub"),
  instructions: 'AGENT mastra\nDO sql_execute {"sql": "insert into closed (id) values (701)"}\nDO memory_add {"content": "Lee prefers SMS", "scope": {"user_id": "lee"}}',
});
const g = await generateInForkbase(fb, { intent: "close 701", thread: "ma-1" }, agent, "Close 701", { maxSteps: 5 });
ok(g.result.text === "done: mastra", "text: " + g.result.text);
ok(g.outcome.status === "merged", "outcome: " + JSON.stringify(g.outcome));
out.merged = g.run;
const streamer = new Agent({
  id: "streamer",
  name: "streamer",
  model: forkbaseMastraModel("openai/gpt-stub"),
  instructions: 'AGENT streamer\nDO sql_execute {"sql": "insert into closed (id) values (702)"}',
});
const st = await streamInForkbase(fb, { intent: "close 702", thread: "ma-2" }, streamer, "Close 702", { maxSteps: 5 });
let text = "";
for await (const t of st.stream.textStream) text += t;
const oc = await st.outcome;
ok(text === "done: streamer", "stream text: " + text);
ok(oc.status === "merged", "stream outcome: " + JSON.stringify(oc));
out.streamed = st.run;
console.log(JSON.stringify(out));
