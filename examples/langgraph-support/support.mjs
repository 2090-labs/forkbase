// A support agent on LangGraph.js and Forkbase: it reads the customer's order with the run's SQL tool, asks a person
// before refunding (a LangGraph interrupt), refunds in its run and remembers how the customer likes to be answered.
// The run merges when the graph ends; nothing reaches the orders table before. The JavaScript twin of support.py.
//
//   FORKBASE_URL=http://127.0.0.1:8000 FORKBASE_AGENT=fba_... node support.mjs "Refund order 812, it arrived broken"
import { createInterface } from "node:readline/promises";
import { Annotation, Command, END, START, StateGraph, interrupt } from "@langchain/langgraph";
import OpenAI from "openai";
import { createClient } from "@chronosdb/forkbase";
import { ForkbaseSaver, ForkbaseStore, forkbaseSession, withForkbaseRun } from "@chronosdb/forkbase/langgraph";

const MODEL = process.env.SUPPORT_MODEL || "openai/gpt-5-mini";
const fb = createClient(process.env.FORKBASE_URL || "http://127.0.0.1:8000", process.env.FORKBASE_AGENT);

const State = Annotation.Root({
  customer: Annotation(),
  request: Annotation(),
  messages: Annotation(),
  order: Annotation(),
  answer: Annotation(),
});

// the model gateway with the run's token: the provider's key stays in Forkbase, the call lands in the run's ledger
function model(config) {
  const gw = forkbaseSession(config).llm.openai;
  return new OpenAI({ baseURL: gw.baseURL, apiKey: gw.apiKey });
}

/** The model finds the order with the run's read-only SQL tool. */
async function lookUp(state, config) {
  const s = forkbaseSession(config);
  const tools = s.tools.openai().filter((t) => ["sql_query", "describe_schema"].includes(t.function.name));
  const prefs = await config.store.get(["users", state.customer, "prefs"], "tone");
  const messages = [
    {
      role: "system",
      content:
        "You are a support agent. Find the order the customer means in the orders table (columns id, customer, item, " +
        "amount, status), then answer with only its row as JSON." + (prefs ? ` The customer prefers: ${prefs.value.content}` : ""),
    },
    { role: "user", content: `Customer ${state.customer}: ${state.request}` },
  ];
  const llm = model(config);
  for (let i = 0; i < 5; i++) {
    const msg = (await llm.chat.completions.create({ model: MODEL, messages, tools })).choices[0].message;
    messages.push(msg);
    if (!msg.tool_calls || !msg.tool_calls.length) break;
    messages.push(...(await s.tools.runOpenAI(msg)));
  }
  const text = messages[messages.length - 1].content.trim().replace(/^```(json)?|```$/g, "");
  return { order: JSON.parse(text), messages };
}

/** A person says yes or no before any refund. */
function approve(state) {
  const decision = interrupt({ refund: state.order });
  if (decision !== "yes") return new Command({ goto: "answer", update: { answer: "No refund: a person declined it." } });
  return new Command({ goto: "refund" });
}

async function refund(state, config) {
  await forkbaseSession(config).run.sql("update orders set status = 'refunded' where id = $1 and status <> 'refunded'", [state.order.id]);
  return { answer: `Refunded order ${state.order.id} (${state.order.item}).` };
}

async function answer(state, config) {
  // remembered for next time; staged with the run and merged with it
  await config.store.put(["users", state.customer, "prefs"], "tone", { content: "short answers, no apologies" });
  return {};
}

const graph = new StateGraph(State)
  .addNode("look_up", lookUp)
  .addNode("approve", approve, { ends: ["refund", "answer"] })
  .addNode("refund", refund)
  .addNode("answer", answer)
  .addEdge(START, "look_up")
  .addEdge("look_up", "approve")
  .addEdge("refund", "answer")
  .addEdge("answer", END)
  .compile({ checkpointer: new ForkbaseSaver(fb), store: new ForkbaseStore(fb) });
const app = withForkbaseRun(graph, fb, { intent: (i) => `support: ${i.request}`, user: { id: "dana" } });

const request = process.argv[2] || "Refund order 812, it arrived broken";
const config = { configurable: { thread_id: "support-dana-js-1" } };
await app.invoke({ customer: "dana", request }, config);
const pending = await app.getState(config);
if (pending.next.length) {
  console.log("The agent asks:", JSON.stringify(pending.tasks[0].interrupts[0].value));
  const rl = createInterface({ input: process.stdin, output: process.stdout });
  const yes = (await rl.question("Refund it? [yes/no] ")).trim();
  rl.close();
  await app.invoke(new Command({ resume: yes }), config);
}
console.log((await app.getState(config)).values.answer);
console.log("run:", app.outcomes["support-dana-js-1"]);
