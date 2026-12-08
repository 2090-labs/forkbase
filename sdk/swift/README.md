# Forkbase for Swift

Forkbase's own APIs from Swift (iOS 15+, macOS 12+, tvOS 15+, watchOS 8+, Linux): agents' runs (a world per run,
propose, review), jobs, chat with declared agents (streamed), evals, vectors, memory and the gateway. No dependencies.

Tables, auth, storage and realtime speak Supabase's APIs: use [supabase-swift](https://github.com/supabase/supabase-swift)
for them, pointed at your Forkbase URL. This package doesn't repeat them.

## Install

```swift
// Package.swift
.package(url: "https://github.com/2090-labs/forkbase", from: "0.10.0"),
// your target
.product(name: "Forkbase", package: "forkbase"),
```

In Xcode: File, Add Package Dependencies, the repository's URL, the `Forkbase` library. The repository's root
`Package.swift` serves this folder; `sdk/swift/Package.swift` is the same package for working on it here.

## With supabase-swift: chat as the signed-in person

```swift
import Forkbase
import Supabase

let url = URL(string: "https://api.myapp.com")!
let supabase = SupabaseClient(supabaseURL: url, supabaseKey: anonKey)
let fb = Forkbase(url: url, key: anonKey, accessToken: { try? await supabase.auth.session.accessToken })

let thread = try await fb.chat.createThread("notes_helper")
for try await event in fb.chat.stream(thread.id, "Archive my notes from last year") {
    switch event {
    case .text(_, let text): print(text)
    case .done(let reply): print("reply:", reply.status)   // done, held, failed, ...
    default: break
    }
}
```

Each chat call asks `accessToken` for the person's current token, so a refreshed session is picked up. A call can
also name the caller: `as: .token(jwt)`, or `as: .userId(id)` on your server with the service key.

## Agents' runs (server side)

```swift
let fb = Forkbase(url: url, key: agentToken)   // an agent's fba_ token, or the service key

let (count, outcome) = try await fb.agents.withRun("close stale carts") { run in
    try await run.sql("update carts set closed = true where updated_at < now() - interval '30 days' returning id").rows.count
}
if outcome.isHeld { print("a person reviews it:", outcome.reasons ?? "") }
```

`withRun` proposes when the block returns and discards the run when it throws. `propose()` never throws for
`merged`, `held` or `conflict`; read `outcome.status`.

| | |
|---|---|
| `fb.agents` | `run(intent, RunOptions(...))`, `withRun`, `get`, `listRuns`, `create`, `list`, `disable`, `approve`, `reject`, `undo`, `compare`, `events`, `createWebhook`, `webhooks`, `deleteWebhook`, `policies`, `savePolicy`, `deletePolicy`, `checkPolicy`, `spend` |
| `Run` | `id`, `status`, `token`, `databaseUrl`, `info`, `sql(query, params)`, `changes(view:limit:)`, `ledger`, `snapshot`, `reportUsage`, `propose`, `discard`, `refresh` |
| `fb.jobs` | `deploy(FunctionSpec(...))`, `functions`, `function`, `updateFunction`, `deleteFunction`, `invoke(name, payload:, InvokeOptions(wait:...))`, `get`, `raw`, `list`, `cancel`, `retry`, `replay`, `schedule`, `schedules`, `deleteSchedule`, `runSchedule`, `createTrigger`, `triggers`, `deleteTrigger`, `runtimes` |
| `fb.chat` | `createThread`, `threads`, `thread`, `deleteThread`, `send` (at once), `stream` (`AsyncThrowingStream<ChatEvent>`), `resume`, `send(_:_:onEvent:)` |
| `fb.evals` | `suites`, `suite`, `save`, `delete`, `start`, `runs`, `run`, `stop`, `compare`, `waitFor` |
| `fb.vectors` | `createCollection`, `collections`, `collection`, `deleteCollection`, `upsert`, `items`, `item`, `deleteItem`, `query(_:.text(...) or .embedding([...]), k:filter:)` |
| `fb.memory`, `run.memory` | `add(_:scope:...)`, `search(_:scope:...)`, `profile`, `list`, `get`, `update`, `forget`, `restore`, `history`, `extract`, `eraseUser`, `settings`, `setSettings`; a run's writes are staged until it merges |
| `fb.gateway` | `connections`, `connection`, `createConnection`, `updateConnection`, `deleteConnection`, `testConnection`, `actions`, `retryAction`, `dismissAction` |
| `fb.request` | any route: `try await fb.request("GET", "/platform/v1/project")` |

Open shapes (a run's `meta`, a job's `result`, metadata) are `JSONValue`, with subscripts (`v["a"][0]`), literals and
`decode(_:)` into your own `Decodable` types.

## Errors

A failed call throws `ForkbaseError` with the HTTP `status`, the server's `code` (`forbidden`, `not_found`, `busy`,
...) and `message`, and the whole `body`. An answer this package can't read is `code == "bad_response"`.

## Tests

`swift test` (Xcode 16 or a Swift 6 toolchain: the tests use Swift Testing).

With the Command Line Tools only (no Xcode), an install that kept older files can fail with `Invalid manifest`
(`Undefined symbols ... PackageDescription.Package.__allocating_init`) or `no such module '_Testing_Foundation'`.
Reinstalling the Command Line Tools fixes it. Without that, a copy of their `pm` folder minus the stale
`*.private.swiftinterface` files, and flags for Swift Testing, work:

```bash
clt=/Library/Developer/CommandLineTools
mkdir -p ~/.local/share/swiftpm-clt-fix && cp -R $clt/usr/lib/swift/pm/. ~/.local/share/swiftpm-clt-fix/
find ~/.local/share/swiftpm-clt-fix -name '*.private.swiftinterface' -delete
fw=$clt/Library/Developer/Frameworks
export SWIFTPM_CUSTOM_LIBS_DIR=~/.local/share/swiftpm-clt-fix
export SWIFT_TEST_FLAGS="-Xswiftc -F -Xswiftc $fw -Xswiftc -Xfrontend -Xswiftc -disable-cross-import-overlays -Xlinker -F -Xlinker $fw -Xlinker -rpath -Xlinker $fw"
swift test $SWIFT_TEST_FLAGS     # sdk/live-test.sh swift reads SWIFT_TEST_FLAGS too
``` They run against a mocked transport;
pass your own `HTTPTransport` to `Forkbase(url:key:transport:)` the same way.

`Tests/ForkbaseTests/LiveTests.swift` also runs against a real server when `FORKBASE_URL` and `FORKBASE_SERVICE_KEY` (the service_role key) are
set, and is skipped otherwise (`FORKBASE_E2E_REQUIRED=1` fails instead). `sdk/live-test.sh swift` starts a throwaway
Forkbase in chronos mode (`FORKBASE_BIN`, and `chronos` on `PATH`) and runs both: agents' runs (merge, held and
approved, rejected, undo, an agent's own token), jobs, vectors, evals and the gateway.
