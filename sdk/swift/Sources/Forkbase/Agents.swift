import Foundation

// MARK: - Models

/// An agent as `create` answers it: its `fba_` token is shown this once.
public struct CreatedAgent: Decodable, Sendable, Hashable {
    public let id: String
    public let name: String
    public let policy: String?
    public let token: String
}

/// An agent as `list` answers it.
public struct AgentInfo: Decodable, Sendable, Hashable {
    public let id: String
    public let name: String
    public let policy: String?
    public let disabled: Bool
    public let createdAt: Int64

    enum CodingKeys: String, CodingKey {
        case id, name, policy, disabled
        case createdAt = "created_at"
    }
}

/// A run as the server shows it.
public struct RunInfo: Decodable, Sendable, Hashable {
    public let id: String
    public internal(set) var status: String
    public let agentId: String?
    public let world: String?
    public let policy: String?
    public let intent: String?
    public let meta: JSONValue?
    /// How it ended: merged rows, a held run's reasons, a failure.
    public let outcome: JSONValue?
    public let decidedBy: String?
    /// `live`, `dry`, `eval` or `replay`.
    public let mode: String?
    /// What it queued for after the merge, or what was sent.
    public let actions: JSONValue?
    /// Its model calls: `calls`, `input_tokens`, `output_tokens`, `cost_usd`, ...
    public let usage: JSONValue?
    public let createdAt: Int64?
    public let updatedAt: Int64?
    public let expiresAt: Int64?
    /// Only when the run starts: its `fbr_` token and a Postgres URL to its world.
    public let token: String?
    public let databaseUrl: String?

    enum CodingKeys: String, CodingKey {
        case id, status, world, policy, intent, meta, outcome, mode, actions, usage, token
        case agentId = "agent_id"
        case decidedBy = "decided_by"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case expiresAt = "expires_at"
        case databaseUrl = "database_url"
    }
}

/// What one SQL call in a run's world answered: a result per statement.
public struct SqlResult: Sendable, Hashable {
    public struct Statement: Sendable, Hashable {
        public let columns: [String]
        public let rows: [[JSONValue]]
        /// The statement's whole result, as the engine gave it.
        public let raw: JSONValue
    }

    public let statements: [Statement]
    /// The whole answer.
    public let raw: JSONValue

    /// The last statement's columns.
    public var columns: [String] { statements.last?.columns ?? [] }
    /// The last statement's rows, each a list of values in `columns` order.
    public var rows: [[JSONValue]] { statements.last?.rows ?? [] }
    /// The last statement's rows as objects keyed by column.
    public var records: [[String: JSONValue]] {
        let cols = columns
        return rows.map { row in
            var o: [String: JSONValue] = [:]
            for (i, c) in cols.enumerated() where i < row.count { o[c] = row[i] }
            return o
        }
    }

    init(_ v: JSONValue) {
        raw = v
        func statement(_ s: JSONValue) -> Statement {
            let cols = (s["columns"].arrayValue ?? []).map { $0.stringValue ?? $0.description }
            let rows: [[JSONValue]] = (s["rows"].arrayValue ?? []).map { r in
                if let a = r.arrayValue { return a }
                if let o = r.objectValue { return cols.map { o[$0] ?? .null } }
                return [r]
            }
            return Statement(columns: cols, rows: rows, raw: s)
        }
        if let list = v["results"].arrayValue {
            statements = list.map(statement)
        } else if !v["columns"].isNull || !v["rows"].isNull {
            statements = [statement(v)]
        } else {
            statements = []
        }
    }
}

/// What `propose()` answered. It never throws for these three: read `status`.
public struct ProposeOutcome: Sendable, Hashable {
    /// `merged`, `held` (a person reviews it) or `conflict` (the data changed under it; start a new run). A trial
    /// (`dry`, `eval`, `replay`) answers `discarded` with its verdict.
    public let status: String
    /// The whole answer: `merged`, `reasons`, `version`, `conflicts`, a trial's `would` and `checks`.
    public let raw: JSONValue

    public var isMerged: Bool { status == "merged" }
    public var isHeld: Bool { status == "held" }
    public var isConflict: Bool { status == "conflict" }
    /// Why a policy held it (as the server words it).
    public var reasons: String? {
        let r = raw["reasons"]
        if let s = r.stringValue { return s }
        if let a = r.arrayValue { return a.map { $0.stringValue ?? $0.description }.joined(separator: "; ") }
        return nil
    }
    /// A conflict's code: `conflict`, or `stale_reads` when rows the run read changed.
    public var conflictCode: String? { isConflict ? raw["code"].stringValue : nil }
}

/// A page of a run's ledger, oldest first; `next` is the entry to page after, when there may be more.
public struct LedgerPage: Decodable, Sendable, Hashable {
    public let run: String
    public let entries: [JSONValue]
    public let next: String?
}

/// A webhook. Its `secret` (to check `forkbase-signature`) is shown when it is made.
public struct Webhook: Decodable, Sendable, Hashable {
    public let id: String
    public let url: String
    public let events: [String]
    public let secret: String?
    public let createdAt: Int64?

    enum CodingKeys: String, CodingKey {
        case id, url, events, secret
        case createdAt = "created_at"
    }
}

/// Something that happened to a run (`run.merged`, `run.held`, `effect.slack.post`, ...).
public struct AgentEvent: Decodable, Sendable, Hashable {
    public let id: String
    public let type: String
    public let run: String?
    public let data: JSONValue
    public let createdAt: Int64

    enum CodingKeys: String, CodingKey {
        case id, type, run, data
        case createdAt = "created_at"
    }
}

/// How a run starts.
public struct RunOptions: Sendable {
    /// With the service key: whose run it is.
    public var agent: String?
    public var ttlSeconds: Int?
    public var meta: JSONValue?
    /// A signed-in person's access token: the run's changes merge only if that person could make them under RLS.
    public var actAs: String?
    /// With the service key: a merge policy for this run instead of the agent's.
    public var policy: String?
    /// With the service key: the run reads and changes only rows whose `column` holds `value`.
    public var tenant: (column: String, value: String)?
    /// `dry` or `eval` for a trial that can't merge; `live` (the default) otherwise.
    public var mode: String?
    /// A trial's setup: `{"sql": ..., "rows": [...]}`.
    public var setup: JSONValue?
    /// A trial's checks: `[{"name": ..., "sql": ...}]`.
    public var checks: JSONValue?

    public init(
        agent: String? = nil, ttlSeconds: Int? = nil, meta: JSONValue? = nil, actAs: String? = nil, policy: String? = nil,
        tenant: (column: String, value: String)? = nil, mode: String? = nil, setup: JSONValue? = nil, checks: JSONValue? = nil
    ) {
        self.agent = agent
        self.ttlSeconds = ttlSeconds
        self.meta = meta
        self.actAs = actAs
        self.policy = policy
        self.tenant = tenant
        self.mode = mode
        self.setup = setup
        self.checks = checks
    }

    func body(intent: String) -> JSONValue {
        object([
            ("intent", .string(intent)),
            ("agent", agent.map { .string($0) }),
            ("ttl_seconds", ttlSeconds.map { JSONValue($0) }),
            ("meta", meta),
            ("act_as", actAs.map { ["user_token": .string($0)] }),
            ("policy", policy.map { .string($0) }),
            ("tenant", tenant.map { ["column": .string($0.column), "value": .string($0.value)] }),
            ("mode", mode.map { .string($0) }),
            ("setup", setup),
            ("checks", checks),
        ])
    }
}

// MARK: - Run

/// A run: a world of its own where an agent reads and writes; nothing reaches the data until `propose()`.
public final class Run: @unchecked Sendable {
    let client: Forkbase
    private let lock = NSLock()
    private var _info: RunInfo
    /// The run's `fbr_` token, when this client started it. Its calls use it.
    public let token: String?
    /// A Postgres URL to the run's world, when this client started it: any Postgres driver works there.
    public let databaseUrl: String?

    init(client: Forkbase, info: RunInfo, token: String? = nil, databaseUrl: String? = nil) {
        self.client = client
        self._info = info
        self.token = token ?? info.token
        self.databaseUrl = databaseUrl ?? info.databaseUrl
    }

    public var id: String { info.id }
    public var status: String { info.status }
    /// The run as last read.
    public var info: RunInfo {
        lock.lock()
        defer { lock.unlock() }
        return _info
    }

    /// Changes the run as last read, under the lock (a plain function: locks aren't held across awaits).
    private func update(_ change: (inout RunInfo) -> Void) {
        lock.lock()
        defer { lock.unlock() }
        change(&_info)
    }

    private var auth: Forkbase.Auth? { token.map { .token($0) } }
    private var base: String { "/agents/v1/runs/\(enc(id))" }

    /// Memory as this run: its adds, changes and forgets are staged and merge with it.
    public var memory: Memory { Memory(client: client, run: self) }

    /// SQL in this run's world.
    @discardableResult
    public func sql(_ query: String, _ params: [JSONValue] = []) async throws -> SqlResult {
        SqlResult(try await client.call("POST", base + "/sql", body: ["sql": .string(query), "params": .array(params)], auth: auth))
    }

    /// The rows this run inserted, updated and deleted. `view`: `rows` (default), `summary` or `sql`.
    public func changes(view: String? = nil, limit: Int? = nil) async throws -> JSONValue {
        try await client.call("GET", base + "/changes" + queryString([("view", view), ("limit", limit.map(String.init))]), auth: auth)
    }

    /// The run's steps, oldest first.
    public func ledger(after: String? = nil, limit: Int? = nil) async throws -> LedgerPage {
        try await client.call(LedgerPage.self, "GET", base + "/ledger" + queryString([("after", after), ("limit", limit.map(String.init))]), auth: auth)
    }

    /// What the run changed, kept when it was proposed (rows with before and after, effects, a trial's verdict).
    public func snapshot() async throws -> JSONValue {
        try await client.call("GET", base + "/snapshot", auth: auth)
    }

    /// Counts a model call the run made elsewhere in its spend and budget. Without `costUsd`, the price table's.
    @discardableResult
    public func reportUsage(model: String, inputTokens: Int = 0, outputTokens: Int = 0, costUsd: Double? = nil) async throws -> JSONValue {
        let body = object([
            ("model", .string(model)), ("input_tokens", JSONValue(inputTokens)), ("output_tokens", JSONValue(outputTokens)),
            ("cost_usd", costUsd.map { JSONValue($0) }),
        ])
        return try await client.call("POST", base + "/usage", body: body, auth: auth)
    }

    /// Asks to merge: `merged`, `held` or `conflict` (never thrown). Anything else, such as 403 when an `actAs`
    /// person may not make these changes, throws.
    public func propose() async throws -> ProposeOutcome {
        let path = base + "/propose"
        let (status, v) = try await client.raw("POST", path, auth: auth)
        if status == 409 {
            var o = v?.objectValue ?? [:]
            o["code"] = o["code"] ?? "conflict"
            o["status"] = "conflict"
            return ProposeOutcome(status: "conflict", raw: .object(o))
        }
        guard (200..<300).contains(status) else { throw ForkbaseError.from(method: "POST", path: path, status: status, body: v) }
        let raw = v ?? .null
        let outcome = ProposeOutcome(status: raw["status"].stringValue ?? "unknown", raw: raw)
        update { $0.status = outcome.status }
        return outcome
    }

    /// Drops the world and everything in it.
    @discardableResult
    public func discard() async throws -> JSONValue {
        try await client.call("POST", base + "/discard", auth: auth)
    }

    /// Reads the run again (status, outcome, usage).
    @discardableResult
    public func refresh() async throws -> RunInfo {
        let i = try await client.call(RunInfo.self, "GET", base, auth: auth)
        update { $0 = i }
        return i
    }
}

// MARK: - Agents

/// `/agents/v1`: agents, their runs, reviews, webhooks and policies.
public struct Agents: Sendable {
    let client: Forkbase

    /// Makes an agent (service key). Its `fba_` token is in the answer, shown once.
    public func create(_ name: String, policy: String? = nil) async throws -> CreatedAgent {
        try await client.call(CreatedAgent.self, "POST", "/agents/v1/agents", body: object([("name", .string(name)), ("policy", policy.map { .string($0) })]))
    }

    /// Every agent (service key).
    public func list() async throws -> [AgentInfo] {
        try decodeModel([AgentInfo].self, try await client.call("GET", "/agents/v1/agents")["agents"])
    }

    /// Turns an agent off: its token stops working (service key).
    @discardableResult
    public func disable(_ name: String) async throws -> JSONValue {
        try await client.call("DELETE", "/agents/v1/agents/\(enc(name))")
    }

    /// Starts a run. With the service key, `options.agent` names whose run it is.
    public func run(_ intent: String, _ options: RunOptions = RunOptions()) async throws -> Run {
        let info = try await client.call(RunInfo.self, "POST", "/agents/v1/runs", body: options.body(intent: intent))
        return Run(client: client, info: info)
    }

    /// Runs `body` in a new run, then proposes it; if `body` throws, discards the run and throws again.
    public func withRun<T: Sendable>(
        _ intent: String, _ options: RunOptions = RunOptions(), _ body: (Run) async throws -> T
    ) async throws -> (result: T, outcome: ProposeOutcome) {
        let r = try await self.run(intent, options)
        let result: T
        do {
            result = try await body(r)
        } catch {
            _ = try? await r.discard()
            throw error
        }
        return (result, try await r.propose())
    }

    /// A run by its id.
    public func get(_ id: String) async throws -> Run {
        Run(client: client, info: try await client.call(RunInfo.self, "GET", "/agents/v1/runs/\(enc(id))"))
    }

    /// Runs, newest first (an agent's token sees its own).
    public func listRuns(status: String? = nil, limit: Int? = nil) async throws -> [RunInfo] {
        let v = try await client.call("GET", "/agents/v1/runs" + queryString([("status", status), ("limit", limit.map(String.init))]))
        return try decodeModel([RunInfo].self, v["runs"])
    }

    /// Merges a held run, exactly what was held (service key: a person's decision, not an agent's).
    @discardableResult
    public func approve(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/agents/v1/runs/\(enc(id))/approve")
    }

    /// Rejects a held run; nothing merges (service key).
    @discardableResult
    public func reject(_ id: String, reason: String? = nil) async throws -> JSONValue {
        try await client.call("POST", "/agents/v1/runs/\(enc(id))/reject", body: object([("reason", reason.map { .string($0) })]))
    }

    /// Puts back what a merged run changed; `skipChanged` leaves rows changed since (service key).
    @discardableResult
    public func undo(_ id: String, skipChanged: Bool = false) async throws -> JSONValue {
        try await client.call("POST", "/agents/v1/runs/\(enc(id))/undo", body: ["skip_changed": .bool(skipChanged)])
    }

    /// Two runs' snapshots, row by row; `ignore` leaves out columns (`col` or `table.col`).
    public func compare(_ a: String, _ b: String, ignore: [String] = []) async throws -> JSONValue {
        try await client.call("GET", "/agents/v1/compare" + queryString([("a", a), ("b", b), ("ignore", ignore.isEmpty ? nil : ignore.joined(separator: ","))]))
    }

    /// Events, oldest first, after a time in ms (service key).
    public func events(after: Int64? = nil, run: String? = nil, limit: Int? = nil) async throws -> [AgentEvent] {
        let v = try await client.call("GET", "/agents/v1/events" + queryString([("after", after.map(String.init)), ("run", run), ("limit", limit.map(String.init))]))
        return try decodeModel([AgentEvent].self, v["events"])
    }

    /// A webhook for events (names, `run.*`, `effect.*` or `*`). Its `secret` is in the answer, shown once.
    public func createWebhook(url: String, events: [String]) async throws -> Webhook {
        try await client.call(Webhook.self, "POST", "/agents/v1/webhooks", body: ["url": .string(url), "events": JSONValue(events)])
    }

    public func webhooks() async throws -> [Webhook] {
        try decodeModel([Webhook].self, try await client.call("GET", "/agents/v1/webhooks")["webhooks"])
    }

    @discardableResult
    public func deleteWebhook(_ id: String) async throws -> JSONValue {
        try await client.call("DELETE", "/agents/v1/webhooks/\(enc(id))")
    }

    /// Every merge policy with its rules (service key).
    public func policies() async throws -> JSONValue {
        try await client.call("GET", "/agents/v1/policies")
    }

    /// Writes `policies/<name>.toml` and applies it at once.
    @discardableResult
    public func savePolicy(_ name: String, toml: String) async throws -> JSONValue {
        try await client.call("PUT", "/agents/v1/policies/\(enc(name))", body: ["toml": .string(toml)])
    }

    @discardableResult
    public func deletePolicy(_ name: String) async throws -> JSONValue {
        try await client.call("DELETE", "/agents/v1/policies/\(enc(name))")
    }

    /// Whether an open or held run would merge on its own under a policy (by `name`) or a policy file's text
    /// (`toml`): `{run, merges, broken}`.
    public func checkPolicy(run: String, name: String? = nil, toml: String? = nil) async throws -> JSONValue {
        try await client.call("POST", "/agents/v1/policies/check", body: object([("run", .string(run)), ("name", name.map { .string($0) }), ("toml", toml.map { .string($0) })]))
    }

    /// Each agent's model spend a UTC day at a time (service key).
    public func spend(days: Int? = nil) async throws -> JSONValue {
        try await client.call("GET", "/agents/v1/spend" + queryString([("days", days.map(String.init))]))
    }
}
