using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary>Whom or what a memory is about: at least one key. A search, list or profile sees the memories whose scope holds every key it gives.</summary>
public sealed record MemoryScope
{
    /// <summary>The person it is about.</summary>
    public string? UserId { get; init; }
    /// <summary>A conversation or session.</summary>
    public string? Thread { get; init; }
    public string? Agent { get; init; }
    public string? App { get; init; }

    internal (string, object?)[] Pairs => [("user_id", UserId), ("thread", Thread), ("agent", Agent), ("app", App)];
    internal JsonObject Body() => Obj(Pairs);
}

/// <summary>A memory: one fact.</summary>
public sealed record MemoryItem
{
    public required string Id { get; init; }
    public string Content { get; init; } = "";
    public MemoryScope Scope { get; init; } = new();
    public string? Kind { get; init; }
    public string? Source { get; init; }
    public List<string> Tags { get; init; } = [];
    public List<string> Entities { get; init; } = [];
    public double Importance { get; init; } = 0.5;
    /// <summary><c>active</c> or <c>forgotten</c>.</summary>
    public string Status { get; init; } = "active";
    /// <summary>Why it was forgotten.</summary>
    public string? Reason { get; init; }
    public long CreatedAt { get; init; }
    public long UpdatedAt { get; init; }
    /// <summary>In search results: the fused score.</summary>
    public double? Score { get; init; }
    /// <summary>In search results: <c>text_rank</c>, <c>vector_rank</c>, <c>similarity</c>, <c>recency</c>, <c>importance</c>, <c>entities_matched</c>; <c>staged</c> for a run's own memory.</summary>
    public JsonObject? Signals { get; init; }
}

/// <summary>A near memory, as <see cref="Memory.AddAsync"/> lists them.</summary>
public sealed record MemoryNear
{
    public required string Id { get; init; }
    public string? Content { get; init; }
    public double? Score { get; init; }
    public double? Similarity { get; init; }
}

/// <summary>What <see cref="Memory.AddAsync"/> did.</summary>
public sealed record MemoryAdded
{
    public bool Written { get; init; }
    public MemoryItem? Memory { get; init; }
    public int? Version { get; init; }
    /// <summary>The nearest memories of the same scope.</summary>
    public List<MemoryNear> Near { get; init; } = [];
    /// <summary><c>add</c>, <c>update:&lt;id&gt;</c> (a near memory says much the same: change that one) or <c>duplicate:&lt;id&gt;</c>.</summary>
    public string Suggestion { get; init; } = "add";
    /// <summary>In a run: the change waits for the run to merge.</summary>
    public bool Staged { get; init; }
}

/// <summary>One version in a memory's history.</summary>
public sealed record MemoryVersion
{
    public int Version { get; init; }
    /// <summary><c>added</c>, <c>updated</c>, <c>forgotten</c>, <c>restored</c> or <c>deleted</c>.</summary>
    public required string Op { get; init; }
    public MemoryItem? Memory { get; init; }
    /// <summary>The run whose merge made it, if any.</summary>
    public string? Run { get; init; }
    public string? Actor { get; init; }
    public long At { get; init; }
}

/// <summary>A page of memories, newest first; pass <see cref="Next"/> as <c>before</c> for the next page.</summary>
public sealed record MemoryPage
{
    public required List<MemoryItem> Memories { get; init; }
    public long? Next { get; init; }
}

/// <summary>What to add: one fact and its scope.</summary>
public sealed record MemoryInput
{
    public required string Content { get; init; }
    public required MemoryScope Scope { get; init; }
    /// <summary>What sort of fact: <c>preference</c>, <c>fact</c>, <c>instruction</c>, ...</summary>
    public string? Kind { get; init; }
    public string? Source { get; init; }
    public IReadOnlyList<string>? Tags { get; init; }
    public IReadOnlyList<string>? Entities { get; init; }
    /// <summary>0 to 1 (0.5).</summary>
    public double? Importance { get; init; }
    public IReadOnlyList<double>? Embedding { get; init; }
    /// <summary><c>add</c> (default), <c>skip</c> (only if no near memory says the same) or <c>check</c> (write nothing).</summary>
    public string? Dedup { get; init; }
}

/// <summary>A search: <see cref="Query"/> (words) and/or an <see cref="Embedding"/> in a <see cref="Scope"/>.</summary>
public sealed record MemorySearch
{
    public required MemoryScope Scope { get; init; }
    public string? Query { get; init; }
    public IReadOnlyList<double>? Embedding { get; init; }
    /// <summary>How many, at most 50 (10).</summary>
    public int? K { get; init; }
    public IReadOnlyList<string>? Tags { get; init; }
    public IReadOnlyList<string>? Entities { get; init; }
    public string? Kind { get; init; }
    /// <summary>Milliseconds since 1970, on when it was made.</summary>
    public long? Since { get; init; }
    public long? Until { get; init; }
    public double? MinImportance { get; init; }
    public bool IncludeForgotten { get; init; }
    /// <summary>Reads the memories as they were then (milliseconds), from their history.</summary>
    public long? AsOf { get; init; }
}

/// <summary>Fields to change; the scope stays.</summary>
public sealed record MemoryPatch
{
    public string? Content { get; init; }
    public IReadOnlyList<double>? Embedding { get; init; }
    public IReadOnlyList<string>? Tags { get; init; }
    public IReadOnlyList<string>? Entities { get; init; }
    public double? Importance { get; init; }
    public string? Kind { get; init; }
    public string? Source { get; init; }
}

/// <summary>
/// <c>/memory/v1</c>: facts an agent learns about people and work, found again later, corrected and forgotten, each change a version.
/// <c>fb.Memory</c> acts with the client's key (service key: everything; an agent's <c>fba_</c> token: reads); <c>run.Memory</c> acts as
/// the run, whose adds, changes and forgets are staged until the run merges.
/// </summary>
public sealed class Memory
{
    readonly ForkbaseClient _c;
    readonly Run? _run;
    internal Memory(ForkbaseClient c, Run? run = null)
    {
        _c = c;
        _run = run;
    }

    Auth? A()
    {
        if (_run is null) return null;
        if (_run.Token is null) throw new InvalidOperationException("run.Memory: this run has no token (a run from Agents.RunAsync has one)");
        return Auth.Token(_run.Token);
    }

    Task<JsonNode?> Call(HttpMethod method, string path, object? body, CancellationToken ct) => _c.CallAsync(method, "/memory/v1" + path, body, A(), null, ct);
    Task<T> Call<T>(HttpMethod method, string path, object? body, CancellationToken ct) => _c.CallAsync<T>(method, "/memory/v1" + path, body, A(), null, ct);

    /// <summary>Remembers one fact.</summary>
    public Task<MemoryAdded> AddAsync(MemoryInput m, CancellationToken ct = default) =>
        Call<MemoryAdded>(HttpMethod.Post, "/memories", Obj(("content", m.Content), ("scope", m.Scope.Body()), ("kind", m.Kind), ("source", m.Source), ("tags", m.Tags),
            ("entities", m.Entities), ("importance", m.Importance), ("embedding", m.Embedding), ("dedup", m.Dedup)), ct);

    /// <summary>Remembers one fact about a scope.</summary>
    public Task<MemoryAdded> AddAsync(string content, MemoryScope scope, CancellationToken ct = default) =>
        AddAsync(new MemoryInput { Content = content, Scope = scope }, ct);

    /// <summary>The best memories, best first, each with a score and signals.</summary>
    public async Task<IReadOnlyList<MemoryItem>> SearchAsync(MemorySearch s, CancellationToken ct = default)
    {
        var body = Obj(("query", s.Query), ("embedding", s.Embedding), ("scope", s.Scope.Body()), ("k", s.K), ("tags", s.Tags), ("entities", s.Entities), ("kind", s.Kind),
            ("since", s.Since), ("until", s.Until), ("min_importance", s.MinImportance), ("include_forgotten", s.IncludeForgotten ? (object?)true : null), ("as_of", s.AsOf));
        return Decode<List<MemoryItem>>((await Call(HttpMethod.Post, "/search", body, ct).ConfigureAwait(false))?["memories"]);
    }

    /// <summary>The best memories for <paramref name="query"/> in a scope.</summary>
    public Task<IReadOnlyList<MemoryItem>> SearchAsync(string query, MemoryScope scope, int? k = null, CancellationToken ct = default) =>
        SearchAsync(new MemorySearch { Query = query, Scope = scope, K = k }, ct);

    /// <summary>A scope's active memories, most important first.</summary>
    public async Task<IReadOnlyList<MemoryItem>> ProfileAsync(MemoryScope scope, string? kind = null, int? limit = null, long? asOf = null, CancellationToken ct = default)
    {
        var q = Query([.. scope.Pairs, ("kind", kind), ("limit", limit), ("as_of", asOf)]);
        return Decode<List<MemoryItem>>((await Call(HttpMethod.Get, "/profile" + q, null, ct).ConfigureAwait(false))?["memories"]);
    }

    /// <summary>A scope's memories, newest first.</summary>
    public Task<MemoryPage> ListAsync(MemoryScope? scope = null, string? kind = null, int? limit = null, long? before = null, bool includeForgotten = false, long? asOf = null,
        CancellationToken ct = default)
    {
        var q = Query([.. (scope ?? new()).Pairs, ("kind", kind), ("limit", limit), ("before", before), ("include_forgotten", includeForgotten ? "true" : null), ("as_of", asOf)]);
        return Call<MemoryPage>(HttpMethod.Get, "/memories" + q, null, ct);
    }

    /// <summary>One memory (as it was at <paramref name="asOf"/>, when given).</summary>
    public Task<MemoryItem> GetAsync(string id, long? asOf = null, CancellationToken ct = default) =>
        Call<MemoryItem>(HttpMethod.Get, $"/memories/{Enc(id)}" + Query(("as_of", asOf)), null, ct);

    /// <summary>Changes a memory's fields. Answers the memory as it is now (as the run sees it, in a run).</summary>
    public async Task<MemoryItem?> UpdateAsync(string id, MemoryPatch p, CancellationToken ct = default)
    {
        var body = Obj(("content", p.Content), ("embedding", p.Embedding), ("tags", p.Tags), ("entities", p.Entities), ("importance", p.Importance), ("kind", p.Kind), ("source", p.Source));
        var v = await Call(new HttpMethod("PATCH"), $"/memories/{Enc(id)}", body, ct).ConfigureAwait(false);
        return v?["memory"] is JsonObject m ? Decode<MemoryItem>(m) : null;
    }

    /// <summary>Hides a memory from searches, lists and profiles (kept in history, restorable); <paramref name="hard"/> deletes it.</summary>
    public Task<JsonNode?> ForgetAsync(string id, string? reason = null, bool hard = false, CancellationToken ct = default) =>
        Call(HttpMethod.Post, $"/memories/{Enc(id)}/forget", Obj(("reason", reason), ("hard", hard ? (object?)true : null)), ct);

    /// <summary>Brings back <paramref name="version"/>'s content and fields; with no version, makes a forgotten memory active again.</summary>
    public async Task<MemoryItem?> RestoreAsync(string id, int? version = null, CancellationToken ct = default)
    {
        var v = await Call(HttpMethod.Post, $"/memories/{Enc(id)}/restore", Obj(("version", version)), ct).ConfigureAwait(false);
        return v?["memory"] is JsonObject m ? Decode<MemoryItem>(m) : null;
    }

    /// <summary>Every version, newest first (service key).</summary>
    public async Task<IReadOnlyList<MemoryVersion>> HistoryAsync(string id, int? limit = null, CancellationToken ct = default) =>
        Decode<List<MemoryVersion>>((await Call(HttpMethod.Get, $"/memories/{Enc(id)}/history" + Query(("limit", limit)), null, ct).ConfigureAwait(false))?["versions"]);

    /// <summary>Asks <paramref name="model"/> (<c>connection/model</c>) for the durable facts in the messages and adds each: one answer a fact, <c>{content, written, suggestion, memory}</c>.</summary>
    public async Task<JsonArray> ExtractAsync(IEnumerable<(string Role, string Content)> messages, MemoryScope scope, string model, string? dedup = null, CancellationToken ct = default)
    {
        var msgs = new JsonArray(messages.Select(m => (JsonNode?)new JsonObject { ["role"] = m.Role, ["content"] = m.Content }).ToArray());
        var v = await Call(HttpMethod.Post, "/extract", Obj(("messages", msgs), ("scope", scope.Body()), ("model", model), ("dedup", dedup)), ct).ConfigureAwait(false);
        return v?["facts"] as JsonArray ?? [];
    }

    /// <summary>Erases everything remembered about a person, history included (service key).</summary>
    public Task<JsonNode?> EraseUserAsync(string userId, CancellationToken ct = default) => Call(HttpMethod.Delete, $"/users/{Enc(userId)}", null, ct);

    /// <summary>The embedding model: <c>{model, dimension}</c>.</summary>
    public Task<JsonNode?> SettingsAsync(CancellationToken ct = default) => Call(HttpMethod.Get, "/settings", null, ct);

    /// <summary>Sets the embedding model (<c>connection/model</c>, or null for words only) and optionally its dimension.</summary>
    public Task<JsonNode?> SetSettingsAsync(string? model, int? dimension = null, CancellationToken ct = default)
    {
        var body = new JsonObject { ["model"] = model };
        if (dimension is not null) body["dimension"] = dimension;
        return Call(HttpMethod.Put, "/settings", body, ct);
    }
}
