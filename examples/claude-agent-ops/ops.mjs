// A Claude Agent SDK ops agent that closes stale support tickets in a Forkbase run. Its only tools are the run's
// (SQL in the run's own world, memory); the shell, files and the web are off. Forkbase's policy decides the merge.
import { createClient } from "@chronosdb/forkbase";
import { withForkbaseQuery } from "@chronosdb/forkbase/claude-agent-sdk";

const fb = createClient(process.env.FORKBASE_URL || "http://127.0.0.1:8000", process.env.FORKBASE_AGENT);
const model = process.env.OPS_MODEL || "anthropic/claude-sonnet-5-5";

const { result, outcome, run } = await withForkbaseQuery(fb, { intent: "close stale tickets", thread: "ops-weekly" }, {
  prompt: "Close every ticket that is open or waiting and hasn't been updated in 30 days (today is 2026-12-08). " +
    "Set its status to 'closed'. Then remember, for the team, how many you closed.",
  model,
  options: {
    systemPrompt: "You are the support team's ops agent. Use sql_query to look, sql_execute to change rows, " +
      "memory_add to note what you did. Change only the tickets table.",
    maxTurns: 12,
  },
});

console.log(result?.result);
console.log(`run ${run}: ${outcome.status}${outcome.reasons ? " (" + outcome.reasons.join("; ") + ")" : ""}`);
