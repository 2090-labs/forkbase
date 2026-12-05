using System.Text.Json.Nodes;

namespace Forkbase;

/// <summary>
/// A failed call: the HTTP status, and the server's <c>code</c> and <c>message</c> (<c>{"code", "message"}</c>, or
/// Supabase's <c>{"error", "message"}</c>). <see cref="Body"/> is everything the server answered.
/// </summary>
public sealed class ForkbaseException : Exception
{
    /// <summary>The HTTP status (0 when the answer couldn't be read).</summary>
    public int Status { get; }

    /// <summary>The server's error code: <c>forbidden</c>, <c>not_found</c>, <c>conflict</c>, <c>busy</c>, ...</summary>
    public string Code { get; }

    /// <summary>Everything the server answered.</summary>
    public JsonNode? Body { get; }

    /// <summary>A failed call.</summary>
    public ForkbaseException(int status, string code, string message, JsonNode? body = null) : base(message)
    {
        Status = status;
        Code = code;
        Body = body;
    }

    internal static ForkbaseException From(string method, string path, int status, JsonNode? body)
    {
        var o = body as JsonObject;
        string? Str(string k) => o?[k] is JsonValue v && v.TryGetValue<string>(out var s) ? s : null;
        var code = Str("code") ?? Str("error") ?? "error";
        var said = Str("message") ?? Str("error_description") ?? (body is JsonValue bv && bv.TryGetValue<string>(out var t) ? t : "");
        return new ForkbaseException(status, code, $"{method} {path}: {status} {said}".Trim(), body);
    }

    /// <inheritdoc/>
    public override string ToString() => $"ForkbaseException({Status} {Code}): {Message}";
}
