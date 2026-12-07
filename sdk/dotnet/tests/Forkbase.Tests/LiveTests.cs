using System.Text.Json.Nodes;
using Forkbase;
using Xunit;

namespace Forkbase.Tests;

/// <summary>
/// A test against a running Forkbase: FORKBASE_URL and FORKBASE_SERVICE_KEY (the service_role key). Without them it
/// is skipped, unless FORKBASE_E2E_REQUIRED=1, which fails instead. <c>sdk/live-test.sh</c> starts a server and runs them.
/// </summary>
public sealed class LiveFactAttribute : FactAttribute
{
    public LiveFactAttribute()
    {
        if (Live.Configured || Live.Required) return;
        Skip = "set FORKBASE_URL and FORKBASE_SERVICE_KEY";
    }
}

static class Live
{
    public static string Url => Environment.GetEnvironmentVariable("FORKBASE_URL") ?? "";
    public static string Key => Environment.GetEnvironmentVariable("FORKBASE_SERVICE_KEY") ?? "";
    public static bool Configured => Url.Length > 0 && Key.Length > 0;
    public static bool Required => Environment.GetEnvironmentVariable("FORKBASE_E2E_REQUIRED") == "1";

    public static ForkbaseClient Client()
    {
        Assert.True(Configured, "FORKBASE_E2E_REQUIRED=1 needs FORKBASE_URL and FORKBASE_SERVICE_KEY");
        return new ForkbaseClient(Url, Key);
    }

    public static string Suffix() => Guid.NewGuid().ToString("N")[..10];

    public static Task<JsonNode?> Sql(ForkbaseClient fb, string query) =>
        fb.RequestAsync(HttpMethod.Post, "/platform/v1/sql", new JsonObject { ["query"] = query });
}

public class LiveTests
{
    [LiveFact]
    public async Task AgentsCreateRunProposeReviewUndo()
    {
        using var fb = Live.Client();
        var sfx = Live.Suffix();
        var table = $"sdk_dotnet_{sfx}";
        var agent = $"sdk_dotnet_{sfx}";
        await Live.Sql(fb, $"create table public.{table} (id int primary key, n text); insert into public.{table} values (1, 'a'), (2, 'b')");
        try
        {
            var made = await fb.Agents.CreateAsync(agent);
            Assert.StartsWith("fba_", made.Token);
            Assert.Contains(await fb.Agents.ListAsync(), a => a.Name == agent);

            // a run that merges
            var run = await fb.Agents.RunAsync("add c", new RunOptions { Agent = agent, TtlSeconds = 600 });
            Assert.StartsWith("fbr_", run.Token);
            await run.SqlAsync($"insert into public.{table} values (3, $1)", new object?[] { "c" });
            var rows = await run.SqlAsync($"select id, n from public.{table} order by id");
            Assert.Equal(new[] { "id", "n" }, rows.Columns);
            Assert.Equal(new[] { "a", "b", "c" }, rows.Records.Select(r => r["n"]!.GetValue<string>()));
            Assert.Equal(3, rows.Records[2]["id"]!.GetValue<int>());
            var outcome = await run.ProposeAsync();
            Assert.True(outcome.IsMerged, outcome.Raw.ToJsonString());
            var ledger = await run.LedgerAsync();
            Assert.Equal(run.Id, ledger.Run);
            Assert.NotEmpty(ledger.Entries);
            Assert.IsType<JsonObject>(await run.SnapshotAsync());
            Assert.Equal("merged", (await run.RefreshAsync()).Status);
            Assert.Equal("merged", (await fb.Agents.GetAsync(run.Id)).Status);
            Assert.Contains(await fb.Agents.ListRunsAsync(limit: 20), r => r.Id == run.Id);
            Assert.Contains(await fb.Agents.EventsAsync(run: run.Id), e => e.Type == "run.merged");

            // WithRunAsync proposes what its body did
            var (count, withOutcome) = await fb.Agents.WithRunAsync("count",
                async r => (await r.SqlAsync($"select count(*) as n from public.{table}")).Records[0]["n"]!.GetValue<long>(),
                new RunOptions { Agent = agent });
            Assert.Equal(3, count);
            Assert.True(withOutcome.IsMerged, withOutcome.Raw.ToJsonString());

            // a delete is held by the default policy; a person approves it
            var held = await fb.Agents.RunAsync("drop a", new RunOptions { Agent = agent });
            await held.SqlAsync($"delete from public.{table} where id = 1");
            Assert.IsType<JsonObject>(await held.ChangesAsync());
            Assert.False((await fb.Agents.CheckPolicyAsync(held.Id, "forkbase_default"))!["merges"]!.GetValue<bool>());
            var heldOutcome = await held.ProposeAsync();
            Assert.True(heldOutcome.IsHeld, heldOutcome.Raw.ToJsonString());
            Assert.NotNull(heldOutcome.Reasons);
            await fb.Agents.ApproveAsync(held.Id);
            Assert.Equal("merged", (await fb.Agents.GetAsync(held.Id)).Status);

            // another held run, rejected
            var rejected = await fb.Agents.RunAsync("drop b", new RunOptions { Agent = agent });
            await rejected.SqlAsync($"delete from public.{table} where id = 2");
            Assert.True((await rejected.ProposeAsync()).IsHeld);
            await fb.Agents.RejectAsync(rejected.Id, "not today");
            Assert.Equal("rejected", (await fb.Agents.GetAsync(rejected.Id)).Status);

            // the first run is put back
            await fb.Agents.UndoAsync(run.Id);
            var left = await Live.Sql(fb, $"select id from public.{table} order by id");
            Assert.Equal("""[["2"]]""", left!["results"]!.AsArray()[^1]!["rows"]!.ToJsonString());

            // the agent's own token: no apikey header, its own runs
            using (var asAgent = new ForkbaseClient(Live.Url, made.Token))
            {
                var own = await asAgent.Agents.RunAsync("look around");
                Assert.Equal(1, (await own.SqlAsync($"select count(*) as n from public.{table}")).Records[0]["n"]!.GetValue<long>());
                await own.DiscardAsync();
                Assert.Equal("discarded", (await fb.Agents.GetAsync(own.Id)).Status);
            }

            // a failure is the server's code and status
            var e = await Assert.ThrowsAsync<ForkbaseException>(() => fb.Agents.GetAsync("run_nope"));
            Assert.Equal((404, "not_found"), (e.Status, e.Code));

            var hook = await fb.Agents.CreateWebhookAsync("http://127.0.0.1:9/hook", new[] { "run.*" });
            Assert.NotNull(hook.Secret);
            Assert.Contains(await fb.Agents.WebhooksAsync(), w => w.Id == hook.Id);
            await fb.Agents.DeleteWebhookAsync(hook.Id);
            Assert.NotNull((await fb.Agents.PoliciesAsync())!["default"]);
            Assert.IsType<JsonArray>((await fb.Agents.SpendAsync(2))!["agents"]);
        }
        finally
        {
            try { await fb.Agents.DisableAsync(agent); } catch (ForkbaseException) { }
            await Live.Sql(fb, $"drop table if exists public.{table}");
        }
    }

    [LiveFact]
    public async Task JobsDeployInvokeRead()
    {
        using var fb = Live.Client();
        var name = $"sdk_dotnet_fn_{Live.Suffix()}";
        Assert.IsType<JsonObject>(await fb.Jobs.RuntimesAsync());
        await fb.Jobs.DeployAsync(new FunctionSpec { Name = name, Runtime = "node", Source = "export default async function (p) { return { double: p.n * 2 } }" });
        try
        {
            Assert.Contains(await fb.Jobs.FunctionsAsync(), f => f!["name"]!.GetValue<string>() == name);
            var job = await fb.Jobs.InvokeAsync(name, new { n = 21 }, new InvokeOptions { Wait = 60 });
            Assert.Equal("succeeded", job.Status);
            Assert.Equal("""{"double":42}""", job.Result!.ToJsonString());
            Assert.Equal(name, job.Function);
            Assert.Equal("succeeded", (await fb.Jobs.GetAsync(job.Id)).Status);
            Assert.Contains(await fb.Jobs.ListAsync(function: name), j => j.Id == job.Id);
        }
        finally
        {
            await fb.Jobs.DeleteFunctionAsync(name);
        }
    }

    [LiveFact]
    public async Task VectorsCollectionUpsertQuery()
    {
        using var fb = Live.Client();
        var name = $"sdk_dotnet_{Live.Suffix()}";
        Assert.Equal(3, (await fb.Vectors.CreateCollectionAsync(name, 3)).Dimension);
        try
        {
            Assert.Contains((await fb.Vectors.CollectionsAsync()).Collections, c => c.Name == name);
            var up = await fb.Vectors.UpsertAsync(name, new[]
            {
                new VectorItemInput { Id = "x", Content = "east", Embedding = new double[] { 1, 0, 0 }, Metadata = new { side = "e" } },
                new VectorItemInput { Id = "y", Content = "north", Embedding = new double[] { 0, 1, 0 }, Metadata = new { side = "n" } },
            });
            Assert.Equal(new[] { "x", "y" }, up.Ids);
            Assert.Equal(2, (await fb.Vectors.ItemsAsync(name)).Total);
            Assert.Equal("east", (await fb.Vectors.ItemAsync(name, "x")).Content);
            var near = await fb.Vectors.QueryAsync(name, new VectorQuery { Embedding = new[] { 0.9, 0.1, 0 }, K = 1 });
            Assert.Equal("x", Assert.Single(near).Id);
            Assert.NotNull(near[0].Distance);
            await fb.Vectors.DeleteItemAsync(name, "y");
            Assert.Equal(1, (await fb.Vectors.ItemsAsync(name)).Total);
        }
        finally
        {
            await fb.Vectors.DeleteCollectionAsync(name);
        }
    }

    [LiveFact]
    public async Task MemoryAddSearchCorrectForgetAndARunsStagedWrites()
    {
        using var fb = Live.Client();
        var sfx = Live.Suffix();
        var user = $"sdk_dotnet_{sfx}";
        var agent = $"sdk_dotnet_mem_{sfx}";
        var table = $"sdk_dotnet_mem_{sfx}";
        await Live.Sql(fb, $"create table public.{table} (id int primary key, n text)");
        try
        {
            var mine = new MemoryScope { UserId = user };
            var added = await fb.Memory.AddAsync(new MemoryInput
            {
                Content = $"{user} is vegetarian", Scope = mine with { Thread = "t1" }, Kind = "preference", Tags = ["food"], Importance = 0.8,
            });
            Assert.True(added.Written);
            var id = added.Memory!.Id;
            var hits = await fb.Memory.SearchAsync("vegetarian", mine);
            Assert.Equal(id, hits[0].Id);
            Assert.NotNull(hits[0].Score);
            Assert.Contains(await fb.Memory.ProfileAsync(mine), m => m.Id == id);
            Assert.Equal($"{user} is vegan", (await fb.Memory.UpdateAsync(id, new MemoryPatch { Content = $"{user} is vegan" }))!.Content);
            await fb.Memory.ForgetAsync(id, "test");
            Assert.Equal("forgotten", (await fb.Memory.GetAsync(id)).Status);
            await fb.Memory.RestoreAsync(id, 1);
            Assert.Equal($"{user} is vegetarian", (await fb.Memory.GetAsync(id)).Content);
            var ops = (await fb.Memory.HistoryAsync(id)).Select(v => v.Op).ToHashSet();
            Assert.Superset(new HashSet<string> { "added", "updated", "forgotten", "restored" }, ops);
            Assert.NotEmpty((await fb.Memory.ListAsync(mine)).Memories);

            // a run's add is staged: it sees it, main doesn't, until it merges
            await fb.Agents.CreateAsync(agent);
            var run = await fb.Agents.RunAsync("remember", new RunOptions { Agent = agent, TtlSeconds = 600 });
            Assert.True((await run.Memory.AddAsync($"{user} likes tea", mine)).Staged);
            Assert.Contains(await run.Memory.SearchAsync("tea", mine), m => m.Content == $"{user} likes tea");
            Assert.Empty(await fb.Memory.SearchAsync("tea", mine));
            Assert.True((await run.ProposeAsync()).IsMerged);
            Assert.Contains(await fb.Memory.SearchAsync("tea", mine), m => m.Content == $"{user} likes tea");
        }
        finally
        {
            try { await fb.Memory.EraseUserAsync(user); } catch (ForkbaseException) { }
            try { await fb.Agents.DisableAsync(agent); } catch (ForkbaseException) { }
            await Live.Sql(fb, $"drop table if exists public.{table}");
        }
    }

    [LiveFact]
    public async Task EvalsAndGatewayList()
    {
        using var fb = Live.Client();
        Assert.NotNull(await fb.Evals.SuitesAsync());
        Assert.NotNull(await fb.Evals.RunsAsync(limit: 5));
        Assert.NotNull(await fb.Gateway.ConnectionsAsync());
        Assert.NotNull(await fb.Gateway.ActionsAsync(limit: 5));
    }
}
