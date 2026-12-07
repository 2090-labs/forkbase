import Foundation

/// Whom or what a memory is about: at least one key. A search, list or profile sees the memories whose scope holds
/// every key it gives.
public struct MemoryScope: Codable, Sendable, Hashable {
    /// The person it is about.
    public var userId: String?
    /// A conversation or session.
    public var thread: String?
    public var agent: String?
    public var app: String?

    public init(userId: String? = nil, thread: String? = nil, agent: String? = nil, app: String? = nil) {
        self.userId = userId
        self.thread = thread
        self.agent = agent
        self.app = app
    }

    enum CodingKeys: String, CodingKey {
        case thread, agent, app
        case userId = "user_id"
    }

    var pairs: [(String, String?)] { [("user_id", userId), ("thread", thread), ("agent", agent), ("app", app)] }
    var json: JSONValue { object(pairs.map { ($0.0, $0.1.map { JSONValue.string($0) }) }) }
}

/// A memory: one fact.
public struct MemoryItem: Decodable, Sendable, Hashable {
    public let id: String
    public let content: String
    public let scope: MemoryScope
    public let kind: String?
    public let source: String?
    public let tags: [String]
    public let entities: [String]
    public let importance: Double
    /// `active` or `forgotten`.
    public let status: String
    /// Why it was forgotten.
    public let reason: String?
    public let createdAt: Int64
    public let updatedAt: Int64
    /// In search results: the fused score.
    public let score: Double?
    /// In search results: `text_rank`, `vector_rank`, `similarity`, `recency`, `importance`, `entities_matched`;
    /// `staged` for a run's own memory.
    public let signals: JSONValue?

    enum CodingKeys: String, CodingKey {
        case id, content, scope, kind, source, tags, entities, importance, status, reason, score, signals
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        content = try c.decodeIfPresent(String.self, forKey: .content) ?? ""
        scope = try c.decodeIfPresent(MemoryScope.self, forKey: .scope) ?? MemoryScope()
        kind = try c.decodeIfPresent(String.self, forKey: .kind)
        source = try c.decodeIfPresent(String.self, forKey: .source)
        tags = try c.decodeIfPresent([String].self, forKey: .tags) ?? []
        entities = try c.decodeIfPresent([String].self, forKey: .entities) ?? []
        importance = try c.decodeIfPresent(Double.self, forKey: .importance) ?? 0.5
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "active"
        reason = try c.decodeIfPresent(String.self, forKey: .reason)
        createdAt = try c.decodeIfPresent(Int64.self, forKey: .createdAt) ?? 0
        updatedAt = try c.decodeIfPresent(Int64.self, forKey: .updatedAt) ?? 0
        score = try c.decodeIfPresent(Double.self, forKey: .score)
        signals = try c.decodeIfPresent(JSONValue.self, forKey: .signals)
    }
}

/// A near memory, as `add` lists them.
public struct MemoryNear: Decodable, Sendable, Hashable {
    public let id: String
    public let content: String?
    public let score: Double?
    public let similarity: Double?
}

/// What `Memory.add` did.
public struct MemoryAdded: Decodable, Sendable, Hashable {
    public let written: Bool
    public let memory: MemoryItem?
    public let version: Int?
    /// The nearest memories of the same scope.
    public let near: [MemoryNear]
    /// `add`, `update:<id>` (a near memory says much the same: change that one) or `duplicate:<id>`.
    public let suggestion: String
    /// In a run: the change waits for the run to merge.
    public let staged: Bool

    enum CodingKeys: String, CodingKey { case written, memory, version, near, suggestion, staged }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        written = try c.decodeIfPresent(Bool.self, forKey: .written) ?? false
        memory = try c.decodeIfPresent(MemoryItem.self, forKey: .memory)
        version = try c.decodeIfPresent(Int.self, forKey: .version)
        near = try c.decodeIfPresent([MemoryNear].self, forKey: .near) ?? []
        suggestion = try c.decodeIfPresent(String.self, forKey: .suggestion) ?? "add"
        staged = try c.decodeIfPresent(Bool.self, forKey: .staged) ?? false
    }
}

/// One version in a memory's history.
public struct MemoryVersion: Decodable, Sendable, Hashable {
    public let version: Int
    /// `added`, `updated`, `forgotten`, `restored` or `deleted`.
    public let op: String
    public let memory: MemoryItem?
    /// The run whose merge made it, if any.
    public let run: String?
    public let actor: String?
    public let at: Int64
}

/// A page of memories, newest first; pass `next` as `before` for the next page.
public struct MemoryPage: Decodable, Sendable, Hashable {
    public let memories: [MemoryItem]
    public let next: Int64?
}

/// `/memory/v1`: facts an agent learns about people and work, found again later, corrected and forgotten, each
/// change a version. `fb.memory` acts with the client's key (service key: everything; an agent's `fba_` token:
/// reads); `run.memory` acts as the run, whose adds, changes and forgets are staged until the run merges.
public struct Memory: Sendable {
    let client: Forkbase
    let run: Run?

    private func auth() throws -> Forkbase.Auth? {
        guard let run else { return nil }
        guard let t = run.token else {
            throw ForkbaseError(status: 0, code: "no_token", message: "run.memory: this run has no token (a run from agents.run has one)")
        }
        return .token(t)
    }

    private func call(_ method: String, _ path: String, body: JSONValue? = nil) async throws -> JSONValue {
        try await client.call(method, "/memory/v1" + path, body: body, auth: try auth())
    }

    private func call<T: Decodable>(_ type: T.Type, _ method: String, _ path: String, body: JSONValue? = nil) async throws -> T {
        try decodeModel(T.self, try await call(method, path, body: body))
    }

    /// Remembers one fact. `dedup`: `add` (default), `skip` (only if no near memory says the same) or `check`
    /// (write nothing, only say what it would do).
    @discardableResult
    public func add(
        _ content: String, scope: MemoryScope, kind: String? = nil, source: String? = nil, tags: [String]? = nil, entities: [String]? = nil,
        importance: Double? = nil, embedding: [Double]? = nil, dedup: String? = nil
    ) async throws -> MemoryAdded {
        let body = object([
            ("content", .string(content)), ("scope", scope.json), ("kind", kind.map { .string($0) }), ("source", source.map { .string($0) }),
            ("tags", tags.map { JSONValue($0) }), ("entities", entities.map { JSONValue($0) }), ("importance", importance.map { JSONValue($0) }),
            ("embedding", embedding.map { .array($0.map { .number($0) }) }), ("dedup", dedup.map { .string($0) }),
        ])
        return try await call(MemoryAdded.self, "POST", "/memories", body: body)
    }

    /// The best memories for `query` (words) and/or `embedding` in a scope, best first, each with a score and
    /// signals. `since`, `until` and `asOf` are milliseconds since 1970.
    public func search(
        _ query: String? = nil, scope: MemoryScope, embedding: [Double]? = nil, k: Int? = nil, tags: [String]? = nil, entities: [String]? = nil,
        kind: String? = nil, since: Int64? = nil, until: Int64? = nil, minImportance: Double? = nil, includeForgotten: Bool = false, asOf: Int64? = nil
    ) async throws -> [MemoryItem] {
        let body = object([
            ("query", query.map { .string($0) }), ("scope", scope.json), ("embedding", embedding.map { .array($0.map { .number($0) }) }),
            ("k", k.map { JSONValue($0) }), ("tags", tags.map { JSONValue($0) }), ("entities", entities.map { JSONValue($0) }),
            ("kind", kind.map { .string($0) }), ("since", since.map { .number(Double($0)) }), ("until", until.map { .number(Double($0)) }),
            ("min_importance", minImportance.map { JSONValue($0) }), ("include_forgotten", includeForgotten ? .bool(true) : nil),
            ("as_of", asOf.map { .number(Double($0)) }),
        ])
        return try decodeModel([MemoryItem].self, try await call("POST", "/search", body: body)["memories"])
    }

    /// A scope's active memories, most important first.
    public func profile(_ scope: MemoryScope, kind: String? = nil, limit: Int? = nil, asOf: Int64? = nil) async throws -> [MemoryItem] {
        let q = queryString(scope.pairs + [("kind", kind), ("limit", limit.map(String.init)), ("as_of", asOf.map(String.init))])
        return try decodeModel([MemoryItem].self, try await call("GET", "/profile" + q)["memories"])
    }

    /// A scope's memories, newest first.
    public func list(
        _ scope: MemoryScope = MemoryScope(), kind: String? = nil, limit: Int? = nil, before: Int64? = nil, includeForgotten: Bool = false, asOf: Int64? = nil
    ) async throws -> MemoryPage {
        let q = queryString(
            scope.pairs + [
                ("kind", kind), ("limit", limit.map(String.init)), ("before", before.map(String.init)),
                ("include_forgotten", includeForgotten ? "true" : nil), ("as_of", asOf.map(String.init)),
            ])
        return try await call(MemoryPage.self, "GET", "/memories" + q)
    }

    /// One memory (as it was at `asOf`, when given).
    public func get(_ id: String, asOf: Int64? = nil) async throws -> MemoryItem {
        try await call(MemoryItem.self, "GET", "/memories/\(enc(id))" + queryString([("as_of", asOf.map(String.init))]))
    }

    /// Changes a memory's fields (its scope stays). Answers the memory as it is now (as the run sees it, in a run).
    @discardableResult
    public func update(
        _ id: String, content: String? = nil, embedding: [Double]? = nil, tags: [String]? = nil, entities: [String]? = nil, importance: Double? = nil,
        kind: String? = nil, source: String? = nil
    ) async throws -> MemoryItem? {
        let body = object([
            ("content", content.map { .string($0) }), ("embedding", embedding.map { .array($0.map { .number($0) }) }), ("tags", tags.map { JSONValue($0) }),
            ("entities", entities.map { JSONValue($0) }), ("importance", importance.map { JSONValue($0) }), ("kind", kind.map { .string($0) }),
            ("source", source.map { .string($0) }),
        ])
        let v = try await call("PATCH", "/memories/\(enc(id))", body: body)
        return v["memory"].isNull ? nil : try decodeModel(MemoryItem.self, v["memory"])
    }

    /// Hides a memory from searches, lists and profiles (kept in history, restorable); `hard` deletes it.
    @discardableResult
    public func forget(_ id: String, reason: String? = nil, hard: Bool = false) async throws -> JSONValue {
        try await call("POST", "/memories/\(enc(id))/forget", body: object([("reason", reason.map { .string($0) }), ("hard", hard ? .bool(true) : nil)]))
    }

    /// Brings back `version`'s content and fields; with no version, makes a forgotten memory active again.
    @discardableResult
    public func restore(_ id: String, version: Int? = nil) async throws -> MemoryItem? {
        let v = try await call("POST", "/memories/\(enc(id))/restore", body: object([("version", version.map { JSONValue($0) })]))
        return v["memory"].isNull ? nil : try decodeModel(MemoryItem.self, v["memory"])
    }

    /// Every version, newest first (service key).
    public func history(_ id: String, limit: Int? = nil) async throws -> [MemoryVersion] {
        let v = try await call("GET", "/memories/\(enc(id))/history" + queryString([("limit", limit.map(String.init))]))
        return try decodeModel([MemoryVersion].self, v["versions"])
    }

    /// Asks `model` (`connection/model`) for the durable facts in `messages` (`role`, `content`) and adds each: one
    /// answer a fact, `{content, written, suggestion, memory}`.
    public func extract(_ messages: [(role: String, content: String)], scope: MemoryScope, model: String, dedup: String? = nil) async throws -> [JSONValue] {
        let msgs = JSONValue.array(messages.map { .object(["role": .string($0.role), "content": .string($0.content)]) })
        let v = try await call("POST", "/extract", body: object([("messages", msgs), ("scope", scope.json), ("model", .string(model)), ("dedup", dedup.map { .string($0) })]))
        if case .array(let facts) = v["facts"] { return facts }
        return []
    }

    /// Erases everything remembered about a person, history included (service key).
    @discardableResult
    public func eraseUser(_ userId: String) async throws -> JSONValue {
        try await call("DELETE", "/users/\(enc(userId))")
    }

    /// The embedding model: `{model, dimension}`.
    public func settings() async throws -> JSONValue {
        try await call("GET", "/settings")
    }

    /// Sets the embedding model (`connection/model`, or nil for words only) and optionally its `dimension`.
    @discardableResult
    public func setSettings(model: String?, dimension: Int? = nil) async throws -> JSONValue {
        var o: [String: JSONValue] = ["model": JSONValue(model)]
        if let dimension { o["dimension"] = JSONValue(dimension) }
        return try await call("PUT", "/settings", body: .object(o))
    }
}
