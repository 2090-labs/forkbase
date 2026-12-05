using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary>A run of an eval suite on the server.</summary>
public sealed record EvalRun
{
    public required string Id { get; init; }
    public required string Suite { get; init; }
    public required string Function { get; init; }
    public int? Version { get; init; }
    /// <summary><c>running</c>, <c>passed</c>, <c>failed</c>, <c>stopped</c>, <c>error</c> or <c>interrupted</c>.</summary>
    public required string Status { get; init; }
    public int Total { get; init; }
    public int Passed { get; init; }
    public int Failed { get; init; }
    public int Skipped { get; init; }
    public double? CostUsd { get; init; }
    public string? Error { get; init; }
    public string? StartedBy { get; init; }
    public long StartedAt { get; init; }
    public long? EndedAt { get; init; }
    /// <summary>Each case's result, when the run is read on its own.</summary>
    public List<EvalCaseResult>? Results { get; init; }
}

/// <summary>One case of an eval run.</summary>
public sealed record EvalCaseResult
{
    public int Idx { get; init; }
    public required string Name { get; init; }
    /// <summary><c>pending</c>, <c>running</c>, <c>passed</c>, <c>failed</c> or <c>skipped</c>.</summary>
    public required string Status { get; init; }
    public int Passed { get; init; }
    public int Repeats { get; init; }
    public List<JsonNode?> Failures { get; init; } = new();
    public List<JsonNode?> Jobs { get; init; } = new();
    /// <summary>Its trials' run ids.</summary>
    public List<JsonNode?> Runs { get; init; } = new();
    public double? CostUsd { get; init; }
    public double Seconds { get; init; }
}

/// <summary>A suite, with its latest runs.</summary>
public sealed record EvalSuite
{
    public required string Name { get; init; }
    public required string Function { get; init; }
    public int Cases { get; init; }
    public string? UpdatedBy { get; init; }
    public long UpdatedAt { get; init; }
    public List<EvalRun> Runs { get; init; } = new();
}

/// <summary><c>/evals/v1</c>: eval suites kept and run on the server (service key; members by role).</summary>
public sealed class Evals
{
    readonly ForkbaseClient _c;
    internal Evals(ForkbaseClient c) => _c = c;

    /// <summary>Every suite with its last 12 runs.</summary>
    public Task<IReadOnlyList<EvalSuite>> SuitesAsync(CancellationToken ct = default) => _c.ListAsync<EvalSuite>("/evals/v1/suites", "suites", ct);

    /// <summary>One suite: its file (<c>body</c>), its cases (<c>case_list</c>) and its runs.</summary>
    public Task<JsonNode?> SuiteAsync(string name, CancellationToken ct = default) => _c.GetAsync($"/evals/v1/suites/{Enc(name)}", ct);

    /// <summary>Saves a suite from its TOML text; it is checked as it is saved.</summary>
    public Task<JsonNode?> SaveAsync(string name, string toml, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Put, $"/evals/v1/suites/{Enc(name)}", Obj(("body", toml)), null, null, ct);

    /// <summary>Deletes a suite and its runs.</summary>
    public Task DeleteAsync(string name, CancellationToken ct = default) => _c.DeleteAsync($"/evals/v1/suites/{Enc(name)}", ct);

    /// <summary>Starts a run of a suite (against the deployed code, or a version); it answers at once, <c>running</c>.</summary>
    public Task<EvalRun> StartAsync(string suite, int? version = null, CancellationToken ct = default) =>
        _c.PostAsync<EvalRun>($"/evals/v1/suites/{Enc(suite)}/runs", Obj(("version", version)), ct);

    /// <summary>Runs, newest first.</summary>
    public Task<IReadOnlyList<EvalRun>> RunsAsync(string? suite = null, int? limit = null, CancellationToken ct = default) =>
        _c.ListAsync<EvalRun>("/evals/v1/runs" + Query(("suite", suite), ("limit", limit)), "runs", ct);

    /// <summary>A run with each case's result.</summary>
    public Task<EvalRun> RunAsync(string id, CancellationToken ct = default) => _c.GetAsync<EvalRun>($"/evals/v1/runs/{Enc(id)}", ct);

    /// <summary>No more cases start; the one in progress ends first.</summary>
    public Task<JsonNode?> StopAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/evals/v1/runs/{Enc(id)}/stop", null, ct);

    /// <summary>Two runs case by case: <c>summary</c> (<c>fixed</c>, <c>broken</c>, <c>changed_outcomes</c>) and <c>cases</c>.</summary>
    public Task<JsonNode?> CompareAsync(string a, string b, IEnumerable<string>? ignore = null, CancellationToken ct = default)
    {
        var i = ignore?.ToList();
        return _c.GetAsync("/evals/v1/compare" + Query(("a", a), ("b", b), ("ignore", i is { Count: > 0 } ? string.Join(",", i) : null)), ct);
    }

    /// <summary>Polls a run until it is no longer running.</summary>
    public async Task<EvalRun> WaitForAsync(string id, TimeSpan? interval = null, TimeSpan? timeout = null, CancellationToken ct = default)
    {
        var end = DateTimeOffset.UtcNow + (timeout ?? TimeSpan.FromMinutes(30));
        while (true)
        {
            var r = await RunAsync(id, ct).ConfigureAwait(false);
            if (r.Status is not ("running" or "stopping")) return r;
            if (DateTimeOffset.UtcNow >= end) throw new ForkbaseException(0, "timeout", $"eval run {id} is still {r.Status}");
            await Task.Delay(interval ?? TimeSpan.FromSeconds(2), ct).ConfigureAwait(false);
        }
    }
}
