# Forkbase for .NET

Forkbase's own APIs from .NET 8: agents' runs (a world per run, propose, review), jobs, chat with declared agents
(streamed as `IAsyncEnumerable`), evals, vectors, memory and the gateway. No dependencies beyond the framework.

Tables, auth, storage and realtime speak Supabase's APIs: use [supabase-csharp](https://github.com/supabase-community/supabase-csharp)
for them, pointed at your Forkbase URL. This library doesn't repeat them.

## Install

```bash
dotnet add package Forkbase
```

Or `<PackageReference Include="Forkbase" Version="0.10.0" />`. Targets net8.0 (later runtimes roll forward).

## With supabase-csharp: chat as the signed-in person

```csharp
using Forkbase;

var supabase = new Supabase.Client(url, anonKey);
await supabase.InitializeAsync();
var fb = new ForkbaseClient(url, anonKey, new ForkbaseClientOptions
{
    AccessToken = _ => ValueTask.FromResult(supabase.Auth.CurrentSession?.AccessToken),
});

var thread = await fb.Chat.CreateThreadAsync("notes_helper");
await foreach (var e in fb.Chat.StreamAsync(thread.Id, "Archive my notes from last year"))
{
    switch (e)
    {
        case ChatTextEvent t: Console.WriteLine(t.Text); break;
        case ChatDoneEvent d: Console.WriteLine($"reply: {d.Reply.Status}"); break; // done, held, failed, ...
    }
}
```

Each chat call asks `AccessToken` for the person's current token, so a refreshed session is picked up. A call can
also name the caller: `ChatCaller.Token(jwt)`, or `ChatCaller.User(id)` on your server with the service key.

## Agents' runs (server side)

```csharp
using var fb = new ForkbaseClient("https://api.myapp.com", agentToken); // an agent's fba_ token, or the service key

var (count, outcome) = await fb.Agents.WithRunAsync("close stale carts", async run =>
    (await run.SqlAsync("update carts set closed = true where updated_at < now() - interval '30 days' returning id")).Rows.Count);
if (outcome.IsHeld) Console.WriteLine($"a person reviews it: {outcome.Reasons}");
```

`WithRunAsync` proposes when the block returns and discards the run when it throws. `ProposeAsync()` never throws
for `merged`, `held` or `conflict`; read `outcome.Status`. `run.DatabaseUrl` is a Postgres URL to the run's world:
Npgsql, Dapper and EF Core work there.

| | |
|---|---|
| `fb.Agents` | `RunAsync(intent, new RunOptions {...})`, `WithRunAsync`, `GetAsync`, `ListRunsAsync`, `CreateAsync`, `ListAsync`, `DisableAsync`, `ApproveAsync`, `RejectAsync`, `UndoAsync`, `CompareAsync`, `EventsAsync`, `CreateWebhookAsync`, `WebhooksAsync`, `DeleteWebhookAsync`, `PoliciesAsync`, `SavePolicyAsync`, `DeletePolicyAsync`, `CheckPolicyAsync`, `SpendAsync` |
| `Run` | `Id`, `Status`, `Token`, `DatabaseUrl`, `Info`, `SqlAsync`, `ChangesAsync`, `LedgerAsync`, `SnapshotAsync`, `ReportUsageAsync`, `ProposeAsync`, `DiscardAsync`, `RefreshAsync` |
| `fb.Jobs` | `DeployAsync(new FunctionSpec {...})`, `FunctionsAsync`, `FunctionAsync`, `UpdateFunctionAsync`, `DeleteFunctionAsync`, `InvokeAsync(name, payload, new InvokeOptions { Wait = 30 })`, `GetAsync`, `RawAsync`, `ListAsync`, `CancelAsync`, `RetryAsync`, `ReplayAsync`, `ScheduleAsync`, `SchedulesAsync`, `DeleteScheduleAsync`, `RunScheduleAsync`, `CreateTriggerAsync`, `TriggersAsync`, `DeleteTriggerAsync`, `RuntimesAsync` |
| `fb.Chat` | `CreateThreadAsync`, `ThreadsAsync`, `ThreadAsync`, `DeleteThreadAsync`, `SendAsync` (at once), `StreamAsync`, `ResumeAsync` |
| `fb.Evals` | `SuitesAsync`, `SuiteAsync`, `SaveAsync`, `DeleteAsync`, `StartAsync`, `RunsAsync`, `RunAsync`, `StopAsync`, `CompareAsync`, `WaitForAsync` |
| `fb.Vectors` | `CreateCollectionAsync`, `CollectionsAsync`, `CollectionAsync`, `DeleteCollectionAsync`, `UpsertAsync`, `ItemsAsync`, `ItemAsync`, `DeleteItemAsync`, `QueryAsync(name, text, k, filter)` or `QueryAsync(name, new VectorQuery {...})` |
| `fb.Memory`, `run.Memory` | `AddAsync`, `SearchAsync`, `ProfileAsync`, `ListAsync`, `GetAsync`, `UpdateAsync`, `ForgetAsync`, `RestoreAsync`, `HistoryAsync`, `ExtractAsync`, `EraseUserAsync`, `SettingsAsync`, `SetSettingsAsync`; a run's writes are staged until it merges |
| `fb.Gateway` | `ConnectionsAsync`, `ConnectionAsync`, `CreateConnectionAsync`, `UpdateConnectionAsync`, `DeleteConnectionAsync`, `TestConnectionAsync`, `ActionsAsync`, `RetryActionAsync`, `DismissActionAsync` |
| `fb.RequestAsync` | any route: `await fb.RequestAsync(HttpMethod.Get, "/platform/v1/project")` |

Every method takes a `CancellationToken`. Open shapes (a run's `Meta`, a job's `Result`, metadata) are
`System.Text.Json.Nodes.JsonNode`.

Pass your own `HttpClient` in `ForkbaseClientOptions.HttpClient` (from `IHttpClientFactory`, say); give it a long
`Timeout` (or `Timeout.InfiniteTimeSpan`), since chat turns stream for up to 10 minutes. Each call has its own
timeout (120 s; longer for `Wait`).

## Errors

A failed call throws `ForkbaseException` with the HTTP `Status`, the server's `Code` (`forbidden`, `not_found`,
`busy`, ...) and `Message`, and the whole `Body`. An answer this library can't read is `Code == "bad_response"`.

## Tests

`dotnet test sdk/dotnet/tests/Forkbase.Tests`. They run against a fake `HttpMessageHandler`.

`tests/Forkbase.Tests/LiveTests.cs` also runs against a real server when `FORKBASE_URL` and `FORKBASE_SERVICE_KEY` (the service_role key) are
set, and is skipped otherwise (`FORKBASE_E2E_REQUIRED=1` fails instead). `sdk/live-test.sh dotnet` starts a throwaway
Forkbase in chronos mode (`FORKBASE_BIN`, and `chronos` on `PATH`) and runs both: agents' runs (merge, held and
approved, rejected, undo, an agent's own token), jobs, vectors, evals and the gateway.
