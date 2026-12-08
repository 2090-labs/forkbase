//! The agent toolkit (`agents.session()` in the TypeScript and Python SDKs) end to end, in both database modes: a
//! session's tools in each model API's format, a model loop through the model gateway against a stub provider that
//! asks for tool calls (Anthropic Messages, OpenAI Chat Completions, OpenAI Responses), each call run in the session's
//! run, the client's own ledger entries, memory scoped to the session's person and thread, finish (merge) and finish
//! with an error (discard). Then the runs' ledgers: model calls, the statements tools ran, and steps side by side.

use crate::common::*;
use axum::body::Bytes;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

const KEY: &str = "sk-stub";

/// The tool an OpenAI-format request asks the stub to call: `user` names it, `safety_identifier` is its SQL.
fn wants_tool(v: &Value) -> (String, Value) {
    let tool = v["user"].as_str().unwrap_or("sql_execute").to_string();
    (tool, json!({ "sql": v["safety_identifier"].as_str().unwrap_or("select 1") }))
}

/// A provider speaking the three formats. The tool and its SQL come from the request (Anthropic `metadata.user_id` is
/// "tool|sql"; OpenAI `user` is the tool, `safety_identifier` the SQL), so each script picks what its model "asks".
async fn provider() -> String {
    let app = axum::Router::new()
        .route(
            "/anthropic/v1/messages",
            axum::routing::post(|h: axum::http::HeaderMap, b: Bytes| async move {
                assert_eq!(h.get("x-api-key").and_then(|v| v.to_str().ok()), Some(KEY));
                let v: Value = serde_json::from_slice(&b).unwrap();
                let msgs = v["messages"].as_array().cloned().unwrap_or_default();
                let answered = msgs.iter().any(|m| m["content"].as_array().is_some_and(|c| c.iter().any(|b| b["type"] == "tool_result")));
                let (tool, sql) = v["metadata"]["user_id"].as_str().unwrap_or("sql_execute|select 1").split_once('|').map(|(a, b)| (a.to_string(), b.to_string())).unwrap();
                let content = if answered {
                    json!([{ "type": "text", "text": "Done." }])
                } else {
                    json!([{ "type": "tool_use", "id": "toolu_1", "name": tool, "input": { "sql": sql } }])
                };
                axum::Json(json!({
                    "id": "msg_1", "type": "message", "role": "assistant", "model": v["model"], "content": content,
                    "stop_reason": if answered { "end_turn" } else { "tool_use" },
                    "usage": { "input_tokens": 100, "output_tokens": 20 },
                }))
            }),
        )
        .route(
            "/openai/v1/chat/completions",
            axum::routing::post(|b: Bytes| async move {
                let v: Value = serde_json::from_slice(&b).unwrap();
                let answered = v["messages"].as_array().is_some_and(|m| m.iter().any(|m| m["role"] == "tool"));
                let (tool, args) = wants_tool(&v);
                let message = if answered {
                    json!({ "role": "assistant", "content": "Done." })
                } else {
                    json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "call_1", "type": "function", "function": { "name": tool, "arguments": args.to_string() } }] })
                };
                axum::Json(json!({
                    "id": "chatcmpl_1", "object": "chat.completion", "model": v["model"],
                    "choices": [{ "index": 0, "message": message, "finish_reason": if answered { "stop" } else { "tool_calls" } }],
                    "usage": { "prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120 },
                }))
            }),
        )
        .route(
            "/openai/v1/responses",
            axum::routing::post(|b: Bytes| async move {
                let v: Value = serde_json::from_slice(&b).unwrap();
                let answered = v["input"].as_array().is_some_and(|i| i.iter().any(|x| x["type"] == "function_call_output"));
                let (tool, args) = wants_tool(&v);
                let output = if answered {
                    json!([{ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "content": [{ "type": "output_text", "text": "Done.", "annotations": [] }] }])
                } else {
                    json!([{ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": tool, "arguments": args.to_string(), "status": "completed" }])
                };
                axum::Json(json!({
                    "id": "resp_1", "object": "response", "status": "completed", "model": v["model"], "output": output,
                    "usage": { "input_tokens": 100, "output_tokens": 20, "total_tokens": 120 },
                }))
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    /// The results of `q` on main, as text.
    async fn main_text(&self, q: &str) -> String {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v["results"].to_string()
    }

    /// A run's ledger kinds once it shows `want` (entries are written in the background).
    async fn kinds(&self, run: &str, want: &[&str]) -> Vec<Value> {
        let mut last = vec![];
        for _ in 0..50 {
            let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{run}/ledger"), None).await;
            assert_eq!(s, 200, "{v}");
            last = v["entries"].as_array().cloned().unwrap_or_default();
            if want.iter().all(|k| last.iter().any(|e| e["kind"] == *k)) {
                return last;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("run {run}'s ledger never showed {want:?}: {last:?}");
    }
}

fn have(bin: &str) -> bool {
    let ok = std::process::Command::new(bin).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        skip(&format!("{bin} is not installed"));
    }
    ok
}

/// The last line of a script's output, as JSON: the run ids it reports.
fn report(out: &std::process::Output, who: &str) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{who}: {stdout}{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_str(stdout.lines().last().unwrap_or("")).unwrap_or_else(|_| panic!("{who}: {stdout}"))
}

const TS: &str = r#"
const { createClient, ForkbaseError } = await import(process.env.INDEX);
const fb = createClient(process.env.URL, process.env.AGENT);
const ok = (c, what) => { if (!c) throw new Error(what); };

// a session: its tools in each format, the gateway and the MCP endpoint
const s = await fb.agents.session({ intent: "close ticket 1", thread: "conv-ts", user: { id: "dana" } });
ok(s.run.id && s.run.token.startsWith("fbr_"), "run");
const names = s.tools.list.map((t) => t.name);
for (const n of ["sql_query", "sql_execute", "describe_schema", "email_send", "memory_add"]) ok(names.includes(n), `${n} in ${names}`);
ok(s.tools.openai()[0].type === "function" && s.tools.openai()[0].function.parameters, "openai format");
ok(s.tools.anthropic()[0].input_schema, "anthropic format");
ok(s.tools.responses()[0].name && s.tools.responses()[0].parameters, "responses format");
ok(s.llm.anthropic.baseURL.endsWith("/llm") && s.llm.anthropic.apiKey === s.run.token, "llm");
ok(s.mcp.url.endsWith("/mcp") && s.mcp.headers.authorization === `Bearer ${s.run.token}`, "mcp");
ok(s.thread === "conv-ts" && s.userId === "dana", "thread and user");
ok(!s.tools.list.find((t) => t.name === "memory_add").inputSchema.required.includes("scope"), "scope left to the session");

// the model loop, Anthropic Messages through the gateway
const ask = (messages) =>
  fetch(`${s.llm.anthropic.baseURL}/v1/messages`, {
    method: "POST",
    headers: { "x-api-key": s.llm.anthropic.apiKey, "anthropic-version": "2023-06-01", "content-type": "application/json" },
    body: JSON.stringify({ model: "anthropic/claude-haiku-5-5", max_tokens: 200, tools: s.tools.anthropic(), messages,
      metadata: { user_id: "sql_execute|update tickets set status = 'closed' where id = 1" } }),
  }).then((r) => r.json());
const messages = [{ role: "user", content: "Close ticket 1." }];
const first = await ask(messages);
ok(first.stop_reason === "tool_use", "a tool call: " + JSON.stringify(first));
messages.push({ role: "assistant", content: first.content });
const answer = await s.tools.runAnthropic(first);
ok(answer.role === "user" && answer.content[0].type === "tool_result" && !answer.content[0].is_error, "tool result: " + JSON.stringify(answer));
messages.push(answer);
const second = await ask(messages);
ok(second.content[0].text === "Done.", "done: " + JSON.stringify(second));

// direct calls, a failing tool, memory with the session's scope, the client's steps
const rows = await s.tools.call("sql_query", { sql: "select status from tickets where id = 1" });
ok(JSON.stringify(rows).includes("closed"), "the run sees its change: " + JSON.stringify(rows));
let failed;
try { await s.tools.call("sql_query", { sql: "delete from tickets" }); } catch (e) { failed = e; }
ok(failed instanceof ForkbaseError && failed.code === "tool_error", "a failing tool throws tool_error: " + failed);
const bad = await s.tools.runOpenAI({ tool_calls: [{ id: "c9", function: { name: "nope", arguments: "{}" } }] });
ok(bad[0].tool_call_id === "c9" && bad[0].content.includes("no tool nope"), "an unknown tool answered as an error");
const m = await s.tools.call("memory_add", { content: "Dana prefers email" });
ok(m.staged, "memory staged in the run: " + JSON.stringify(m));
const logged = await s.log([{ kind: "step", summary: "planner", durationMs: 5, detail: { node: "planner" } }, { kind: "handoff", summary: "to closer" }]);
ok(logged.recorded === 2, "logged");
const cp = await s.checkpoint("after-close");
ok(cp.at > 0, "checkpoint");
const out = await s.finish();
ok(out.status === "merged", "merged: " + JSON.stringify(out));
ok((await s.finish()) === out, "finish answers once");

// a session that fails is discarded
const s2 = await fb.agents.session({ intent: "breaks", tools: ["sql"] });
ok(s2.tools.list.every((t) => !t.name.startsWith("memory_") && !t.name.endsWith("_send")), "only sql tools");
await s2.tools.call("sql_execute", { sql: "update tickets set status = 'broken' where id = 2" });
const gone = await s2.finish({ error: new Error("the model gave up") });
ok(gone.status === "discarded" && gone.error === "the model gave up", "discarded");
console.log(JSON.stringify({ merged: s.run.id, discarded: s2.run.id }));
"#;

const PY: &str = r#"
import json, os, urllib.request
from forkbase import create_client, ForkbaseError
fb = create_client(os.environ["URL"], os.environ["AGENT"])

def post(url, key, body):
    req = urllib.request.Request(url, data=json.dumps(body).encode(), method="POST",
                                 headers={"authorization": f"Bearer {key}", "content-type": "application/json"})
    with urllib.request.urlopen(req) as r:
        return json.loads(r.read())

with fb.agents.session(intent="close ticket 3", thread="conv-py", tools=["sql", "actions"]) as s:
    assert s.run.token.startswith("fbr_")
    assert s.llm["openai"]["base_url"].endswith("/llm/v1")
    names = [t["name"] for t in s.tools.list]
    assert "sql_execute" in names and "email_send" in names and not any(n.startswith("memory_") for n in names), names
    oa = s.llm["openai"]
    # Chat Completions
    msgs = [{"role": "user", "content": "Close ticket 3."}]
    body = {"model": "openai/gpt-stub", "messages": msgs, "tools": s.tools.openai(), "user": "sql_execute",
            "safety_identifier": "update tickets set status = 'closed' where id = 3"}
    first = post(f"{oa['base_url']}/chat/completions", oa["api_key"], body)
    msg = first["choices"][0]["message"]
    assert msg["tool_calls"], first
    msgs.append(msg)
    msgs.extend(s.tools.run_openai(msg))
    assert msgs[-1]["role"] == "tool" and msgs[-1]["tool_call_id"] == "call_1", msgs
    done = post(f"{oa['base_url']}/chat/completions", oa["api_key"], {**body, "messages": msgs})
    assert done["choices"][0]["message"]["content"] == "Done.", done
    # Responses
    rbody = {"model": "openai/gpt-stub", "input": [{"role": "user", "content": "Close ticket 4."}], "tools": s.tools.responses(),
             "user": "sql_execute", "safety_identifier": "update tickets set status = 'closed' where id = 4"}
    r1 = post(f"{oa['base_url']}/responses", oa["api_key"], rbody)
    outs = s.tools.run_responses(r1["output"])
    assert outs and outs[0]["type"] == "function_call_output" and outs[0]["call_id"] == "call_1", outs
    r2 = post(f"{oa['base_url']}/responses", oa["api_key"], {**rbody, "input": rbody["input"] + r1["output"] + outs})
    assert r2["output"][0]["content"][0]["text"] == "Done.", r2
    try:
        s.tools.call("sql_query", {"sql": "delete from tickets"})
        raise AssertionError("sql_query wrote")
    except ForkbaseError as e:
        assert e.code == "tool_error", e
    assert s.log({"kind": "step", "summary": "py loop", "duration_ms": 3})["recorded"] == 1
merged = s.run.id
assert s.finished["status"] == "merged", s.finished

try:
    with fb.agents.session(intent="breaks", tools=["sql"]) as s2:
        s2.tools.call("sql_execute", {"sql": "update tickets set status = 'broken' where id = 5"})
        raise RuntimeError("the model gave up")
except RuntimeError:
    pass
assert s2.finished["status"] == "discarded", s2.finished

import asyncio
async def main():
    async with fb.agents.session(intent="async", tools=["sql"]) as s3:
        rows = await s3.tools.acall("sql_query", {"sql": "select count(*) as n from tickets"})
        assert "5" in json.dumps(rows), rows
    return s3
s3 = asyncio.run(main())
assert s3.finished["status"] == "merged", s3.finished
print(json.dumps({"merged": merged, "discarded": s2.run.id}))
"#;

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let up = provider().await;
    for body in [
        json!({ "name": "anthropic", "kind": "anthropic", "secret": { "api_key": KEY }, "meta": { "base_url": format!("{up}/anthropic"), "allow_private": true } }),
        json!({ "name": "openai", "kind": "openai", "secret": { "api_key": KEY }, "meta": { "base_url": format!("{up}/openai"), "allow_private": true } }),
    ] {
        let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body)).await;
        assert_eq!(s, 201, "{v}");
    }
    let (s, v) = t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "create table tickets (id int primary key, status text)" }))).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t
        .svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "insert into tickets values (1, 'open'), (2, 'open'), (3, 'open'), (4, 'open'), (5, 'open')" })))
        .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "helper", "policy": "open" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent = v["token"].as_str().unwrap().to_string();
    let sdk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");

    if have("node") {
        let index = url::Url::from_file_path(sdk.join("typescript/index.mjs").canonicalize().unwrap()).unwrap().to_string();
        let out = tokio::process::Command::new("node")
            .args(["--input-type=module", "-e", TS])
            .env("INDEX", index)
            .env("URL", &t.base)
            .env("AGENT", &agent)
            .output()
            .await
            .unwrap();
        let ids = report(&out, "node");
        let merged = ids["merged"].as_str().unwrap();
        let main = t.main_text("select id, status from tickets order by id").await;
        assert!(main.contains("closed") && !main.contains("broken"), "ticket 1 closed, the discarded run's change gone: {main}");
        let ledger = t.kinds(merged, &["llm", "sql", "memory.add", "step", "handoff", "checkpoint"]).await;
        let step = ledger.iter().find(|e| e["kind"] == "step").unwrap();
        assert_eq!(step["detail"]["source"], "client", "{step}");
        assert_eq!(ledger.iter().filter(|e| e["kind"] == "llm").count(), 2, "two model calls: {ledger:?}");
        let (s, v) = t.svc(M::GET, &format!("/agents/v1/runs/{merged}"), None).await;
        assert_eq!((s, &v["thread"], &v["status"]), (200, &json!("conv-ts"), &json!("merged")), "{v}");
        assert!(v["usage"]["calls"].as_i64() >= Some(2), "the run's model spend: {v}");
        // the memory the session added, scoped to its person and thread, merged with the run
        let mut found = Value::Null;
        for _ in 0..50 {
            let (s, v) = t.svc(M::POST, "/memory/v1/search", Some(json!({ "query": "email", "scope": { "user_id": "dana", "thread": "conv-ts" } }))).await;
            assert_eq!(s, 200, "{v}");
            found = v;
            if found["memories"][0]["content"] == "Dana prefers email" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(found["memories"][0]["content"], "Dana prefers email", "{found}");
        let (s, v) = t.svc(M::GET, &format!("/agents/v1/runs/{}", ids["discarded"].as_str().unwrap()), None).await;
        assert_eq!((s, &v["status"]), (200, &json!("discarded")), "{v}");
    }

    if have("python3") {
        let out = tokio::process::Command::new("python3")
            .args(["-c", PY])
            .env("PYTHONPATH", sdk.join("python"))
            .env("URL", &t.base)
            .env("AGENT", &agent)
            .output()
            .await
            .unwrap();
        let ids = report(&out, "python");
        let merged = ids["merged"].as_str().unwrap();
        let main = t.main_text("select id from tickets where status = 'closed' order by id").await;
        for id in ["3", "4"] {
            assert!(main.contains(id), "ticket {id} closed: {main}");
        }
        assert!(!t.main_text("select id from tickets where status = 'broken'").await.contains('5'), "the discarded run's change is gone");
        let ledger = t.kinds(merged, &["llm", "sql", "step"]).await;
        let llm: Vec<&Value> = ledger.iter().filter(|e| e["kind"] == "llm").collect();
        assert_eq!(llm.len(), 4, "two Chat Completions and two Responses calls: {ledger:?}");
        assert!(llm.iter().any(|e| e["detail"]["format"] == "openai_responses"), "{llm:?}");
    }
}

const OPEN: &str = "max_rows = 100\n";

async fn start(mode: DbMode, name: &str) -> Option<(forkbase::Running, std::path::PathBuf, Option<PgDb>)> {
    let pg = match mode {
        DbMode::Postgres => Some(PgDb::make().await?),
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return None;
    }
    let data = temp_dir(name);
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/open.toml"), OPEN).unwrap();
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.expect("started");
    Some((r, data, pg))
}

#[tokio::test]
async fn toolkit_on_postgres() {
    let Some((r, data, _pg)) = start(DbMode::Postgres, "toolkit-pg").await else { return };
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn toolkit_on_chronos() {
    let Some((r, data, _)) = start(DbMode::Chronos, "toolkit-chronos").await else { return };
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
