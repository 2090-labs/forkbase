import Foundation
import Testing
import Forkbase

// Against a running Forkbase: FORKBASE_URL and FORKBASE_SERVICE_KEY (the service_role key). Without them these tests
// are skipped, unless FORKBASE_E2E_REQUIRED=1, which fails instead. `sdk/live-test.sh` starts a server and runs them.
enum Live {
    static let env = ProcessInfo.processInfo.environment
    static let url = env["FORKBASE_URL"] ?? ""
    static let key = env["FORKBASE_SERVICE_KEY"] ?? ""
    static let configured = !url.isEmpty && !key.isEmpty
    static let enabled = configured || env["FORKBASE_E2E_REQUIRED"] == "1"

    static func client(_ key: String = Live.key) throws -> Forkbase {
        try #require(configured, "FORKBASE_E2E_REQUIRED=1 needs FORKBASE_URL and FORKBASE_SERVICE_KEY")
        return Forkbase(url: URL(string: url)!, key: key)
    }

    static func suffix() -> String { String(UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased().prefix(10)) }

    @discardableResult
    static func sql(_ fb: Forkbase, _ query: String) async throws -> JSONValue {
        try await fb.request("POST", "/platform/v1/sql", body: ["query": .string(query)])
    }
}

@Suite(.enabled(if: Live.enabled, "set FORKBASE_URL and FORKBASE_SERVICE_KEY"), .serialized)
struct LiveTests {
    @Test func agentsCreateRunProposeReviewUndo() async throws {
        let fb = try Live.client()
        let sfx = Live.suffix()
        let table = "sdk_swift_\(sfx)"
        let agent = "sdk_swift_\(sfx)"
        try await Live.sql(fb, "create table public.\(table) (id int primary key, n text); insert into public.\(table) values (1, 'a'), (2, 'b')")
        do {
            let made = try await fb.agents.create(agent)
            #expect(made.token.hasPrefix("fba_"))
            #expect(try await fb.agents.list().contains { $0.name == agent })

            // a run that merges
            let run = try await fb.agents.run("add c", RunOptions(agent: agent, ttlSeconds: 600))
            #expect(run.token?.hasPrefix("fbr_") == true)
            try await run.sql("insert into public.\(table) values (3, $1)", ["c"])
            let rows = try await run.sql("select id, n from public.\(table) order by id")
            #expect(rows.columns == ["id", "n"])
            #expect(rows.records.map { $0["n"]?.stringValue } == ["a", "b", "c"])
            #expect(rows.records[2]["id"]?.intValue == 3)
            let outcome = try await run.propose()
            #expect(outcome.isMerged, "\(outcome.raw)")
            let ledger = try await run.ledger()
            #expect(ledger.run == run.id)
            #expect(!ledger.entries.isEmpty)
            #expect(try await run.snapshot().objectValue != nil)
            #expect(try await run.refresh().status == "merged")
            #expect(try await fb.agents.get(run.id).status == "merged")
            #expect(try await fb.agents.listRuns(limit: 20).contains { $0.id == run.id })
            #expect(try await fb.agents.events(run: run.id).contains { $0.type == "run.merged" })

            // withRun proposes what its body did
            let (count, withOutcome) = try await fb.agents.withRun("count", RunOptions(agent: agent)) { r in
                try await r.sql("select count(*) as n from public.\(table)").records.first?["n"]?.intValue
            }
            #expect(count == 3)
            #expect(withOutcome.isMerged, "\(withOutcome.raw)")

            // a delete is held by the default policy; a person approves it
            let held = try await fb.agents.run("drop a", RunOptions(agent: agent))
            try await held.sql("delete from public.\(table) where id = 1")
            #expect(try await held.changes().objectValue != nil)
            #expect(try await fb.agents.checkPolicy(run: held.id, name: "forkbase_default")["merges"].boolValue == false)
            let heldOutcome = try await held.propose()
            #expect(heldOutcome.isHeld, "\(heldOutcome.raw)")
            #expect(heldOutcome.reasons != nil)
            try await fb.agents.approve(held.id)
            #expect(try await fb.agents.get(held.id).status == "merged")

            // another held run, rejected
            let rejected = try await fb.agents.run("drop b", RunOptions(agent: agent))
            try await rejected.sql("delete from public.\(table) where id = 2")
            #expect(try await rejected.propose().isHeld)
            try await fb.agents.reject(rejected.id, reason: "not today")
            #expect(try await fb.agents.get(rejected.id).status == "rejected")

            // the first run is put back
            try await fb.agents.undo(run.id)
            let left = try await Live.sql(fb, "select id from public.\(table) order by id")
            #expect(left["results"].arrayValue?.last?["rows"] == [["2"]])

            // the agent's own token: no apikey header, its own runs
            let asAgent = try Live.client(made.token)
            let own = try await asAgent.agents.run("look around")
            #expect(try await own.sql("select count(*) as n from public.\(table)").records.first?["n"]?.intValue == 1)
            try await own.discard()
            #expect(try await fb.agents.get(own.id).status == "discarded")

            // a failure is the server's code and status
            do {
                _ = try await fb.agents.get("run_nope")
                Issue.record("a missing run should throw")
            } catch let e as ForkbaseError {
                #expect(e.status == 404 && e.code == "not_found", "\(e)")
            }

            let hook = try await fb.agents.createWebhook(url: "http://127.0.0.1:9/hook", events: ["run.*"])
            #expect(hook.secret != nil)
            #expect(try await fb.agents.webhooks().contains { $0.id == hook.id })
            try await fb.agents.deleteWebhook(hook.id)
            #expect(try await fb.agents.policies()["default"].stringValue != nil)
            #expect(try await fb.agents.spend(days: 2)["agents"].arrayValue != nil)
        } catch {
            _ = try? await fb.agents.disable(agent)
            _ = try? await Live.sql(fb, "drop table if exists public.\(table)")
            throw error
        }
        _ = try? await fb.agents.disable(agent)
        try await Live.sql(fb, "drop table if exists public.\(table)")
    }

    @Test func jobsDeployInvokeRead() async throws {
        let fb = try Live.client()
        let name = "sdk_swift_fn_\(Live.suffix())"
        #expect(try await fb.jobs.runtimes().objectValue != nil)
        try await fb.jobs.deploy(FunctionSpec(name: name, source: "export default async function (p) { return { double: p.n * 2 } }", runtime: "node"))
        do {
            #expect(try await fb.jobs.functions().contains { $0["name"].stringValue == name })
            let job = try await fb.jobs.invoke(name, payload: ["n": 21], InvokeOptions(wait: 60))
            #expect(job.status == "succeeded", "\(job)")
            #expect(job.result == ["double": 42])
            #expect(job.function == name)
            #expect(try await fb.jobs.get(job.id).status == "succeeded")
            #expect(try await fb.jobs.list(function: name).contains { $0.id == job.id })
        } catch {
            _ = try? await fb.jobs.deleteFunction(name)
            throw error
        }
        try await fb.jobs.deleteFunction(name)
    }

    @Test func vectorsCollectionUpsertQuery() async throws {
        let fb = try Live.client()
        let name = "sdk_swift_\(Live.suffix())"
        #expect(try await fb.vectors.createCollection(name, dimension: 3).dimension == 3)
        do {
            #expect(try await fb.vectors.collections().collections.contains { $0.name == name })
            let up = try await fb.vectors.upsert(name, [
                VectorItemInput(id: "x", content: "east", metadata: ["side": "e"], embedding: [1, 0, 0]),
                VectorItemInput(id: "y", content: "north", metadata: ["side": "n"], embedding: [0, 1, 0]),
            ])
            #expect(up.ids == ["x", "y"])
            #expect(try await fb.vectors.items(name).total == 2)
            #expect(try await fb.vectors.item(name, id: "x").content == "east")
            let near = try await fb.vectors.query(name, .embedding([0.9, 0.1, 0]), k: 1)
            #expect(near.map(\.id) == ["x"])
            #expect(near.first?.distance != nil)
            try await fb.vectors.deleteItem(name, id: "y")
            #expect(try await fb.vectors.items(name).total == 1)
        } catch {
            try? await fb.vectors.deleteCollection(name)
            throw error
        }
        try await fb.vectors.deleteCollection(name)
    }

    @Test func memoryAddSearchCorrectForgetAndARunsStagedWrites() async throws {
        let fb = try Live.client()
        let sfx = Live.suffix()
        let user = "sdk_swift_\(sfx)"
        let agent = "sdk_swift_mem_\(sfx)"
        let table = "sdk_swift_mem_\(sfx)"
        try await Live.sql(fb, "create table public.\(table) (id int primary key, n text)")
        do {
            let scope = MemoryScope(userId: user, thread: "t1")
            let added = try await fb.memory.add("\(user) is vegetarian", scope: scope, kind: "preference", tags: ["food"], importance: 0.8)
            #expect(added.written)
            let id = try #require(added.memory?.id)
            let hits = try await fb.memory.search("vegetarian", scope: MemoryScope(userId: user))
            #expect(hits.first?.id == id)
            #expect(hits.first?.score != nil)
            #expect(try await fb.memory.profile(MemoryScope(userId: user)).contains { $0.id == id })
            #expect(try await fb.memory.update(id, content: "\(user) is vegan")?.content == "\(user) is vegan")
            try await fb.memory.forget(id, reason: "test")
            #expect(try await fb.memory.get(id).status == "forgotten")
            try await fb.memory.restore(id, version: 1)
            #expect(try await fb.memory.get(id).content == "\(user) is vegetarian")
            let ops = Set(try await fb.memory.history(id).map(\.op))
            #expect(ops.isSuperset(of: ["added", "updated", "forgotten", "restored"]))
            #expect(!(try await fb.memory.list(MemoryScope(userId: user)).memories.isEmpty))

            // a run's add is staged: it sees it, main doesn't, until it merges
            _ = try await fb.agents.create(agent)
            let run = try await fb.agents.run("remember", RunOptions(agent: agent, ttlSeconds: 600))
            #expect(try await run.memory.add("\(user) likes tea", scope: MemoryScope(userId: user)).staged)
            #expect(try await run.memory.search("tea", scope: MemoryScope(userId: user)).contains { $0.content == "\(user) likes tea" })
            #expect(try await fb.memory.search("tea", scope: MemoryScope(userId: user)).isEmpty)
            #expect(try await run.propose().isMerged)
            #expect(try await fb.memory.search("tea", scope: MemoryScope(userId: user)).contains { $0.content == "\(user) likes tea" })
        } catch {
            _ = try? await fb.memory.eraseUser(user)
            _ = try? await fb.agents.disable(agent)
            _ = try? await Live.sql(fb, "drop table if exists public.\(table)")
            throw error
        }
        try await fb.memory.eraseUser(user)
        _ = try? await fb.agents.disable(agent)
        try await Live.sql(fb, "drop table if exists public.\(table)")
    }

    @Test func evalsAndGatewayList() async throws {
        let fb = try Live.client()
        _ = try await fb.evals.suites()
        _ = try await fb.evals.runs(limit: 5)
        _ = try await fb.gateway.connections()
        _ = try await fb.gateway.actions(limit: 5)
    }
}
