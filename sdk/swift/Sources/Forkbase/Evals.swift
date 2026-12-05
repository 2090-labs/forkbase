import Foundation

/// A run of an eval suite on the server.
public struct EvalRun: Decodable, Sendable, Hashable {
    public let id: String
    public let suite: String
    public let function: String
    public let version: Int?
    /// `running`, `passed`, `failed`, `stopped`, `error` or `interrupted`.
    public let status: String
    public let total: Int
    public let passed: Int
    public let failed: Int
    public let skipped: Int
    public let costUsd: Double?
    public let error: String?
    public let startedBy: String?
    public let startedAt: Int64
    public let endedAt: Int64?
    /// Each case's result, when the run is read on its own.
    public let results: [EvalCaseResult]?

    enum CodingKeys: String, CodingKey {
        case id, suite, function, version, status, total, passed, failed, skipped, error, results
        case costUsd = "cost_usd"
        case startedBy = "started_by"
        case startedAt = "started_at"
        case endedAt = "ended_at"
    }
}

/// One case of an eval run.
public struct EvalCaseResult: Decodable, Sendable, Hashable {
    public let idx: Int
    public let name: String
    /// `pending`, `running`, `passed`, `failed` or `skipped`.
    public let status: String
    public let passed: Int
    public let repeats: Int
    public let failures: [JSONValue]
    public let jobs: [JSONValue]
    /// Its trials' run ids.
    public let runs: [JSONValue]
    public let costUsd: Double?
    public let seconds: Double

    enum CodingKeys: String, CodingKey {
        case idx, name, status, passed, repeats, failures, jobs, runs, seconds
        case costUsd = "cost_usd"
    }
}

/// A suite, with its latest runs.
public struct EvalSuite: Decodable, Sendable, Hashable {
    public let name: String
    public let function: String
    public let cases: Int
    public let updatedBy: String?
    public let updatedAt: Int64
    public let runs: [EvalRun]

    enum CodingKeys: String, CodingKey {
        case name, function, cases, runs
        case updatedBy = "updated_by"
        case updatedAt = "updated_at"
    }
}

/// `/evals/v1`: eval suites kept and run on the server (service key; members by role).
public struct Evals: Sendable {
    let client: Forkbase

    /// Every suite with its last 12 runs.
    public func suites() async throws -> [EvalSuite] {
        try decodeModel([EvalSuite].self, try await client.call("GET", "/evals/v1/suites")["suites"])
    }

    /// One suite: its file (`body`), its cases (`case_list`) and its runs.
    public func suite(_ name: String) async throws -> JSONValue {
        try await client.call("GET", "/evals/v1/suites/\(enc(name))")
    }

    /// Saves a suite from its TOML text; it is checked as it is saved.
    @discardableResult
    public func save(_ name: String, toml: String) async throws -> JSONValue {
        try await client.call("PUT", "/evals/v1/suites/\(enc(name))", body: ["body": .string(toml)])
    }

    /// Deletes a suite and its runs.
    public func delete(_ name: String) async throws {
        _ = try await client.call("DELETE", "/evals/v1/suites/\(enc(name))")
    }

    /// Starts a run of a suite (against the deployed code, or a version); it answers at once, `running`.
    public func start(_ suite: String, version: Int? = nil) async throws -> EvalRun {
        try await client.call(EvalRun.self, "POST", "/evals/v1/suites/\(enc(suite))/runs", body: object([("version", version.map { JSONValue($0) })]))
    }

    /// Runs, newest first.
    public func runs(suite: String? = nil, limit: Int? = nil) async throws -> [EvalRun] {
        let v = try await client.call("GET", "/evals/v1/runs" + queryString([("suite", suite), ("limit", limit.map(String.init))]))
        return try decodeModel([EvalRun].self, v["runs"])
    }

    /// A run with each case's result.
    public func run(_ id: String) async throws -> EvalRun {
        try await client.call(EvalRun.self, "GET", "/evals/v1/runs/\(enc(id))")
    }

    /// No more cases start; the one in progress ends first.
    @discardableResult
    public func stop(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/evals/v1/runs/\(enc(id))/stop")
    }

    /// Two runs case by case: `summary` (`fixed`, `broken`, `changed_outcomes`) and `cases`.
    public func compare(_ a: String, _ b: String, ignore: [String] = []) async throws -> JSONValue {
        try await client.call("GET", "/evals/v1/compare" + queryString([("a", a), ("b", b), ("ignore", ignore.isEmpty ? nil : ignore.joined(separator: ","))]))
    }

    /// Polls a run until it is no longer `running` (every `interval` seconds, up to `timeout`).
    public func waitFor(_ id: String, interval: Double = 2, timeout: Double = 1800) async throws -> EvalRun {
        let end = Date().addingTimeInterval(timeout)
        while true {
            let r = try await run(id)
            if r.status != "running" && r.status != "stopping" { return r }
            if Date() >= end {
                throw ForkbaseError(status: 0, code: "timeout", message: "eval run \(id) is still \(r.status) after \(Int(timeout)) s")
            }
            try await Task.sleep(nanoseconds: UInt64(interval * 1_000_000_000))
        }
    }
}
