# Forkbase for Dart and Flutter

Forkbase's own APIs from Dart 3 and Flutter: agents' runs (a world per run, propose, review), jobs, chat with
declared agents (streamed), evals, vectors, memory and the gateway. Its one dependency is `package:http`.

Tables, auth, storage and realtime speak Supabase's APIs: use [supabase_flutter](https://pub.dev/packages/supabase_flutter)
(or `supabase` in plain Dart) for them, pointed at your Forkbase URL. This package doesn't repeat them.

## Install

```bash
dart pub add forkbase      # or: flutter pub add forkbase
```

Or in `pubspec.yaml`: `forkbase: ^0.10.0`. Dart 3, every platform `package:http` runs on.

## With supabase_flutter: chat as the signed-in person

```dart
import 'package:forkbase/forkbase.dart';
import 'package:supabase_flutter/supabase_flutter.dart';

await Supabase.initialize(url: forkbaseUrl, anonKey: anonKey);
final supabase = Supabase.instance.client;
final fb = Forkbase(forkbaseUrl, anonKey, accessToken: () => supabase.auth.currentSession?.accessToken);

final thread = await fb.chat.createThread('notes_helper');
await for (final e in fb.chat.stream(thread.id, 'Archive my notes from last year')) {
  switch (e) {
    case ChatTextEvent(:final text):
      print(text);
    case ChatDoneEvent(:final reply):
      print('reply: ${reply.status}'); // done, held, failed, ...
    default:
      break;
  }
}
```

Each chat call asks `accessToken` for the person's current token, so a refreshed session is picked up. A call can
also name the caller: `caller: ChatCaller.token(jwt)`, or `caller: ChatCaller.userId(id)` on your server with the
service key. Watch a reply change without a stream on realtime, with supabase_flutter:
`supabase.channel('thread:${thread.id}').onBroadcast(event: 'message', callback: (_) => reload()).subscribe()`.

## Agents' runs (server side)

```dart
final fb = Forkbase('https://api.myapp.com', agentToken); // an agent's fba_ token, or the service key

final (:result, :outcome, :run) = await fb.agents.withRun('close stale carts', (run) async {
  final r = await run.sql("update carts set closed = true where updated_at < now() - interval '30 days' returning id");
  return r.rows.length;
});
if (outcome.isHeld) print('a person reviews it: ${outcome.reasons}');
```

`withRun` proposes when the block returns and discards the run when it throws. `propose()` never throws for
`merged`, `held` or `conflict`; read `outcome.status`.

| | |
|---|---|
| `fb.agents` | `run(intent, RunOptions(...))`, `withRun`, `get`, `listRuns`, `create`, `list`, `disable`, `approve`, `reject`, `undo`, `compare`, `events`, `createWebhook`, `webhooks`, `deleteWebhook`, `policies`, `savePolicy`, `deletePolicy`, `checkPolicy`, `spend` |
| `Run` | `id`, `status`, `token`, `databaseUrl`, `info`, `sql(query, params)`, `changes`, `ledger`, `snapshot`, `reportUsage`, `propose`, `discard`, `refresh` |
| `fb.jobs` | `deploy(FunctionSpec(...))`, `functions`, `function`, `updateFunction`, `deleteFunction`, `invoke(name, payload:, wait:, ...)`, `get`, `list`, `cancel`, `retry`, `replay`, `schedule`, `schedules`, `deleteSchedule`, `runSchedule`, `createTrigger`, `triggers`, `deleteTrigger`, `runtimes` |
| `fb.chat` | `createThread`, `threads`, `thread`, `deleteThread`, `send` (at once), `stream` (a `Stream<ChatEvent>`), `resume`, `sendStreaming` |
| `fb.evals` | `suites`, `suite`, `save`, `delete`, `start`, `runs`, `run`, `stop`, `compare`, `waitFor` |
| `fb.vectors` | `createCollection`, `collections`, `collection`, `deleteCollection`, `upsert`, `items`, `item`, `deleteItem`, `query(name, text: or embedding:, k:, filter:)` |
| `fb.memory`, `run.memory` | `add(content, scope, ...)`, `search(scope, query:)`, `profile`, `list`, `get`, `update`, `forget`, `restore`, `history`, `extract`, `eraseUser`, `settings`, `setSettings`; a run's writes are staged until it merges |
| `fb.gateway` | `connections`, `connection`, `createConnection`, `updateConnection`, `deleteConnection`, `testConnection`, `actions`, `retryAction`, `dismissAction` |
| `fb.request` | any route: `await fb.request('GET', '/platform/v1/project')` |

Open shapes (a run's `meta`, a job's `result`, metadata) are plain decoded JSON (`Map`, `List`, ...).

## Errors

A failed call throws `ForkbaseException` with the HTTP `status`, the server's `code` (`forbidden`, `not_found`,
`busy`, ...) and `message`, and the whole `body`. An answer this package can't read is `code == 'bad_response'`.

## Tests

`dart test`. They run against `package:http`'s `MockClient`; pass your own `http.Client` to
`Forkbase(url, key, httpClient: ...)` the same way.

`test/live_test.dart` also runs against a real server when `FORKBASE_URL` and `FORKBASE_SERVICE_KEY` (the service_role key) are
set, and is skipped otherwise (`FORKBASE_E2E_REQUIRED=1` fails instead). `sdk/live-test.sh dart` starts a throwaway
Forkbase in chronos mode (`FORKBASE_BIN`, and `chronos` on `PATH`) and runs both: agents' runs (merge, held and
approved, rejected, undo, an agent's own token), jobs, vectors, evals and the gateway.
