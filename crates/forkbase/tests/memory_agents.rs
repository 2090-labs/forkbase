//! Memory for agents, end to end in both database modes, against scripted stand-ins for Anthropic and an
//! OpenAI-compatible model: a declared chat agent with `memory:` remembers a fact a person tells it (staged in its
//! run, merged with the turn, filed under that person and thread) and recalls it into its prompt in a later turn;
//! another person's turns recall nothing of it. An MCP client's memory tools stage writes in its run and read them
//! back. `POST /memory/v1/extract` turns a conversation into memories, with the service key and inside a run.

use crate::common::*;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const KEY: &str = "sk-ant-test-MEMSECRET-5555";

fn reply(content: Vec<Value>, stop: &str) -> axum::response::Response {
    axum::Json(json!({
        "id": "msg_x", "type": "message", "role": "assistant", "model": "claude-mem", "stop_reason": stop, "content": content,
        "usage": { "input_tokens": 50, "output_tokens": 10, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 },
    }))
    .into_response()
}

/// The chat script: "remember ..." makes a memory_add call; a tool's result is answered "Noted."; anything else is
/// answered with what the system prompt recalled.
fn script(v: &Value) -> axum::response::Response {
    let last = v["messages"].as_array().and_then(|m| m.last()).cloned().unwrap_or(Value::Null);
    match &last["content"] {
        Value::String(text) if text.starts_with("remember") => reply(
            vec![json!({ "type": "tool_use", "id": "t1", "name": "memory_add", "input": { "content": "Ann prefers short answers", "kind": "preference" } })],
            "tool_use",
        ),
        Value::Array(_) => reply(vec![json!({ "type": "text", "text": "Noted." })], "end_turn"),
        _ => {
            let system = v["system"].as_str().unwrap_or_default();
            let said = if system.contains("Ann prefers short answers") { "I recall: short answers" } else { "Nothing recalled" };
            reply(vec![json!({ "type": "text", "text": said })], "end_turn")
        }
    }
}

/// Chat Completions for extract: two facts, as JSON in the answer's text.
fn facts() -> axum::response::Response {
    let text = "{\"facts\": [{\"content\": \"Ann lives in Lisbon\", \"kind\": \"fact\", \"importance\": 0.6}, \
                {\"content\": \"Ann is learning Portuguese\", \"kind\": \"fact\"}]}";
    axum::Json(json!({
        "id": "c1", "object": "chat.completion", "model": "fact-model",
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 40, "completion_tokens": 20, "total_tokens": 60 },
    }))
    .into_response()
}

async fn provider() -> String {
    let app = axum::Router::new()
        .route(
            "/anthropic/v1/messages",
            axum::routing::post(|h: axum::http::HeaderMap, b: Bytes| async move {
                if h.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(KEY) {
                    return (StatusCode::UNAUTHORIZED, "{\"type\":\"error\"}").into_response();
                }
                script(&serde_json::from_slice(&b).unwrap_or(Value::Null))
            }),
        )
        .route("/facts/v1/chat/completions", axum::routing::post(|| async { facts() }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    anon: String,
}

impl T {
    /// A call with `token` (a person's or an agent's, with the anon key) or the service key.
    async fn call(&self, m: M, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base));
        r = match token {
            Some(t) => r.header("apikey", &self.anon).bearer_auth(t),
            None => r.header("apikey", &self.service).bearer_auth(&self.service),
        };
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn person(&self, email: &str) -> (String, String) {
        let (s, v) = self.call(M::POST, "/auth/v1/signup", Some(&self.anon.clone()), Some(json!({ "email": email, "password": "correct horse" }))).await;
        assert_eq!(s, 201, "{v}");
        (v["access_token"].as_str().unwrap().to_string(), v["user"]["id"].as_str().unwrap().to_string())
    }

    /// Sends `content` in a thread and waits for the reply to settle.
    async fn turn(&self, thread: &str, content: &str, token: &str) -> Value {
        let (s, v) = self.call(M::POST, &format!("/chat/v1/threads/{thread}/messages"), Some(token), Some(json!({ "content": content }))).await;
        assert_eq!(s, 202, "{v}");
        let mid = v["reply"]["id"].as_str().unwrap().to_string();
        let until = Instant::now() + Duration::from_secs(120);
        loop {
            let (s, t) = self.call(M::GET, &format!("/chat/v1/threads/{thread}"), Some(token), None).await;
            assert_eq!(s, 200, "{t}");
            let m = t["messages"].as_array().unwrap().iter().find(|m| m["id"] == mid).cloned().unwrap();
            if m["status"] != "working" || Instant::now() > until {
                return m;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn search(&self, scope: Value, query: &str) -> Vec<String> {
        let (s, v) = self.call(M::POST, "/memory/v1/search", None, Some(json!({ "query": query, "scope": scope }))).await;
        assert_eq!(s, 200, "{v}");
        v["memories"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap().to_string()).collect()
    }

    /// An MCP tool's result: (isError, structuredContent or the text as JSON).
    async fn tool(&self, token: &str, name: &str, args: Value) -> (bool, Value) {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let res = self.http.post(format!("{}/mcp", self.base)).bearer_auth(token).json(&body).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let v: Value = res.json().await.unwrap();
        let r = &v["result"];
        let out = if r["structuredContent"].is_object() {
            r["structuredContent"].clone()
        } else {
            let t = r["content"][0]["text"].as_str().unwrap_or_default();
            serde_json::from_str(t).unwrap_or(json!(t))
        };
        (r["isError"].as_bool().unwrap_or(false), out)
    }
}

const COMPANION: &str = "---\nname: companion\nmodel: anthropic/claude-mem\nchat: true\nmemory:\n  scopes: [user]\n  recall: 5\n\
                         limits: { timeout_s: 120 }\n---\nYou are a helpful companion.\n";

async fn flow(mode: DbMode) {
    let pg = match mode {
        DbMode::Postgres => match PgDb::make().await {
            Some(db) => Some(db),
            None => return,
        },
        DbMode::Chronos => None,
    };
    if !engine_here() || !engine_at_least((0, 9, 2)) {
        return;
    }
    let up = provider().await;
    let data = temp_dir("memory-agents");
    let r = forkbase::start(config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[])).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), anon: r.keys.anon.clone() };
    for body in [
        json!({ "name": "anthropic", "kind": "anthropic", "secret": { "api_key": KEY }, "meta": { "base_url": format!("{up}/anthropic"), "allow_private": true } }),
        json!({ "name": "facts", "kind": "openai_compatible", "secret": { "api_key": "sk-facts" }, "meta": { "base_url": format!("{up}/facts"), "allow_private": true } }),
    ] {
        let (s, v) = t.call(M::POST, "/gateway/v1/connections", None, Some(body)).await;
        assert_eq!(s, 201, "{v}");
    }
    // runs need a table of the app's to fork
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create table public.items (id int primary key, user_id text, name text)").await.unwrap();
    drop(c);
    let (s, f) = t.call(M::POST, "/jobs/v1/functions", None, Some(json!({ "name": "companion", "files": { "agent.md": COMPANION } }))).await;
    assert_eq!(s, 201, "{f}");
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, _) = t.person("bob@example.com").await;

    // ---- a declared agent remembers what a person tells it, and recalls it in a later thread ----
    let (s, th) = t.call(M::POST, "/chat/v1/threads", Some(&ann), Some(json!({ "agent": "companion" }))).await;
    assert_eq!(s, 201, "{th}");
    let ta = th["id"].as_str().unwrap().to_string();
    let a1 = t.turn(&ta, "remember: I like short answers", &ann).await;
    assert_eq!((a1["status"].as_str(), a1["content"].as_str()), (Some("done"), Some("Noted.")), "{a1}");
    assert_eq!(t.search(json!({ "user_id": ann_id }), "short answers").await, vec!["Ann prefers short answers"], "merged with the turn");
    let (s, th) = t.call(M::POST, "/chat/v1/threads", Some(&ann), Some(json!({ "agent": "companion" }))).await;
    assert_eq!(s, 201, "{th}");
    let a2 = t.turn(th["id"].as_str().unwrap(), "hello again", &ann).await;
    assert_eq!(a2["content"], "I recall: short answers", "{a2}");
    // the person reads it as their own
    let (s, v) = t.call(M::GET, "/memory/v1/profile", Some(&ann), None).await;
    assert_eq!((s, v["memories"][0]["content"].as_str()), (200, Some("Ann prefers short answers")), "{v}");
    // another person's turns recall nothing of Ann's
    let (_, th) = t.call(M::POST, "/chat/v1/threads", Some(&bob), Some(json!({ "agent": "companion" }))).await;
    let b1 = t.turn(th["id"].as_str().unwrap(), "hello", &bob).await;
    assert_eq!(b1["content"], "Nothing recalled", "{b1}");

    // ---- extract: the service key writes straight away ----
    let convo = json!([{ "role": "user", "content": "I moved to Lisbon and I'm learning Portuguese." }, { "role": "assistant", "content": "Nice!" }]);
    let (s, v) = t.call(M::POST, "/memory/v1/extract", None, Some(json!({ "messages": convo, "scope": { "user_id": ann_id }, "model": "facts/fact-model" }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["facts"].as_array().map(|f| f.iter().filter(|x| x["written"] == true).count()), Some(2), "{v}");
    assert_eq!(t.search(json!({ "user_id": ann_id }), "Lisbon").await, vec!["Ann lives in Lisbon"]);
    // again: both are duplicates now, nothing written
    let (_, v) = t.call(M::POST, "/memory/v1/extract", None, Some(json!({ "messages": convo, "scope": { "user_id": ann_id }, "model": "facts/fact-model" }))).await;
    assert_eq!(v["facts"].as_array().map(|f| f.iter().filter(|x| x["written"] == true).count()), Some(0), "{v}");

    // ---- MCP: an agent's memory tools, writes staged in its run ----
    let (s, v) = t.call(M::POST, "/agents/v1/agents", None, Some(json!({ "name": "helper" }))).await;
    assert_eq!(s, 201, "{v}");
    let tok = v["token"].as_str().unwrap().to_string();
    let res = t.http.post(format!("{}/mcp", t.base)).bearer_auth(&tok).json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).send().await.unwrap();
    let list: Value = res.json().await.unwrap();
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
    for n in ["memory_search", "memory_profile", "memory_add", "memory_update", "memory_forget"] {
        assert!(names.contains(&n), "{n}: {names:?}");
    }
    let (err, run) = t.tool(&tok, "start_run", json!({ "intent": "remember Ann's team" })).await;
    assert!(!err, "{run}");
    let run_id = run["id"].as_str().unwrap().to_string();
    let scope = json!({ "user_id": ann_id });
    let (err, v) = t.tool(&tok, "memory_add", json!({ "content": "Ann works on the payments team", "scope": scope })).await;
    assert!(err, "a write needs a run: {v}");
    let (err, v) = t.tool(&tok, "memory_add", json!({ "content": "Ann works on the payments team", "scope": scope, "run": run_id })).await;
    assert!(!err && v["staged"] == true, "{v}");
    let (_, v) = t.tool(&tok, "memory_search", json!({ "query": "payments team", "scope": scope })).await;
    assert_eq!(v["memories"].as_array().map(Vec::len), Some(0), "not merged yet: {v}");
    let (_, v) = t.tool(&tok, "memory_search", json!({ "query": "payments team", "scope": scope, "run": run_id })).await;
    assert_eq!(v["memories"][0]["content"], "Ann works on the payments team", "the run sees it: {v}");
    // extract inside the run: through /llm/v1 with the run's token, staged
    let (s, v) = t.call(M::POST, "/agents/v1/runs", None, Some(json!({ "agent": "helper", "intent": "extract" }))).await;
    assert_eq!(s, 201, "{v}");
    let (run2, tok2) = (v["id"].as_str().unwrap().to_string(), v["token"].as_str().unwrap().to_string());
    let bobs = json!([{ "role": "user", "content": "I moved to Lisbon and I'm learning Portuguese." }]);
    let (s, v) = t.call(M::POST, "/memory/v1/extract", Some(&tok2), Some(json!({ "messages": bobs, "scope": { "user_id": "bob" }, "model": "facts/fact-model" }))).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["facts"].as_array().unwrap().iter().all(|f| f["staged"] == true), "{v}");
    assert!(t.search(json!({ "user_id": "bob" }), "Lisbon").await.is_empty(), "staged in the run");
    let (_, rv) = t.call(M::GET, &format!("/agents/v1/runs/{run2}"), None, None).await;
    assert!(rv["usage"]["calls"].as_i64().unwrap_or(0) >= 1, "metered to the run: {rv}");
    let (err, v) = t.tool(&tok, "propose_run", json!({ "run": run_id })).await;
    assert!(!err && v["status"] == "merged", "{v}");
    assert_eq!(t.search(scope.clone(), "payments").await, vec!["Ann works on the payments team"]);

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn memory_agents_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test]
async fn memory_agents_on_chronos() {
    flow(DbMode::Chronos).await;
}
