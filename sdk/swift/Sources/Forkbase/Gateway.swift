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

/// People's linked accounts (Google, Microsoft, GitHub, Slack) through the gateway's OAuth connections. Each call takes
/// the client's service key (`userId` names the person) or, with `token`, a person's access token for their own.
public struct Accounts: Sendable {
    let client: Forkbase

    private func auth(_ token: String?) -> Forkbase.Auth? {
        token.map { Forkbase.Auth(bearer: $0, apikey: client.key) }
    }

    /// Starts linking: `{url}` to send the person's browser to; the provider sends it back to `redirectTo`.
    public func link(_ provider: String, userId: String? = nil, scopes: [String]? = nil, redirectTo: String? = nil, token: String? = nil) async throws -> JSONValue {
        let body = object([("provider", .string(provider)), ("user_id", userId.map { .string($0) }), ("scopes", scopes.map { JSONValue($0) }), ("redirect_to", redirectTo.map { .string($0) })])
        return try await client.call("POST", "/gateway/v1/accounts/link", body: body, auth: auth(token))
    }

    public func list(userId: String? = nil, provider: String? = nil, token: String? = nil) async throws -> [JSONValue] {
        let v = try await client.call("GET", "/gateway/v1/accounts" + queryString([("user_id", userId), ("provider", provider)]), auth: auth(token))
        return v["accounts"].arrayValue ?? []
    }

    public func get(_ id: String, token: String? = nil) async throws -> JSONValue {
        try await client.call("GET", "/gateway/v1/accounts/\(enc(id))", auth: auth(token))
    }

    /// Revokes the provider's token where it can, and forgets the account.
    @discardableResult
    public func unlink(_ id: String, token: String? = nil) async throws -> JSONValue {
        try await client.call("DELETE", "/gateway/v1/accounts/\(enc(id))", auth: auth(token))
    }

    /// One cheap call with the account: `{ok, account, detail}`.
    public func test(_ id: String, token: String? = nil) async throws -> JSONValue {
        try await client.call("POST", "/gateway/v1/accounts/\(enc(id))/test", auth: auth(token))
    }

    /// A read with the run's person's account: `path` on `provider`, or a typed read (`action`
    /// `google.calendar.list_events` with `args`). The body comes back marked `untrusted`.
    public func request(_ run: String, provider: String? = nil, path: String? = nil, action: String? = nil, args: JSONValue? = nil, account: String? = nil, token: String? = nil) async throws -> JSONValue {
        let body = object([
            ("run", .string(run)), ("provider", provider.map { .string($0) }), ("path", path.map { .string($0) }),
            ("action", action.map { .string($0) }), ("args", args), ("account", account.map { .string($0) }),
        ])
        return try await client.call("POST", "/gateway/v1/accounts/request", body: body, auth: auth(token))
    }
}
