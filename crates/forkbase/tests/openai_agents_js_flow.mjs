// The OpenAI Agents JS adapter (@chronosdb/forkbase/openai-agents) against a running Forkbase; run by
// js_frameworks.rs. Prints the ids of its runs as JSON on the last line.
import assert from "node:assert/strict";
const { createClient } = await import(process.env.INDEX);
const { runInForkbase } = await import(process.env.OPENAI_AGENTS);
const { Agent, MaxTurnsExceededError, tool } = await import(process.env.AGENTS);

const fb = createClient(process.env.URL, process.env.AGENT);
const report = {};

const lookup = tool({
  name: "lookup",
  description: "Looks up an order.",
  parameters: { type: "object", properties: { order: { type: "integer" } }, required: ["order"], additionalProperties: true },
  strict: false,
  execute: async ({ order }) => JSON.stringify({ order, status: "delivered" }),
});

const closer = new Agent({
  name: "closer",
  model: "openai/gpt-stub",
  instructions: 'closer\nDO sql_execute {"sql": "insert into closed (id) values (201)"}\nDO memory_add {"content": "Omar wants refunds to his card"}',
});
const triage = new Agent({
  name: "triage",
  model: "openai/gpt-stub",
  tools: [lookup],
  handoffs: [closer],
  instructions: 'triage\nDO lookup {"order": 7}\nDO transfer_to_closer {}',
});

// 1. a run with a function tool, a handoff and the run's tools; merged at the end
{
  const r = await runInForkbase(triage, "Close order 201", fb, { intent: "close 201", thread: "oajs-1", user: { id: "omar" } });
  assert.equal(r.finalOutput, "done: closer");
  assert.equal(r.forkbase.outcome.status, "merged");
  assert.deepEqual(triage.tools.map((t) => t.name), ["lookup"], "the caller's agent is unchanged");
  report.merged = r.forkbase.run;
}

// 2. an exception discards the run (and is thrown on)
{
  const breaker = new Agent({
    name: "breaker",
    model: "openai/gpt-stub",
    instructions: 'breaker\nDO sql_execute {"sql": "insert into closed (id) values (202)"}\nDO sql_query {"sql": "select 1"}',
  });
  await assert.rejects(runInForkbase(breaker, "break", fb, { intent: "breaks", maxTurns: 1 }), (e) => e instanceof MaxTurnsExceededError);
}

// 3. a refused tool call goes back to the model, and only some tool groups
{
  const reader = new Agent({ name: "reader", model: "openai/gpt-stub", instructions: 'reader\nDO sql_query {"sql": "delete from closed"}' });
  const r = await runInForkbase(reader, "read", fb, { intent: "read only", tools: ["sql"] });
  assert.equal(r.forkbase.outcome.status, "merged");
  const outs = r.newItems.filter((i) => i.type === "tool_call_output_item");
  assert.ok(outs.length && String(outs[0].output).includes("Error"), JSON.stringify(outs.map((o) => o.output)));
}

// 4. a tool that needs approval stops the run without proposing it; the resume continues the same run
{
  const refund = tool({
    name: "refund",
    description: "Refunds an order.",
    parameters: { type: "object", properties: { order: { type: "integer" } }, required: ["order"], additionalProperties: true },
    strict: false,
    needsApproval: true,
    execute: async () => "refunded",
  });
  const approver = new Agent({
    name: "approver",
    model: "openai/gpt-stub",
    tools: [refund],
    instructions: 'approver\nDO refund {"order": 204}\nDO sql_execute {"sql": "insert into closed (id) values (204)"}',
  });
  const r = await runInForkbase(approver, "refund 204", fb, { intent: "refund 204" });
  assert.ok(r.interruptions.length > 0);
  assert.equal(r.forkbase.outcome, null);
  const state = r.state;
  for (const i of r.interruptions) state.approve(i);
  const r2 = await runInForkbase(approver, state, fb, { session: r.forkbase.session });
  assert.equal(r2.forkbase.run, r.forkbase.run);
  assert.equal(r2.forkbase.outcome.status, "merged");
  report.approved = r2.forkbase.run;
}
console.log(JSON.stringify(report));
