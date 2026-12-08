import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// A client for a Forkbase server's own APIs: agents' runs, jobs, chat, evals, vectors and the gateway.
///
/// Tables, auth, storage and realtime speak Supabase's APIs: use supabase-swift for them, pointed at the same URL,
/// and hand its session's access token to `accessToken` so chat calls run as the signed-in person.
///
/// ```swift
/// let fb = Forkbase(url: URL(string: "https://api.myapp.com")!, key: serviceKey)
/// let (_, outcome) = try await fb.agents.withRun("close stale carts") { run in
///     try await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
/// }
/// ```
public final class Forkbase: Sendable {
    /// The server, without a trailing slash.
    public let url: String
    /// The key: the service key (servers only), an agent's `fba_` token, or the anon key (chat as a person).
    public let key: String
    let accessToken: (@Sendable () async throws -> String?)?
    let headers: [String: String]
    let transport: HTTPTransport

    public var agents: Agents { Agents(client: self) }
    public var jobs: Jobs { Jobs(client: self) }
    public var chat: Chat { Chat(client: self) }
    public var evals: Evals { Evals(client: self) }
    public var vectors: Vectors { Vectors(client: self) }
    public var gateway: Gateway { Gateway(client: self) }
    public var memory: Memory { Memory(client: self, run: nil) }
    public var accounts: Accounts { Accounts(client: self) }

    /// - Parameters:
    ///   - url: the server's URL.
    ///   - key: the service key, an agent's `fba_` token, or the anon key.
    ///   - accessToken: the signed-in person's access token, asked for on each chat call (for example
    ///     `{ try await supabase.auth.session.accessToken }`).
    ///   - headers: sent with every call.
    ///   - transport: how calls reach the server (`URLSessionTransport` by default).
    public init(
        url: URL,
        key: String,
        accessToken: (@Sendable () async throws -> String?)? = nil,
        headers: [String: String] = [:],
        transport: HTTPTransport = URLSessionTransport()
    ) {
        precondition(!key.isEmpty, "Forkbase: a key (service_role, an agent's fba_ token, or anon for chat)")
        var u = url.absoluteString
        while u.hasSuffix("/") { u.removeLast() }
        self.url = u
        self.key = key
        self.accessToken = accessToken
        self.headers = headers
        self.transport = transport
    }

    /// Any route, with the client's key: `try await fb.request("GET", "/platform/v1/project")`.
    @discardableResult
    public func request(_ method: String, _ path: String, body: JSONValue? = nil) async throws -> JSONValue {
        try await call(method, path, body: body)
    }

    // ---- internals -------------------------------------------------------------------------------------------

    /// Who a call is made as: a bearer token, and the `apikey` header to send (none for Forkbase's own `fb..`
    /// tokens).
    struct Auth {
        var bearer: String
        var apikey: String?

        /// The key or token as both, as the agents' and jobs' routes take it.
        static func token(_ t: String) -> Auth {
            Auth(bearer: t, apikey: t.hasPrefix("fb") ? nil : t)
        }
    }

    func makeRequest(_ method: String, _ path: String, body: JSONValue?, auth: Auth, accept: String? = nil, timeout: TimeInterval = 120) throws -> URLRequest {
        guard let u = URL(string: url + path) else {
            throw ForkbaseError(status: 0, code: "bad_url", message: "not a URL: \(url + path)")
        }
        var r = URLRequest(url: u, timeoutInterval: timeout)
        r.httpMethod = method
        for (k, v) in headers { r.setValue(v, forHTTPHeaderField: k) }
        r.setValue("Bearer \(auth.bearer)", forHTTPHeaderField: "Authorization")
        if let k = auth.apikey { r.setValue(k, forHTTPHeaderField: "apikey") }
        if let accept { r.setValue(accept, forHTTPHeaderField: "Accept") }
        if let body {
            r.setValue("application/json", forHTTPHeaderField: "Content-Type")
            r.httpBody = try JSONEncoder().encode(body)
        }
        return r
    }

    /// Sends a call; the status and the body (JSON, or a string when it isn't JSON; nil when empty).
    func raw(_ method: String, _ path: String, body: JSONValue? = nil, auth: Auth? = nil, timeout: TimeInterval = 120) async throws -> (Int, JSONValue?) {
        let req = try makeRequest(method, path, body: body, auth: auth ?? .token(key), timeout: timeout)
        let (data, res) = try await transport.data(for: req)
        return (res.statusCode, parseBody(data))
    }

    /// Sends a call and answers its body; a non-2xx answer throws `ForkbaseError`.
    func call(_ method: String, _ path: String, body: JSONValue? = nil, auth: Auth? = nil, timeout: TimeInterval = 120) async throws -> JSONValue {
        let (status, v) = try await raw(method, path, body: body, auth: auth, timeout: timeout)
        guard (200..<300).contains(status) else { throw ForkbaseError.from(method: method, path: path, status: status, body: v) }
        return v ?? .null
    }

    /// `call`, decoded as `T`.
    func call<T: Decodable>(_ type: T.Type, _ method: String, _ path: String, body: JSONValue? = nil, auth: Auth? = nil, timeout: TimeInterval = 120) async throws -> T {
        try decodeModel(T.self, try await call(method, path, body: body, auth: auth, timeout: timeout))
    }

    /// Opens a server-sent event stream; a non-2xx answer throws `ForkbaseError` with its body.
    func events(_ method: String, _ path: String, body: JSONValue?, auth: Auth) async throws -> AsyncThrowingStream<SSEEvent, Error> {
        let req = try makeRequest(method, path, body: body, auth: auth, accept: "text/event-stream", timeout: 660)
        let (res, lines) = try await transport.lines(for: req)
        guard (200..<300).contains(res.statusCode) else {
            var text = ""
            for try await line in lines { text += line + "\n" }
            throw ForkbaseError.from(method: method, path: path, status: res.statusCode, body: parseBody(Data(text.utf8)))
        }
        return sseEvents(lines)
    }
}

func parseBody(_ data: Data) -> JSONValue? {
    if data.isEmpty || data.allSatisfy({ $0 == 0x20 || $0 == 0x0A || $0 == 0x0D || $0 == 0x09 }) { return nil }
    if let v = try? JSONDecoder().decode(JSONValue.self, from: data) { return v }
    return .string(String(decoding: data, as: UTF8.self))
}

/// A model out of a JSON value; a shape that doesn't fit throws `ForkbaseError` with code `bad_response`.
func decodeModel<T: Decodable>(_ type: T.Type, _ v: JSONValue) throws -> T {
    do {
        return try v.decode(T.self)
    } catch {
        throw ForkbaseError(status: 0, code: "bad_response", message: "the server's answer isn't a \(T.self): \(error)", body: v)
    }
}

/// Percent-encodes a path segment or a query value.
func enc(_ s: String) -> String {
    var allowed = CharacterSet.alphanumerics
    allowed.insert(charactersIn: "-._~")
    return s.addingPercentEncoding(withAllowedCharacters: allowed) ?? s
}

/// `?a=1&b=2` from the pairs that have a value ("" when none do).
func queryString(_ pairs: [(String, String?)]) -> String {
    let parts = pairs.compactMap { k, v in v.map { "\(k)=\(enc($0))" } }
    return parts.isEmpty ? "" : "?" + parts.joined(separator: "&")
}

/// A JSON object from the pairs that have a value.
func object(_ pairs: [(String, JSONValue?)]) -> JSONValue {
    var o: [String: JSONValue] = [:]
    for (k, v) in pairs { if let v { o[k] = v } }
    return .object(o)
}

extension JSONValue {
    init(_ s: String?) { self = s.map { .string($0) } ?? .null }
    init(_ n: Int) { self = .number(Double(n)) }
    init(_ n: Double) { self = .number(n) }
    init(_ b: Bool) { self = .bool(b) }
    init(_ a: [String]) { self = .array(a.map { .string($0) }) }
}
