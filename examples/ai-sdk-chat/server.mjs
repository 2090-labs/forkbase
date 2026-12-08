// A support chat on the Vercel AI SDK and Forkbase: each message is answered by streamText in its own Forkbase run,
// with the run's tools and the model through Forkbase's model gateway. When the model is done the run is proposed,
// and the page shows whether its changes merged or wait for a person.
//
//   FORKBASE_URL=http://127.0.0.1:8000 FORKBASE_AGENT=fba_... npm start      then open http://127.0.0.1:3000
//
// In Next.js the route is the same function: `export async function POST(req) { ... return forkbaseChatResponse(...) }`.
import { createServer } from "node:http";
import { createClient } from "@chronosdb/forkbase";
import { forkbaseChatResponse } from "@chronosdb/forkbase/ai-sdk";
import { convertToModelMessages, stepCountIs } from "ai";

const fb = createClient(process.env.FORKBASE_URL ?? "http://127.0.0.1:8000", process.env.FORKBASE_AGENT);
const MODEL = process.env.CHAT_MODEL ?? "openai/gpt-5-mini";

async function chat(req) {
  const { messages, id } = await req.json();
  return forkbaseChatResponse(fb, { intent: `support chat ${id}`, thread: id, user: { id: "dana" } }, {
    model: MODEL,
    system:
      "You are a support agent for a furniture shop. Orders are in the orders table (id, customer, item, amount, " +
      "status). Read with sql_query; to refund, set one order's status to 'refunded' with sql_execute. Be brief.",
    messages: await convertToModelMessages(messages),
    stopWhen: stepCountIs(6),
  });
}

const PAGE = `<!doctype html><meta charset="utf-8"><title>Support chat</title>
<style>body{font:15px system-ui;max-width:640px;margin:40px auto}#log p{margin:6px 0}.run{color:#777;font-size:13px}</style>
<div id="log"></div><form id="f"><input id="q" style="width:80%" placeholder="Refund order 812, it arrived broken"><button>Send</button></form>
<script type="module">
const log = document.getElementById("log"), messages = [], id = "chat-" + Date.now();
const line = (cls, text) => { const p = document.createElement("p"); p.className = cls; p.textContent = text; log.append(p); return p; };
document.getElementById("f").onsubmit = async (e) => {
  e.preventDefault();
  const text = document.getElementById("q").value; document.getElementById("q").value = "";
  messages.push({ id: crypto.randomUUID(), role: "user", parts: [{ type: "text", text }] });
  line("you", "You: " + text);
  const out = line("bot", "Agent: "), res = await fetch("/api/chat", { method: "POST", body: JSON.stringify({ id, messages }) });
  let answer = "", buf = "";
  for (const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();;) {
    const { done, value } = await reader.read(); if (done) break;
    buf += value; const lines = buf.split("\\n"); buf = lines.pop();
    for (const l of lines) {
      if (!l.startsWith("data: ") || l === "data: [DONE]") continue;
      const part = JSON.parse(l.slice(6));
      if (part.type === "text-delta") { answer += part.delta; out.textContent = "Agent: " + answer; }
      if (part.type === "tool-input-available") line("run", "tool " + part.toolName);
      if (part.type === "data-forkbase" && part.data.status !== "open")
        line("run", "run " + part.data.run + ": " + part.data.status + (part.data.reasons ? " (" + JSON.stringify(part.data.reasons) + ")" : ""));
    }
  }
  messages.push({ id: crypto.randomUUID(), role: "assistant", parts: [{ type: "text", text: answer }] });
};
</script>`;

createServer(async (req, res) => {
  if (req.method === "POST" && req.url === "/api/chat") {
    const body = await new Promise((ok) => { let b = ""; req.on("data", (c) => (b += c)); req.on("end", () => ok(b)); });
    const answer = await chat(new Request("http://local/api/chat", { method: "POST", body }));
    res.writeHead(answer.status, Object.fromEntries(answer.headers));
    for await (const chunk of answer.body) res.write(chunk);
    return res.end();
  }
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" }).end(PAGE);
}).listen(Number(process.env.PORT ?? 3000), "127.0.0.1", () => console.log("http://127.0.0.1:" + (process.env.PORT ?? 3000)));
