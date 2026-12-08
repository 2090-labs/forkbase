// The Claude Agent SDK adapter (`@chronosdb/forkbase/claude-agent-sdk`) against the scripted provider: a query in a
// run whose MCP server is the run's own, a memory written without a scope (the server scopes it to the run's user
// and thread), and a built-in tool the run doesn't allow.
const { createClient } = await import(process.env.INDEX);
const { withForkbaseQuery } = await import(process.env.CLAUDE);
const fb = createClient(process.env.URL, process.env.AGENT);
const ok = (c, what) => { if (!c) throw new Error(what); };
const r = await withForkbaseQuery(fb, { intent: "close 501", thread: "cl-1", user: { id: "kim" } }, {
  prompt: "Close 501",
  model: "anthropic/claude-stub",
  options: {
    systemPrompt: 'AGENT closer\nDO sql_execute {"sql": "insert into closed (id) values (501)"}\nDO memory_add {"content": "Kim reads email on Mondays"}\nDO Bash {"command": "touch /tmp/forkbase-should-not-exist"}',
    maxTurns: 8,
  },
});
ok(r.result?.subtype === "success", "result: " + JSON.stringify(r.result));
ok(r.result.result === "done: closer", "text: " + r.result.result);
ok(r.outcome.status === "merged", "outcome: " + JSON.stringify(r.outcome));
const results = r.messages.filter((m) => m.type === "user").flatMap((m) => (Array.isArray(m.message.content) ? m.message.content : []));
ok(results.filter((c) => c.type === "tool_result").length === 3, "three tool results: " + JSON.stringify(results));
ok(results.some((c) => c.type === "tool_result" && c.is_error), "Bash refused: " + JSON.stringify(results));
console.log(JSON.stringify({ merged: r.run }));
