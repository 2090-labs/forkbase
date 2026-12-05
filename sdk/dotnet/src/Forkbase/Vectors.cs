using System.Text.Json.Nodes;
using static Forkbase.ForkbaseClient;

namespace Forkbase;

/// <summary>A vector collection.</summary>
public sealed record VectorCollection
{
    public required string Name { get; init; }
    public int Dimension { get; init; }
    /// <summary><c>cosine</c>, <c>l2</c> or <c>inner_product</c>.</summary>
    public required string Metric { get; init; }
    /// <summary><c>connection/model</c> that embeds text, if any.</summary>
    public string? Model { get; init; }
    /// <summary><c>vector</c> (pgvector) or <c>array</c> (<c>real[]</c>, searched without an index).</summary>
    public string? Storage { get; init; }
    public bool Indexed { get; init; }
    public string? Table { get; init; }
    /// <summary>How many items it holds (in lists).</summary>
    public long? Items { get; init; }
    public long? CreatedAt { get; init; }
    public string? CreatedBy { get; init; }
}

/// <summary>Every collection, and whether the database has pgvector.</summary>
public sealed record VectorCollections
{
    public required List<VectorCollection> Collections { get; init; }
    public bool Pgvector { get; init; }
}

/// <summary>An item to add or replace: <see cref="Content"/> is embedded by the collection's model when <see cref="Embedding"/> is null.</summary>
public sealed record VectorItemInput
{
    public string? Id { get; init; }
    public string? Content { get; init; }
    public object? Metadata { get; init; }
    public IReadOnlyList<double>? Embedding { get; init; }

    internal JsonObject Body() => Obj(("id", Id), ("content", Content), ("metadata", Metadata), ("embedding", Embedding));
}

/// <summary>An item; <see cref="Distance"/> and <see cref="Similarity"/> when it comes from a query.</summary>
public sealed record VectorItem
{
    public required string Id { get; init; }
    public string? Content { get; init; }
    public JsonNode? Metadata { get; init; }
    public long? CreatedAt { get; init; }
    public List<double>? Embedding { get; init; }
    public double? Distance { get; init; }
    /// <summary><c>cosine</c> and <c>inner_product</c> only.</summary>
    public double? Similarity { get; init; }
}

/// <summary>A page of items, newest first, and how many there are.</summary>
public sealed record VectorItemPage
{
    public required List<VectorItem> Items { get; init; }
    public long Total { get; init; }
}

/// <summary>What an upsert stored: the ids, and how many texts were embedded.</summary>
public sealed record VectorUpsert
{
    public required List<string> Ids { get; init; }
    public int Embedded { get; init; }
}

/// <summary>A search: a <see cref="Text"/> (embedded by the collection's model) or an <see cref="Embedding"/>.</summary>
public sealed record VectorQuery
{
    public string? Text { get; init; }
    public IReadOnlyList<double>? Embedding { get; init; }
    /// <summary>How many items, 1 to 100 (10).</summary>
    public int? K { get; init; }
    /// <summary>A JSON object the items' metadata must contain.</summary>
    public object? Filter { get; init; }
    public double? MaxDistance { get; init; }
    public bool IncludeEmbedding { get; init; }
}

/// <summary><c>/vectors/v1</c> (service key; dashboard members read and query).</summary>
public sealed class Vectors
{
    readonly ForkbaseClient _c;
    internal Vectors(ForkbaseClient c) => _c = c;

    string Col(string name) => $"/vectors/v1/collections/{Enc(name)}";

    /// <summary>Makes a collection; <paramref name="model"/> (<c>connection/model</c>) embeds text sent without an embedding.</summary>
    public Task<VectorCollection> CreateCollectionAsync(string name, int dimension, string? metric = null, string? model = null, CancellationToken ct = default) =>
        _c.PostAsync<VectorCollection>("/vectors/v1/collections", Obj(("name", name), ("dimension", dimension), ("metric", metric), ("model", model)), ct);

    /// <summary>Every collection, and whether the database has pgvector.</summary>
    public Task<VectorCollections> CollectionsAsync(CancellationToken ct = default) => _c.GetAsync<VectorCollections>("/vectors/v1/collections", ct);

    /// <summary>One collection.</summary>
    public Task<VectorCollection> CollectionAsync(string name, CancellationToken ct = default) => _c.GetAsync<VectorCollection>(Col(name), ct);

    /// <summary>Deletes a collection with all its items.</summary>
    public Task DeleteCollectionAsync(string name, CancellationToken ct = default) => _c.DeleteAsync(Col(name), ct);

    /// <summary>Adds items (up to 500 a call); an item with an id already there is replaced.</summary>
    public Task<VectorUpsert> UpsertAsync(string collection, IEnumerable<VectorItemInput> items, CancellationToken ct = default) =>
        _c.PostAsync<VectorUpsert>(Col(collection) + "/items", new JsonObject { ["items"] = new JsonArray(items.Select(i => (JsonNode?)i.Body()).ToArray()) }, ct);

    /// <summary>A page of items, newest first.</summary>
    public Task<VectorItemPage> ItemsAsync(string collection, int? limit = null, int? offset = null, bool includeEmbedding = false, CancellationToken ct = default) =>
        _c.GetAsync<VectorItemPage>(Col(collection) + "/items" + Query(("limit", limit), ("offset", offset), ("include", includeEmbedding ? "embedding" : null)), ct);

    /// <summary>One item.</summary>
    public Task<VectorItem> ItemAsync(string collection, string id, CancellationToken ct = default) => _c.GetAsync<VectorItem>($"{Col(collection)}/items/{Enc(id)}", ct);

    /// <summary>Deletes one item.</summary>
    public Task DeleteItemAsync(string collection, string id, CancellationToken ct = default) => _c.DeleteAsync($"{Col(collection)}/items/{Enc(id)}", ct);

    /// <summary>The items nearest to a text or an embedding, nearest first.</summary>
    public async Task<IReadOnlyList<VectorItem>> QueryAsync(string collection, VectorQuery query, CancellationToken ct = default)
    {
        if ((query.Text is null) == (query.Embedding is null)) throw new ArgumentException("give Text or Embedding, one of them", nameof(query));
        var body = Obj(("text", query.Text), ("embedding", query.Embedding), ("k", query.K), ("filter", query.Filter), ("max_distance", query.MaxDistance),
            ("include_embedding", query.IncludeEmbedding ? (object?)true : null));
        var v = await _c.PostAsync(Col(collection) + "/query", body, ct).ConfigureAwait(false);
        return Decode<List<VectorItem>>(v?["items"]);
    }

    /// <summary>The <paramref name="k"/> items nearest to a text.</summary>
    public Task<IReadOnlyList<VectorItem>> QueryAsync(string collection, string text, int? k = null, object? filter = null, CancellationToken ct = default) =>
        QueryAsync(collection, new VectorQuery { Text = text, K = k, Filter = filter }, ct);
}
