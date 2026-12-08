// Refunds with the OpenAI Agents SDK for JavaScript on Forkbase: a triage agent checks the order with a function tool
// and hands off to a refunds agent, which refunds it with the run's SQL tool and remembers the customer's preference.
// Everything happens in one Forkbase run, proposed when the agents are done. The JavaScript twin of refunds.py.
//
//   FORKBASE_URL=http://127.0.0.1:8000 FORKBASE_AGENT=fba_... node refunds.mjs "Order 812 arrived broken, refund it"
import { Agent, tool } from "@openai/agents";
import { createClient } from "@chronosdb/forkbase";
import { runInForkbase } from "@chronosdb/forkbase/openai-agents";

const MODEL = process.env.REFUNDS_MODEL || "openai/gpt-5-mini"; // Forkbase's provider/model ids
const fb = createClient(process.env.FORKBASE_URL || "http://127.0.0.1:8000", process.env.FORKBASE_AGENT);

const refundRules = tool({
  name: "refund_rules",
  description: "The refund rules for an order of this amount.",
  parameters: { type: "object", properties: { amount: { type: "number" } }, required: ["amount"], additionalProperties: true },
  strict: false,
  execute: async ({ amount }) =>
    amount > 500 ? "Over $500: refund only with a photo of the damage." : "Refund in full to the original payment method.",
});

const refunds = new Agent({
  name: "refunds",
  model: MODEL,
  instructions:
    "You refund orders. Use sql_execute to set the order's status to 'refunded' (one order, by id), then memory_add " +
    "how the customer wants to be answered if they said so. Answer in one sentence.",
});

const triage = new Agent({
  name: "triage",
  model: MODEL,
  tools: [refundRules],
  handoffs: [refunds],
  instructions:
    "You read the customer's message, find the order with sql_query (table orders: id, customer, item, amount, " +
    "status), check refund_rules for its amount, and hand off to refunds when a refund is allowed.",
});

const message = process.argv[2] || "Order 812 arrived broken, refund it";
const result = await runInForkbase(triage, message, fb, { intent: `refund request: ${message}`, user: { id: "dana" }, thread: "dana-refunds" });
console.log(result.finalOutput);
console.log("run:", result.forkbase.run, result.forkbase.outcome);
