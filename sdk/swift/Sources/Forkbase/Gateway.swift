import Foundation

/// `/gateway/v1` (service key): the connections Forkbase keeps keys for, and the actions runs send after a merge.
public struct Gateway: Sendable {
    let client: Forkbase

    /// Every connection with what uses it (never its secret).
    public func connections() async throws -> [JSONValue] {
        try await client.call("GET", "/gateway/v1/connections")["connections"].arrayValue ?? []
    }

    public func connection(_ name: String) async throws -> JSONValue {
        try await client.call("GET", "/gateway/v1/connections/\(enc(name))")
    }

    /// Makes a connection: `{"name", "kind", ...}` (see the Gateway docs). Its secret is sealed on the server.
    @discardableResult
    public func createConnection(_ connection: JSONValue) async throws -> JSONValue {
        try await client.call("POST", "/gateway/v1/connections", body: connection)
    }

    @discardableResult
    public func updateConnection(_ name: String, _ patch: JSONValue) async throws -> JSONValue {
        try await client.call("PATCH", "/gateway/v1/connections/\(enc(name))", body: patch)
    }

    /// Deletes a connection; `force` even while something uses it.
    public func deleteConnection(_ name: String, force: Bool = false) async throws {
        _ = try await client.call("DELETE", "/gateway/v1/connections/\(enc(name))" + queryString([("force", force ? "true" : nil)]))
    }

    /// One cheap call through the connection: `{ok, detail}`.
    public func testConnection(_ name: String) async throws -> JSONValue {
        try await client.call("POST", "/gateway/v1/connections/\(enc(name))/test")
    }

    /// Actions, newest first; `status`: `pending`, `running`, `done`, `failed`, `dismissed`, `cancelled`.
    public func actions(status: String? = nil, run: String? = nil, limit: Int? = nil) async throws -> [JSONValue] {
        let v = try await client.call("GET", "/gateway/v1/actions" + queryString([("status", status), ("run", run), ("limit", limit.map(String.init))]))
        return v["actions"].arrayValue ?? []
    }

    /// Sends a failed action again, its tries started over.
    @discardableResult
    public func retryAction(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/gateway/v1/actions/\(enc(id))/retry")
    }

    /// Sets a failed action aside.
    @discardableResult
    public func dismissAction(_ id: String) async throws -> JSONValue {
        try await client.call("POST", "/gateway/v1/actions/\(enc(id))/dismiss")
    }
}
