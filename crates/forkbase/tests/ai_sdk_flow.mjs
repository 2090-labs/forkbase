// The AI SDK adapter (@chronosdb/forkbase/ai-sdk) against a running Forkbase; run by adapters.rs.
const { createClient } = await import(process.env.INDEX);
const { withForkbaseRun, forkbaseModel, forkbaseTools, forkbaseChatResponse } = await import(process.env.AISDK);
const { generateText, stepCountIs, readUIMessageStream } = await import(process.env.AI);
const fb = createClient(process.env.URL, process.env.AGENT);
const ok = (c, what) => { if (!c) throw new Error(what); };
const out = {};

// generateText in a run: the run's tools, the gateway, merged
const { result, outcome, run } = await withForkbaseRun(fb, { intent: "close 301", thread: "ai-1" }, (s) =>
  generateText({
    model: forkbaseModel(s, "openai/gpt-stub"),
    tools: forkbaseTools(s),
    stopWhen: stepCountIs(5),
    system: 'gen\nDO sql_execute {"sql": "insert into closed (id) values (301)"}',
    prompt: "Close 301",
  }));
ok(result.text === "done: gen", "text: " + result.text);
ok(outcome.status === "merged", "merged: " + JSON.stringify(outcome));
out.merged = run;

// a throw discards
let threw;
try {
  await withForkbaseRun(fb, { intent: "breaks" }, async (s) => {
    await s.tools.call("sql_execute", { sql: "insert into closed (id) values (302)" });
    throw new Error("the model gave up");
  });
} catch (e) { threw = e; }
ok(threw?.message === "the model gave up", "rethrown");

// a chat route: UI message stream with data-forkbase parts
const res = await forkbaseChatResponse(fb, { intent: "chat 303", thread: "ai-2" }, {
  model: "openai/gpt-stub", stopWhen: stepCountIs(5),
  system: 'chat\nDO sql_execute {"sql": "insert into closed (id) values (303)"}',
  messages: [{ role: "user", content: "Close 303" }],
});
ok(res.headers.get("content-type").includes("text/event-stream"), "sse");
const body = await res.text();
const parts = body.split("\n").filter((l) => l.startsWith("data: ") && l !== "data: [DONE]").map((l) => JSON.parse(l.slice(6)));
const fbParts = parts.filter((p) => p.type === "data-forkbase");
ok(fbParts.length === 2 && fbParts[0].data.status === "open" && fbParts[1].data.status === "merged", "data parts: " + JSON.stringify(fbParts));
ok(parts.some((p) => p.type === "tool-output-available"), "tool output streamed");
ok(parts.some((p) => p.type === "text-delta" && p.delta.includes("done: chat")), "text streamed");
ok(parts.at(-1).type === "finish", "finish last: " + JSON.stringify(parts.at(-1)));
out.chat = fbParts[1].data.run;
console.log(JSON.stringify(out));
