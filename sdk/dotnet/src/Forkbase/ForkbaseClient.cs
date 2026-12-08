using System.Net.Http.Headers;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Forkbase;

/// <summary>Options for a <see cref="ForkbaseClient"/>.</summary>
public sealed class ForkbaseClientOptions
{
    /// <summary>
    /// The HTTP client to use. Without one, the client makes its own (with no overall timeout: each call has its
    /// own). A client you pass should have a long <c>Timeout</c> (or <c>Timeout.InfiniteTimeSpan</c>): chat turns
    /// stream for up to 10 minutes.
    /// </summary>
    public HttpClient? HttpClient { get; init; }

    /// <summary>
    /// Gives the signed-in person's access token for chat calls made as them, for example
    /// <c>_ =&gt; ValueTask.FromResult(supabase.Auth.CurrentSession?.AccessToken)</c>.
    /// </summary>
    public Func<CancellationToken, ValueTask<string?>>? AccessToken { get; init; }

    /// <summary>Headers sent with every call.</summary>
    public IReadOnlyDictionary<string, string>? Headers { get; init; }
}

/// <summary>
/// A client for a Forkbase server's own APIs: agents' runs, jobs, chat, evals, vectors and the gateway.
/// Tables, auth, storage and realtime speak Supabase's APIs: use supabase-csharp for them, pointed at the same URL.
/// </summary>
/// <example>
/// <code>
/// var fb = new ForkbaseClient("https://api.myapp.com", serviceKey);
/// var (_, outcome) = await fb.Agents.WithRunAsync("close stale carts", run =&gt;
///     run.SqlAsync("update carts set closed = true where updated_at &lt; now() - interval '30 days'"));
/// </code>
/// </example>
public sealed class ForkbaseClient : IDisposable
{
    internal static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web)
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull,
    };

    static readonly TimeSpan DefaultTimeout = TimeSpan.FromSeconds(120);
    static readonly TimeSpan StreamTimeout = TimeSpan.FromSeconds(660);

    readonly HttpClient _http;
    readonly bool _ownsHttp;
    readonly Func<CancellationToken, ValueTask<string?>>? _accessToken;
    readonly IReadOnlyDictionary<string, string> _headers;

    /// <summary>The server, without a trailing slash.</summary>
    public string Url { get; }

    /// <summary>The service key, an agent's <c>fba_</c> token, or the anon key.</summary>
    public string Key { get; }

    /// <summary><c>/agents/v1</c>: agents, their runs, reviews, webhooks and policies.</summary>
    public Agents Agents { get; }

    /// <summary><c>/jobs/v1</c>: functions, jobs, schedules and triggers.</summary>
    public Jobs Jobs { get; }

    /// <summary><c>/chat/v1</c>: threads with declared agents.</summary>
    public Chat Chat { get; }

    /// <summary><c>/evals/v1</c>: eval suites run on the server.</summary>
    public Evals Evals { get; }

    /// <summary><c>/vectors/v1</c>: vector collections.</summary>
    public Vectors Vectors { get; }

    /// <summary><c>/gateway/v1</c>: connections and actions.</summary>
    public Gateway Gateway { get; }

    /// <summary>Memory: facts agents learn about people and work.</summary>
    public Memory Memory { get; }

    /// <summary>People's linked accounts (Google, Microsoft, GitHub, Slack).</summary>
    public Accounts Accounts { get; }

    /// <param name="url">The server's URL.</param>
    /// <param name="key">The service key, an agent's <c>fba_</c> token, or the anon key.</param>
    /// <param name="options">The HTTP client, the person's access token, extra headers.</param>
    public ForkbaseClient(string url, string key, ForkbaseClientOptions? options = null)
    {
        if (string.IsNullOrWhiteSpace(url)) throw new ArgumentException("the server's URL", nameof(url));
        if (string.IsNullOrEmpty(key)) throw new ArgumentException("a key (service_role, an agent's fba_ token, or anon for chat)", nameof(key));
        Url = url.TrimEnd('/');
        Key = key;
        _ownsHttp = options?.HttpClient is null;
        _http = options?.HttpClient ?? new HttpClient { Timeout = Timeout.InfiniteTimeSpan };
        _accessToken = options?.AccessToken;
        _headers = options?.Headers ?? new Dictionary<string, string>();
        Agents = new Agents(this);
        Jobs = new Jobs(this);
        Chat = new Chat(this);
        Evals = new Evals(this);
        Vectors = new Vectors(this);
        Gateway = new Gateway(this);
        Memory = new Memory(this);
        Accounts = new Accounts(this);
    }

    /// <summary>Any route, with the client's key: <c>await fb.RequestAsync(HttpMethod.Get, "/platform/v1/project")</c>.</summary>
    public Task<JsonNode?> RequestAsync(HttpMethod method, string path, object? body = null, CancellationToken ct = default) =>
        CallAsync(method, path, body, null, null, ct);

    /// <summary>Disposes the HTTP client when this client made it.</summary>
    public void Dispose()
    {
        if (_ownsHttp) _http.Dispose();
    }

    // ---- internals ---------------------------------------------------------------------------------------------

    /// <summary>Who a call is made as: a bearer token, and the <c>apikey</c> header (none for <c>fb..</c> tokens).</summary>
    internal readonly record struct Auth(string Bearer, string? ApiKey)
    {
        public static Auth Token(string t) => new(t, t.StartsWith("fb", StringComparison.Ordinal) ? null : t);
    }

    internal async ValueTask<string?> AccessTokenAsync(CancellationToken ct) => _accessToken is null ? null : await _accessToken(ct).ConfigureAwait(false);

    HttpRequestMessage Make(HttpMethod method, string path, object? body, Auth auth, string? accept)
    {
        var r = new HttpRequestMessage(method, Url + path);
        foreach (var (k, v) in _headers) r.Headers.TryAddWithoutValidation(k, v);
        r.Headers.Authorization = new AuthenticationHeaderValue("Bearer", auth.Bearer);
        if (auth.ApiKey is not null) r.Headers.TryAddWithoutValidation("apikey", auth.ApiKey);
        if (accept is not null) r.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue(accept));
        if (body is not null)
        {
            var text = body is JsonNode n ? n.ToJsonString(Json) : JsonSerializer.Serialize(body, body.GetType(), Json);
            r.Content = new StringContent(text, Encoding.UTF8, "application/json");
        }
        return r;
    }

    /// <summary>Sends a call: the status and the body (JSON, a string when it isn't JSON, null when empty).</summary>
    internal async Task<(int Status, JsonNode? Body)> RawAsync(HttpMethod method, string path, object? body, Auth? auth, TimeSpan? timeout, CancellationToken ct)
    {
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cts.CancelAfter(timeout ?? DefaultTimeout);
        using var req = Make(method, path, body, auth ?? Auth.Token(Key), null);
        using var res = await _http.SendAsync(req, cts.Token).ConfigureAwait(false);
        var text = await res.Content.ReadAsStringAsync(cts.Token).ConfigureAwait(false);
        return ((int)res.StatusCode, Parse(text));
    }

    /// <summary>Sends a call and answers its body; a non-2xx answer throws <see cref="ForkbaseException"/>.</summary>
    internal async Task<JsonNode?> CallAsync(HttpMethod method, string path, object? body, Auth? auth, TimeSpan? timeout, CancellationToken ct)
    {
        var (status, v) = await RawAsync(method, path, body, auth, timeout, ct).ConfigureAwait(false);
        if (status is < 200 or >= 300) throw ForkbaseException.From(method.Method, path, status, v);
        return v;
    }

    /// <summary><see cref="CallAsync"/>, decoded as <typeparamref name="T"/>.</summary>
    internal async Task<T> CallAsync<T>(HttpMethod method, string path, object? body, Auth? auth, TimeSpan? timeout, CancellationToken ct) =>
        Decode<T>(await CallAsync(method, path, body, auth, timeout, ct).ConfigureAwait(false));

    internal Task<JsonNode?> GetAsync(string path, CancellationToken ct) => CallAsync(HttpMethod.Get, path, null, null, null, ct);
    internal Task<T> GetAsync<T>(string path, CancellationToken ct) => CallAsync<T>(HttpMethod.Get, path, null, null, null, ct);
    internal Task<JsonNode?> PostAsync(string path, object? body, CancellationToken ct) => CallAsync(HttpMethod.Post, path, body, null, null, ct);
    internal Task<T> PostAsync<T>(string path, object? body, CancellationToken ct) => CallAsync<T>(HttpMethod.Post, path, body, null, null, ct);
    internal Task<JsonNode?> DeleteAsync(string path, CancellationToken ct) => CallAsync(HttpMethod.Delete, path, null, null, null, ct);

    /// <summary>A list member of an answer, decoded.</summary>
    internal async Task<IReadOnlyList<T>> ListAsync<T>(string path, string member, CancellationToken ct)
    {
        var v = await GetAsync(path, ct).ConfigureAwait(false);
        return Decode<List<T>>(v?[member]);
    }

    /// <summary>Opens a server-sent event stream; a non-2xx answer throws <see cref="ForkbaseException"/>.</summary>
    internal async IAsyncEnumerable<SseEvent> EventsAsync(HttpMethod method, string path, object? body, Auth auth, [EnumeratorCancellation] CancellationToken ct)
    {
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cts.CancelAfter(StreamTimeout);
        using var req = Make(method, path, body, auth, "text/event-stream");
        using var res = await _http.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, cts.Token).ConfigureAwait(false);
        if (!res.IsSuccessStatusCode)
        {
            var text = await res.Content.ReadAsStringAsync(cts.Token).ConfigureAwait(false);
            throw ForkbaseException.From(method.Method, path, (int)res.StatusCode, Parse(text));
        }
        using var stream = await res.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false);
        using var reader = new StreamReader(stream, Encoding.UTF8);
        var name = "message";
        var data = new StringBuilder();
        while (await reader.ReadLineAsync(cts.Token).ConfigureAwait(false) is { } line)
        {
            if (line.Length == 0)
            {
                if (data.Length > 0) yield return new SseEvent(name, Parse(data.ToString()) ?? JsonValue.Create(data.ToString()));
                name = "message";
                data.Clear();
            }
            else if (line.StartsWith(':')) continue; // a comment (keep-alive)
            else if (line.StartsWith("event:", StringComparison.Ordinal)) name = line[6..].Trim();
            else if (line.StartsWith("data:", StringComparison.Ordinal))
            {
                var v = line[5..];
                if (v.StartsWith(' ')) v = v[1..];
                if (data.Length > 0) data.Append('\n');
                data.Append(v);
            }
        }
        if (data.Length > 0) yield return new SseEvent(name, Parse(data.ToString()) ?? JsonValue.Create(data.ToString()));
    }

    internal static JsonNode? Parse(string text)
    {
        if (string.IsNullOrWhiteSpace(text)) return null;
        try
        {
            return JsonNode.Parse(text);
        }
        catch (JsonException)
        {
            return JsonValue.Create(text);
        }
    }

    /// <summary>A model out of a JSON value; a shape that doesn't fit throws a <c>bad_response</c> error.</summary>
    internal static T Decode<T>(JsonNode? v)
    {
        try
        {
            var t = v is null ? default : v.Deserialize<T>(Json);
            if (t is null) throw new JsonException("the answer is empty");
            return t;
        }
        catch (Exception e) when (e is JsonException or InvalidOperationException or FormatException)
        {
            throw new ForkbaseException(0, "bad_response", $"the server's answer isn't a {typeof(T).Name}: {e.Message}", v);
        }
    }

    /// <summary>Percent-encodes a path segment or a query value.</summary>
    internal static string Enc(string s) => Uri.EscapeDataString(s);

    /// <summary><c>?a=1&amp;b=2</c> from the pairs that have a value ("" when none do).</summary>
    internal static string Query(params (string Key, object? Value)[] pairs)
    {
        var parts = pairs.Where(p => p.Value is not null).Select(p => $"{p.Key}={Enc(Convert.ToString(p.Value, System.Globalization.CultureInfo.InvariantCulture)!)}").ToList();
        return parts.Count == 0 ? "" : "?" + string.Join("&", parts);
    }

    /// <summary>Any value as a JSON node of its own (a node passed in is copied, so it can be used again).</summary>
    internal static JsonNode? ToNode(object? v) => v switch
    {
        null => null,
        JsonNode n => n.DeepClone(),
        _ => JsonSerializer.SerializeToNode(v, v.GetType(), Json),
    };

    /// <summary>A JSON object from the pairs that have a value.</summary>
    internal static JsonObject Obj(params (string Key, object? Value)[] pairs)
    {
        var o = new JsonObject();
        foreach (var (k, v) in pairs)
        {
            if (v is null) continue;
            o[k] = ToNode(v);
        }
        return o;
    }
}

internal readonly record struct SseEvent(string Name, JsonNode? Data);
