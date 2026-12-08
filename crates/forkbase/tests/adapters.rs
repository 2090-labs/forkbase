//! The OpenAI Agents SDK adapter (`forkbase.integrations.openai_agents`) and the Vercel AI SDK adapter
//! (`@chronosdb/forkbase/ai-sdk`) end to end, in both database modes, against a stub model provider whose system
//! prompt scripts its tool calls: a run's tools, function tools and a handoff, the model gateway, the ledger, memory,
//! the proposal, a discarded run, and a chat route's UI message stream with its `data-forkbase` parts.
//!
//! Needs a Python with `openai-agents` (`FORKBASE_FRAMEWORKS_PYTHON`, else `~/.cache/forkbase-fw/lg/bin/python`) and a
//! folder with `ai` 7 and `@ai-sdk/openai` installed (`FORKBASE_AISDK_DIR`, else `~/.cache/forkbase-fw/aisdk`).

use crate::common::*;
use axum::body::Bytes;
use axum::response::IntoResponse;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const OPENAI_AGENTS: &str = include_str!("openai_agents_flow.py");
const AI_SDK: &str = include_str!("ai_sdk_flow.mjs");
const OPEN: &str = "max_rows = 100\n";

pub(crate) fn home(rel: &str) -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| Path::new(&h).join(rel))
}

/// A Python that can import `agents` (the OpenAI Agents SDK).
fn python() -> Option<String> {
    python_with("agents", "openai-agents")
}

/// A Python that can import `module` (from the pip package `package`).
pub(crate) fn python_with(module: &str, package: &str) -> Option<String> {
    let mut tries: Vec<String> = std::env::var("FORKBASE_FRAMEWORKS_PYTHON").into_iter().collect();
    tries.extend(home(".cache/forkbase-fw/lg/bin/python").map(|p| p.to_string_lossy().into_owned()));
    tries.push("python3".into());
    let found = tries.into_iter().find(|p| std::process::Command::new(p).args(["-c", &format!("import {module}")]).output().is_ok_and(|o| o.status.success()));
    if found.is_none() {
        skip(&format!("no Python with {package} (set FORKBASE_FRAMEWORKS_PYTHON)"));
    }
    found
}

/// A folder whose `node_modules` has `ai` and `@ai-sdk/openai`.
fn ai_sdk_dir() -> Option<PathBuf> {
    node_dir(&["ai", "@ai-sdk/openai"])
}

/// A folder whose `node_modules` has these packages (`FORKBASE_AISDK_DIR`, else `~/.cache/forkbase-fw/aisdk`).
pub(crate) fn node_dir(packages: &[&str]) -> Option<PathBuf> {
    let dir = std::env::var_os("FORKBASE_AISDK_DIR").map(PathBuf::from).or_else(|| home(".cache/forkbase-fw/aisdk"));
    let found = dir.filter(|d| packages.iter().all(|p| d.join("node_modules").join(p).join("package.json").exists()));
    if found.is_none() {
        skip(&format!("no folder with {packages:?} installed (set FORKBASE_AISDK_DIR)"));
    }
    found
}

/// The text of a message's content: a string, or parts with `text`.
fn text_of(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
        _ => String::new(),
    }
}

/// The script's `DO <tool> <json>` lines, as (tool, arguments).
fn steps(system: &str) -> Vec<(&str, &str)> {
    system
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("DO "))
        .filter_map(|l| l.split_once(' '))
        .filter(|(_, args)| args.trim_start().starts_with('{'))
        .collect()
}

/// The scripted model's next move for a system prompt, given how many of its calls were answered: each
/// `DO <tool> <json>` line is a tool call, in order; then the answer `done: <name>` (the `AGENT <name>` line's, else
/// the prompt's first line). `Err` is the answer, `Ok` the call's tool and arguments.
pub(crate) fn next_move(system: &str, answered: usize) -> Result<(String, String), String> {
    let steps = steps(system);
    match steps.get(answered) {
        Some((name, args)) => Ok((name.to_string(), args.to_string())),
        None => {
            let agent = system.lines().find_map(|l| l.trim_start().strip_prefix("AGENT ")).and_then(|r| r.split_whitespace().next());
            let name = agent.unwrap_or_else(|| system.lines().next().unwrap_or(""));
            Err(format!("done: {name}"))
        }
    }
}

/// A key for a script's calls (their ids start with it, so the answered ones can be counted): a hash of its `AGENT`
/// and `DO` lines, so context a framework adds to the prompt between steps (working memory) doesn't change it.
pub(crate) fn key_of(system: &str) -> String {
    let script: String = system
        .lines()
        .map(str::trim_start)
        .filter(|l| l.starts_with("AGENT ") || (l.starts_with("DO ") && steps(l).len() == 1))
        .collect::<Vec<_>>()
        .join("\n");
    let text = if script.is_empty() { system } else { &script };
    format!("k{:08x}", text.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)))
}

/// The scripted model on Chat Completions.
fn script(v: &Value) -> (Value, &'static str) {
    let msgs = v["messages"].as_array().cloned().unwrap_or_default();
    let system: String = msgs.iter().filter(|m| m["role"] == "system" || m["role"] == "developer").map(|m| text_of(&m["content"])).collect::<Vec<_>>().join("\n");
    let key = key_of(&system);
    let done = msgs.iter().filter(|m| m["role"] == "tool" && m["tool_call_id"].as_str().is_some_and(|id| id.starts_with(&key))).count();
    match next_move(&system, done) {
        Ok((name, args)) => (
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": format!("{key}_{done}"), "type": "function", "function": { "name": name, "arguments": args } }] }),
            "tool_calls",
        ),
        Err(answer) => (json!({ "role": "assistant", "content": answer }), "stop"),
    }
}

/// The scripted model on Anthropic Messages. Claude Code names MCP tools `mcp__<server>__<tool>`: a script's bare
/// tool name is matched to the request's tools.
fn script_messages(v: &Value) -> (Value, &'static str) {
    // the system's blocks, one per line (Claude Code sends a header block before the prompt)
    let system = match &v["system"] {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        other => text_of(other),
    };
    let key = key_of(&system);
    let done = v["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter(|p| p["type"] == "tool_result" && p["tool_use_id"].as_str().is_some_and(|id| id.starts_with(&format!("toolu_{key}"))))
        .count();
    match next_move(&system, done) {
        Ok((name, args)) => {
            let full = v["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).find(|n| *n == name || n.ends_with(&format!("__{name}"))).unwrap_or(&name).to_string();
            let input: Value = serde_json::from_str(&args).unwrap_or(json!({}));
            (json!([{ "type": "tool_use", "id": format!("toolu_{key}_{done}"), "name": full, "input": input }]), "tool_use")
        }
        Err(answer) => (json!([{ "type": "text", "text": answer }]), "end_turn"),
    }
}

/// Server-sent events for a Messages answer.
fn messages_events(model: &Value, content: &Value, stop: &str) -> String {
    let ev = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let mut out = ev(
        "message_start",
        json!({ "type": "message_start", "message": { "id": "msg_1", "type": "message", "role": "assistant", "model": model, "content": [],
            "stop_reason": null, "stop_sequence": null, "usage": { "input_tokens": 100, "output_tokens": 1 } } }),
    );
    for (i, c) in content.as_array().into_iter().flatten().enumerate() {
        if c["type"] == "text" {
            out += &ev("content_block_start", json!({ "type": "content_block_start", "index": i, "content_block": { "type": "text", "text": "" } }));
            out += &ev("content_block_delta", json!({ "type": "content_block_delta", "index": i, "delta": { "type": "text_delta", "text": c["text"] } }));
        } else {
            out += &ev("content_block_start", json!({ "type": "content_block_start", "index": i, "content_block": { "type": "tool_use", "id": c["id"], "name": c["name"], "input": {} } }));
            out += &ev("content_block_delta", json!({ "type": "content_block_delta", "index": i, "delta": { "type": "input_json_delta", "partial_json": c["input"].to_string() } }));
        }
        out += &ev("content_block_stop", json!({ "type": "content_block_stop", "index": i }));
    }
    out += &ev("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": { "output_tokens": 20 } }));
    out + &ev("message_stop", json!({ "type": "message_stop" }))
}

/// The scripted provider: Chat Completions and Anthropic Messages (streamed or not) at `/v1`.
pub(crate) async fn provider() -> String {
    let app = axum::Router::new()
        .route(
            "/v1/messages",
            axum::routing::post(|b: Bytes| async move {
                let v: Value = serde_json::from_slice(&b).unwrap();
                let (content, stop) = script_messages(&v);
                if v["stream"] == true {
                    return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], messages_events(&v["model"], &content, stop)).into_response();
                }
                axum::Json(json!({
                    "id": "msg_1", "type": "message", "role": "assistant", "model": v["model"], "content": content,
                    "stop_reason": stop, "stop_sequence": null, "usage": { "input_tokens": 100, "output_tokens": 20 },
                }))
                .into_response()
            }),
        )
        .route("/v1/messages/count_tokens", axum::routing::post(|| async { axum::Json(json!({ "input_tokens": 10 })) }))
        .route("/v1/models", axum::routing::get(|| async { axum::Json(json!({ "data": [], "has_more": false })) }))
        .route(
        "/v1/chat/completions",
        axum::routing::post(|b: Bytes| async move {
            let v: Value = serde_json::from_slice(&b).unwrap();
            let (msg, reason) = script(&v);
            let usage = json!({ "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 });
            if v["stream"] == true {
                let mut delta = json!({ "role": "assistant" });
                if let Some(calls) = msg["tool_calls"].as_array() {
                    let mut c = calls[0].clone();
                    c["index"] = json!(0);
                    delta["tool_calls"] = json!([c]);
                } else {
                    delta["content"] = msg["content"].clone();
                }
                let chunk = |extra: Value| {
                    let mut c = json!({ "id": "x", "object": "chat.completion.chunk", "created": 1, "model": v["model"] });
                    c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                    format!("data: {c}\n\n")
                };
                let body = [
                    chunk(json!({ "choices": [{ "index": 0, "delta": delta, "finish_reason": null }] })),
                    chunk(json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] })),
                    chunk(json!({ "choices": [], "usage": usage })),
                    "data: [DONE]\n\n".to_string(),
                ]
                .concat();
                return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body).into_response();
            }
            axum::Json(json!({
                "id": "x", "object": "chat.completion", "created": 1, "model": v["model"],
                "choices": [{ "index": 0, "message": msg, "finish_reason": reason }], "usage": usage,
            }))
            .into_response()
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

pub(crate) struct T {
    pub(crate) base: String,
    pub(crate) http: reqwest::Client,
    pub(crate) service: String,
}

impl T {
    pub(crate) async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    pub(crate) async fn sql(&self, q: &str) -> Value {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v["results"][0]["rows"].clone()
    }

    pub(crate) async fn run(&self, id: &str) -> Value {
        let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{id}"), None).await;
        assert_eq!(s, 200, "{v}");
        v
    }

    /// A run's ledger kinds once it shows `want` (entries are written in the background).
    pub(crate) async fn kinds(&self, run: &str, want: &[&str]) -> Vec<Value> {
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

pub(crate) fn report(out: &std::process::Output, who: &str) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{who}: {stdout}{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_str(stdout.lines().last().unwrap_or("")).unwrap_or_else(|_| panic!("{who}: {stdout}"))
}

async fn flow(r: &forkbase::Running, py: &str, aisdk: &Path, tag: &str) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let up = provider().await;
    let (s, v) = t
        .svc(M::POST, "/gateway/v1/connections", Some(json!({ "name": "openai", "kind": "openai", "secret": { "api_key": "sk-stub" }, "meta": { "base_url": up, "allow_private": true } })))
        .await;
    assert_eq!(s, 201, "{v}");
    t.sql("create table closed (id int primary key)").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "adapters", "policy": "open" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent = v["token"].as_str().unwrap().to_string();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");

    // OpenAI Agents SDK
    let out = tokio::process::Command::new(py)
        .args(["-c", OPENAI_AGENTS])
        .env("PYTHONPATH", sdk.join("python"))
        .env("URL", &t.base)
        .env("AGENT", &agent)
        .output()
        .await
        .unwrap();
    let ids = report(&out, "openai-agents");
    let merged = ids["merged"].as_str().unwrap();
    let run = t.run(merged).await;
    assert_eq!((&run["thread"], &run["status"]), (&json!("oa-1"), &json!("merged")), "{run}");
    let ledger = t.kinds(merged, &["llm", "tool", "handoff", "sql", "memory.add"]).await;
    let tool = ledger.iter().find(|e| e["kind"] == "tool").unwrap();
    assert_eq!((&tool["detail"]["source"], &tool["detail"]["agent"]), (&json!("client"), &json!("triage")), "{tool}");
    assert_eq!(ledger.iter().filter(|e| e["kind"] == "llm").count(), 5, "five model calls: {ledger:?}");
    let approved = t.run(ids["approved"].as_str().unwrap()).await;
    assert_eq!(approved["status"], "merged", "{approved}");
    let (s, mem) = t.svc(M::GET, "/memory/v1/memories?user_id=omar", None).await;
    assert_eq!(s, 200, "{mem}");
    assert_eq!(mem["memories"][0]["content"], "Omar wants refunds to his card", "{mem}");

    // Vercel AI SDK: the SDK's two files beside the AI SDK's node_modules
    let dir = aisdk.join(format!("fbsdk-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["index.mjs", "ai-sdk.mjs"] {
        std::fs::copy(sdk.join("typescript").join(f), dir.join(f)).unwrap();
    }
    let file = |p: PathBuf| url::Url::from_file_path(p.canonicalize().unwrap()).unwrap().to_string();
    let out = tokio::process::Command::new("node")
        .args(["--input-type=module", "-e", AI_SDK])
        .current_dir(&dir)
        .env("INDEX", file(dir.join("index.mjs")))
        .env("AISDK", file(dir.join("ai-sdk.mjs")))
        .env("AI", file(aisdk.join("node_modules/ai/dist/index.js")))
        .env("URL", &t.base)
        .env("AGENT", &agent)
        .output()
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let ids = report(&out, "ai-sdk");
    for (key, thread) in [("merged", "ai-1"), ("chat", "ai-2")] {
        let run = t.run(ids[key].as_str().unwrap()).await;
        assert_eq!((&run["thread"], &run["status"]), (&json!(thread), &json!("merged")), "{key}: {run}");
        t.kinds(ids[key].as_str().unwrap(), &["llm", "sql"]).await;
    }

    // what the merged runs wrote reached main, the discarded runs' rows (202, 302) didn't
    let rows = t.sql("select id from closed order by id").await;
    assert_eq!(rows, json!([["201"], ["204"], ["301"], ["303"]]), "{rows}");
}

async fn start(mode: DbMode, name: &str) -> Option<(forkbase::Running, PathBuf, Option<PgDb>, String, PathBuf)> {
    let pg = match mode {
        DbMode::Postgres => Some(PgDb::make().await?),
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return None;
    }
    let py = python()?;
    let aisdk = ai_sdk_dir()?;
    let data = temp_dir(name);
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/open.toml"), OPEN).unwrap();
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.expect("started");
    Some((r, data, pg, py, aisdk))
}

#[tokio::test]
async fn adapters_on_postgres() {
    let Some((r, data, _pg, py, aisdk)) = start(DbMode::Postgres, "adapters-pg").await else { return };
    flow(&r, &py, &aisdk, "pg").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn adapters_on_chronos() {
    let Some((r, data, _, py, aisdk)) = start(DbMode::Chronos, "adapters-chronos").await else { return };
    flow(&r, &py, &aisdk, "chronos").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
