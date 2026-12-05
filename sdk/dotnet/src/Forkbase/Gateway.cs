using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary><c>/gateway/v1</c> (service key): the connections Forkbase keeps keys for, and the actions runs send after a merge.</summary>
public sealed class Gateway
{
    readonly ForkbaseClient _c;
    internal Gateway(ForkbaseClient c) => _c = c;

    /// <summary>Every connection with what uses it (never its secret).</summary>
    public Task<IReadOnlyList<JsonNode?>> ConnectionsAsync(CancellationToken ct = default) => _c.ListAsync<JsonNode?>("/gateway/v1/connections", "connections", ct);

    /// <summary>One connection.</summary>
    public Task<JsonNode?> ConnectionAsync(string name, CancellationToken ct = default) => _c.GetAsync($"/gateway/v1/connections/{Enc(name)}", ct);

    /// <summary>Makes a connection: <c>{"name", "kind", ...}</c> (see the Gateway docs). Its secret is sealed on the server.</summary>
    public Task<JsonNode?> CreateConnectionAsync(object connection, CancellationToken ct = default) => _c.PostAsync("/gateway/v1/connections", connection, ct);

    /// <summary>Changes a connection.</summary>
    public Task<JsonNode?> UpdateConnectionAsync(string name, object patch, CancellationToken ct = default) =>
        _c.CallAsync(new HttpMethod("PATCH"), $"/gateway/v1/connections/{Enc(name)}", patch, null, null, ct);

    /// <summary>Deletes a connection; <paramref name="force"/> even while something uses it.</summary>
    public Task DeleteConnectionAsync(string name, bool force = false, CancellationToken ct = default) =>
        _c.DeleteAsync($"/gateway/v1/connections/{Enc(name)}" + Query(("force", force ? "true" : null)), ct);

    /// <summary>One cheap call through the connection: <c>{ok, detail}</c>.</summary>
    public Task<JsonNode?> TestConnectionAsync(string name, CancellationToken ct = default) => _c.PostAsync($"/gateway/v1/connections/{Enc(name)}/test", null, ct);

    /// <summary>Actions, newest first; status: <c>pending</c>, <c>running</c>, <c>done</c>, <c>failed</c>, <c>dismissed</c>, <c>cancelled</c>.</summary>
    public Task<IReadOnlyList<JsonNode?>> ActionsAsync(string? status = null, string? run = null, int? limit = null, CancellationToken ct = default) =>
        _c.ListAsync<JsonNode?>("/gateway/v1/actions" + Query(("status", status), ("run", run), ("limit", limit)), "actions", ct);

    /// <summary>Sends a failed action again, its tries started over.</summary>
    public Task<JsonNode?> RetryActionAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/gateway/v1/actions/{Enc(id)}/retry", null, ct);

    /// <summary>Sets a failed action aside.</summary>
    public Task<JsonNode?> DismissActionAsync(string id, CancellationToken ct = default) => _c.PostAsync($"/gateway/v1/actions/{Enc(id)}/dismiss", null, ct);
}
