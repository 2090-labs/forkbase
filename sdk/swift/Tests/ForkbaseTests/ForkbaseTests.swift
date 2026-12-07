import Foundation
import Testing
@testable import Forkbase
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// A server in a closure: records every request and answers what `handler` says.
final class MockTransport: HTTPTransport, @unchecked Sendable {
    struct Answer {
        var status: Int
        var body: String
    }

    private let lock = NSLock()
    private var _requests: [URLRequest] = []
    let handler: @Sendable (URLRequest) -> Answer

    init(_ handler: @escaping @Sendable (URLRequest) -> Answer) {
        self.handler = handler
    }

    var requests: [URLRequest] {
        lock.lock()
        defer { lock.unlock() }
        return _requests
    }

    private func answer(_ r: URLRequest) -> (Answer, HTTPURLResponse) {
        lock.lock()
        _requests.append(r)
        lock.unlock()
        let a = handler(r)
        return (a, HTTPURLResponse(url: r.url!, statusCode: a.status, httpVersion: "HTTP/1.1", headerFields: nil)!)
    }

    func data(for request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let (a, res) = answer(request)
        return (Data(a.body.utf8), res)
    }

    func lines(for request: URLRequest) async throws -> (HTTPURLResponse, AsyncThrowingStream<String, Error>) {
        let (a, res) = answer(request)
        let lines = splitLines(a.body)
        return (res, AsyncThrowingStream { c in
            for l in lines { c.yield(l) }
            c.finish()
        })
    }
}

func body(_ r: URLRequest) -> JSONValue {
    guard let d = r.httpBody else { return .null }
    return (try? JSONDecoder().decode(JSONValue.self, from: d)) ?? .null
}

func client(_ key: String = "service-key", accessToken: (@Sendable () async throws -> String?)? = nil, _ handler: @escaping @Sendable (URLRequest) -> MockTransport.Answer) -> (Forkbase, MockTransport) {
    let t = MockTransport(handler)
    return (Forkbase(url: URL(string: "https://fb.test/")!, key: key, accessToken: accessToken, transport: t), t)
}

let runJSON = #"{"id":"run_1","status":"open","agent_id":"ag_1","intent":"tidy","token":"fbr_abc","database_url":"postgres://w","created_at":1,"updated_at":1,"expires_at":2}"#

@Suite struct AgentsTests {
    @Test func startsARunAndUsesItsToken() async throws {
        let (fb, t) = client { r in
            switch r.url!.path {
            case "/agents/v1/runs": return .init(status: 201, body: runJSON)
            case "/agents/v1/runs/run_1/sql": return .init(status: 200, body: #"{"results":[{"columns":["id","n"],"rows":[[1,"a"],[2,"b"]]}]}"#)
            case "/agents/v1/runs/run_1/propose": return .init(status: 202, body: #"{"status":"held","reasons":"deletes 3 rows","version":7}"#)
            default: return .init(status: 404, body: "{}")
            }
        }
        let run = try await fb.agents.run("tidy", RunOptions(agent: "bot", ttlSeconds: 60, actAs: "user-jwt", tenant: ("user_id", "u1")))
        #expect(run.id == "run_1")
        #expect(run.token == "fbr_abc")
        #expect(run.databaseUrl == "postgres://w")
        let start = t.requests[0]
        #expect(start.httpMethod == "POST")
        #expect(start.value(forHTTPHeaderField: "Authorization") == "Bearer service-key")
        #expect(start.value(forHTTPHeaderField: "apikey") == "service-key")
        let b = body(start)
        #expect(b["intent"] == "tidy")
        #expect(b["agent"] == "bot")
        #expect(b["ttl_seconds"] == 60)
        #expect(b["act_as"]["user_token"] == "user-jwt")
        #expect(b["tenant"] == ["column": "user_id", "value": "u1"])

        let res = try await run.sql("select id, n from t where id > $1", [0])
        #expect(res.columns == ["id", "n"])
        #expect(res.rows.count == 2)
        #expect(res.records[1]["n"] == "b")
        let sql = t.requests[1]
        #expect(sql.value(forHTTPHeaderField: "Authorization") == "Bearer fbr_abc")
        #expect(sql.value(forHTTPHeaderField: "apikey") == nil, "fb tokens go without an apikey")
        #expect(body(sql)["params"] == [0])

        let outcome = try await run.propose()
        #expect(outcome.isHeld)
        #expect(outcome.reasons == "deletes 3 rows")
        #expect(run.status == "held")
    }

    @Test func aConflictIsAnOutcomeNotAnError() async throws {
        let (fb, _) = client { r in
            r.url!.path.hasSuffix("/propose")
                ? .init(status: 409, body: #"{"code":"stale_reads","message":"rows changed","conflicts":[{"key":"t/1"}]}"#)
                : .init(status: 200, body: runJSON)
        }
        let run = try await fb.agents.get("run_1")
        let o = try await run.propose()
        #expect(o.isConflict)
        #expect(o.conflictCode == "stale_reads")
        #expect(o.raw["conflicts"][0]["key"] == "t/1")
    }

    @Test func otherFailuresThrowTheServersCodeAndMessage() async throws {
        let (fb, _) = client { _ in .init(status: 403, body: #"{"code":"forbidden","message":"this needs the service key"}"#) }
        do {
            _ = try await fb.agents.approve("run_1")
            Issue.record("approve should throw")
        } catch let e as ForkbaseError {
            #expect(e.status == 403)
            #expect(e.code == "forbidden")
            #expect(e.message.contains("this needs the service key"))
        }
    }

    @Test func withRunDiscardsWhenTheBlockThrows() async throws {
        struct Boom: Error {}
        let (fb, t) = client { r in
            r.url!.path == "/agents/v1/runs" ? .init(status: 201, body: runJSON) : .init(status: 200, body: #"{"status":"discarded"}"#)
        }
        await #expect(throws: Boom.self) {
            _ = try await fb.agents.withRun("x") { _ in throw Boom() }
        }
        #expect(t.requests.last?.url?.path == "/agents/v1/runs/run_1/discard")

        let (fb2, t2) = client { r in
            switch r.url!.path {
            case "/agents/v1/runs": return .init(status: 201, body: runJSON)
            default: return .init(status: 200, body: #"{"status":"merged","merged":1}"#)
            }
        }
        let (result, outcome) = try await fb2.agents.withRun("y") { _ in 42 }
        #expect(result == 42)
        #expect(outcome.isMerged)
        #expect(t2.requests.last?.url?.path == "/agents/v1/runs/run_1/propose")
    }

    @Test func listsAndQueries() async throws {
        let (fb, t) = client { r in
            switch r.url!.path {
            case "/agents/v1/runs": return .init(status: 200, body: "{\"runs\":[\(runJSON)]}")
            case "/agents/v1/compare": return .init(status: 200, body: #"{"same":true}"#)
            case "/agents/v1/agents": return .init(status: 200, body: #"{"agents":[{"id":"a","name":"bot","policy":null,"disabled":false,"created_at":5}]}"#)
            default: return .init(status: 404, body: "")
            }
        }
        let runs = try await fb.agents.listRuns(status: "held", limit: 5)
        #expect(runs.first?.intent == "tidy")
        #expect(t.requests[0].url?.query == "status=held&limit=5")
        _ = try await fb.agents.compare("r 1", "r2", ignore: ["updated_at", "t.c"])
        #expect(t.requests[1].url?.absoluteString == "https://fb.test/agents/v1/compare?a=r%201&b=r2&ignore=updated_at%2Ct.c")
        let agents = try await fb.agents.list()
        #expect(agents == [AgentInfo(id: "a", name: "bot", policy: nil, disabled: false, createdAt: 5)])
    }
}

@Suite struct JobsTests {
    @Test func invokesAndWaits() async throws {
        let (fb, t) = client { _ in
            .init(status: 200, body: #"{"id":"job_1","function":"welcome","version":2,"status":"succeeded","payload":{"to":"a@b.c"},"result":{"sent":true},"error":null,"attempts":1,"max_attempts":3,"run_at":10,"source":"api","run":null,"created_at":1,"updated_at":2,"finished_at":3}"#)
        }
        let job = try await fb.jobs.invoke("welcome", payload: ["to": "a@b.c"], InvokeOptions(idempotencyKey: "k1", wait: 30))
        #expect(job.status == "succeeded")
        #expect(job.result?["sent"] == true)
        let r = t.requests[0]
        #expect(r.url?.path == "/jobs/v1/functions/welcome/invoke")
        #expect(r.url?.query == "wait=30")
        #expect(body(r)["idempotency_key"] == "k1")
        #expect(r.timeoutInterval >= 60)
    }

    @Test func deploysWithItsSettings() async throws {
        let (fb, t) = client { _ in .init(status: 201, body: #"{"name":"nightly","version":1}"#) }
        _ = try await fb.jobs.deploy(FunctionSpec(name: "nightly", files: ["index.ts": "export default () => 1"], timeoutSeconds: 30, agent: "bot", extra: ["http": "public"]))
        let b = body(t.requests[0])
        #expect(b["files"]["index.ts"] == "export default () => 1")
        #expect(b["timeout_s"] == 30)
        #expect(b["agent"] == "bot")
        #expect(b["http"] == "public")
        #expect(b["source"] == .null)
    }
}

@Suite struct ChatTests {
    static let reply = #"{"id":"m2","thread_id":"t1","seq":2,"role":"assistant","content":"","status":"working","job_id":"j","run_id":null,"error":null,"created_at":1,"updated_at":1}"#
    static let message = #"{"id":"m1","thread_id":"t1","seq":1,"role":"user","content":"hi","status":"done","job_id":null,"run_id":null,"error":null,"created_at":1,"updated_at":1}"#

    @Test func usesTheSessionsAccessToken() async throws {
        let (fb, t) = client("anon-key", accessToken: { "user-jwt" }) { _ in
            .init(status: 201, body: #"{"id":"t1","agent":"notes_helper","user_id":"u1","title":null,"created_at":1,"updated_at":1}"#)
        }
        let th = try await fb.chat.createThread("notes_helper")
        #expect(th.userId == "u1")
        let r = t.requests[0]
        #expect(r.value(forHTTPHeaderField: "Authorization") == "Bearer user-jwt")
        #expect(r.value(forHTTPHeaderField: "apikey") == "anon-key")
        #expect(body(r)["user_id"] == .null)
    }

    @Test func speaksForAUserWithTheServiceKey() async throws {
        let (fb, t) = client { r in
            r.httpMethod == "GET"
                ? .init(status: 200, body: #"{"threads":[]}"#)
                : .init(status: 202, body: "{\"message\":\(ChatTests.message),\"reply\":\(ChatTests.reply)}")
        }
        _ = try await fb.chat.threads(agent: "notes_helper", as: .userId("u 1"))
        #expect(t.requests[0].url?.query == "agent=notes_helper&user_id=u%201")
        let sent = try await fb.chat.send("t1", "hi", as: .userId("u1"))
        #expect(sent.reply.status == "working")
        #expect(body(t.requests[1])["user_id"] == "u1")
        #expect(t.requests[1].value(forHTTPHeaderField: "Authorization") == "Bearer service-key")
    }

    @Test func streamsATurn() async throws {
        let done = ChatTests.reply.replacingOccurrences(of: "\"working\"", with: "\"done\"")
        let sse = """
        event: message
        data: {"message":\(ChatTests.message),"reply":\(ChatTests.reply)}

        : keep-alive

        event: text
        data: {"step":1,"text":"Archiving 3 notes."}

        event: tool
        data: {"step":1,"name":"sql","is_error":false}

        event: done
        data: \(done)

        """
        let (fb, t) = client("anon", accessToken: { "jwt" }) { _ in .init(status: 200, body: sse) }
        var seen: [ChatEvent] = []
        for try await e in fb.chat.stream("t1", "archive") { seen.append(e) }
        #expect(seen.count == 4)
        #expect(seen[1] == .text(step: 1, text: "Archiving 3 notes."))
        #expect(seen[2] == .tool(step: 1, name: "sql", isError: false))
        guard case .done(let m) = seen[3] else { Issue.record("no done"); return }
        #expect(m.status == "done")
        #expect(t.requests[0].value(forHTTPHeaderField: "Accept") == "text/event-stream")
    }

    @Test func aStreamErrorThrows() async throws {
        let (fb, _) = client { _ in .init(status: 200, body: "event: error\ndata: {\"message\":\"turn lost\"}\n\n") }
        do {
            for try await _ in fb.chat.stream("t1", "x", as: .userId("u")) {}
            Issue.record("should throw")
        } catch let e as ForkbaseError {
            #expect(e.code == "stream")
            #expect(e.message == "turn lost")
        }
    }

    @Test func aRefusedStreamThrowsTheServersError() async throws {
        let (fb, _) = client { _ in .init(status: 409, body: #"{"code":"busy","message":"the last reply is still working"}"#) }
        do {
            for try await _ in fb.chat.stream("t1", "x", as: .token("jwt")) {}
            Issue.record("should throw")
        } catch let e as ForkbaseError {
            #expect(e.status == 409)
            #expect(e.code == "busy")
        }
    }
}

@Suite struct VectorsAndEvalsTests {
    @Test func queriesByText() async throws {
        let (fb, t) = client { _ in
            .init(status: 200, body: #"{"items":[{"id":"refunds","content":"Refunds take 14 days.","metadata":{"team":"billing"},"created_at":1,"distance":0.12,"similarity":0.88}],"metric":"cosine"}"#)
        }
        let items = try await fb.vectors.query("docs", .text("how long?"), k: 5, filter: ["team": "billing"])
        #expect(items.first?.similarity == 0.88)
        #expect(items.first?.metadata?["team"] == "billing")
        let b = body(t.requests[0])
        #expect(b["text"] == "how long?")
        #expect(b["k"] == 5)
        #expect(b["filter"]["team"] == "billing")
        #expect(b["embedding"] == .null)
    }

    @Test func upsertsAndDeletes() async throws {
        let (fb, t) = client { r in
            r.httpMethod == "DELETE" ? .init(status: 204, body: "") : .init(status: 200, body: #"{"ids":["a","v_1"],"embedded":1}"#)
        }
        let up = try await fb.vectors.upsert("docs", [VectorItemInput(id: "a", embedding: [0.1, 0.2]), VectorItemInput(content: "hello")])
        #expect(up.ids == ["a", "v_1"])
        #expect(body(t.requests[0])["items"][0]["embedding"] == [0.1, 0.2])
        try await fb.vectors.deleteCollection("docs")
        #expect(t.requests[1].url?.path == "/vectors/v1/collections/docs")
    }

    @Test func evalRunsDecode() async throws {
        let (fb, _) = client { _ in
            .init(status: 200, body: #"{"id":"er_1","suite":"triage","function":"triage","version":null,"status":"failed","total":2,"passed":1,"failed":1,"skipped":0,"cost_usd":0.03,"error":null,"started_by":"svc","started_at":1,"ended_at":2,"results":[{"idx":0,"name":"small","status":"passed","passed":3,"repeats":3,"failures":[],"jobs":["j"],"runs":["r"],"cost_usd":0.01,"seconds":4.1}]}"#)
        }
        let run = try await fb.evals.run("er_1")
        #expect(run.failed == 1)
        #expect(run.results?.first?.seconds == 4.1)
    }

    @Test func aBadShapeIsABadResponse() async throws {
        let (fb, _) = client { _ in .init(status: 200, body: #"{"nope":1}"#) }
        do {
            _ = try await fb.vectors.collection("docs")
            Issue.record("should throw")
        } catch let e as ForkbaseError {
            #expect(e.code == "bad_response")
        }
    }
}

@Suite struct MemoryTests {
    @Test func addsAndSearchesWithTheClientKeyARunWithItsToken() async throws {
        let (fb, t) = client { r in
            switch r.url!.path {
            case "/agents/v1/runs": return .init(status: 201, body: runJSON)
            case "/memory/v1/memories":
                let staged = r.value(forHTTPHeaderField: "Authorization") == "Bearer fbr_abc"
                return .init(status: 200, body: #"{"written":true,"suggestion":"add","near":[],"staged":\#(staged),"memory":{"id":"m_1","content":"x","scope":{"user_id":"a"},"tags":["t"],"entities":[],"importance":0.5,"status":"active"}}"#)
            case "/memory/v1/search":
                return .init(status: 200, body: #"{"memories":[{"id":"m_1","content":"x","scope":{"user_id":"a"},"score":0.03,"signals":{"text_rank":1}}]}"#)
            case "/memory/v1/profile": return .init(status: 200, body: #"{"memories":[]}"#)
            default: return .init(status: 404, body: "{}")
            }
        }
        let a = try await fb.memory.add("x", scope: MemoryScope(userId: "a"), tags: ["t"], importance: 0.5)
        #expect(a.written)
        #expect(!a.staged)
        #expect(a.memory?.tags == ["t"])
        #expect(a.memory?.scope.userId == "a")
        #expect(body(t.requests[0]) == ["content": "x", "scope": ["user_id": "a"], "tags": ["t"], "importance": 0.5])
        #expect(t.requests[0].value(forHTTPHeaderField: "apikey") == "service-key")

        let hits = try await fb.memory.search("x", scope: MemoryScope(userId: "a"), k: 3, minImportance: 0.2)
        #expect(hits.first?.score == 0.03)
        #expect(body(t.requests[1]) == ["query": "x", "scope": ["user_id": "a"], "k": 3, "min_importance": 0.2])

        _ = try await fb.memory.profile(MemoryScope(userId: "a", thread: "t 1"), limit: 5)
        #expect(t.requests[2].url?.query == "user_id=a&thread=t%201&limit=5")

        let run = try await fb.agents.run("remember")
        #expect(try await run.memory.add("x", scope: MemoryScope(userId: "a")).staged)
        let last = t.requests[4]
        #expect(last.value(forHTTPHeaderField: "Authorization") == "Bearer fbr_abc")
        #expect(last.value(forHTTPHeaderField: "apikey") == nil)
    }

    @Test func aRunWithoutItsTokenCantUseMemory() async throws {
        let (fb, _) = client { _ in .init(status: 200, body: #"{"id":"run_1","status":"open","created_at":1,"updated_at":1,"expires_at":2}"#) }
        let run = try await fb.agents.get("run_1")
        await #expect(throws: ForkbaseError.self) { try await run.memory.search("x", scope: MemoryScope(userId: "a")) }
    }
}
