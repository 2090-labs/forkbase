//! Declared agents (M12) end to end in both database modes, against a scripted stand-in for Anthropic: an agent file
//! deployed as a function reads and changes its tables in its world through the loop's tools, queues an email for
//! after the merge, is refused a table its file doesn't list (and sees why), answers JSON that fits its schema, and
//! its run merges. A provider failure mid-run is tried again from the journal without calling the model or a tool
//! twice, and `max_steps` ends a run that never answers without another attempt.

use crate::common::*;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "sk-ant-test-LOOPSECRET-3333";

/// What the stand-in was sent, by model: each call's body.
type Got = Arc<Mutex<HashMap<String, Vec<Value>>>>;

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

fn reply(model: &str, content: Vec<Value>, stop: &str) -> axum::response::Response {
    axum::Json(json!({
        "id": "msg_x", "type": "message", "role": "assistant", "model": model, "stop_reason": stop, "content": content,
        "usage": { "input_tokens": 100, "output_tokens": 20, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 },
    }))
    .into_response()
}

/// The script: what the model does at its `turn` (how many assistant turns the conversation holds).
fn script(model: &str, turn: usize) -> axum::response::Response {
    if model == "claude-forever" {
        return reply(model, vec![tool_use(&format!("q{turn}"), "sql_query", json!({ "sql": "select count(*) as n from claims" }))], "tool_use");
    }
    match turn {
        0 => reply(
            model,
            vec![json!({ "type": "text", "text": "Reading the claim." }), tool_use("t1", "sql_query", json!({ "sql": "select id, amount, status from claims where id = $1", "params": [1] }))],
            "tool_use",
        ),
        1 => reply(
            model,
            vec![
                tool_use("t2", "sql_execute", json!({ "sql": "update claims set status = 'approved', payout = amount - 250 where id = $1", "params": [1] })),
                tool_use("t3", "email_send", json!({ "to": "ana@example.com", "subject": "Your claim", "text": "Approved." })),
            ],
            "tool_use",
        ),
        // a table it may not change: the model sees the error and goes on
        2 => reply(model, vec![tool_use("t4", "sql_execute", json!({ "sql": "update secrets set value = 'x'" }))], "tool_use"),
        _ => reply(model, vec![json!({ "type": "text", "text": "```json\n{\"claim\": 1, \"status\": \"approved\"}\n```" })], "end_turn"),
    }
}

async fn provider() -> (String, Got) {
    let got: Got = Arc::default();
    let g = got.clone();
    let app = axum::Router::new().route(
        "/anthropic/v1/messages",
        axum::routing::post(move |h: axum::http::HeaderMap, b: Bytes| {
            let g = g.clone();
            async move {
                if h.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(KEY) {
                    return (StatusCode::UNAUTHORIZED, "{\"type\":\"error\"}").into_response();
                }
                let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                let model = v["model"].as_str().unwrap_or_default().to_string();
                let n = {
                    let mut g = g.lock().unwrap();
                    let calls = g.entry(model.clone()).or_default();
                    calls.push(v.clone());
                    calls.len()
                };
                // the flaky model fails its third call once
                if model == "claude-flaky" && n == 3 {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "{\"type\":\"error\",\"error\":{\"type\":\"api_error\"}}").into_response();
                }
                let turn = v["messages"].as_array().map(|m| m.iter().filter(|m| m["role"] == "assistant").count()).unwrap_or(0);
                script(&model, turn)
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
    async fn sql(&self, q: &str) -> Value {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v
    }
    async fn ended(&self, id: &str, secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let (s, j) = self.svc(M::GET, &format!("/jobs/v1/jobs/{id}"), None).await;
            assert_eq!(s, 200, "{j}");
            if matches!(j["status"].as_str(), Some("succeeded" | "failed" | "canceled")) || Instant::now() > until {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    /// Deploys the agent file `text` as `name`; returns the function.
    async fn deploy(&self, name: &str, text: &str, extra: Value) -> (u16, Value) {
        let mut files = json!({ "agent.md": text });
        if let Value::Object(m) = extra {
            for (k, v) in m {
                files[k] = v;
            }
        }
        self.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": name, "files": files }))).await
    }
    async fn invoke(&self, name: &str, payload: Value) -> String {
        let (s, j) = self.svc(M::POST, &format!("/jobs/v1/functions/{name}/invoke"), Some(json!({ "payload": payload }))).await;
        assert!(s == 200 || s == 201 || s == 202, "{j}");
        j["id"].as_str().unwrap().to_string()
    }
}

fn agent_file(name: &str, model: &str, max_steps: u64) -> String {
    format!(
        "---\nname: {name}\ndescription: Decides a claim\nmodel: anthropic/{model}\nagent: desk\npolicy: open\n\
         tools:\n  - sql: {{ read: [claims], write: [claims] }}\n  - action: [email.send]\n\
         limits: {{ max_steps: {max_steps}, timeout_s: 120 }}\noutput: {{ schema: ./answer.schema.json }}\n---\n\
         You decide insurance claims. Read the claim, decide it, tell the customer.\n"
    )
}

const SCHEMA: &str = r#"{"type": "object", "required": ["claim", "status"], "properties": {"claim": {"type": "integer"}, "status": {"enum": ["approved", "denied"]}}}"#;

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
    let data = temp_dir("loop");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/open.toml"), "max_rows = 100\n").unwrap();
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };

    let body = json!({ "name": "anthropic", "kind": "anthropic", "secret": { "api_key": KEY }, "meta": { "base_url": format!("{up}/anthropic"), "allow_private": true } });
    let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body)).await;
    assert_eq!(s, 201, "{v}");
    // the data, before any run (postgres mode: the engine takes the tables at the first run)
    t.sql("create table public.claims (id bigint primary key, amount bigint not null, status text not null, payout bigint)").await;
    t.sql("create table public.secrets (id bigint primary key, value text not null)").await;
    t.sql("insert into public.claims (id, amount, status) values (1, 1000, 'new'), (2, 500, 'new'), (3, 700, 'new')").await;
    t.sql("insert into public.secrets (id, value) values (1, 'hidden')").await;

    // a file that is wrong is refused at deploy, with why
    let (s, v) = t.deploy("bad", "---\nname: bad\nmodel: anthropic/claude-loop\ncolour: red\n---\nhi\n", json!({})).await;
    assert_eq!((s, v["message"].as_str().is_some_and(|m| m.contains("colour"))), (400, true), "{v}");
    let (s, v) = t.deploy("other", &agent_file("triage", "claude-loop", 8), json!({ "answer.schema.json": SCHEMA })).await;
    assert_eq!(s, 400, "a file deployed under another name: {v}");
    let (s, v) = t.deploy("triage", &agent_file("triage", "claude-loop", 8), json!({})).await;
    assert_eq!((s, v["message"].as_str().is_some_and(|m| m.contains("answer.schema.json"))), (400, true), "{v}");

    let (s, f) = t.deploy("triage", &agent_file("triage", "claude-loop", 8), json!({ "answer.schema.json": SCHEMA })).await;
    assert_eq!(s, 201, "{f}");
    assert_eq!((f["runtime"].as_str(), f["agent"].as_str(), f["timeout_s"].as_i64()), (Some("agent"), Some("desk"), Some(120)), "{f}");
    assert!(f.get("warning").is_none(), "{f}");
    let (_, agents) = t.svc(M::GET, "/agents/v1/agents", None).await;
    let desk = agents["agents"].as_array().unwrap().iter().find(|a| a["name"] == "desk").cloned().expect("its agent was made");
    assert_eq!(desk["policy"], "open", "{desk}");

    // the whole loop: read, change, queue an email, be refused another table, answer
    let id = t.invoke("triage", json!({ "message": "Decide claim 1." })).await;
    let j = t.ended(&id, 90).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["result"], json!({ "claim": 1, "status": "approved" }), "{j}");
    assert_eq!(j["merge"]["status"], "merged", "{j}");
    let v = t.sql("select status, payout from public.claims where id = 1").await;
    let row = v["results"][0]["rows"][0].clone();
    assert!(row.to_string().contains("approved") && row.to_string().contains("750"), "the change merged: {v}");
    let v = t.sql("select value from public.secrets where id = 1").await;
    assert!(v["results"][0]["rows"][0].to_string().contains("hidden"), "{v}");
    {
        let g = got.lock().unwrap();
        let calls = &g["claude-loop"];
        assert_eq!(calls.len(), 4, "one model call per turn");
        // the model call carries the file's prompt and tools, never the provider's key
        assert!(calls[0]["system"].as_str().unwrap().contains("insurance claims"), "{}", calls[0]);
        let tools: Vec<&str> = calls[0]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(tools, vec!["sql_query", "sql_execute", "email_send"]);
        // what the model was told about the table it may not change
        let last = calls[3]["messages"].as_array().unwrap().last().unwrap().to_string();
        assert!(last.contains("permission denied") && last.contains("\"is_error\":true"), "{last}");
        // what the query gave it
        let second = calls[1]["messages"].as_array().unwrap().last().unwrap().to_string();
        assert!(second.contains("row_count") && second.contains("1000"), "{second}");
    }
    // the run's ledger: each tool call, and the agent's end
    let run = j["run"].as_str().expect("its run").to_string();
    let (s, l) = t.svc(M::GET, &format!("/agents/v1/runs/{run}/ledger"), None).await;
    assert_eq!(s, 200, "{l}");
    let kinds: Vec<String> = l["entries"].as_array().unwrap().iter().filter_map(|e| e["kind"].as_str().map(String::from)).collect();
    assert_eq!(kinds.iter().filter(|k| *k == "tool").count(), 4, "{kinds:?}");
    assert!(kinds.iter().any(|k| k == "agent") && kinds.iter().any(|k| k == "llm"), "{kinds:?}");
    // the email waited for the merge: the merge released it as the run's action (taken from the engine's outbox)
    let mut rv = Value::Null;
    for _ in 0..60 {
        rv = t.svc(M::GET, &format!("/agents/v1/runs/{run}"), None).await.1;
        if rv["actions"].to_string().contains("email.send") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(rv["actions"].to_string().contains("ana@example.com"), "{rv}");

    // a provider failure after two turns: the next attempt goes on from the journal
    let (s, f) = t.deploy("flaky", &agent_file("flaky", "claude-flaky", 8), json!({ "answer.schema.json": SCHEMA })).await;
    assert_eq!(s, 201, "{f}");
    let id = t.invoke("flaky", json!({ "message": "Decide claim 1." })).await;
    let j = t.ended(&id, 120).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["attempts"].as_i64(), Some(2), "{j}");
    {
        let g = got.lock().unwrap();
        // 4 turns, one of them tried twice: no turn before the failure was asked again
        assert_eq!(g["claude-flaky"].len(), 5);
    }
    let run = j["run"].as_str().unwrap();
    let (_, l) = t.svc(M::GET, &format!("/agents/v1/runs/{run}/ledger"), None).await;
    let tools = l["entries"].as_array().unwrap().iter().filter(|e| e["kind"] == "tool").count();
    assert_eq!(tools, 4, "no tool ran twice: {l}");

    // a model that never answers: max_steps ends it, with no second attempt
    let (s, _) = t.deploy("forever", &agent_file("forever", "claude-forever", 3), json!({ "answer.schema.json": SCHEMA })).await;
    assert_eq!(s, 201);
    let id = t.invoke("forever", json!("Count the claims.")).await;
    let j = t.ended(&id, 90).await;
    assert_eq!(j["status"], "failed", "{j}");
    assert!(j["error"].as_str().unwrap().contains("max_steps"), "{j}");
    assert_eq!(j["attempts"].as_i64(), Some(1), "{j}");
    assert_eq!(got.lock().unwrap()["claude-forever"].len(), 3);
    let v = t.sql("select count(*)::int as n from public.claims where status = 'new'").await;
    assert_eq!(v["results"][0]["rows"][0][0].as_str(), Some("2"), "a failed run changes nothing: {v}");

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn declared_agents_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn declared_agents_on_chronos() {
    flow(DbMode::Chronos).await;
}
