//! The model gateway (M11) end to end in both database modes, against a local stand-in for Anthropic, OpenAI and an
//! OpenAI-compatible server: calls with a run's token reach the provider with the connection's key (never the
//! token), streams pass through byte for byte, usage and cost land on the run, the policy's `models` and budgets
//! refuse calls, hold or reject the run when it is proposed, and `max_tokens` is lowered to the tokens left. OpenAI's
//! Responses pass through statelessly: `store` false, state and hosted tools refused, usage from the terminal event.

use crate::common::*;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ANTHROPIC_KEY: &str = "sk-ant-test-ANTHSECRET-1111";
const OPENAI_KEY: &str = "sk-test-OPENAISECRET-2222";

/// The Anthropic stream the stand-in sends, as is.
fn anthropic_sse(model: &str, max: i64) -> String {
    let out = max.min(500);
    [
        format!("event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"{model}\",\"content\":[],\"usage\":{{\"input_tokens\":1000,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":1}}}}}}\n\n"),
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".to_string(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Approve \"}}\n\n".to_string(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"claim c1.\"}}\n\n".to_string(),
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_string(),
        format!("event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":{out}}}}}\n\n"),
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
    ]
    .concat()
}

/// A Responses answer: a message, or a call of the first function tool when the input doesn't end in its output.
fn responses_answer(v: &Value) -> Value {
    let model = v["model"].as_str().unwrap_or_default();
    let max = v["max_output_tokens"].as_i64().unwrap_or(500);
    let last_is_output = v["input"].as_array().and_then(|a| a.last()).is_some_and(|i| i["type"] == "function_call_output");
    let tool = v["tools"].as_array().and_then(|t| t.iter().find(|t| t["type"] == "function")).map(|t| t["name"].clone());
    let output = match tool {
        Some(name) if !last_is_output => json!([{ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": name, "arguments": "{\"id\":\"c1\"}", "status": "completed" }]),
        _ => json!([{ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "content": [{ "type": "output_text", "text": if model == "gpt-huge" { "y".repeat(1_200_000) } else { "Approve claim c1.".to_string() }, "annotations": [] }] }]),
    };
    let (status, usage) = match model {
        "gpt-failed" => ("failed", Value::Null),
        "gpt-incomplete" => ("incomplete", json!({ "input_tokens": 1200, "input_tokens_details": { "cached_tokens": 200, "cache_write_tokens": 0 }, "output_tokens": max.min(500), "output_tokens_details": { "reasoning_tokens": 50 }, "total_tokens": 1200 + max.min(500) })),
        _ => ("completed", json!({ "input_tokens": 1200, "input_tokens_details": { "cached_tokens": 200, "cache_write_tokens": 0 }, "output_tokens": max.min(500), "output_tokens_details": { "reasoning_tokens": 50 }, "total_tokens": 1200 + max.min(500) })),
    };
    let mut r = json!({ "id": "resp_1", "object": "response", "status": status, "model": model, "output": output, "usage": usage });
    if model == "gpt-failed" {
        r["error"] = json!({ "code": "server_error", "message": "boom" });
    }
    if model == "gpt-incomplete" {
        r["incomplete_details"] = json!({ "reason": "max_output_tokens" });
    }
    r
}

/// The Responses stream the stand-in sends for `v`, as is.
fn responses_sse(v: &Value) -> String {
    let done = responses_answer(v);
    let mut start = done.clone();
    start["status"] = json!("in_progress");
    start["usage"] = Value::Null;
    start["output"] = json!([]);
    let terminal = match done["status"].as_str() {
        Some("failed") => "response.failed",
        Some("incomplete") => "response.incomplete",
        _ => "response.completed",
    };
    let events = [
        json!({ "type": "response.created", "response": start }),
        json!({ "type": "response.in_progress", "response": start }),
        json!({ "type": "response.output_item.added", "output_index": 0, "item": { "type": "message", "id": "msg_1", "role": "assistant", "content": [] } }),
        json!({ "type": "response.content_part.added", "output_index": 0, "content_index": 0, "part": { "type": "output_text", "text": "" } }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": "Approve " }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": "claim c1." }),
        json!({ "type": "response.output_text.done", "output_index": 0, "content_index": 0, "text": "Approve claim c1." }),
        json!({ "type": "response.content_part.done", "output_index": 0, "content_index": 0 }),
        json!({ "type": "response.output_item.done", "output_index": 0 }),
        json!({ "type": terminal, "response": done }),
    ];
    events
        .into_iter()
        .enumerate()
        .map(|(i, mut e)| {
            e["sequence_number"] = json!(i);
            format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())
        })
        .collect()
}

/// What the stand-in was sent: (path, headers as text, body).
type Got = Arc<Mutex<Vec<(String, String, Value)>>>;

async fn provider() -> (String, Got) {
    let got: Got = Arc::default();
    let (g1, g2, g3, g4, g5) = (got.clone(), got.clone(), got.clone(), got.clone(), got.clone());
    let headers_of = |h: &HeaderMap| h.iter().map(|(k, v)| format!("{k}: {}", v.to_str().unwrap_or(""))).collect::<Vec<_>>().join("\n");
    let app = axum::Router::new()
        .route(
            "/anthropic/v1/messages",
            axum::routing::post(move |h: HeaderMap, b: Bytes| {
                let g = g1.clone();
                async move {
                    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    g.lock().unwrap().push(("anthropic".into(), headers_of(&h), v.clone()));
                    if h.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(ANTHROPIC_KEY) {
                        return (StatusCode::UNAUTHORIZED, [("content-type", "application/json")], "{\"type\":\"error\"}".to_string()).into_response();
                    }
                    let model = v["model"].as_str().unwrap_or_default().to_string();
                    if model == "claude-overloaded" {
                        return (StatusCode::from_u16(529).unwrap(), [("content-type", "application/json")], "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}".to_string()).into_response();
                    }
                    let max = v["max_tokens"].as_i64().unwrap_or(0);
                    if v["stream"] == true {
                        return ([("content-type", "text/event-stream")], anthropic_sse(&model, max)).into_response();
                    }
                    axum::Json(json!({
                        "id": "msg_2", "type": "message", "role": "assistant", "model": model, "stop_reason": "end_turn",
                        "content": [{ "type": "text", "text": "Approve claim c1." }],
                        "usage": { "input_tokens": 1000, "output_tokens": max.min(500), "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 },
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/openai/v1/chat/completions",
            axum::routing::post(move |h: HeaderMap, b: Bytes| {
                let g = g2.clone();
                async move {
                    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    g.lock().unwrap().push(("openai".into(), headers_of(&h), v.clone()));
                    if h.get("authorization").and_then(|v| v.to_str().ok()) != Some(&format!("Bearer {OPENAI_KEY}")) {
                        return (StatusCode::UNAUTHORIZED, "no").into_response();
                    }
                    if v["stream"] == true {
                        let mut s = String::new();
                        for w in ["Approve", " claim"] {
                            s.push_str(&format!("data: {}\n\n", json!({ "model": v["model"], "choices": [{ "delta": { "content": w } }], "usage": null })));
                        }
                        if v["stream_options"]["include_usage"] == true {
                            s.push_str(&format!("data: {}\n\n", json!({ "model": v["model"], "choices": [], "usage": { "prompt_tokens": 200, "completion_tokens": 100 } })));
                        }
                        s.push_str("data: [DONE]\n\n");
                        return ([("content-type", "text/event-stream")], s).into_response();
                    }
                    axum::Json(json!({ "model": v["model"], "choices": [{ "message": { "content": "Approve" } }], "usage": { "prompt_tokens": 200, "completion_tokens": 100 } }))
                        .into_response()
                }
            }),
        )
        .route(
            "/openai/v1/responses",
            axum::routing::post(move |h: HeaderMap, b: Bytes| {
                let g = g4.clone();
                async move {
                    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    g.lock().unwrap().push(("openai_responses".into(), headers_of(&h), v.clone()));
                    if h.get("authorization").and_then(|v| v.to_str().ok()) != Some(&format!("Bearer {OPENAI_KEY}")) {
                        return (StatusCode::UNAUTHORIZED, "no").into_response();
                    }
                    if v["stream"] == true {
                        return ([("content-type", "text/event-stream")], responses_sse(&v)).into_response();
                    }
                    axum::Json(responses_answer(&v)).into_response()
                }
            }),
        )
        .route(
            "/compat/v1/responses",
            axum::routing::post(move |h: HeaderMap, b: Bytes| {
                let g = g5.clone();
                async move {
                    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    g.lock().unwrap().push(("compat_responses".into(), headers_of(&h), v.clone()));
                    // a local server that reports no usage
                    axum::Json(json!({ "id": "resp_9", "object": "response", "status": "completed", "model": v["model"], "output": [] }))
                }
            }),
        )
        .route(
            "/compat/v1/chat/completions",
            axum::routing::post(move |h: HeaderMap, b: Bytes| {
                let g = g3.clone();
                async move {
                    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    g.lock().unwrap().push(("compat".into(), headers_of(&h), v.clone()));
                    // a local server that reports no usage
                    axum::Json(json!({ "model": v["model"], "choices": [{ "message": { "content": "ok" } }] }))
                }
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), got)
}

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    seen: Mutex<Vec<String>>,
}

impl T {
    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", key).bearer_auth(key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        self.seen.lock().unwrap().push(t.clone());
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let k = self.service.clone();
        self.call(m, path, &k, body).await
    }
    /// A model call with `token` as `x-api-key` (Anthropic's way) or a Bearer token: status, headers, body text.
    async fn llm(&self, path: &str, token: &str, bearer: bool, body: Value) -> (u16, reqwest::header::HeaderMap, String) {
        let mut r = self.http.post(format!("{}/llm/v1/{path}", self.base)).json(&body);
        r = if bearer { r.bearer_auth(token) } else { r.header("x-api-key", token).header("anthropic-version", "2023-06-01") };
        let res = r.send().await.unwrap();
        let (s, h) = (res.status().as_u16(), res.headers().clone());
        let t = res.text().await.unwrap();
        self.seen.lock().unwrap().push(t.clone());
        (s, h, t)
    }
    /// The run's `llm` ledger entries, once there are `n` that `keep` keeps (entries are written after the spend).
    async fn llm_entries(&self, run: &str, token: &str, n: usize, keep: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut last = Value::Null;
        for _ in 0..100 {
            let (_, v) = self.call(M::GET, &format!("/agents/v1/runs/{run}/ledger"), token, None).await;
            let got: Vec<Value> = v["entries"].as_array().into_iter().flatten().filter(|e| e["kind"] == "llm" && keep(e)).cloned().collect();
            if got.len() >= n {
                return got;
            }
            last = v;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("run {run} never had {n} such llm entries: {last}");
    }
    /// A run of `agent`: (id, token).
    async fn open(&self, agent: &str) -> (String, String) {
        let (s, run) = self.svc(M::POST, "/agents/v1/runs", Some(json!({ "agent": agent }))).await;
        assert_eq!(s, 201, "{run}");
        (run["id"].as_str().unwrap().to_string(), run["token"].as_str().unwrap().to_string())
    }
    /// The run's usage once it has `calls` calls (streamed calls are counted when their stream ends).
    async fn usage(&self, run: &str, calls: i64) -> Value {
        for _ in 0..100 {
            let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{run}"), None).await;
            assert_eq!(s, 200, "{v}");
            if v["usage"]["calls"].as_i64() == Some(calls) {
                return v["usage"].clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("run {run} never had {calls} model calls");
    }
}

fn ask(model: &str, max: i64, stream: bool) -> Value {
    json!({ "model": model, "max_tokens": max, "stream": stream, "messages": [{ "role": "user", "content": "Should claim c1 be approved?" }] })
}

const CAPPED: &str = "max_rows = 100\n\
    [forkbase]\n\
    models = [\"anthropic/*\", \"openai/gpt-test\"]\n\
    max_cost_usd = 0.01\n";

const HOSTED: &str = "max_rows = 100\n\
    [forkbase]\n\
    model_tools = [\"web_search\"]\n\
    max_tokens = 100000\n";

const TOKENS: &str = "max_rows = 100\n\
    [forkbase]\n\
    max_tokens = 1200\n\
    over_budget = \"reject\"\n\
    require_run = true\n";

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
    let (up, got) = provider().await;
    let data = temp_dir("llm");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/capped.toml"), CAPPED).unwrap();
    std::fs::write(data.join("policies/tokens.toml"), TOKENS).unwrap();
    std::fs::write(data.join("policies/hosted.toml"), HOSTED).unwrap();
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), seen: Mutex::default() };

    // connections to the three providers, and prices
    for body in [
        json!({ "name": "anthropic", "kind": "anthropic", "secret": { "api_key": ANTHROPIC_KEY }, "meta": { "base_url": format!("{up}/anthropic"), "allow_private": true } }),
        json!({ "name": "openai", "kind": "openai", "secret": { "api_key": OPENAI_KEY }, "meta": { "base_url": format!("{up}/openai"), "allow_private": true } }),
        json!({ "name": "local", "kind": "openai_compatible", "meta": { "base_url": format!("{up}/compat/v1"), "allow_private": true } }),
    ] {
        let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body)).await;
        assert_eq!(s, 201, "{v}");
    }
    let (s, v) = t.svc(M::GET, "/gateway/v1/prices", None).await;
    assert_eq!(s, 200, "{v}");
    let haiku = v["prices"].as_array().unwrap().iter().find(|p| p["model"] == "claude-haiku-5-5").cloned().expect("a default price for claude-haiku-5-5");
    assert_eq!((haiku["source"].as_str(), haiku["input_usd"].as_f64()), (Some("default"), Some(0.1)), "{haiku}");
    for (model, i, o) in [("claude-test", 10.0, 20.0), ("gpt-test", 1.0, 2.0), ("gpt-resp", 1.0, 2.0)] {
        let (s, v) = t.svc(M::PUT, &format!("/gateway/v1/prices/{model}"), Some(json!({ "input_usd": i, "output_usd": o, "cached_input_usd": 0.1 }))).await;
        assert_eq!((s, v["source"].as_str()), (200, Some("admin")), "{v}");
    }
    assert_eq!(t.svc(M::PUT, "/gateway/v1/prices/x", Some(json!({ "input_usd": -1, "output_usd": 1 }))).await.0, 400);

    t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "create table public.notes (id text primary key, body text)" }))).await;
    for (name, policy) in [("free", None), ("capped", Some("capped")), ("counted", Some("tokens")), ("hosted", Some("hosted"))] {
        let mut b = json!({ "name": name });
        if let Some(p) = policy {
            b["policy"] = json!(p);
        }
        let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(b)).await;
        assert_eq!(s, 201, "{v}");
    }

    // 1. a run's calls: the connection's key goes out, never the run's token; answers come back as the provider sent them
    let (run1, tok1) = t.open("free").await;
    let (s, h, body) = t.llm("messages", &tok1, false, ask("anthropic/claude-haiku-5-5", 300, false)).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(h.get("x-forkbase-model").and_then(|v| v.to_str().ok()), Some("anthropic/claude-haiku-5-5"));
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["usage"]["output_tokens"], 300, "{v}");
    {
        let g = got.lock().unwrap();
        let (_, headers, sent) = g.last().unwrap();
        assert_eq!(sent["model"], "claude-haiku-5-5", "{sent}");
        assert!(headers.contains(ANTHROPIC_KEY) && !headers.contains(&tok1), "{headers}");
        assert!(headers.contains("anthropic-version: 2023-06-01"), "{headers}");
    }
    // a bare model: one anthropic connection
    let (s, _, body) = t.llm("messages", &tok1, true, ask("claude-haiku-5-5", 100, false)).await;
    assert_eq!(s, 200, "{body}");
    // streamed: the same bytes, in the same order
    let (s, h, body) = t.llm("messages", &tok1, false, ask("anthropic/claude-haiku-5-5", 400, true)).await;
    assert_eq!(s, 200, "{body}");
    assert!(h.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").starts_with("text/event-stream"));
    assert_eq!(body, anthropic_sse("claude-haiku-5-5", 400));
    // OpenAI, streamed: usage is asked for and counted
    let (s, _, body) = t.llm("chat/completions", &tok1, true, ask("openai/gpt-test", 100, true)).await;
    assert_eq!(s, 200, "{body}");
    assert!(body.contains("[DONE]"), "{body}");
    {
        let g = got.lock().unwrap();
        let (_, headers, sent) = g.last().unwrap();
        assert_eq!(sent["stream_options"]["include_usage"], true, "{sent}");
        assert!(headers.contains(OPENAI_KEY) && !headers.contains(&tok1), "{headers}");
    }
    // a local server with no usage: answered, counted as unmetered
    let (s, _, body) = t.llm("chat/completions", &tok1, true, ask("local/llama", 100, false)).await;
    assert_eq!(s, 200, "{body}");
    // two connections speak OpenAI's format: a bare model is ambiguous
    let (s, _, body) = t.llm("chat/completions", &tok1, true, ask("gpt-test", 100, false)).await;
    assert_eq!(s, 400, "{body}");
    // the wrong route for a connection's format
    let (s, _, body) = t.llm("messages", &tok1, false, ask("openai/gpt-test", 100, false)).await;
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("format_mismatch"), "{body}");
    // a provider's error comes back as it is, and is counted
    let (s, _, body) = t.llm("messages", &tok1, false, ask("anthropic/claude-overloaded", 100, false)).await;
    assert_eq!(s, 529, "{body}");
    // keys other than a run's or an agent's are refused
    assert_eq!(t.llm("messages", &t.service, false, ask("anthropic/claude-haiku-5-5", 10, false)).await.0, 403);
    assert_eq!(t.http.post(format!("{}/llm/v1/messages", t.base)).json(&ask("x", 1, false)).send().await.unwrap().status().as_u16(), 401);
    let u = t.usage(&run1, 6).await;
    // haiku: 3 calls of 1000 in, 300 + 100 + 400 out; gpt-test: 200 in, 100 out; local: unmetered; overloaded: no usage
    assert_eq!(u["input_tokens"], 3200, "{u}");
    assert_eq!(u["output_tokens"], 900, "{u}");
    assert_eq!(u["unmetered"], 2, "{u}");
    // 3000 x $0.10 + 800 x $0.50 per million, + 200 x $1 + 100 x $2 per million
    let cost = u["cost_usd"].as_f64().unwrap();
    assert!((cost - 0.0011).abs() < 1e-9, "{u}");
    let (_, v) = t.call(M::GET, &format!("/agents/v1/runs/{run1}/ledger"), &tok1, None).await;
    let llm: Vec<&Value> = v["entries"].as_array().unwrap().iter().filter(|e| e["kind"] == "llm").collect();
    assert!(llm.len() >= 6, "{v}");
    assert!(llm.iter().any(|e| e["detail"]["result"] == "unmetered" && e["detail"]["connection"] == "local"), "{v}");
    let models = t.call(M::GET, "/llm/v1/models", &tok1, None).await;
    assert_eq!(models.0, 200, "{}", models.1);
    assert!(models.1["data"].as_array().unwrap().iter().any(|m| m["id"] == "anthropic/claude-haiku-5-5"), "{}", models.1);

    // 2. a policy's models and cost budget: refused calls, then the run is held when proposed
    let (run2, tok2) = t.open("capped").await;
    let (s, _, body) = t.llm("chat/completions", &tok2, true, ask("openai/gpt-other", 100, false)).await;
    assert_eq!(s, 403, "{body}");
    assert!(body.contains("model_not_allowed"), "{body}");
    // 1000 x $10 + 500 x $20 per million = $0.02, past the $0.01 budget
    let (s, _, body) = t.llm("messages", &tok2, false, ask("anthropic/claude-test", 500, false)).await;
    assert_eq!(s, 200, "{body}");
    t.usage(&run2, 1).await;
    let (s, _, body) = t.llm("messages", &tok2, false, ask("anthropic/claude-test", 500, false)).await;
    assert_eq!(s, 402, "{body}");
    assert!(body.contains("budget_exhausted") && body.contains("spent $0.02 of $0.01"), "{body}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run2}/sql"), &tok2, Some(json!({ "sql": "insert into public.notes values ('n2', 'from capped')" }))).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run2}/propose"), &tok2, None).await;
    assert_eq!((s, v["status"].as_str()), (202, Some("held")), "{v}");
    assert!(v["reasons"].as_str().unwrap_or_default().contains("spent $0.02 of $0.01 on models"), "{v}");
    // a run that isn't open calls no model
    let (s, _, body) = t.llm("messages", &tok2, false, ask("anthropic/claude-haiku-5-5", 10, false)).await;
    assert_eq!(s, 409, "{body}");
    let (_, ledger) = t.svc(M::GET, &format!("/agents/v1/runs/{run2}/ledger"), None).await;
    assert!(ledger["entries"].as_array().unwrap().iter().any(|e| e["kind"] == "llm" && e["detail"]["result"] == "refused"), "{ledger}");

    // 3. a token budget: max_tokens lowered to what is left; past it, the run is rejected when proposed
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "counted2", "policy": "tokens" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent_tok = v["token"].as_str().unwrap().to_string();
    let (s, _, body) = t.llm("messages", &agent_tok, false, ask("anthropic/claude-haiku-5-5", 10, false)).await;
    assert_eq!(s, 403, "{body}");
    assert!(body.contains("run_required"), "{body}");
    let (run3, tok3) = t.open("counted").await;
    let (s, _, body) = t.llm("messages", &tok3, false, ask("anthropic/claude-haiku-5-5", 5000, false)).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(got.lock().unwrap().last().unwrap().2["max_tokens"], 1200, "lowered to the run's budget");
    t.usage(&run3, 1).await;
    let (s, _, body) = t.llm("messages", &tok3, false, ask("anthropic/claude-haiku-5-5", 10, false)).await;
    assert_eq!(s, 402, "{body}");
    t.call(M::POST, &format!("/agents/v1/runs/{run3}/sql"), &tok3, Some(json!({ "sql": "insert into public.notes values ('n3', 'x')" }))).await;
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run3}/propose"), &tok3, None).await;
    assert_eq!(s, 402, "{v}");
    let (_, v) = t.svc(M::GET, &format!("/agents/v1/runs/{run3}"), None).await;
    assert_eq!(v["status"], "rejected", "{v}");
    let (_, v) = t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "select count(*)::int as n from public.notes" }))).await;
    assert_eq!(v["results"][0]["rows"][0][0], "0", "nothing merged: {v}");

    // 4. spend a run made elsewhere, reported by the run
    let (run4, tok4) = t.open("free").await;
    let (s, v) = t
        .call(M::POST, &format!("/agents/v1/runs/{run4}/usage"), &tok4, Some(json!({ "model": "claude-haiku-5-5", "input_tokens": 1_000_000, "output_tokens": 0 })))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["cost_usd"].as_f64(), Some(0.1), "{v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run4}/usage"), &tok4, Some(json!({ "model": "mine", "cost_usd": 0.25 }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["usage"]["calls"], 2, "{v}");
    assert!((v["usage"]["cost_usd"].as_f64().unwrap() - 0.35).abs() < 1e-9, "{v}");
    assert_eq!(t.call(M::POST, &format!("/agents/v1/runs/{run4}/usage"), &tok4, Some(json!({ "model": "m", "input_tokens": -1 }))).await.0, 400);

    // each agent's spend a day at a time, beside its policy's budgets (the service key only)
    assert_eq!(t.call(M::GET, "/agents/v1/spend", &tok4, None).await.0, 403);
    let (s, v) = t.svc(M::GET, "/agents/v1/spend?days=7", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["days"].as_array().map(Vec::len), Some(7), "{v}");
    let agent = |n: &str| v["agents"].as_array().unwrap().iter().find(|a| a["name"] == n).cloned().unwrap_or_else(|| panic!("{n}: {v}"));
    let free = agent("free");
    assert!(free["today_usd"].as_f64().unwrap() >= 0.35 - 1e-9, "{free}");
    assert!((free["cost_usd"].as_f64().unwrap() - free["per_day"].as_array().unwrap().iter().map(|d| d.as_f64().unwrap()).sum::<f64>()).abs() < 1e-9, "{free}");
    assert_eq!(free["budget"]["run_usd"], Value::Null, "{free}");
    let capped = agent("capped");
    assert_eq!((capped["policy"].as_str(), capped["budget"]["run_usd"].as_f64()), (Some("capped"), Some(0.01)), "{capped}");
    assert!(capped["cost_usd"].as_f64().unwrap() > 0.0, "{capped}");
    let counted = agent("counted");
    assert_eq!((counted["budget"]["run_tokens"].as_i64(), counted["budget"]["over_budget"].as_str()), (Some(1200), Some("reject")), "{counted}");

    // the counters
    let m = t.http.get(format!("{}/metrics", t.base)).send().await.unwrap().text().await.unwrap();
    assert!(m.contains("forkbase_llm_requests_total{model=\"claude-haiku-5-5\",status=\"ok\"}"), "{m}");
    assert!(m.contains("forkbase_llm_tokens_total{model=\"gpt-test\",direction=\"output\"} 100"), "{m}");
    assert!(m.contains("forkbase_llm_requests_total{model=\"openai/gpt-other\",status=\"refused\"} 1"), "{m}");
    assert!(m.contains("forkbase_llm_first_byte_seconds_count"), "{m}");

    // 5. OpenAI's Responses: stateless, usage from the answer or the stream's terminal event, hosted tools refused
    let (run5, tok5) = t.open("free").await;
    let resp = |model: &str, stream: bool| json!({ "model": model, "input": [{ "role": "user", "content": "Should claim c1 be approved?" }], "instructions": "You review claims.", "max_output_tokens": 300, "stream": stream });
    let (s, h, body) = t.llm("responses", &tok5, true, resp("openai/gpt-resp", false)).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(h.get("x-forkbase-model").and_then(|v| v.to_str().ok()), Some("openai/gpt-resp"));
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((v["object"].as_str(), v["output"][0]["content"][0]["text"].as_str()), (Some("response"), Some("Approve claim c1.")), "{v}");
    {
        let g = got.lock().unwrap();
        let (path, headers, sent) = g.last().unwrap();
        assert_eq!(path, "openai_responses");
        assert_eq!((sent["model"].as_str(), &sent["store"]), (Some("gpt-resp"), &json!(false)), "{sent}");
        assert!(sent.get("stream_options").is_none(), "{sent}");
        assert!(headers.contains(OPENAI_KEY) && !headers.contains(&tok5), "{headers}");
    }
    // streamed: the same bytes; a function tool is answered with a call
    let mut with_tool = resp("openai/gpt-resp", true);
    with_tool["tools"] = json!([{ "type": "function", "name": "approve", "parameters": { "type": "object", "properties": {} } }]);
    let (s, h, body) = t.llm("responses", &tok5, true, with_tool.clone()).await;
    assert_eq!(s, 200, "{body}");
    assert!(h.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").starts_with("text/event-stream"));
    let mut sent = with_tool.clone();
    sent["model"] = json!("gpt-resp");
    sent["store"] = json!(false);
    assert_eq!(body, responses_sse(&sent), "passed on byte for byte");
    assert!(body.contains("\"type\":\"function_call\""), "{body}");
    // the stream ends incomplete, still metered; or failed, an error; a compatible server with no usage, unmetered
    assert_eq!(t.llm("responses", &tok5, true, resp("openai/gpt-incomplete", true)).await.0, 200);
    assert_eq!(t.llm("responses", &tok5, true, resp("openai/gpt-failed", true)).await.0, 200);
    let (s, _, body) = t.llm("responses", &tok5, true, resp("local/llama", false)).await;
    assert_eq!(s, 200, "{body}");
    // a terminal event over 1 MB: usage is read from its end
    assert_eq!(t.llm("responses", &tok5, true, resp("openai/gpt-huge", true)).await.0, 200);
    let u = t.usage(&run5, 6).await;
    // five metered calls of 1200 in (200 cached), 300 out each; the local one unmetered
    assert_eq!((u["input_tokens"].as_i64(), u["output_tokens"].as_i64(), u["unmetered"].as_i64()), (Some(4 * 1200), Some(4 * 300), Some(2)), "{u}");
    let llm = t.llm_entries(&run5, &tok5, 6, |_| true).await;
    let v = json!(llm);
    assert!(llm.iter().all(|e| e["detail"]["format"] == "openai_responses"), "{v}");
    assert!(llm.iter().any(|e| e["detail"]["result"] == "error" && e["detail"]["error"] == "boom"), "{v}");
    assert!(llm.iter().any(|e| e["detail"]["response_status"] == "incomplete" && e["detail"]["result"] == "ok"), "{v}");
    assert!(llm.iter().any(|e| e["detail"]["response_id"] == "resp_1" && e["detail"]["reasoning_tokens"] == 50 && e["detail"]["cached_input_tokens"] == 200), "{v}");
    // what isn't passed through: state, background, stored prompts, store, hosted tools; each a refused ledger entry
    let refused = |extra: Value| {
        let mut b = resp("openai/gpt-resp", false);
        for (k, v) in extra.as_object().unwrap() {
            b[k] = v.clone();
        }
        b
    };
    for (extra, status, code) in [
        (json!({ "previous_response_id": "resp_0" }), 400, "responses_state"),
        (json!({ "conversation": "conv_1" }), 400, "responses_state"),
        (json!({ "background": true }), 400, "responses_background"),
        (json!({ "store": true }), 400, "responses_store"),
        (json!({ "prompt": { "id": "pmpt_1" } }), 400, "responses_prompt"),
        (json!({ "tools": [{ "type": "web_search" }] }), 403, "tool_not_allowed"),
        (json!({ "tools": [{ "type": "mcp", "server_label": "x", "server_url": "https://mcp.example.com" }] }), 403, "tool_not_allowed"),
    ] {
        let (s, _, body) = t.llm("responses", &tok5, true, refused(extra.clone())).await;
        assert_eq!(s, status, "{extra}: {body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["error"]["code"], code, "{extra}: {v}");
    }
    let n = t.llm_entries(&run5, &tok5, 7, |e| e["detail"]["result"] == "refused").await.len();
    assert_eq!(n, 7);
    // Chat Completions' web search is the same rule
    let mut search = ask("openai/gpt-test", 10, false);
    search["web_search_options"] = json!({});
    assert_eq!(t.llm("chat/completions", &tok5, true, search).await.0, 403);
    // a policy's model_tools allows web_search; max_output_tokens is the limit a token budget lowers
    let (_, tok6) = t.open("hosted").await;
    let mut b = refused(json!({ "tools": [{ "type": "web_search" }] }));
    b["max_output_tokens"] = json!(200_000);
    let (s, _, body) = t.llm("responses", &tok6, true, b).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(got.lock().unwrap().last().unwrap().2["max_output_tokens"], 100_000, "lowered to the run's budget");
    // stored responses aren't kept
    let (s, v) = t.call(M::GET, "/llm/v1/responses/resp_1", &tok5, None).await;
    assert_eq!((s, v["error"]["code"].as_str()), (404, Some("responses_not_stored")), "{v}");

    // no response held a provider's key
    for body in t.seen.lock().unwrap().iter() {
        for secret in ["ANTHSECRET", "OPENAISECRET"] {
            assert!(!body.contains(secret), "a response held {secret}: {body}");
        }
    }

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn llm_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn llm_on_chronos() {
    flow(DbMode::Chronos).await;
}
