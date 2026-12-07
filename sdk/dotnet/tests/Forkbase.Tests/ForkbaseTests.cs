using System.Net;
using System.Text;
using System.Text.Json.Nodes;
using Forkbase;
using Xunit;

namespace Forkbase.Tests;

/// <summary>A server in a closure: records every request (with its body) and answers what the handler says.</summary>
sealed class FakeServer : HttpMessageHandler
{
    public readonly List<(HttpRequestMessage Request, JsonNode? Body)> Requests = new();
    readonly Func<HttpRequestMessage, (int Status, string Body)> _handler;

    public FakeServer(Func<HttpRequestMessage, (int, string)> handler) => _handler = handler;

    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
    {
        var text = request.Content is null ? null : await request.Content.ReadAsStringAsync(ct);
        Requests.Add((request, text is null ? null : JsonNode.Parse(text)));
        var (status, body) = _handler(request);
        return new HttpResponseMessage((HttpStatusCode)status) { Content = new StringContent(body, Encoding.UTF8, "application/json") };
    }

    public ForkbaseClient Client(string key = "service-key", Func<CancellationToken, ValueTask<string?>>? accessToken = null) =>
        new("https://fb.test/", key, new ForkbaseClientOptions { HttpClient = new HttpClient(this), AccessToken = accessToken });

    public static string Header(HttpRequestMessage r, string name) => r.Headers.TryGetValues(name, out var v) ? string.Join(",", v) : "";
}

public class AgentsTests
{
    const string RunJson = """{"id":"run_1","status":"open","agent_id":"ag_1","intent":"tidy","token":"fbr_abc","database_url":"postgres://w","created_at":1,"updated_at":1,"expires_at":2}""";

    [Fact]
    public async Task StartsARunAndUsesItsToken()
    {
        var f = new FakeServer(r => r.RequestUri!.AbsolutePath switch
        {
            "/agents/v1/runs" => (201, RunJson),
            "/agents/v1/runs/run_1/sql" => (200, """{"results":[{"columns":["id","n"],"rows":[[1,"a"],[2,"b"]]}]}"""),
            "/agents/v1/runs/run_1/propose" => (202, """{"status":"held","reasons":"deletes 3 rows","version":7}"""),
            _ => (404, "{}"),
        });
        var fb = f.Client();
        var run = await fb.Agents.RunAsync("tidy", new RunOptions { Agent = "bot", TtlSeconds = 60, ActAs = "user-jwt", Tenant = ("user_id", "u1") });
        Assert.Equal("run_1", run.Id);
        Assert.Equal("fbr_abc", run.Token);
        Assert.Equal("postgres://w", run.DatabaseUrl);
        var (start, body) = f.Requests[0];
        Assert.Equal("Bearer service-key", start.Headers.Authorization!.ToString());
        Assert.Equal("service-key", FakeServer.Header(start, "apikey"));
        Assert.Equal("tidy", (string?)body!["intent"]);
        Assert.Equal(60, (int?)body["ttl_seconds"]);
        Assert.Equal("user-jwt", (string?)body["act_as"]!["user_token"]);
        Assert.Equal("u1", (string?)body["tenant"]!["value"]);
        Assert.Null(body["policy"]);

        var res = await run.SqlAsync("select id, n from t where id > $1", new object?[] { 0 });
        Assert.Equal(new[] { "id", "n" }, res.Columns);
        Assert.Equal("b", (string?)res.Records[1]["n"]);
        var (sql, sqlBody) = f.Requests[1];
        Assert.Equal("Bearer fbr_abc", sql.Headers.Authorization!.ToString());
        Assert.Equal("", FakeServer.Header(sql, "apikey"));
        Assert.Equal(0, (int?)sqlBody!["params"]![0]);

        var o = await run.ProposeAsync();
        Assert.True(o.IsHeld);
        Assert.Equal("deletes 3 rows", o.Reasons);
        Assert.Equal("held", run.Status);
    }

    [Fact]
    public async Task AConflictIsAnOutcomeNotAnError()
    {
        var f = new FakeServer(r => r.RequestUri!.AbsolutePath.EndsWith("/propose")
            ? (409, """{"code":"stale_reads","message":"rows changed","conflicts":[{"key":"t/1"}]}""")
            : (200, RunJson));
        var run = await f.Client().Agents.GetAsync("run_1");
        var o = await run.ProposeAsync();
        Assert.True(o.IsConflict);
        Assert.Equal("stale_reads", o.ConflictCode);
        Assert.Equal("t/1", (string?)o.Raw["conflicts"]![0]!["key"]);
    }

    [Fact]
    public async Task OtherFailuresThrowTheServersCodeAndMessage()
    {
        var fb = new FakeServer(_ => (403, """{"code":"forbidden","message":"this needs the service key"}""")).Client();
        var e = await Assert.ThrowsAsync<ForkbaseException>(() => fb.Agents.ApproveAsync("run_1"));
        Assert.Equal(403, e.Status);
        Assert.Equal("forbidden", e.Code);
        Assert.Contains("this needs the service key", e.Message);
    }

    [Fact]
    public async Task WithRunDiscardsOnAThrowAndProposesOtherwise()
    {
        var f = new FakeServer(r => r.RequestUri!.AbsolutePath == "/agents/v1/runs" ? (201, RunJson) : (200, """{"status":"merged","merged":1}"""));
        var fb = f.Client();
        await Assert.ThrowsAsync<InvalidOperationException>(() => fb.Agents.WithRunAsync<int>("x", _ => throw new InvalidOperationException("boom")));
        Assert.Equal("/agents/v1/runs/run_1/discard", f.Requests[^1].Request.RequestUri!.AbsolutePath);
        var (result, outcome) = await fb.Agents.WithRunAsync("y", _ => Task.FromResult(42));
        Assert.Equal(42, result);
        Assert.True(outcome.IsMerged);
        Assert.Equal("/agents/v1/runs/run_1/propose", f.Requests[^1].Request.RequestUri!.AbsolutePath);
    }

    [Fact]
    public async Task ListsAndCompares()
    {
        var f = new FakeServer(r => r.RequestUri!.AbsolutePath switch
        {
            "/agents/v1/runs" => (200, $$"""{"runs":[{{RunJson}}]}"""),
            "/agents/v1/compare" => (200, """{"same":true}"""),
            _ => (404, "{}"),
        });
        var fb = f.Client();
        var runs = await fb.Agents.ListRunsAsync(status: "held", limit: 5);
        Assert.Equal("tidy", runs.Single().Intent);
        Assert.Equal("?status=held&limit=5", f.Requests[0].Request.RequestUri!.Query);
        await fb.Agents.CompareAsync("r 1", "r2", new[] { "updated_at", "t.c" });
        Assert.Equal("https://fb.test/agents/v1/compare?a=r%201&b=r2&ignore=updated_at%2Ct.c", f.Requests[1].Request.RequestUri!.AbsoluteUri);
    }
}

public class JobsTests
{
    [Fact]
    public async Task InvokesAndWaits()
    {
        var f = new FakeServer(_ => (200, """{"id":"job_1","function":"welcome","version":2,"status":"succeeded","payload":{"to":"a@b.c"},"result":{"sent":true},"error":null,"attempts":1,"max_attempts":3,"run_at":10,"source":"api","run":null,"created_at":1,"updated_at":2,"finished_at":3}"""));
        var job = await f.Client().Jobs.InvokeAsync("welcome", new { to = "a@b.c" }, new InvokeOptions { IdempotencyKey = "k1", Wait = 30 });
        Assert.Equal("succeeded", job.Status);
        Assert.Equal(3, job.MaxAttempts);
        Assert.True((bool)job.Result!["sent"]!);
        var (r, body) = f.Requests.Single();
        Assert.Equal("/jobs/v1/functions/welcome/invoke", r.RequestUri!.AbsolutePath);
        Assert.Equal("?wait=30", r.RequestUri.Query);
        Assert.Equal("k1", (string?)body!["idempotency_key"]);
        Assert.Equal("a@b.c", (string?)body["payload"]!["to"]);
    }

    [Fact]
    public async Task DeploysWithItsSettings()
    {
        var f = new FakeServer(_ => (201, """{"name":"nightly","version":1}"""));
        await f.Client().Jobs.DeployAsync(new FunctionSpec
        {
            Name = "nightly",
            Files = new Dictionary<string, string> { ["index.ts"] = "export default () => 1" },
            TimeoutSeconds = 30,
            Agent = "bot",
            Extra = new Dictionary<string, object?> { ["http"] = "public" },
        });
        var body = f.Requests.Single().Body!;
        Assert.Equal("export default () => 1", (string?)body["files"]!["index.ts"]);
        Assert.Equal(30, (int?)body["timeout_s"]);
        Assert.Equal("public", (string?)body["http"]);
        Assert.False(body.AsObject().ContainsKey("source"));
    }
}

public class ChatTests
{
    const string Message = """{"id":"m1","thread_id":"t1","seq":1,"role":"user","content":"hi","status":"done","job_id":null,"run_id":null,"error":null,"created_at":1,"updated_at":1}""";
    const string Reply = """{"id":"m2","thread_id":"t1","seq":2,"role":"assistant","content":"","status":"working","job_id":"j","run_id":null,"error":null,"created_at":1,"updated_at":1}""";

    [Fact]
    public async Task UsesTheSessionsAccessToken()
    {
        var f = new FakeServer(_ => (201, """{"id":"t1","agent":"notes_helper","user_id":"u1","title":null,"created_at":1,"updated_at":1}"""));
        var t = await f.Client("anon-key", _ => ValueTask.FromResult<string?>("user-jwt")).Chat.CreateThreadAsync("notes_helper");
        Assert.Equal("u1", t.UserId);
        var (r, body) = f.Requests.Single();
        Assert.Equal("Bearer user-jwt", r.Headers.Authorization!.ToString());
        Assert.Equal("anon-key", FakeServer.Header(r, "apikey"));
        Assert.False(body!.AsObject().ContainsKey("user_id"));
    }

    [Fact]
    public async Task SpeaksForAUserWithTheServiceKey()
    {
        var f = new FakeServer(r => r.Method == HttpMethod.Get ? (200, """{"threads":[]}""") : (202, $$"""{"message":{{Message}},"reply":{{Reply}}}"""));
        var fb = f.Client();
        await fb.Chat.ThreadsAsync("notes_helper", ChatCaller.User("u 1"));
        Assert.Equal("?agent=notes_helper&user_id=u%201", f.Requests[0].Request.RequestUri!.Query);
        var sent = await fb.Chat.SendAsync("t1", "hi", ChatCaller.User("u1"));
        Assert.Equal("working", sent.Reply.Status);
        Assert.Equal("u1", (string?)f.Requests[1].Body!["user_id"]);
        Assert.Equal("Bearer service-key", f.Requests[1].Request.Headers.Authorization!.ToString());
    }

    [Fact]
    public async Task StreamsATurn()
    {
        var done = Reply.Replace("\"working\"", "\"done\"");
        var sse = $"event: message\ndata: {{\"message\":{Message},\"reply\":{Reply}}}\n\n: keep-alive\n\n"
            + "event: text\ndata: {\"step\":1,\"text\":\"Archiving 3 notes.\"}\n\n"
            + "event: tool\ndata: {\"step\":1,\"name\":\"sql\",\"is_error\":false}\n\n"
            + $"event: done\ndata: {done}\n\n";
        var f = new FakeServer(_ => (200, sse));
        var events = new List<ChatEvent>();
        await foreach (var e in f.Client("anon", _ => ValueTask.FromResult<string?>("jwt")).Chat.StreamAsync("t1", "archive")) events.Add(e);
        Assert.Equal(4, events.Count);
        Assert.IsType<ChatMessageEvent>(events[0]);
        Assert.Equal(new ChatTextEvent(1, "Archiving 3 notes."), events[1]);
        Assert.Equal(new ChatToolEvent(1, "sql", false), events[2]);
        Assert.Equal("done", Assert.IsType<ChatDoneEvent>(events[3]).Reply.Status);
        Assert.Contains("text/event-stream", f.Requests.Single().Request.Headers.Accept.ToString());
    }

    [Fact]
    public async Task AStreamErrorThrows()
    {
        var f = new FakeServer(_ => (200, "event: error\ndata: {\"message\":\"turn lost\"}\n\n"));
        var e = await Assert.ThrowsAsync<ForkbaseException>(async () =>
        {
            await foreach (var _ in f.Client().Chat.StreamAsync("t1", "x", ChatCaller.User("u"))) { }
        });
        Assert.Equal("stream", e.Code);
        Assert.Equal("turn lost", e.Message);
    }

    [Fact]
    public async Task ARefusedStreamThrowsTheServersError()
    {
        var f = new FakeServer(_ => (409, """{"code":"busy","message":"the last reply is still working"}"""));
        var e = await Assert.ThrowsAsync<ForkbaseException>(async () =>
        {
            await foreach (var _ in f.Client().Chat.StreamAsync("t1", "x", ChatCaller.Token("jwt"))) { }
        });
        Assert.Equal(409, e.Status);
        Assert.Equal("busy", e.Code);
    }
}

public class VectorsAndEvalsTests
{
    [Fact]
    public async Task QueriesByText()
    {
        var f = new FakeServer(_ => (200, """{"items":[{"id":"refunds","content":"Refunds take 14 days.","metadata":{"team":"billing"},"created_at":1,"distance":0.12,"similarity":0.88}],"metric":"cosine"}"""));
        var items = await f.Client().Vectors.QueryAsync("docs", "how long?", k: 5, filter: new { team = "billing" });
        Assert.Equal(0.88, items.Single().Similarity);
        Assert.Equal("billing", (string?)items.Single().Metadata!["team"]);
        var body = f.Requests.Single().Body!;
        Assert.Equal("how long?", (string?)body["text"]);
        Assert.Equal(5, (int?)body["k"]);
        Assert.Equal("billing", (string?)body["filter"]!["team"]);
        Assert.False(body.AsObject().ContainsKey("embedding"));
    }

    [Fact]
    public async Task UpsertsAndDeletes()
    {
        var f = new FakeServer(r => r.Method == HttpMethod.Delete ? (204, "") : (200, """{"ids":["a","v_1"],"embedded":1}"""));
        var fb = f.Client();
        var up = await fb.Vectors.UpsertAsync("docs", new[] { new VectorItemInput { Id = "a", Embedding = new[] { 0.1, 0.2 } }, new VectorItemInput { Content = "hello" } });
        Assert.Equal(new[] { "a", "v_1" }, up.Ids);
        Assert.Equal(0.2, (double?)f.Requests[0].Body!["items"]![0]!["embedding"]![1]);
        await fb.Vectors.DeleteCollectionAsync("docs");
        Assert.Equal("/vectors/v1/collections/docs", f.Requests[1].Request.RequestUri!.AbsolutePath);
    }

    [Fact]
    public async Task EvalRunsDecode()
    {
        var f = new FakeServer(_ => (200, """{"id":"er_1","suite":"triage","function":"triage","version":null,"status":"failed","total":2,"passed":1,"failed":1,"skipped":0,"cost_usd":0.03,"error":null,"started_by":"svc","started_at":1,"ended_at":2,"results":[{"idx":0,"name":"small","status":"passed","passed":3,"repeats":3,"failures":[],"jobs":["j"],"runs":["r"],"cost_usd":0.01,"seconds":4.1}]}"""));
        var run = await f.Client().Evals.RunAsync("er_1");
        Assert.Equal(1, run.Failed);
        Assert.Equal(4.1, run.Results!.Single().Seconds);
    }

    [Fact]
    public async Task ABadShapeIsABadResponse()
    {
        var fb = new FakeServer(_ => (200, """{"nope":1}""")).Client();
        var e = await Assert.ThrowsAsync<ForkbaseException>(() => fb.Vectors.CollectionAsync("docs"));
        Assert.Equal("bad_response", e.Code);
    }
}

public class MemoryTests
{
    const string RunJson = """{"id":"run_1","status":"open","agent_id":"ag_1","intent":"tidy","token":"fbr_abc","database_url":"postgres://w","created_at":1,"updated_at":1,"expires_at":2}""";

    [Fact]
    public async Task AddsAndSearchesWithTheClientKeyARunWithItsToken()
    {
        var f = new FakeServer(r => r.RequestUri!.AbsolutePath switch
        {
            "/agents/v1/runs" => (201, RunJson),
            "/memory/v1/memories" => (200, """{"written":true,"suggestion":"add","near":[],"staged":""" + (r.Headers.Authorization!.ToString() == "Bearer fbr_abc" ? "true" : "false")
                + ""","memory":{"id":"m_1","content":"x","scope":{"user_id":"a"},"tags":["t"],"entities":[],"importance":0.5,"status":"active"}}"""),
            "/memory/v1/search" => (200, """{"memories":[{"id":"m_1","content":"x","scope":{"user_id":"a"},"score":0.03,"signals":{"text_rank":1}}]}"""),
            "/memory/v1/profile" => (200, """{"memories":[]}"""),
            _ => (404, "{}"),
        });
        var fb = f.Client();
        var a = await fb.Memory.AddAsync(new MemoryInput { Content = "x", Scope = new MemoryScope { UserId = "a" }, Tags = ["t"], Importance = 0.5 });
        Assert.True(a.Written);
        Assert.False(a.Staged);
        Assert.Equal(["t"], a.Memory!.Tags);
        Assert.Equal("a", a.Memory.Scope.UserId);
        var (add, addBody) = f.Requests[0];
        Assert.Equal("service-key", FakeServer.Header(add, "apikey"));
        Assert.Equal("""{"content":"x","scope":{"user_id":"a"},"tags":["t"],"importance":0.5}""", addBody!.ToJsonString());

        var hits = await fb.Memory.SearchAsync(new MemorySearch { Query = "x", Scope = new MemoryScope { UserId = "a" }, K = 3, MinImportance = 0.2 });
        Assert.Equal(0.03, hits[0].Score);
        Assert.Equal(1, (int?)hits[0].Signals!["text_rank"]);
        Assert.Equal("""{"query":"x","scope":{"user_id":"a"},"k":3,"min_importance":0.2}""", f.Requests[1].Body!.ToJsonString());

        await fb.Memory.ProfileAsync(new MemoryScope { UserId = "a", Thread = "t 1" }, limit: 5);
        Assert.Equal("?user_id=a&thread=t%201&limit=5", f.Requests[2].Request.RequestUri!.Query);

        var run = await fb.Agents.RunAsync("remember");
        Assert.True((await run.Memory.AddAsync("x", new MemoryScope { UserId = "a" })).Staged);
        var last = f.Requests[4].Request;
        Assert.Equal("Bearer fbr_abc", last.Headers.Authorization!.ToString());
        Assert.Equal("", FakeServer.Header(last, "apikey"));
    }

    [Fact]
    public async Task ARunWithoutItsTokenCantUseMemory()
    {
        var f = new FakeServer(_ => (200, """{"id":"run_1","status":"open","created_at":1,"updated_at":1,"expires_at":2}"""));
        var run = await f.Client().Agents.GetAsync("run_1");
        await Assert.ThrowsAsync<InvalidOperationException>(() => run.Memory.SearchAsync("x", new MemoryScope { UserId = "a" }));
    }
}
