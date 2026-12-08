<!-- Generated from docs/sdks.md by docs/build-llms.sh: edit that file, not this one. -->

# SDKs

Two kinds of client work with Forkbase:

- **Supabase's clients** for tables, auth, storage and realtime: supabase-js, supabase-py, supabase_flutter,
  supabase-swift, supabase-csharp. Forkbase speaks their APIs; point them at your Forkbase URL and anon key.
- **Forkbase's SDKs** for what Supabase's clients don't cover: agents' runs, jobs, chat with declared agents, and
  (Dart, Swift, .NET) evals, vectors and the gateway.

| Language | Package | Install |
|---|---|---|
| TypeScript, JavaScript | `@chronosdb/forkbase` (npm) | `npm i @chronosdb/forkbase` (Node 18+, browsers, Deno, Bun) |
| Python | `forkbase` (PyPI) | `pip install forkbase` (3.9+, standard library only) |
| Dart, Flutter | `forkbase` (pub.dev) | `dart pub add forkbase` or `flutter pub add forkbase` (Dart 3) |
| Swift | `Forkbase` (SwiftPM) | `.package(url: "https://github.com/2090-labs/forkbase", from: "0.10.0")` (iOS 15, macOS 12) |
| C#, .NET 8 | `Forkbase` (NuGet) | `dotnet add package Forkbase` |

> The TypeScript SDK is on npm as `@chronosdb/forkbase` (npm refuses the bare name `forkbase`); the Python SDK is on
> PyPI as `forkbase`. Dart (pub.dev) and .NET (NuGet) take the name `forkbase` / `Forkbase`. Swift has no registry:
> SwiftPM fetches the repository at a release tag (`v0.10.0`), and the repository's root `Package.swift` serves
> `sdk/swift`. The SDKs' versions follow the Forkbase release they were tested against.

## Beside Supabase's client: one session

In an app, the person signs in with Supabase's client; Forkbase's SDK reuses that session for chat. Make it with the
anon key and a function that gives the session's access token: it is asked on every chat call, so a refreshed token
is picked up.

| Language | |
|---|---|
| Dart | `Forkbase(url, anonKey, accessToken: () => supabase.auth.currentSession?.accessToken)` |
| Swift | `Forkbase(url: url, key: anonKey, accessToken: { try? await supabase.auth.session.accessToken })` |
| .NET | `new ForkbaseClient(url, anonKey, new() { AccessToken = _ => ValueTask.FromResult(supabase.Auth.CurrentSession?.AccessToken) })` |
| TypeScript | pass `{ token: session.access_token }` to each `fb.chat` call |
| Python | pass `token=` to each `fb.chat` call |

On a server, make the client with the service key (agents, jobs, evals, vectors, the gateway; chat for a person with
their user id) or with an agent's `fba_` token (its own runs). Never ship the service key in an app.

## TypeScript

```ts
import { createClient } from "@chronosdb/forkbase";

const fb = createClient("https://api.myapp.com", process.env.FORKBASE_AGENT_TOKEN!);

// the usual shape: a block that runs in a world, then proposes
const { outcome, result } = await fb.agents.withRun("close stale carts", async (run) => {
  const r = await run.sql("update carts set closed = true where updated_at < now() - interval '30 days' returning id");
  return r.rows.length;
});
if (outcome.status === "held") console.log("waiting for a person:", outcome.reasons);
```

`withRun` proposes when the block returns and discards the run when it throws. `propose()` never throws for
`merged`, `held` or `conflict`: read `outcome.status`. Proposing a run that was already decided answers the run's
status now (`merged`, `held`, ...) with `code: "not_open"`; any other refusal throws.

### `createClient(url, key, { fetch?, headers? })`

`key` is an agent token (`fba_`), a run token (`fbr_`) or the service key. What you can call depends on it; see
[Agents, who may call what](agents.md#who-may-call-what).

### `fb.agents`

| Method | Key | |
|---|---|---|
| `run(intent, opts?)` | agent, service | a `Run` |
| `session(opts?)` | agent, service | a `Session`: a run with the toolkit around it (below) |
| `withRun(intent, fn, opts?)` | agent, service | `{ run, result, outcome }` |
| `get(id)` | any | a `Run` |
| `listRuns({ status?, limit? })` | agent, service | |
| `create(name, { policy? })` | service | a new agent, with its `token` |
| `list()` | service | |
| `approve(id)`, `reject(id, reason?)`, `undo(id, { skipChanged? })` | service | |

`opts`: `agent` (service key: whose run), `ttlSeconds`, `meta`, `policy`, `actAs` (a signed-in person's access
token: the run's changes merge only if that person could make them under RLS; reads in its world aren't filtered,
see [Acting as a person](agents.md#acting-as-a-person)).

### `fb.agents.session()`: the agent toolkit

A session is a run with everything an agent framework needs around it: the run's tools in each model API's format,
calls that run in the run (each a ledger entry), the [model gateway](gateway.md#models) with the run's token, and the
run's own [MCP endpoint](mcp.md#as-a-run). The framework adapters are built on it; use it directly with any loop.

```ts
import Anthropic from "@anthropic-ai/sdk";

const s = await fb.agents.session({ intent: "answer ticket 812", thread: "t_812", user: { token: personToken } });
const claude = new Anthropic(s.llm.anthropic);          // { baseURL, apiKey }: calls are metered on the run
const messages = [{ role: "user", content: "Close ticket 812 and email Dana." }];
for (;;) {
  const msg = await claude.messages.create({ model: "anthropic/claude-sonnet-5-5", max_tokens: 1024, tools: s.tools.anthropic(), messages });
  messages.push({ role: "assistant", content: msg.content });
  if (msg.stop_reason !== "tool_use") break;
  messages.push(await s.tools.runAnthropic(msg));      // runs each tool_use in the run, answers tool_result blocks
}
const outcome = await s.finish();                       // merged | held (reasons) | conflict
```

| | |
|---|---|
| `session({ intent?, agent?, user?, thread?, parent?, tools?, ttlSeconds?, meta?, policy? })` | starts the run and loads its tools. `user: { token }` acts as a signed-in person (their RLS judges the merge) and scopes memory to them; `{ id }` scopes memory only. `tools`: groups `sql`, `memory`, `actions`, `mcp`, `accounts` (default all; `accounts` only in a run that acts for a person) |
| `s.run` | the `Run` (`id`, `token`, `databaseUrl`) |
| `s.tools.openai()`, `.responses()`, `.anthropic()` | tool definitions for Chat Completions, Responses, Messages |
| `s.tools.call(name, args)` | runs one tool in the run; a failing tool throws `ForkbaseError` with `code: "tool_error"` |
| `s.tools.runOpenAI(message)`, `.runResponses(output)`, `.runAnthropic(message)` | answers a model's tool calls in that API's shape (errors become error results for the model) |
| `s.llm.anthropic`, `s.llm.openai` | `{ baseURL, apiKey }` for the provider's SDK |
| `s.mcp` | `{ url, headers }` of the run's MCP endpoint |
| `s.log(entries)` | the framework's own steps on the run's ledger (`step`, `tool`, `handoff`, `note`) |
| `s.checkpoint(name)`, `s.restore(name)` | name the run's data as it is, put it back later |
| `s.finish({ error? })` | propose; with `error`, discard (`{ status: "discarded" }`) |

The tools are the run's MCP tools: `describe_schema`, `sql_query`, `sql_execute`, `run_changes`, `get_run`
(`sql`), `memory_*` (`memory`, an agent's run), `email_send`, `slack_post`, `http_request` (`actions`, sent after the
merge), and the agent's tool-gateway tools (`mcp`). With a `user` or `thread`, the memory tools default their scope to
the session's person and thread.

### `Run`

`id`, `status`, `token`, `databaseUrl`, `data`, and:

| Method | |
|---|---|
| `sql(query, params?)` | `{ columns, rows }` |
| `changes({ limit? })` | the rows it changed |
| `propose()` | `{ status: "merged" \| "held" \| "conflict", reasons? }` |
| `discard()` | |
| `refresh()` | reload its status |

`databaseUrl` works with any Postgres driver or ORM (`pg`, Drizzle, Prisma).

### `fb.jobs` (service key)

| Method | |
|---|---|
| `deploy({ name, files \| source, entry?, env?, timeout_s?, memory_mb?, max_attempts?, concurrency?, agent? })` | |
| `functions()` | |
| `invoke(name, payload?, { wait?, delayS?, runAt?, idempotencyKey? })` | |
| `get(id)`, `list({ fn?, status?, before?, limit? })` | |
| `cancel(id)`, `retry(id)` | |
| `schedule(fn, cron, payload?)` | |

### `fb.chat`

Threads with a declared agent that has `chat:` ([Chat](chat.md)). Each method takes `{ token }` (a person's access
token; make the client with the anon key) or `{ userId }` (with the service key).

| Method | |
|---|---|
| `createThread(agent, { title?, token?, userId? })` | |
| `threads({ agent?, ... })`, `thread(id, who)`, `deleteThread(id, who)` | |
| `send(threadId, content, { onEvent?, token?, userId? })` | `{message, reply}` at once; with `onEvent(name, data)` the turn streams and it resolves with the reply |

### `fb.memory` and `run.memory`

[Memory](memory.md): `fb.memory` acts with the client's key (the service key does everything; an agent's `fba_` token
reads), `run.memory` as the run, whose adds, changes and forgets are staged until it merges. A `scope` is `{ user_id?,
thread?, agent?, app? }`.

| Method | |
|---|---|
| `add(content, { scope, kind?, source?, tags?, entities?, importance?, embedding?, dedup? })` | `{ written, memory, near, suggestion, staged? }` |
| `search(query, { scope, k?, tags?, entities?, kind?, since?, until?, minImportance?, includeForgotten?, asOf?, embedding? })` | `{ memories }`, each with `score` and `signals` |
| `profile(scope, { kind?, limit?, asOf? })` | `{ memories }`, most important first |
| `list(scope, { kind?, limit?, before?, includeForgotten?, asOf? })` | `{ memories, next }` |
| `get(id, { asOf? })`, `update(id, fields)`, `forget(id, { reason?, hard? })`, `restore(id, { version? })` | |
| `history(id)` | `{ versions }` (service key) |
| `extract(messages, { scope, model, dedup? })` | `{ facts }` |
| `eraseUser(userId)`, `settings()`, `setSettings({ model, dimension? })` | service key |

```ts
const run = await fb.agents.run("support chat", { agent: "support" });
await run.memory.add("Alice is vegetarian", { scope: { user_id: "alice" }, kind: "preference" });
await run.propose(); // the memory reaches main with the run
const { memories } = await fb.memory.search("what does she eat?", { scope: { user_id: "alice" } });
```

### Everything else

`fb.request(method, path, body?)` calls any route. `await fb.supabase()` returns a supabase-js client for the same
server (install `@supabase/supabase-js`).

Errors throw `ForkbaseError` with `status`, `code` and `body`.

### Inside a job

```ts
import { step, sleep, sql, context } from "@chronosdb/forkbase";
```

| | |
|---|---|
| `step(name, fn)` | run once, remembered across retries |
| `sleep(name, seconds)` | pause the job without holding a worker |
| `sql(query, params?)` | agent functions: SQL in the job's world |
| `context()` | `{ payload, job: { id, attempt, function }, run, url, step, sleep, sql }` |

The job runtime ships this module; functions import it without installing it. See [Jobs](jobs.md).

## Python

```python
from forkbase import create_client

fb = create_client("https://api.myapp.com", agent_token)

scope = fb.agents.with_run("close stale carts")
with scope as run:
    run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
print(scope.outcome)   # {"status": "merged" | "held" | "conflict", ...}; an exception in the block discards the run
```

A session (the agent toolkit) proposes when its `with` (or `async with`) block ends and discards on an exception:

```python
from openai import OpenAI

with fb.agents.session(intent="answer ticket 812", thread="t_812") as s:
    llm = OpenAI(**s.llm["openai"])
    messages = [{"role": "user", "content": "Close ticket 812."}]
    while True:
        msg = llm.chat.completions.create(model="openai/gpt-5.2", messages=messages, tools=s.tools.openai()).choices[0].message
        messages.append(msg)
        if not msg.tool_calls:
            break
        messages.extend(s.tools.run_openai(msg))
print(s.finished)
```

`s.tools.openai()`, `responses()`, `anthropic()`, `call(name, args)` (`acall` in asyncio code), `run_openai`,
`run_responses`, `run_anthropic`; `s.llm["openai" | "anthropic"]` (`base_url`, `api_key`), `s.mcp`, `s.log`,
`s.checkpoint`, `s.restore`, `s.finish(error=None)`.

The same methods in snake_case: `fb.agents.run(intent, agent=, ttl_seconds=, meta=, act_as=, policy=)`,
`session(intent=, agent=, user=, thread=, parent=, tools=, ttl_seconds=, meta=, policy=)`,
`with_run`, `get`, `list_runs`, `create`, `list`, `approve`, `reject`, `undo(run_id, skip_changed=False)`;
`fb.jobs.deploy(**fn)`, `functions`, `invoke(name, payload, delay_s=, run_at=, idempotency_key=, wait=)`, `get`,
`list`, `cancel`, `retry`, `schedule`; `fb.chat.create_thread(agent, title=, token=, user_id=)`, `threads`,
`thread`, `delete_thread`, `send(thread_id, content, token=, user_id=, on_event=)`; `fb.memory` and `run.memory`
(`add(content, scope, kind=, tags=, ...)`, `search(query, scope, k=, ...)`, `profile(scope)`, `list`, `get`,
`update(id, **fields)`, `forget`, `restore`, `history`, `extract(messages, scope, model)`, `erase_user`, `settings`,
`set_settings`); `fb.request`, `fb.supabase()` (install `forkbase[supabase]`). Errors raise
`ForkbaseError` (`status`, `code`, `body`).

Inside a job: `from forkbase import step, sleep, sql, context`.

## Dart and Flutter

```dart
import 'package:forkbase/forkbase.dart';

final fb = Forkbase(url, anonKey, accessToken: () => supabase.auth.currentSession?.accessToken);
final thread = await fb.chat.createThread('notes_helper');
await for (final e in fb.chat.stream(thread.id, 'Archive my notes from last year')) {
  if (e is ChatTextEvent) print(e.text);
  if (e is ChatDoneEvent) print(e.reply.status); // done, held, failed, ...
}

// on a server
final server = Forkbase(url, agentToken);
final (:result, :outcome, :run) = await server.agents.withRun('close stale carts', (run) async {
  return (await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")).rows.length;
});
```

`fb.agents` (`run`, `withRun`, `get`, `listRuns`, `create`, `list`, `disable`, `approve`, `reject`, `undo`,
`compare`, `events`, webhooks, policies, `spend`), `Run` (`sql`, `changes`, `ledger`, `snapshot`, `reportUsage`,
`propose`, `discard`, `refresh`), `fb.jobs` (functions, `invoke`, jobs, `replay`, schedules, triggers), `fb.chat`
(`createThread`, `threads`, `thread`, `deleteThread`, `send`, `stream`, `resume`), `fb.evals` (suites, `start`,
`runs`, `run`, `stop`, `compare`, `waitFor`), `fb.vectors` (collections, `upsert`, `items`, `item`, `deleteItem`,
`query`), `fb.gateway` (connections, actions), `fb.memory` and `run.memory` (`add`, `search`, `profile`, `list`, `get`,
`update`, `forget`, `restore`, `history`, `extract`, `eraseUser`, settings; a `MemoryScope`), `fb.request`. A chat call takes `caller: ChatCaller.token(jwt)` or
`ChatCaller.userId(id)` (service key) instead of the session. Errors throw `ForkbaseException` (`status`, `code`,
`message`, `body`). See [sdk/dart/README.md](../sdk/dart/README.md).

## Swift

```swift
import Forkbase

let fb = Forkbase(url: url, key: anonKey, accessToken: { try? await supabase.auth.session.accessToken })
let thread = try await fb.chat.createThread("notes_helper")
for try await event in fb.chat.stream(thread.id, "Archive my notes from last year") {
    if case .text(_, let text) = event { print(text) }
}

// on a server
let server = Forkbase(url: url, key: agentToken)
let (_, outcome) = try await server.agents.withRun("close stale carts") { run in
    try await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
}
```

The same surface as Dart, in Swift's names: `fb.agents`, `Run`, `fb.jobs`, `fb.chat` (`stream` is an
`AsyncThrowingStream<ChatEvent, Error>`; `as: .token(jwt)` or `.userId(id)`), `fb.evals`, `fb.vectors` (`query(name,
.text("...") or .embedding([...]), k:, filter:)`), `fb.gateway`, `fb.memory` and `run.memory` (`add(_:scope:)`,
`search(_:scope:)`, `profile`, `list`, `get`, `update`, `forget`, `restore`, `history`, `extract`, `eraseUser`), `fb.request`. Open shapes are `JSONValue`. Errors
throw `ForkbaseError` (`status`, `code`, `message`, `body`). Add it with SwiftPM:
`.package(url: "https://github.com/2090-labs/forkbase", from: "0.10.0")`, product `Forkbase`. See
[sdk/swift/README.md](../sdk/swift/README.md).

## .NET

```csharp
using Forkbase;

var fb = new ForkbaseClient(url, anonKey, new ForkbaseClientOptions
{
    AccessToken = _ => ValueTask.FromResult(supabase.Auth.CurrentSession?.AccessToken),
});
var thread = await fb.Chat.CreateThreadAsync("notes_helper");
await foreach (var e in fb.Chat.StreamAsync(thread.Id, "Archive my notes from last year"))
    if (e is ChatTextEvent t) Console.WriteLine(t.Text);

// on a server
using var server = new ForkbaseClient(url, agentToken);
var (_, outcome) = await server.Agents.WithRunAsync("close stale carts", run =>
    run.SqlAsync("update carts set closed = true where updated_at < now() - interval '30 days'"));
```

`fb.Agents`, `Run`, `fb.Jobs`, `fb.Chat` (`StreamAsync` is an `IAsyncEnumerable<ChatEvent>`; `ChatCaller.Token(jwt)` or
`ChatCaller.User(id)`), `fb.Evals`, `fb.Vectors`, `fb.Gateway`, `fb.Memory` and `run.Memory` (`AddAsync`, `SearchAsync`,
`ProfileAsync`, `ListAsync`, `GetAsync`, `UpdateAsync`, `ForgetAsync`, `RestoreAsync`, `HistoryAsync`, `ExtractAsync`,
`EraseUserAsync`; a `MemoryScope`), `fb.RequestAsync`; every method is `...Async` and
takes a `CancellationToken`. Open shapes are `JsonNode`. Errors throw `ForkbaseException` (`Status`, `Code`,
`Message`, `Body`). Targets net8.0. See [sdk/dotnet/README.md](../sdk/dotnet/README.md).

## What every SDK does the same way

- **Keys.** Calls send the key (or a run's `fbr_` token for that run's calls) as `Authorization: Bearer`, and as
  `apikey` unless it is one of Forkbase's own `fb...` tokens. Chat sends the anon or service key as `apikey` and the
  person's token (or the service key) as the bearer.
- **Memory in a run.** `run.memory` calls `/memory/v1` with the run's `fbr_` token, so its writes are staged in the
  run; a run read back without its token (`agents.get`) can't use it and says so instead of writing to main.
- **Proposing.** `propose` answers `merged`, `held` (with the policy's reasons) or `conflict` (409, `code`
  `conflict` or `stale_reads`) without throwing; anything else, such as 403 for an `act_as` run whose person may not
  make the change, throws.
- **Errors.** A non-2xx answer throws the SDK's error with the HTTP status and the server's `code` and `message`
  (see [HTTP reference, errors](http-reference.md#errors)), and the whole body.
- **Streams.** A streamed chat turn reads the server-sent events `message`, `text`, `tool` and `done`; an `error`
  event throws. A stream follows a turn for up to 10 minutes; `resume` picks a reply's turn up again.

## supabase-js

```ts
import { createClient } from "@supabase/supabase-js";
const supabase = createClient("https://api.myapp.com", ANON_KEY, { auth: { flowType: "pkce" } });

await supabase.auth.signInWithPassword({ email, password });
await supabase.from("notes").insert({ body: "hi" });
await supabase.storage.from("avatars").upload("me.png", file);
supabase.channel("notes").on("postgres_changes", { event: "*", schema: "public", table: "notes" }, console.log).subscribe();
```

What works: tables (`from`), auth (passwords, OTP, OAuth with PKCE, sessions), storage, realtime changes and
broadcast. Not yet: `rpc` (Postgres functions over REST), presence, edge functions (use [Jobs](jobs.md)).
