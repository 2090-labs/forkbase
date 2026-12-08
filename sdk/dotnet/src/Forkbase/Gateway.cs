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

/// <summary>
/// People's linked accounts (Google, Microsoft, GitHub, Slack) through the gateway's OAuth connections. Each call takes the
/// client's service key (<c>userId</c> names the person) or, with <c>token</c>, a person's access token for their own accounts.
/// </summary>
public sealed class Accounts
{
    readonly ForkbaseClient _c;
    internal Accounts(ForkbaseClient c) => _c = c;

    Auth? As(string? token) => token is null ? null : new Auth(token, _c.Key);

    /// <summary>Starts linking: <c>{url}</c> to send the person's browser to; the provider sends it back to <c>redirectTo</c>.</summary>
    public Task<JsonNode?> LinkAsync(string provider, string? userId = null, IEnumerable<string>? scopes = null, string? redirectTo = null, string? token = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Post, "/gateway/v1/accounts/link", new { provider, userId, scopes = scopes?.ToArray(), redirectTo }, As(token), null, ct);

    /// <summary>The accounts linked (a person's own with <c>token</c>; anyone's, or <c>userId</c>'s, with the service key).</summary>
    public async Task<IReadOnlyList<JsonNode?>> ListAsync(string? userId = null, string? provider = null, string? token = null, CancellationToken ct = default)
    {
        var v = await _c.CallAsync(HttpMethod.Get, "/gateway/v1/accounts" + Query(("user_id", userId), ("provider", provider)), null, As(token), null, ct).ConfigureAwait(false);
        return v?["accounts"] is JsonArray a ? a.ToList() : [];
    }

    /// <summary>One account (never its tokens).</summary>
    public Task<JsonNode?> GetAsync(string id, string? token = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Get, $"/gateway/v1/accounts/{Enc(id)}", null, As(token), null, ct);

    /// <summary>Revokes the provider's token where it can, and forgets the account.</summary>
    public Task<JsonNode?> UnlinkAsync(string id, string? token = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Delete, $"/gateway/v1/accounts/{Enc(id)}", null, As(token), null, ct);

    /// <summary>One cheap call with the account: <c>{ok, account, detail}</c>.</summary>
    public Task<JsonNode?> TestAsync(string id, string? token = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Post, $"/gateway/v1/accounts/{Enc(id)}/test", null, As(token), null, ct);

    /// <summary>
    /// A read with the run's person's account: <c>path</c> on <c>provider</c>, or a typed read (<c>action</c>
    /// <c>google.calendar.list_events</c> with <c>args</c>). The body comes back marked <c>untrusted</c>.
    /// </summary>
    public Task<JsonNode?> RequestAsync(string run, string? provider = null, string? path = null, string? action = null, object? args = null, string? account = null, string? token = null, CancellationToken ct = default) =>
        _c.CallAsync(HttpMethod.Post, "/gateway/v1/accounts/request", new { run, provider, path, action, args, account }, As(token), null, ct);
}
