<!-- Generated from docs/frameworks/ai-sdk.md by docs/build-llms.sh: edit that file, not this one. -->

# Vercel AI SDK

Run `generateText` and `streamText` from the [AI SDK](https://ai-sdk.dev) (`ai` 7) in a Forkbase run: what the
model's tools write stays in the run until the call is done and the run's policy merges it, holds it for a person, or
refuses it. Model calls go through Forkbase's [model gateway](../gateway.md) with the run's token.

```bash
npm install @chronosdb/forkbase ai @ai-sdk/openai      # and @ai-sdk/anthropic for anthropic/ models
```

```ts
import { createClient } from "@chronosdb/forkbase";
import { withForkbaseRun, forkbaseModel, forkbaseTools } from "@chronosdb/forkbase/ai-sdk";
import { generateText, stepCountIs } from "ai";

const fb = createClient("http://127.0.0.1:8000", agentToken);   // an agent's fba_ token: its policy decides the merge
const { result, outcome } = await withForkbaseRun(fb, { intent: "refund order 812", user: { id: "dana" } }, (s) =>
  generateText({
    model: forkbaseModel(s, "openai/gpt-5-mini"),
    tools: forkbaseTools(s),
    stopWhen: stepCountIs(5),
    prompt: "Order 812 arrived broken, refund it.",
  }));
outcome.status;   // "merged", "held" (with reasons), or "conflict"
```

| | |
|---|---|
| `forkbaseModel(session, id, { api })` | the model for a Forkbase `provider/model` id, at the gateway with the run's token: `anthropic/...` on Messages (`@ai-sdk/anthropic`), others on Chat Completions (`@ai-sdk/openai`), or Responses with `api: "responses"` |
| `forkbaseTools(session)` | the run's tools as AI SDK tools (`sql_query`, `sql_execute`, `describe_schema`, memory, the queued actions); each call runs in the run, a refused one throws and the model sees the error |
| `withForkbaseRun(fb, opts, fn)` | `fn(session)` in a new run ([`agents.session()`](../sdks.md) options: `intent`, `user`, `thread`, `tools`, `policy`, ...); proposed when `fn` returns, discarded when it throws. Answers `{ result, outcome, run, session }` |
| `forkbaseChatResponse(fb, opts, streamTextOptions, init?)` | a chat route's `Response`: `streamText` in a new run as a UI message stream, with the run's tools added and a string `model` made a `forkbaseModel` |

## A chat route

```ts
// app/api/chat/route.ts (Next.js)
import { convertToModelMessages, stepCountIs } from "ai";
import { forkbaseChatResponse } from "@chronosdb/forkbase/ai-sdk";

export async function POST(req: Request) {
  const { id, messages } = await req.json();
  return forkbaseChatResponse(fb, { intent: "support chat", thread: id, user: { id: userId } }, {
    model: "openai/gpt-5-mini",
    messages: await convertToModelMessages(messages),
    stopWhen: stepCountIs(6),
  });
}
```

The stream has two `data-forkbase` parts: `{ run, status: "open" }` first, and once the model is done and the run
is proposed `{ run, status, reasons? }` (`merged`, `held`, `conflict`, or `discarded` after an error), just before
the final `finish`. With `useChat`, read them from the message's parts (`part.type === "data-forkbase"`) to show
"waiting for approval" when a run is held.

Model calls are recorded in the run's ledger by the gateway and tool calls by the server, so the adapter adds no
entries of its own.

## An example

[`examples/ai-sdk-chat`](https://github.com/2090-labs/forkbase/tree/main/examples/ai-sdk-chat): a support chat whose
answers refund orders in their run, with the run's outcome shown under each answer.
