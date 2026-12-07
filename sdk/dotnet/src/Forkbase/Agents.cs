using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary>An agent as <c>CreateAsync</c> answers it: its <c>fba_</c> token is shown this once.</summary>
public sealed record CreatedAgent
{
    /// <summary>Its id.</summary>
    public required string Id { get; init; }
    /// <summary>Its name.</summary>
    public required string Name { get; init; }
    /// <summary>Its merge policy (null: the default).</summary>
    public string? Policy { get; init; }
    /// <summary>Its <c>fba_</c> token.</summary>
    public required string Token { get; init; }
}

/// <summary>An agent as <c>ListAsync</c> answers it.</summary>
public sealed record AgentInfo
{
    /// <summary>Its id.</summary>
    public required string Id { get; init; }
    /// <summary>Its name.</summary>
    public required string Name { get; init; }
    /// <summary>Its merge policy (null: the default).</summary>
    public string? Policy { get; init; }
    /// <summary>Whether its token was turned off.</summary>
    public bool Disabled { get; init; }
    /// <summary>When it was made, in ms.</summary>
    public long CreatedAt { get; init; }
}

/// <summary>A run as the server shows it.</summary>
public sealed record RunInfo
{
    /// <summary>Its id.</summary>
    public required string Id { get; init; }
    /// <summary><c>open</c>, <c>held</c>, <c>merged</c>, <c>rejected</c>, <c>discarded</c>, <c>expired</c>, <c>undone</c>, ...</summary>
    public required string Status { get; init; }
    /// <summary>The agent whose run it is.</summary>
    public string? AgentId { get; init; }
    /// <summary>Its world in the engine.</summary>
    public string? World { get; init; }
    /// <summary>Its merge policy.</summary>
    public string? Policy { get; init; }
    /// <summary>What it will do, in a sentence.</summary>
    public string? Intent { get; init; }
    /// <summary>Any JSON kept with it.</summary>
    public JsonNode? Meta { get; init; }
    /// <summary>How it ended: merged rows, a held run's reasons, a failure.</summary>
    public JsonNode? Outcome { get; init; }
    /// <summary>Who decided it.</summary>
    public string? DecidedBy { get; init; }
    /// <summary><c>live</c>, <c>dry</c>, <c>eval</c> or <c>replay</c>.</summary>
    public string? Mode { get; init; }
    /// <summary>What it queued for after the merge, or what was sent.</summary>
    public JsonNode? Actions { get; init; }
    /// <summary>Its model calls: <c>calls</c>, <c>input_tokens</c>, <c>output_tokens</c>, <c>cost_usd</c>, ...</summary>
    public JsonNode? Usage { get; init; }
    /// <summary>When it started, in ms.</summary>
    public long? CreatedAt { get; init; }
    /// <summary>When it last changed, in ms.</summary>
    public long? UpdatedAt { get; init; }
    /// <summary>When its world expires, in ms.</summary>
    public long? ExpiresAt { get; init; }
    /// <summary>Only when the run starts: its <c>fbr_</c> token.</summary>
    public string? Token { get; init; }
    /// <summary>Only when the run starts: a Postgres URL to its world.</summary>
    public string? DatabaseUrl { get; init; }
}

/// <summary>One statement's result.</summary>
public sealed record SqlStatement(IReadOnlyList<string> Columns, IReadOnlyList<IReadOnlyList<JsonNode?>> Rows, JsonNode? Raw);

/// <summary>What one SQL call in a run's world answered: a result per statement.</summary>
public sealed class SqlResult
{
    /// <summary>Each statement's result.</summary>
    public IReadOnlyList<SqlStatement> Statements { get; }
    /// <summary>The whole answer.</summary>
    public JsonNode? Raw { get; }

    internal SqlResult(JsonNode? v)
    {
        Raw = v;
        static SqlStatement Statement(JsonNode? s)
        {
            var cols = (s?["columns"] as JsonArray)?.Select(c => c?.ToString() ?? "").ToList() ?? new List<string>();
            var rows = new List<IReadOnlyList<JsonNode?>>();
            foreach (var r in (s?["rows"] as JsonArray) ?? new JsonArray())
            {
                rows.Add(r switch
                {
                    JsonArray a => a.Select(x => x?.DeepClone()).ToList(),
                    JsonObject o => cols.Select(c => o[c]?.DeepClone()).ToList(),
                    _ => new List<JsonNode?> { r?.DeepClone() },
                });
            }
            return new SqlStatement(cols, rows, s);
        }
        if (v?["results"] is JsonArray list) Statements = list.Select(Statement).ToList();
        else if (v is JsonObject o && (o.ContainsKey("columns") || o.ContainsKey("rows"))) Statements = new[] { Statement(v) };
        else Statements = Array.Empty<SqlStatement>();
    }

    /// <summary>The last statement's columns.</summary>
    public IReadOnlyList<string> Columns => Statements.Count == 0 ? Array.Empty<string>() : Statements[^1].Columns;

    /// <summary>The last statement's rows, each a list of values in <see cref="Columns"/> order.</summary>
    public IReadOnlyList<IReadOnlyList<JsonNode?>> Rows => Statements.Count == 0 ? Array.Empty<IReadOnlyList<JsonNode?>>() : Statements[^1].Rows;

    /// <summary>The last statement's rows as dictionaries keyed by column.</summary>
    public IReadOnlyList<IReadOnlyDictionary<string, JsonNode?>> Records
    {
        get
        {
            var cols = Columns;
            var list = new List<IReadOnlyDictionary<string, JsonNode?>>();
            foreach (var r in Rows)
            {
                var d = new Dictionary<string, JsonNode?>();
                for (var i = 0; i < cols.Count && i < r.Count; i++) d[cols[i]] = r[i];
                list.Add(d);
            }
            return list;
        }
    }
}

/// <summary>What <c>ProposeAsync</c> answered. It never throws for these three: read <see cref="Status"/>.</summary>
public sealed record ProposeOutcome(string Status, JsonObject Raw)
{
    /// <summary>Its changes reached the data.</summary>
    public bool IsMerged => Status == "merged";
    /// <summary>A person reviews it.</summary>
    public bool IsHeld => Status == "held";
    /// <summary>The data changed under it; start a new run.</summary>
    public bool IsConflict => Status == "conflict";

    /// <summary>Why a policy held it, as the server words it.</summary>
    public string? Reasons => Raw["reasons"] switch
    {
        JsonValue v when v.TryGetValue<string>(out var s) => s,
        JsonArray a => string.Join("; ", a.Select(x => x?.ToString())),
        _ => null,
    };

    /// <summary>A conflict's code: <c>conflict</c>, or <c>stale_reads</c> when rows the run read changed.</summary>
    public string? ConflictCode => IsConflict ? Raw["code"]?.ToString() : null;
}

/// <summary>A page of a run's ledger; <see cref="Next"/> is the entry to page after, when there may be more.</summary>
public sealed record LedgerPage
{
    /// <summary>The run.</summary>
    public required string Run { get; init; }
    /// <summary>Its steps, oldest first.</summary>
    public required List<JsonNode?> Entries { get; init; }
    /// <summary>The entry to page after.</summary>
    public string? Next { get; init; }
}

/// <summary>A webhook. Its <see cref="Secret"/> (to check <c>forkbase-signature</c>) is shown when it is made.</summary>
public sealed record Webhook
{
    /// <summary>Its id.</summary>
    public required string Id { get; init; }
    /// <summary>Where it posts.</summary>
    public required string Url { get; init; }
    /// <summary>The events it hears.</summary>
    public required List<string> Events { get; init; }
    /// <summary>Its secret, when it is made.</summary>
    public string? Secret { get; init; }
    /// <summary>When it was made, in ms.</summary>
    public long? CreatedAt { get; init; }
}

/// <summary>Something that happened to a run (<c>run.merged</c>, <c>run.held</c>, <c>effect.slack.post</c>, ...).</summary>
public sealed record AgentEvent
{
    /// <summary>Its id.</summary>
    public required string Id { get; init; }
    /// <summary>What happened.</summary>
    public required string Type { get; init; }
    /// <summary>The run it is about.</summary>
    public string? Run { get; init; }
    /// <summary>Its details.</summary>
    public JsonNode? Data { get; init; }
    /// <summary>When, in ms.</summary>
    public long CreatedAt { get; init; }
}

/// <summary>How a run starts.</summary>
public sealed record RunOptions
{
    /// <summary>With the service key: whose run it is.</summary>
    public string? Agent { get; init; }
    /// <summary>How long the world lives.</summary>
    public int? TtlSeconds { get; init; }
    /// <summary>Any JSON kept with the run.</summary>
    public object? Meta { get; init; }
    /// <summary>A signed-in person's access token: the run's changes merge only if that person could make them under RLS.</summary>
    public string? ActAs { get; init; }
    /// <summary>With the service key: a merge policy for this run instead of the agent's.</summary>
    public string? Policy { get; init; }
    /// <summary>With the service key: the run reads and changes only rows whose column holds this value.</summary>
    public (string Column, string Value)? Tenant { get; init; }
    /// <summary><c>dry</c> or <c>eval</c> for a trial that can't merge.</summary>
    public string? Mode { get; init; }
    /// <summary>A trial's setup: <c>{"sql": ..., "rows": [...]}</c>.</summary>
    public object? Setup { get; init; }
    /// <summary>A trial's checks: <c>[{"name": ..., "sql": ...}]</c>.</summary>
    public object? Checks { get; init; }

    internal JsonObject Body(string intent) => Obj(
        ("intent", intent),
        ("agent", Agent),
        ("ttl_seconds", TtlSeconds),
        ("meta", Meta),
        ("act_as", ActAs is null ? null : new JsonObject { ["user_token"] = ActAs }),
        ("policy", Policy),
        ("tenant", Tenant is { } t ? new JsonObject { ["column"] = t.Column, ["value"] = t.Value } : null),
        ("mode", Mode),
        ("setup", Setup),
        ("checks", Checks));
}

/// <summary>A run: a world of its own where an agent reads and writes; nothing reaches the data until <see cref="ProposeAsync"/>.</summary>
public sealed class Run
{
    readonly ForkbaseClient _c;
    RunInfo _info;

    internal Run(ForkbaseClient c, RunInfo info)
    {
        _c = c;
        _info = info;
        Token = info.Token;
        DatabaseUrl = info.DatabaseUrl;
        Memory = new Memory(c, this);
    }

    /// <summary>Memory as this run: its adds, changes and forgets are staged and merge with it.</summary>
    public Memory Memory { get; }

    /// <summary>Its id.</summary>
    public string Id => _info.Id;
    /// <summary>Its status as last read.</summary>
    public string Status => _info.Status;
    /// <summary>The run as last read.</summary>
    public RunInfo Info => _info;
    /// <summary>The run's <c>fbr_</c> token, when this client started it. Its calls use it.</summary>
    public string? Token { get; }
    /// <summary>A Postgres URL to the run's world, when this client started it: Npgsql and any ORM work there.</summary>
    public string? DatabaseUrl { get; }

    Auth? A => Token is null ? null : Auth.Token(Token);
    string Base => $"/agents/v1/runs/{Enc(Id)}";

    /// <summary>SQL in this run's world.</summary>
    public async Task<SqlResult> SqlAsync(string query, IEnumerable<object?>? parameters = null, CancellationToken ct = default) =>
        new(await _c.CallAsync(HttpMethod.Post, Base + "/sql", Obj(("sql", query), ("params", new JsonArray((parameters ?? Array.Empty<object?>()).Select(ToNode).ToArray()))), A, null, ct).ConfigureAwait(false));

    /// <summary>The rows this run inserted, updated and deleted. <paramref name="view"/>: <c>rows</c> (default), <c>summary</c> or <c>sql</c>.</summary>
    public Task<JsonNode?> ChangesAsync(string? view = null, int? limit = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Get, Base + "/changes" + Query(("view", view), ("limit", limit)), null, A, null, ct);

    /// <summary>The run's steps, oldest first.</summary>
    public Task<LedgerPage> LedgerAsync(string? after = null, int? limit = null, CancellationToken ct = default) =>
        _c.CallAsync<LedgerPage>(HttpMethod.Get, Base + "/ledger" + Query(("after", after), ("limit", limit)), null, A, null, ct);

    /// <summary>What the run changed, kept when it was proposed (rows with before and after, effects, a trial's verdict).</summary>
    public Task<JsonNode?> SnapshotAsync(CancellationToken ct = default) => _c.CallAsync(HttpMethod.Get, Base + "/snapshot", null, A, null, ct);

    /// <summary>Counts a model call the run made elsewhere in its spend and budget. Without <paramref name="costUsd"/>, the price table's.</summary>
    public Task<JsonNode?> ReportUsageAsync(string model, long inputTokens = 0, long outputTokens = 0, double? costUsd = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Post, Base + "/usage", Obj(("model", model), ("input_tokens", inputTokens), ("output_tokens", outputTokens), ("cost_usd", costUsd)), A, null, ct);

    /// <summary>
    /// Asks to merge: <c>merged</c>, <c>held</c> or <c>conflict</c> (never thrown). Anything else, such as 403 when an
    /// <c>ActAs</c> person may not make these changes, throws.
    /// </summary>
    public async Task<ProposeOutcome> ProposeAsync(CancellationToken ct = default)
    {
        var path = Base + "/propose";
        var (status, v) = await _c.RawAsync(HttpMethod.Post, path, null, A, null, ct).ConfigureAwait(false);
        var o = v as JsonObject ?? new JsonObject();
        if (status == 409)
        {
            o["code"] ??= "conflict";
            o["status"] = "conflict";
            return new ProposeOutcome("conflict", o);
        }
        if (status is < 200 or >= 300) throw ForkbaseException.From("POST", path, status, v);
        var s = o["status"]?.ToString() ?? "unknown";
        _info = _info with { Status = s };
        return new ProposeOutcome(s, o);
    }

    /// <summary>Drops the world and everything in it.</summary>
    public Task<JsonNode?> DiscardAsync(CancellationToken ct = default) => _c.CallAsync(HttpMethod.Post, Base + "/discard", null, A, null, ct);

    /// <summary>Reads the run again (status, outcome, usage).</summary>
    public async Task<RunInfo> RefreshAsync(CancellationToken ct = default) =>
        _info = await _c.CallAsync<RunInfo>(HttpMethod.Get, Base, null, A, null, ct).ConfigureAwait(false);
}

/// <summary><c>/agents/v1</c>: agents, their runs, reviews, webhooks and policies.</summary>
public sealed class Agents
{
    readonly ForkbaseClient _c;
    internal Agents(ForkbaseClient c) => _c = c;

    /// <summary>Makes an agent (service key). Its <c>fba_</c> token is in the answer, shown once.</summary>
    public Task<CreatedAgent> CreateAsync(string name, string? policy = null, CancellationToken ct = default) =>
        _c.PostAsync<CreatedAgent>("/agents/v1/agents", Obj(("name", name), ("policy", policy)), ct);

    /// <summary>Every agent (service key).</summary>
    public Task<IReadOnlyList<AgentInfo>> ListAsync(CancellationToken ct = default) => _c.ListAsync<AgentInfo>("/agents/v1/agents", "agents", ct);

    /// <summary>Turns an agent off: its token stops working (service key).</summary>
    public Task<JsonNode?> DisableAsync(string name, CancellationToken ct = default) => _c.DeleteAsync($"/agents/v1/agents/{Enc(name)}", ct);

    /// <summary>Starts a run. With the service key, <see cref="RunOptions.Agent"/> names whose run it is.</summary>
    public async Task<Run> RunAsync(string intent, RunOptions? options = null, CancellationToken ct = default) =>
        new(_c, await _c.PostAsync<RunInfo>("/agents/v1/runs", (options ?? new RunOptions()).Body(intent), ct).ConfigureAwait(false));

    /// <summary>Runs <paramref name="body"/> in a new run, then proposes it; if it throws, discards the run and throws again.</summary>
    public async Task<(T Result, ProposeOutcome Outcome)> WithRunAsync<T>(string intent, Func<Run, Task<T>> body, RunOptions? options = null, CancellationToken ct = default)
    {
        var run = await RunAsync(intent, options, ct).ConfigureAwait(false);
        T result;
        try
        {
            result = await body(run).ConfigureAwait(false);
        }
        catch
        {
            try { await run.DiscardAsync(CancellationToken.None).ConfigureAwait(false); }
            catch (Exception) { /* the block's error is the one to see */ }
            throw;
        }
        return (result, await run.ProposeAsync(ct).ConfigureAwait(false));
    }

    /// <summary>A run by its id.</summary>
    public async Task<Run> GetAsync(string id, CancellationToken ct = default) =>
        new(_c, await _c.GetAsync<RunInfo>($"/agents/v1/runs/{Enc(id)}", ct).ConfigureAwait(false));

    /// <summary>Runs, newest first (an agent's token sees its own).</summary>
    public Task<IReadOnlyList<RunInfo>> ListRunsAsync(string? status = null, int? limit = null, CancellationToken ct = default) =>
        _c.ListAsync<RunInfo>("/agents/v1/runs" + Query(("status", status), ("limit", limit)), "runs", ct);

    /// <summary>Merges a held run, exactly what was held (service key: a person's decision, not an agent's).</summary>
    public Task<JsonNode?> ApproveAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/agents/v1/runs/{Enc(id)}/approve", null, ct);

    /// <summary>Rejects a held run; nothing merges (service key).</summary>
    public Task<JsonNode?> RejectAsync(string id, string? reason = null, CancellationToken ct = default) =>
        _c.PostAsync($"/agents/v1/runs/{Enc(id)}/reject", Obj(("reason", reason)), ct);

    /// <summary>Puts back what a merged run changed; <paramref name="skipChanged"/> leaves rows changed since (service key).</summary>
    public Task<JsonNode?> UndoAsync(string id, bool skipChanged = false, CancellationToken ct = default) =>
        _c.PostAsync($"/agents/v1/runs/{Enc(id)}/undo", Obj(("skip_changed", skipChanged)), ct);

    /// <summary>Two runs' snapshots, row by row; <paramref name="ignore"/> leaves out columns (<c>col</c> or <c>table.col</c>).</summary>
    public Task<JsonNode?> CompareAsync(string a, string b, IEnumerable<string>? ignore = null, CancellationToken ct = default)
    {
        var i = ignore?.ToList();
        return _c.GetAsync("/agents/v1/compare" + Query(("a", a), ("b", b), ("ignore", i is { Count: > 0 } ? string.Join(",", i) : null)), ct);
    }

    /// <summary>Events, oldest first, after a time in ms (service key).</summary>
    public Task<IReadOnlyList<AgentEvent>> EventsAsync(long? after = null, string? run = null, int? limit = null, CancellationToken ct = default) =>
        _c.ListAsync<AgentEvent>("/agents/v1/events" + Query(("after", after), ("run", run), ("limit", limit)), "events", ct);

    /// <summary>A webhook for events (names, <c>run.*</c>, <c>effect.*</c> or <c>*</c>). Its secret is in the answer, shown once.</summary>
    public Task<Webhook> CreateWebhookAsync(string url, IEnumerable<string> events, CancellationToken ct = default) =>
        _c.PostAsync<Webhook>("/agents/v1/webhooks", Obj(("url", url), ("events", events.ToArray())), ct);

    /// <summary>Every webhook.</summary>
    public Task<IReadOnlyList<Webhook>> WebhooksAsync(CancellationToken ct = default) => _c.ListAsync<Webhook>("/agents/v1/webhooks", "webhooks", ct);

    /// <summary>Removes a webhook.</summary>
    public Task<JsonNode?> DeleteWebhookAsync(string id, CancellationToken ct = default) => _c.DeleteAsync($"/agents/v1/webhooks/{Enc(id)}", ct);

    /// <summary>Every merge policy with its rules (service key).</summary>
    public Task<JsonNode?> PoliciesAsync(CancellationToken ct = default) => _c.GetAsync("/agents/v1/policies", ct);

    /// <summary>Writes <c>policies/&lt;name&gt;.toml</c> and applies it at once.</summary>
    public Task<JsonNode?> SavePolicyAsync(string name, string toml, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Put, $"/agents/v1/policies/{Enc(name)}", Obj(("toml", toml)), null, null, ct);

    /// <summary>Drops a policy and its file.</summary>
    public Task<JsonNode?> DeletePolicyAsync(string name, CancellationToken ct = default) => _c.DeleteAsync($"/agents/v1/policies/{Enc(name)}", ct);

    /// <summary>Whether an open or held run would merge on its own under a policy (by name) or a policy file's text: <c>{run, merges, broken}</c>.</summary>
    public Task<JsonNode?> CheckPolicyAsync(string run, string? name = null, string? toml = null, CancellationToken ct = default) =>
        _c.PostAsync("/agents/v1/policies/check", Obj(("run", run), ("name", name), ("toml", toml)), ct);

    /// <summary>Each agent's model spend a UTC day at a time (service key).</summary>
    public Task<JsonNode?> SpendAsync(int? days = null, CancellationToken ct = default) => _c.GetAsync("/agents/v1/spend" + Query(("days", days)), ct);
}
