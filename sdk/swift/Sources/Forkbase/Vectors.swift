import Foundation

/// A vector collection.
public struct VectorCollection: Decodable, Sendable, Hashable {
    public let name: String
    public let dimension: Int
    /// `cosine`, `l2` or `inner_product`.
    public let metric: String
    /// `connection/model` that embeds text, if any.
    public let model: String?
    /// `vector` (pgvector) or `array` (`real[]`, searched without an index).
    public let storage: String
    public let indexed: Bool
    public let table: String
    /// How many items it holds (in lists).
    public let items: Int?
    public let createdAt: Int64?
    public let createdBy: String?

    enum CodingKeys: String, CodingKey {
        case name, dimension, metric, model, storage, indexed, table, items
        case createdAt = "created_at"
        case createdBy = "created_by"
    }
}

/// Every collection, and whether the database has pgvector.
public struct VectorCollections: Decodable, Sendable, Hashable {
    public let collections: [VectorCollection]
    public let pgvector: Bool
}

/// An item to add or replace: `content` is embedded by the collection's model when `embedding` is nil.
public struct VectorItemInput: Sendable, Hashable {
    public var id: String?
    public var content: String?
    public var metadata: JSONValue?
    public var embedding: [Double]?

    public init(id: String? = nil, content: String? = nil, metadata: JSONValue? = nil, embedding: [Double]? = nil) {
        self.id = id
        self.content = content
        self.metadata = metadata
        self.embedding = embedding
    }

    var json: JSONValue {
        object([
            ("id", id.map { .string($0) }),
            ("content", content.map { .string($0) }),
            ("metadata", metadata),
            ("embedding", embedding.map { .array($0.map { .number($0) }) }),
        ])
    }
}

/// An item; `distance` and `similarity` when it comes from a query.
public struct VectorItem: Decodable, Sendable, Hashable {
    public let id: String
    public let content: String?
    public let metadata: JSONValue?
    public let createdAt: Int64?
    public let embedding: [Double]?
    public let distance: Double?
    /// `cosine` and `inner_product` only.
    public let similarity: Double?

    enum CodingKeys: String, CodingKey {
        case id, content, metadata, embedding, distance, similarity
        case createdAt = "created_at"
    }
}

/// A page of items, newest first, and how many there are.
public struct VectorItemPage: Decodable, Sendable, Hashable {
    public let items: [VectorItem]
    public let total: Int
}

/// What an upsert stored: the ids, and how many texts were embedded.
public struct VectorUpsert: Decodable, Sendable, Hashable {
    public let ids: [String]
    public let embedded: Int
}

/// What to search near: a text (embedded by the collection's model) or an embedding.
public enum VectorQueryInput: Sendable, Hashable {
    case text(String)
    case embedding([Double])
}

/// `/vectors/v1` (service key; dashboard members read and query).
public struct Vectors: Sendable {
    let client: Forkbase

    /// Makes a collection; `model` (`connection/model`) embeds text sent without an embedding.
    public func createCollection(_ name: String, dimension: Int, metric: String? = nil, model: String? = nil) async throws -> VectorCollection {
        let body = object([("name", .string(name)), ("dimension", JSONValue(dimension)), ("metric", metric.map { .string($0) }), ("model", model.map { .string($0) })])
        return try await client.call(VectorCollection.self, "POST", "/vectors/v1/collections", body: body)
    }

    public func collections() async throws -> VectorCollections {
        try await client.call(VectorCollections.self, "GET", "/vectors/v1/collections")
    }

    public func collection(_ name: String) async throws -> VectorCollection {
        try await client.call(VectorCollection.self, "GET", "/vectors/v1/collections/\(enc(name))")
    }

    /// Deletes a collection with all its items.
    public func deleteCollection(_ name: String) async throws {
        _ = try await client.call("DELETE", "/vectors/v1/collections/\(enc(name))")
    }

    /// Adds items (up to 500 a call); an item with an id already there is replaced.
    @discardableResult
    public func upsert(_ collection: String, _ items: [VectorItemInput]) async throws -> VectorUpsert {
        try await client.call(VectorUpsert.self, "POST", "/vectors/v1/collections/\(enc(collection))/items", body: ["items": .array(items.map(\.json))])
    }

    /// A page of items, newest first.
    public func items(_ collection: String, limit: Int? = nil, offset: Int? = nil, includeEmbedding: Bool = false) async throws -> VectorItemPage {
        let q = queryString([("limit", limit.map(String.init)), ("offset", offset.map(String.init)), ("include", includeEmbedding ? "embedding" : nil)])
        return try await client.call(VectorItemPage.self, "GET", "/vectors/v1/collections/\(enc(collection))/items" + q)
    }

    public func item(_ collection: String, id: String) async throws -> VectorItem {
        try await client.call(VectorItem.self, "GET", "/vectors/v1/collections/\(enc(collection))/items/\(enc(id))")
    }

    public func deleteItem(_ collection: String, id: String) async throws {
        _ = try await client.call("DELETE", "/vectors/v1/collections/\(enc(collection))/items/\(enc(id))")
    }

    /// The `k` items nearest to a text or an embedding, nearest first. `filter` is a JSON object their metadata must
    /// contain.
    public func query(
        _ collection: String, _ near: VectorQueryInput, k: Int? = nil, filter: JSONValue? = nil, maxDistance: Double? = nil, includeEmbedding: Bool = false
    ) async throws -> [VectorItem] {
        var pairs: [(String, JSONValue?)] = [("k", k.map { JSONValue($0) }), ("filter", filter), ("max_distance", maxDistance.map { JSONValue($0) })]
        switch near {
        case .text(let t): pairs.append(("text", .string(t)))
        case .embedding(let e): pairs.append(("embedding", .array(e.map { .number($0) })))
        }
        if includeEmbedding { pairs.append(("include_embedding", true)) }
        let v = try await client.call("POST", "/vectors/v1/collections/\(enc(collection))/query", body: object(pairs))
        return try decodeModel([VectorItem].self, v["items"])
    }
}
