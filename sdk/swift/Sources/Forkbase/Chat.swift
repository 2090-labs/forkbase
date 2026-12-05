import Foundation

/// A message in a chat thread.
public struct ChatMessage: Decodable, Sendable, Hashable {
    public let id: String
    public let threadId: String
    public let seq: Int
    /// `user` or `assistant`.
    public let role: String
    public let content: String
    /// An assistant message's: `working`, `done`, `held` (its changes wait for review), `rejected`, `failed`,
    /// `expired`.
    public let status: String
    public let jobId: String?
    public let runId: String?
    public let error: String?
    public let createdAt: Int64
    public let updatedAt: Int64

    enum CodingKeys: String, CodingKey {
        case id, seq, role, content, status, error
        case threadId = "thread_id"
        case jobId = "job_id"
        case runId = "run_id"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }
}

/// A thread with a declared agent; `messages` when read one at a time.
public struct ChatThread: Decodable, Sendable, Hashable {
    public let id: String
    public let agent: String
    public let userId: String
    public let title: String?
    public let createdAt: Int64
    public let updatedAt: Int64
    public let messages: [ChatMessage]?

    enum CodingKeys: String, CodingKey {
        case id, agent, title, messages
        case userId = "user_id"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }
}

/// The person's message and the agent's reply (`working` until the turn ends).
public struct ChatSent: Decodable, Sendable, Hashable {
    public let message: ChatMessage
    public let reply: ChatMessage
}

/// One event of a streamed turn.
public enum ChatEvent: Sendable, Hashable {
    /// First: the person's message and the reply, `working`.
    case message(ChatSent)
    /// What the model said at a step (a step's whole text).
    case text(step: Int, text: String)
    /// A tool it called.
    case tool(step: Int, name: String, isError: Bool)
    /// Last: the reply as the turn left it (`done`, `held`, `failed`, ...).
    case done(ChatMessage)
    /// An event this SDK doesn't know yet.
    case other(name: String, data: JSONValue)
}

/// Whom a chat call is for.
public enum ChatCaller: Sendable, Hashable {
    /// The signed-in person, by the client's `accessToken` (with the anon key).
    case session
    /// A person's access token (with the anon key).
    case token(String)
    /// One of your people, by id (with the service key).
    case userId(String)
}

/// `/chat/v1`: threads with a declared agent whose file says `chat:`. Each turn runs as the person, held to their
/// rows, under the agent's merge policy.
public struct Chat: Sendable {
    let client: Forkbase

    private func auth(_ who: ChatCaller) async throws -> Forkbase.Auth {
        switch who {
        case .token(let t): return Forkbase.Auth(bearer: t, apikey: client.key)
        case .userId: return Forkbase.Auth(bearer: client.key, apikey: client.key)
        case .session:
            let t = try await client.accessToken?()
            return Forkbase.Auth(bearer: t ?? client.key, apikey: client.key)
        }
    }

    private func withUser(_ path: String, _ who: ChatCaller) -> String {
        guard case .userId(let id) = who else { return path }
        return path + (path.contains("?") ? "&" : "?") + "user_id=\(enc(id))"
    }

    private func withUser(_ body: JSONValue, _ who: ChatCaller) -> JSONValue {
        guard case .userId(let id) = who, var o = body.objectValue else { return body }
        o["user_id"] = .string(id)
        return .object(o)
    }

    /// Starts a thread with a declared agent.
    public func createThread(_ agent: String, title: String? = nil, as who: ChatCaller = .session) async throws -> ChatThread {
        let body = withUser(object([("agent", .string(agent)), ("title", title.map { .string($0) })]), who)
        return try await client.call(ChatThread.self, "POST", "/chat/v1/threads", body: body, auth: auth(who))
    }

    /// The person's threads, latest first.
    public func threads(agent: String? = nil, as who: ChatCaller = .session) async throws -> [ChatThread] {
        let v = try await client.call("GET", withUser("/chat/v1/threads" + queryString([("agent", agent)]), who), auth: auth(who))
        return try decodeModel([ChatThread].self, v["threads"])
    }

    /// A thread with its messages.
    public func thread(_ id: String, as who: ChatCaller = .session) async throws -> ChatThread {
        try await client.call(ChatThread.self, "GET", withUser("/chat/v1/threads/\(enc(id))", who), auth: auth(who))
    }

    /// Deletes a thread and its messages (its runs and jobs stay, as history).
    public func deleteThread(_ id: String, as who: ChatCaller = .session) async throws {
        _ = try await client.call("DELETE", withUser("/chat/v1/threads/\(enc(id))", who), auth: auth(who))
    }

    /// Sends a message and answers at once: the reply is `working`; read it from the thread later.
    public func send(_ threadId: String, _ content: String, as who: ChatCaller = .session) async throws -> ChatSent {
        let body = withUser(["content": .string(content)], who)
        return try await client.call(ChatSent.self, "POST", "/chat/v1/threads/\(enc(threadId))/messages", body: body, auth: auth(who))
    }

    /// Sends a message and streams the turn: `message`, then `text` and `tool` as the agent works, `done` last.
    ///
    /// ```swift
    /// for try await event in fb.chat.stream(threadId, "Archive last year's notes") {
    ///     if case .text(_, let text) = event { print(text) }
    /// }
    /// ```
    public func stream(_ threadId: String, _ content: String, as who: ChatCaller = .session) -> AsyncThrowingStream<ChatEvent, Error> {
        let body = withUser(["content": .string(content)], who)
        return turn("POST", "/chat/v1/threads/\(enc(threadId))/messages", body: body, who: who)
    }

    /// A reply's turn as a stream again (after a dropped connection).
    public func resume(_ threadId: String, reply: String, as who: ChatCaller = .session) -> AsyncThrowingStream<ChatEvent, Error> {
        turn("GET", withUser("/chat/v1/threads/\(enc(threadId))/messages/\(enc(reply))/stream", who), body: nil, who: who)
    }

    /// Sends a message, calls `onEvent` for each event of the turn, and answers the reply as `done` gave it.
    @discardableResult
    public func send(_ threadId: String, _ content: String, as who: ChatCaller = .session, onEvent: @Sendable (ChatEvent) -> Void) async throws -> ChatMessage? {
        var last: ChatMessage?
        for try await e in stream(threadId, content, as: who) {
            onEvent(e)
            if case .done(let m) = e { last = m }
        }
        return last
    }

    private func turn(_ method: String, _ path: String, body: JSONValue?, who: ChatCaller) -> AsyncThrowingStream<ChatEvent, Error> {
        let client = self.client
        return AsyncThrowingStream { cont in
            let task = Task {
                do {
                    let events = try await client.events(method, path, body: body, auth: auth(who))
                    for try await e in events {
                        cont.yield(try Chat.event(e))
                        if e.name == "done" { break }
                    }
                    cont.finish()
                } catch {
                    cont.finish(throwing: error)
                }
            }
            cont.onTermination = { _ in task.cancel() }
        }
    }

    static func event(_ e: SSEEvent) throws -> ChatEvent {
        switch e.name {
        case "message":
            return .message(try decodeModel(ChatSent.self, e.data))
        case "text":
            return .text(step: e.data["step"].intValue ?? 0, text: e.data["text"].stringValue ?? "")
        case "tool":
            return .tool(step: e.data["step"].intValue ?? 0, name: e.data["name"].stringValue ?? "", isError: e.data["is_error"].boolValue ?? false)
        case "done":
            return .done(try decodeModel(ChatMessage.self, e.data))
        case "error":
            throw ForkbaseError(status: 500, code: "stream", message: e.data["message"].stringValue ?? e.data.stringValue ?? e.data.description, body: e.data)
        default:
            return .other(name: e.name, data: e.data)
        }
    }
}
