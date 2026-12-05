using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary>A job: one invocation of a function.</summary>
public sealed record Job
{
    public required string Id { get; init; }
    public required string Function { get; init; }
    public int? Version { get; init; }
    /// <summary><c>queued</c>, <c>running</c>, <c>succeeded</c>, <c>failed</c>, <c>cancelled</c>, ...</summary>
    public required string Status { get; init; }
    public JsonNode? Payload { get; init; }
    public JsonNode? Result { get; init; }
    public string? Error { get; init; }
    public int? Attempts { get; init; }
    public int? MaxAttempts { get; init; }
    public long? RunAt { get; init; }
    public string? Source { get; init; }
    /// <summary>An agent function's run.</summary>
    public string? Run { get; init; }
    /// <summary><c>live</c>, <c>dry</c>, <c>eval</c> or <c>replay</c>.</summary>
    public string? Mode { get; init; }
    public long? CreatedAt { get; init; }
    public long? UpdatedAt { get; init; }
    public long? FinishedAt { get; init; }
    /// <summary>A job read on its own: every attempt, with the end of its output.</summary>
    public JsonNode? AttemptLog { get; init; }
    /// <summary>A job read on its own: its steps.</summary>
    public JsonNode? Steps { get; init; }
}

/// <summary>A function to deploy: <see cref="Files"/> (or one <see cref="Source"/> with <see cref="Runtime"/>), and its limits.</summary>
public sealed record FunctionSpec
{
    public required string Name { get; init; }
    public IReadOnlyDictionary<string, string>? Files { get; init; }
    public string? Source { get; init; }
    /// <summary><c>node</c> or <c>python</c>, with <see cref="Source"/>.</summary>
    public string? Runtime { get; init; }
    public string? Entry { get; init; }
    public IReadOnlyDictionary<string, string>? Env { get; init; }
    public int? TimeoutSeconds { get; init; }
    public int? MemoryMb { get; init; }
    public int? MaxAttempts { get; init; }
    public int? Concurrency { get; init; }
    /// <summary>An agent: its jobs work in a world of that agent's and propose when they end well.</summary>
    public string? Agent { get; init; }
    /// <summary>Anything else the server takes (<c>http</c>, ...).</summary>
    public IReadOnlyDictionary<string, object?>? Extra { get; init; }

    internal JsonObject Body()
    {
        var o = Obj(("name", Name), ("files", Files), ("source", Source), ("runtime", Runtime), ("entry", Entry), ("env", Env),
            ("timeout_s", TimeoutSeconds), ("memory_mb", MemoryMb), ("max_attempts", MaxAttempts), ("concurrency", Concurrency), ("agent", Agent));
        foreach (var (k, v) in Extra ?? new Dictionary<string, object?>()) o[k] = ToNode(v);
        return o;
    }
}

/// <summary>How a job starts.</summary>
public sealed record InvokeOptions
{
    public int? DelaySeconds { get; init; }
    public DateTimeOffset? RunAt { get; init; }
    public string? IdempotencyKey { get; init; }
    /// <summary>Seconds, up to 60, to wait for the job to end before answering.</summary>
    public int? Wait { get; init; }
    /// <summary><c>dry</c>: a trial of an agent function that can't merge (with <see cref="Setup"/> and <see cref="Checks"/>).</summary>
    public string? Mode { get; init; }
    public object? Setup { get; init; }
    public object? Checks { get; init; }
}

/// <summary><c>/jobs/v1</c> (service key): functions, jobs, schedules and triggers.</summary>
public sealed class Jobs
{
    readonly ForkbaseClient _c;
    internal Jobs(ForkbaseClient c) => _c = c;

    static TimeSpan WaitTimeout(int? wait) => TimeSpan.FromSeconds(Math.Max(120, (wait ?? 0) + 30));

    /// <summary>The runtimes this server found.</summary>
    public Task<JsonNode?> RuntimesAsync(CancellationToken ct = default) => _c.GetAsync("/jobs/v1/runtimes", ct);

    /// <summary>Deploys a function; deploying a name again makes a new version.</summary>
    public Task<JsonNode?> DeployAsync(FunctionSpec fn, CancellationToken ct = default) => _c.PostAsync("/jobs/v1/functions", fn.Body(), ct);

    /// <summary>Every function.</summary>
    public Task<IReadOnlyList<JsonNode?>> FunctionsAsync(CancellationToken ct = default) => _c.ListAsync<JsonNode?>("/jobs/v1/functions", "functions", ct);

    /// <summary>One function.</summary>
    public Task<JsonNode?> FunctionAsync(string name, CancellationToken ct = default) => _c.GetAsync($"/jobs/v1/functions/{Enc(name)}", ct);

    /// <summary>Changes a function's settings without new files.</summary>
    public Task<JsonNode?> UpdateFunctionAsync(string name, object patch, CancellationToken ct = default) =>
        _c.CallAsync(new HttpMethod("PATCH"), $"/jobs/v1/functions/{Enc(name)}", patch, null, null, ct);

    /// <summary>Removes a function.</summary>
    public Task<JsonNode?> DeleteFunctionAsync(string name, CancellationToken ct = default) => _c.DeleteAsync($"/jobs/v1/functions/{Enc(name)}", ct);

    /// <summary>Starts a job. With <see cref="InvokeOptions.Wait"/>, the answer is the job as it ended (or as it is when the wait is over).</summary>
    public Task<Job> InvokeAsync(string name, object? payload = null, InvokeOptions? options = null, CancellationToken ct = default)
    {
        var o = options ?? new InvokeOptions();
        var body = Obj(("delay_s", o.DelaySeconds), ("run_at", o.RunAt?.ToUnixTimeMilliseconds()), ("idempotency_key", o.IdempotencyKey),
            ("mode", o.Mode), ("setup", o.Setup), ("checks", o.Checks));
        body["payload"] = ToNode(payload);
        return _c.CallAsync<Job>(HttpMethod.Post, $"/jobs/v1/functions/{Enc(name)}/invoke" + Query(("wait", o.Wait)), body, null, WaitTimeout(o.Wait), ct);
    }

    /// <summary>A job, with its <see cref="Job.AttemptLog"/> and <see cref="Job.Steps"/>.</summary>
    public Task<Job> GetAsync(string id, CancellationToken ct = default) => _c.GetAsync<Job>($"/jobs/v1/jobs/{Enc(id)}", ct);

    /// <summary>A job as the server shows it, with every attempt (and the end of its output) and its steps.</summary>
    public Task<JsonNode?> RawAsync(string id, CancellationToken ct = default) => _c.GetAsync($"/jobs/v1/jobs/{Enc(id)}", ct);

    /// <summary>Jobs, newest first.</summary>
    public Task<IReadOnlyList<Job>> ListAsync(string? function = null, string? status = null, long? before = null, int? limit = null, CancellationToken ct = default) =>
        _c.ListAsync<Job>("/jobs/v1/jobs" + Query(("function", function), ("status", status), ("before", before), ("limit", limit)), "jobs", ct);

    /// <summary>Cancels a job.</summary>
    public Task<JsonNode?> CancelAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/jobs/v1/jobs/{Enc(id)}/cancel", null, ct);

    /// <summary>Starts a failed job again.</summary>
    public Task<JsonNode?> RetryAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/jobs/v1/jobs/{Enc(id)}/retry", null, ct);

    /// <summary>Runs a past job again as a trial, by its run, and compares it with the original.</summary>
    public Task<JsonNode?> ReplayAsync(string run, int? version = null, string? function = null, object? checks = null, int? wait = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Post, "/jobs/v1/replay" + Query(("wait", wait)), Obj(("run", run), ("version", version), ("function", function), ("checks", checks)), null, WaitTimeout(wait), ct);

    /// <summary>A cron schedule (UTC) for a function: <c>*/5 * * * *</c>, <c>@daily</c>, <c>@every 10m</c>.</summary>
    public Task<JsonNode?> ScheduleAsync(string function, string cron, object? payload = null, CancellationToken ct = default)
    {
        var body = Obj(("function", function), ("cron", cron));
        body["payload"] = ToNode(payload);
        return _c.PostAsync("/jobs/v1/schedules", body, ct);
    }

    /// <summary>Every schedule.</summary>
    public Task<IReadOnlyList<JsonNode?>> SchedulesAsync(CancellationToken ct = default) => _c.ListAsync<JsonNode?>("/jobs/v1/schedules", "schedules", ct);

    /// <summary>Removes a schedule.</summary>
    public Task<JsonNode?> DeleteScheduleAsync(string id, CancellationToken ct = default) => _c.DeleteAsync($"/jobs/v1/schedules/{Enc(id)}", ct);

    /// <summary>Starts a schedule's job now.</summary>
    public Task<JsonNode?> RunScheduleAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/jobs/v1/schedules/{Enc(id)}/run", null, ct);

    /// <summary>A trigger: <c>{"function", "table" | "event", "ops"?, ...}</c> (see the Jobs docs).</summary>
    public Task<JsonNode?> CreateTriggerAsync(object trigger, CancellationToken ct = default) => _c.PostAsync("/jobs/v1/triggers", trigger, ct);

    /// <summary>Every trigger.</summary>
    public Task<IReadOnlyList<JsonNode?>> TriggersAsync(CancellationToken ct = default) => _c.ListAsync<JsonNode?>("/jobs/v1/triggers", "triggers", ct);

    /// <summary>Removes a trigger.</summary>
    public Task<JsonNode?> DeleteTriggerAsync(string id, CancellationToken ct = default) => _c.DeleteAsync($"/jobs/v1/triggers/{Enc(id)}", ct);
}
