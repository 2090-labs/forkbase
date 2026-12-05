import Foundation

/// A job: one invocation of a function.
public struct Job: Decodable, Sendable, Hashable {
    public let id: String
    public let function: String
    public let version: Int?
    /// `queued`, `running`, `succeeded`, `failed`, `cancelled`, ...
    public let status: String
    public let payload: JSONValue?
    public let result: JSONValue?
    public let error: String?
    public let attempts: Int?
    public let maxAttempts: Int?
    public let runAt: Int64?
    public let source: String?
    /// An agent function's run.
    public let run: String?
    /// `live`, `dry`, `eval` or `replay`.
    public let mode: String?
    public let createdAt: Int64?
    public let updatedAt: Int64?
    public let finishedAt: Int64?

    enum CodingKeys: String, CodingKey {
        case id, function, version, status, payload, result, error, attempts, source, run, mode
        case maxAttempts = "max_attempts"
        case runAt = "run_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
        case finishedAt = "finished_at"
    }
}

/// A function to deploy: `files` (or one `source` with `runtime`), and its limits.
public struct FunctionSpec: Sendable {
    public var name: String
    public var files: [String: String]?
    public var source: String?
    /// `node` or `python`, with `source`.
    public var runtime: String?
    public var entry: String?
    public var env: [String: String]?
    public var timeoutSeconds: Int?
    public var memoryMb: Int?
    public var maxAttempts: Int?
    public var concurrency: Int?
    /// An agent: its jobs work in a world of that agent's and propose when they end well.
    public var agent: String?
    /// Anything else the server takes (`http`, ...).
    public var extra: [String: JSONValue]

    public init(
        name: String, files: [String: String]? = nil, source: String? = nil, runtime: String? = nil, entry: String? = nil,
        env: [String: String]? = nil, timeoutSeconds: Int? = nil, memoryMb: Int? = nil, maxAttempts: Int? = nil,
        concurrency: Int? = nil, agent: String? = nil, extra: [String: JSONValue] = [:]
    ) {
        self.name = name
        self.files = files
        self.source = source
        self.runtime = runtime
        self.entry = entry
        self.env = env
        self.timeoutSeconds = timeoutSeconds
        self.memoryMb = memoryMb
        self.maxAttempts = maxAttempts
        self.concurrency = concurrency
        self.agent = agent
        self.extra = extra
    }

    var body: JSONValue {
        var o = object([
            ("name", .string(name)),
            ("files", files.map { .object($0.mapValues { .string($0) }) }),
            ("source", source.map { .string($0) }),
            ("runtime", runtime.map { .string($0) }),
            ("entry", entry.map { .string($0) }),
            ("env", env.map { .object($0.mapValues { .string($0) }) }),
            ("timeout_s", timeoutSeconds.map { JSONValue($0) }),
            ("memory_mb", memoryMb.map { JSONValue($0) }),
            ("max_attempts", maxAttempts.map { JSONValue($0) }),
            ("concurrency", concurrency.map { JSONValue($0) }),
            ("agent", agent.map { .string($0) }),
        ]).objectValue ?? [:]
        for (k, v) in extra { o[k] = v }
        return .object(o)
    }
}

/// How a job starts.
public struct InvokeOptions: Sendable {
    public var delaySeconds: Int?
    public var runAt: Date?
    public var idempotencyKey: String?
    /// Seconds, up to 60, to wait for the job to end before answering.
    public var wait: Int?
    /// `dry`: a trial of an agent function that can't merge (with `setup` and `checks`).
    public var mode: String?
    public var setup: JSONValue?
    public var checks: JSONValue?

    public init(delaySeconds: Int? = nil, runAt: Date? = nil, idempotencyKey: String? = nil, wait: Int? = nil, mode: String? = nil, setup: JSONValue? = nil, checks: JSONValue? = nil) {
        self.delaySeconds = delaySeconds
        self.runAt = runAt
        self.idempotencyKey = idempotencyKey
        self.wait = wait
        self.mode = mode
        self.setup = setup
        self.checks = checks
    }
}

/// `/jobs/v1` (service key): functions, jobs, schedules and triggers.
public struct Jobs: Sendable {
    let client: Forkbase

    /// The runtimes this server found.
    public func runtimes() async throws -> JSONValue {
        try await client.call("GET", "/jobs/v1/runtimes")
    }

    /// Deploys a function; deploying a name again makes a new version.
    @discardableResult
    public func deploy(_ fn: FunctionSpec) async throws -> JSONValue {
        try await client.call("POST", "/jobs/v1/functions", body: fn.body)
    }

    public func functions() async throws -> [JSONValue] {
        try await client.call("GET", "/jobs/v1/functions")["functions"].arrayValue ?? []
    }

    public func function(_ name: String) async throws -> JSONValue {
        try await client.call("GET", "/jobs/v1/functions/\(enc(name))")
    }

    /// Changes a function's settings without new files.
    @discardableResult
    public func updateFunction(_ name: String, _ patch: JSONValue) async throws -> JSONValue {
        try await client.call("PATCH", "/jobs/v1/functions/\(enc(name))", body: patch)
    }

    @discardableResult
    public func deleteFunction(_ name: String) async throws -> JSONValue {
        try await client.call("DELETE", "/jobs/v1/functions/\(enc(name))")
    }

    /// Starts a job. With `wait`, the answer is the job as it ended (or as it is when the wait is over).
    @discardableResult
    public func invoke(_ name: String, payload: JSONValue = .null, _ options: InvokeOptions = InvokeOptions()) async throws -> Job {
        let body = object([
            ("payload", payload),
            ("delay_s", options.delaySeconds.map { JSONValue($0) }),
            ("run_at", options.runAt.map { JSONValue(Double(Int64($0.timeIntervalSince1970 * 1000))) }),
            ("idempotency_key", options.idempotencyKey.map { .string($0) }),
            ("mode", options.mode.map { .string($0) }),
            ("setup", options.setup),
            ("checks", options.checks),
        ])
        let path = "/jobs/v1/functions/\(enc(name))/invoke" + queryString([("wait", options.wait.map(String.init))])
        return try await client.call(Job.self, "POST", path, body: body, timeout: TimeInterval(max(120, (options.wait ?? 0) + 30)))
    }

    /// A job; `raw(_:)` has its attempts and steps too.
    public func get(_ id: String) async throws -> Job {
        try await client.call(Job.self, "GET", "/jobs/v1/jobs/\(enc(id))")
    }

    /// A job as the server shows it, with every attempt (and the end of its output) and its steps.
    public func raw(_ id: String) async throws -> JSONValue {
        try await client.call("GET", "/jobs/v1/jobs/\(enc(id))")
    }

    /// Jobs, newest first.
    public func list(function: String? = nil, status: String? = nil, before: Int64? = nil, limit: Int? = nil) async throws -> [Job] {
        let q = queryString([("function", function), ("status", status), ("before", before.map(String.init)), ("limit", limit.map(String.init))])
        return try decodeModel([Job].self, try await client.call("GET", "/jobs/v1/jobs" + q)["jobs"])
    }

    @discardableResult
    public func cancel(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/jobs/v1/jobs/\(enc(id))/cancel")
    }

    @discardableResult
    public func retry(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/jobs/v1/jobs/\(enc(id))/retry")
    }

    /// Runs a past job again as a trial, by its run, and compares it with the original.
    public func replay(run: String, version: Int? = nil, function: String? = nil, checks: JSONValue? = nil, wait: Int? = nil) async throws -> JSONValue {
        let body = object([("run", .string(run)), ("version", version.map { JSONValue($0) }), ("function", function.map { .string($0) }), ("checks", checks)])
        return try await client.call("POST", "/jobs/v1/replay" + queryString([("wait", wait.map(String.init))]), body: body, timeout: TimeInterval(max(120, (wait ?? 0) + 30)))
    }

    /// A cron schedule (UTC) for a function: `"*/5 * * * *"`, `"@daily"`, `"@every 10m"`.
    @discardableResult
    public func schedule(_ function: String, cron: String, payload: JSONValue = .null) async throws -> JSONValue {
        try await client.call("POST", "/jobs/v1/schedules", body: ["function": .string(function), "cron": .string(cron), "payload": payload])
    }

    public func schedules() async throws -> [JSONValue] {
        try await client.call("GET", "/jobs/v1/schedules")["schedules"].arrayValue ?? []
    }

    @discardableResult
    public func deleteSchedule(_ id: String) async throws -> JSONValue {
        try await client.call("DELETE", "/jobs/v1/schedules/\(enc(id))")
    }

    /// Starts a schedule's job now.
    @discardableResult
    public func runSchedule(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/jobs/v1/schedules/\(enc(id))/run")
    }

    /// A trigger: `{"function", "table" | "event", "ops"?, ...}` (see the Jobs docs).
    @discardableResult
    public func createTrigger(_ trigger: JSONValue) async throws -> JSONValue {
        try await client.call("POST", "/jobs/v1/triggers", body: trigger)
    }

    public func triggers() async throws -> [JSONValue] {
        try await client.call("GET", "/jobs/v1/triggers")["triggers"].arrayValue ?? []
    }

    @discardableResult
    public func deleteTrigger(_ id: String) async throws -> JSONValue {
        try await client.call("DELETE", "/jobs/v1/triggers/\(enc(id))")
    }
}
