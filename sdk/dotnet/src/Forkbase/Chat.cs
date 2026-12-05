using System.Runtime.CompilerServices;
using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary>A message in a chat thread.</summary>
public sealed record ChatMessage
{
    public required string Id { get; init; }
    public required string ThreadId { get; init; }
    public long Seq { get; init; }
    /// <summary><c>user</c> or <c>assistant</c>.</summary>
    public required string Role { get; init; }
    public string Content { get; init; } = "";
    /// <summary>An assistant message's: <c>working</c>, <c>done</c>, <c>held</c>, <c>rejected</c>, <c>failed</c>, <c>expired</c>.</summary>
    public required string Status { get; init; }
    public string? JobId { get; init; }
    public string? RunId { get; init; }
    public string? Error { get; init; }
    public long CreatedAt { get; init; }
    public long UpdatedAt { get; init; }
}

/// <summary>A thread with a declared agent; <see cref="Messages"/> when read one at a time.</summary>
public sealed record ChatThread
{
    public required string Id { get; init; }
    public required string Agent { get; init; }
    public required string UserId { get; init; }
    public string? Title { get; init; }
    public long CreatedAt { get; init; }
    public long UpdatedAt { get; init; }
    public List<ChatMessage>? Messages { get; init; }
}

/// <summary>The person's message and the agent's reply (<c>working</c> until the turn ends).</summary>
public sealed record ChatSent
{
    public required ChatMessage Message { get; init; }
    public required ChatMessage Reply { get; init; }
}

/// <summary>One event of a streamed turn.</summary>
public abstract record ChatEvent;

/// <summary>First: the person's message and the reply, <c>working</c>.</summary>
public sealed record ChatMessageEvent(ChatSent Sent) : ChatEvent;

/// <summary>What the model said at a step (a step's whole text).</summary>
public sealed record ChatTextEvent(int Step, string Text) : ChatEvent;

/// <summary>A tool it called.</summary>
public sealed record ChatToolEvent(int Step, string Name, bool IsError) : ChatEvent;

/// <summary>Last: the reply as the turn left it (<c>done</c>, <c>held</c>, <c>failed</c>, ...).</summary>
public sealed record ChatDoneEvent(ChatMessage Reply) : ChatEvent;

/// <summary>An event this SDK doesn't know yet.</summary>
public sealed record ChatOtherEvent(string Name, JsonNode? Data) : ChatEvent;

/// <summary>Whom a chat call is for.</summary>
public abstract record ChatCaller
{
    ChatCaller() { }

    /// <summary>The signed-in person, by the client's <c>AccessToken</c> (with the anon key).</summary>
    public static ChatCaller Session { get; } = new SessionCaller();

    /// <summary>A person's access token (with the anon key).</summary>
    public static ChatCaller Token(string token) => new TokenCaller(token);

    /// <summary>One of your people, by id (with the service key).</summary>
    public static ChatCaller User(string userId) => new UserCaller(userId);

    internal sealed record SessionCaller : ChatCaller;
    internal sealed record TokenCaller(string AccessToken) : ChatCaller;
    internal sealed record UserCaller(string UserId) : ChatCaller;
}

/// <summary>
/// <c>/chat/v1</c>: threads with a declared agent whose file says <c>chat:</c>. Each turn runs as the person, held to
/// their rows, under the agent's merge policy.
/// </summary>
public sealed class Chat
{
    readonly ForkbaseClient _c;
    internal Chat(ForkbaseClient c) => _c = c;

    async ValueTask<Auth> AuthAsync(ChatCaller who, CancellationToken ct) => who switch
    {
        ChatCaller.TokenCaller t => new Auth(t.AccessToken, _c.Key),
        ChatCaller.UserCaller => new Auth(_c.Key, _c.Key),
        _ => new Auth(await _c.AccessTokenAsync(ct).ConfigureAwait(false) ?? _c.Key, _c.Key),
    };

    static string WithUser(string path, ChatCaller who) =>
        who is ChatCaller.UserCaller u ? path + (path.Contains('?') ? "&" : "?") + "user_id=" + Enc(u.UserId) : path;

    static JsonObject WithUser(JsonObject body, ChatCaller who)
    {
        if (who is ChatCaller.UserCaller u) body["user_id"] = u.UserId;
        return body;
    }

    /// <summary>Starts a thread with a declared agent.</summary>
    public async Task<ChatThread> CreateThreadAsync(string agent, string? title = null, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        return await _c.CallAsync<ChatThread>(HttpMethod.Post, "/chat/v1/threads", WithUser(Obj(("agent", agent), ("title", title)), who),
            await AuthAsync(who, ct).ConfigureAwait(false), null, ct).ConfigureAwait(false);
    }

    /// <summary>The person's threads, latest first.</summary>
    public async Task<IReadOnlyList<ChatThread>> ThreadsAsync(string? agent = null, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        var v = await _c.CallAsync(HttpMethod.Get, WithUser("/chat/v1/threads" + Query(("agent", agent)), who), null,
            await AuthAsync(who, ct).ConfigureAwait(false), null, ct).ConfigureAwait(false);
        return Decode<List<ChatThread>>(v?["threads"]);
    }

    /// <summary>A thread with its messages.</summary>
    public async Task<ChatThread> ThreadAsync(string id, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        return await _c.CallAsync<ChatThread>(HttpMethod.Get, WithUser($"/chat/v1/threads/{Enc(id)}", who), null,
            await AuthAsync(who, ct).ConfigureAwait(false), null, ct).ConfigureAwait(false);
    }

    /// <summary>Deletes a thread and its messages (its runs and jobs stay, as history).</summary>
    public async Task DeleteThreadAsync(string id, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        await _c.CallAsync(HttpMethod.Delete, WithUser($"/chat/v1/threads/{Enc(id)}", who), null, await AuthAsync(who, ct).ConfigureAwait(false), null, ct)
            .ConfigureAwait(false);
    }

    /// <summary>Sends a message and answers at once: the reply is <c>working</c>; read it from the thread later.</summary>
    public async Task<ChatSent> SendAsync(string threadId, string content, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        return await _c.CallAsync<ChatSent>(HttpMethod.Post, $"/chat/v1/threads/{Enc(threadId)}/messages", WithUser(Obj(("content", content)), who),
            await AuthAsync(who, ct).ConfigureAwait(false), null, ct).ConfigureAwait(false);
    }

    /// <summary>
    /// Sends a message and streams the turn: a <see cref="ChatMessageEvent"/>, then <see cref="ChatTextEvent"/>s and
    /// <see cref="ChatToolEvent"/>s as the agent works, a <see cref="ChatDoneEvent"/> last.
    /// </summary>
    /// <example>
    /// <code>
    /// await foreach (var e in fb.Chat.StreamAsync(threadId, "Archive last year's notes"))
    ///     if (e is ChatTextEvent t) Console.WriteLine(t.Text);
    /// </code>
    /// </example>
    public IAsyncEnumerable<ChatEvent> StreamAsync(string threadId, string content, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        return TurnAsync(HttpMethod.Post, $"/chat/v1/threads/{Enc(threadId)}/messages", WithUser(Obj(("content", content)), who), who, ct);
    }

    /// <summary>A reply's turn as a stream again (after a dropped connection).</summary>
    public IAsyncEnumerable<ChatEvent> ResumeAsync(string threadId, string replyId, ChatCaller? caller = null, CancellationToken ct = default)
    {
        var who = caller ?? ChatCaller.Session;
        return TurnAsync(HttpMethod.Get, WithUser($"/chat/v1/threads/{Enc(threadId)}/messages/{Enc(replyId)}/stream", who), null, who, ct);
    }

    async IAsyncEnumerable<ChatEvent> TurnAsync(HttpMethod method, string path, JsonObject? body, ChatCaller who, [EnumeratorCancellation] CancellationToken ct)
    {
        var auth = await AuthAsync(who, ct).ConfigureAwait(false);
        await foreach (var e in _c.EventsAsync(method, path, body, auth, ct).ConfigureAwait(false))
        {
            yield return Event(e);
            if (e.Name == "done") yield break;
        }
    }

    internal static ChatEvent Event(SseEvent e)
    {
        var d = e.Data as JsonObject;
        int Int(string k) => d?[k] is JsonValue v && v.TryGetValue<int>(out var i) ? i : 0;
        string Str(string k) => d?[k] is JsonValue v && v.TryGetValue<string>(out var s) ? s : "";
        return e.Name switch
        {
            "message" => new ChatMessageEvent(Decode<ChatSent>(e.Data)),
            "text" => new ChatTextEvent(Int("step"), Str("text")),
            "tool" => new ChatToolEvent(Int("step"), Str("name"), d?["is_error"] is JsonValue b && b.TryGetValue<bool>(out var x) && x),
            "done" => new ChatDoneEvent(Decode<ChatMessage>(e.Data)),
            "error" => throw new ForkbaseException(500, "stream", d is null ? e.Data?.ToString() ?? "stream error" : Str("message"), e.Data),
            _ => new ChatOtherEvent(e.Name, e.Data),
        };
    }
}
