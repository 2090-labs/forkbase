//! Chat (`/chat/v1`) end to end in both database modes, against a scripted stand-in for Anthropic: two people chat
//! with one declared agent and each turn sees only that person's rows; the service key speaks for a person with
//! `user_id`; one person can't see another's thread; a turn streams its steps over SSE; a delete is held by the
//! default policy, and its reply turns `done` once approved, with the row gone. Later turns carry the thread so far.

use crate::common::*;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "sk-ant-test-CHATSECRET-4444";

/// Each call's body.
type Got = Arc<Mutex<Vec<Value>>>;

fn reply(content: Vec<Value>, stop: &str) -> axum::response::Response {
    axum::Json(json!({
        "id": "msg_x", "type": "message", "role": "assistant", "model": "claude-chat", "stop_reason": stop, "content": content,
        "usage": { "input_tokens": 50, "output_tokens": 10, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 },
    }))
    .into_response()
}

/// The script: a person's message starts a tool call (a delete when they ask for one, else a read); a tool's result
/// is answered with what it said.
fn script(v: &Value) -> axum::response::Response {
    let last = v["messages"].as_array().and_then(|m| m.last()).cloned().unwrap_or(Value::Null);
    match &last["content"] {
        Value::String(text) if text.contains("delete note") => {
            let id: i64 = text.rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            reply(vec![json!({ "type": "tool_use", "id": "t1", "name": "sql_execute", "input": { "sql": "delete from notes where id = $1", "params": [id] } })], "tool_use")
        }
        Value::String(_) => reply(
            vec![
                json!({ "type": "text", "text": "Looking." }),
                json!({ "type": "tool_use", "id": "t1", "name": "sql_query", "input": { "sql": "select id, body from notes order by id" } }),
            ],
            "tool_use",
        ),
        Value::Array(blocks) => {
            let said = blocks.iter().filter_map(|b| b["content"].as_str()).collect::<Vec<_>>().join(" ");
            reply(vec![json!({ "type": "text", "text": format!("Rows: {said}") })], "end_turn")
        }
        _ => reply(vec![json!({ "type": "text", "text": "?" })], "end_turn"),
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
                g.lock().unwrap().push(v.clone());
                script(&v)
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
    anon: String,
}

impl T {
    /// A call with `token` (a person's) or the service key.
    async fn call(&self, m: M, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let bearer = token.unwrap_or(&self.service);
        let key = if token.is_some() { &self.anon } else { &self.service };
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", key).bearer_auth(bearer);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn person(&self, email: &str) -> (String, String) {
        let res = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({ "email": email, "password": "correct horse" }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        let v: Value = res.json().await.unwrap();
        (v["access_token"].as_str().unwrap().to_string(), v["user"]["id"].as_str().unwrap().to_string())
    }
    /// The reply `mid` of thread `thread` once it leaves `working` (or `held`, with `past_held`).
    async fn reply(&self, thread: &str, mid: &str, token: Option<&str>, q: &str, past_held: bool) -> Value {
        let until = Instant::now() + Duration::from_secs(120);
        loop {
            let (s, t) = self.call(M::GET, &format!("/chat/v1/threads/{thread}{q}"), token, None).await;
            assert_eq!(s, 200, "{t}");
            let m = t["messages"].as_array().unwrap().iter().find(|m| m["id"] == mid).cloned().unwrap();
            let st = m["status"].as_str().unwrap_or_default();
            if (st != "working" && !(past_held && st == "held")) || Instant::now() > until {
                return m;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    /// Sends `content` and waits for the reply.
    async fn turn(&self, thread: &str, content: &str, token: Option<&str>, user: Option<&str>) -> Value {
        let mut body = json!({ "content": content });
        if let Some(u) = user {
            body["user_id"] = json!(u);
        }
        let (s, v) = self.call(M::POST, &format!("/chat/v1/threads/{thread}/messages"), token, Some(body)).await;
        assert_eq!(s, 202, "{v}");
        assert_eq!((v["message"]["role"].as_str(), v["reply"]["status"].as_str()), (Some("user"), Some("working")), "{v}");
        let q = user.map(|u| format!("?user_id={u}")).unwrap_or_default();
        self.reply(thread, v["reply"]["id"].as_str().unwrap(), token, &q, false).await
    }
}

/// `event: name` / `data: json` pairs of an SSE body.
fn events(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut name = None;
            let mut data = String::new();
            for line in block.lines() {
                if let Some(n) = line.strip_prefix("event:") {
                    name = Some(n.trim().to_string());
                } else if let Some(d) = line.strip_prefix("data:") {
                    data.push_str(d.trim_start());
                }
            }
            Some((name?, serde_json::from_str(&data).unwrap_or(Value::Null)))
        })
        .collect()
}

const HELPER: &str = "---\nname: helper\nmodel: anthropic/claude-chat\ntools:\n  - sql: { read: [notes], write: [notes] }\n\
                      chat: true\nlimits: { timeout_s: 120 }\n---\nYou help a person with their notes.\n";
const PLAIN: &str = "---\nname: plain\nmodel: anthropic/claude-chat\n---\nYou answer.\n";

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
    let data = temp_dir("chat");
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), anon: r.keys.anon.clone() };
    let body = json!({ "name": "anthropic", "kind": "anthropic", "secret": { "api_key": KEY }, "meta": { "base_url": format!("{up}/anthropic"), "allow_private": true } });
    let (s, v) = t.call(M::POST, "/gateway/v1/connections", None, Some(body)).await;
    assert_eq!(s, 201, "{v}");

    let (ann, ann_id) = t.person("ann@example.com").await;
    let (_bob, bob_id) = t.person("bob@example.com").await;
    let db = r.app.db.clone();
    let c = db.conn().await.unwrap();
    c.batch_execute(&format!(
        "create table public.notes (id int primary key, user_id text not null, body text not null);
         grant select, insert, update, delete on public.notes to authenticated;
         alter table public.notes enable row level security;
         create policy own on public.notes for all to authenticated using (user_id = auth.uid()) with check (user_id = auth.uid());
         insert into public.notes values (1, '{ann_id}', 'alpha'), (2, '{bob_id}', 'beta'), (3, '{ann_id}', 'gamma');"
    ))
    .await
    .unwrap();
    drop(c);
    for (name, text) in [("helper", HELPER), ("plain", PLAIN)] {
        let (s, f) = t.call(M::POST, "/jobs/v1/functions", None, Some(json!({ "name": name, "files": { "agent.md": text } }))).await;
        assert_eq!(s, 201, "{f}");
    }

    // who may chat: a person, or the service key for one; not the anon key, nor an agent without `chat:`
    let (s, _) = t.call(M::POST, "/chat/v1/threads", Some(&t.anon.clone()), Some(json!({ "agent": "helper" }))).await;
    assert_eq!(s, 401);
    let (s, v) = t.call(M::POST, "/chat/v1/threads", None, Some(json!({ "agent": "helper" }))).await;
    assert_eq!(s, 400, "the service key says for whom: {v}");
    let (s, v) = t.call(M::POST, "/chat/v1/threads", Some(&ann), Some(json!({ "agent": "plain" }))).await;
    assert!(s == 400 && v["message"].as_str().unwrap_or_default().contains("chat"), "{v}");
    let (s, v) = t.call(M::POST, "/chat/v1/threads", Some(&ann), Some(json!({ "agent": "helper", "user_id": bob_id }))).await;
    assert_eq!(s, 403, "a person can't speak for another: {v}");

    // Ann's thread sees Ann's rows only
    let (s, th) = t.call(M::POST, "/chat/v1/threads", Some(&ann), Some(json!({ "agent": "helper" }))).await;
    assert_eq!(s, 201, "{th}");
    let ta = th["id"].as_str().unwrap().to_string();
    let a1 = t.turn(&ta, "What are my notes?", Some(&ann), None).await;
    assert_eq!(a1["status"], "done", "{a1}");
    let said = a1["content"].as_str().unwrap();
    assert!(said.contains("alpha") && said.contains("gamma") && !said.contains("beta"), "Ann sees her rows only ({mode:?}): {said}");

    // Bob's, through the service key speaking for him
    let (s, th) = t.call(M::POST, "/chat/v1/threads", None, Some(json!({ "agent": "helper", "user_id": bob_id, "title": "Bob's" }))).await;
    assert_eq!(s, 201, "{th}");
    let tb = th["id"].as_str().unwrap().to_string();
    let b1 = t.turn(&tb, "What are my notes?", None, Some(&bob_id)).await;
    let said = b1["content"].as_str().unwrap();
    assert!(said.contains("beta") && !said.contains("alpha"), "Bob sees his rows only ({mode:?}): {said}");
    // one person's thread doesn't exist for another
    assert_eq!(t.call(M::GET, &format!("/chat/v1/threads/{tb}"), Some(&ann), None).await.0, 404);
    let (_, l) = t.call(M::GET, "/chat/v1/threads?agent=helper", Some(&ann), None).await;
    assert_eq!(l["threads"].as_array().map(|a| a.iter().map(|x| x["id"].clone()).collect::<Vec<_>>()), Some(vec![json!(ta)]), "{l}");

    // a turn streamed: the messages, its steps, then done; a delete waits for review
    let res = t
        .http
        .post(format!("{}/chat/v1/threads/{ta}/messages", t.base))
        .header("apikey", &t.anon)
        .bearer_auth(&ann)
        .header("accept", "text/event-stream")
        .json(&json!({ "content": "Please delete note 3" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let evs = events(&res.text().await.unwrap());
    let names: Vec<&str> = evs.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names.first(), Some(&"message"), "{evs:?}");
    assert!(names.contains(&"tool"), "{evs:?}");
    assert!(names.contains(&"text"), "{evs:?}");
    let done = &evs.last().unwrap();
    assert_eq!((done.0.as_str(), done.1["status"].as_str()), ("done", Some("held")), "{evs:?}");
    let held = done.1.clone();
    let run = held["run_id"].as_str().unwrap().to_string();
    assert!(db.conn().await.unwrap().query_opt("select 1 from public.notes where id = 3", &[]).await.unwrap().is_some(), "not merged yet");
    // the model read the thread so far
    let last = got.lock().unwrap().last().cloned().unwrap();
    assert!(last["messages"].to_string().contains("What are my notes?"), "{last}");

    // approved: the reply settles to done, and the row is gone
    let (s, ap) = t.call(M::POST, &format!("/agents/v1/runs/{run}/approve"), None, None).await;
    assert_eq!(s, 200, "{ap}");
    let settled = t.reply(&ta, held["id"].as_str().unwrap(), Some(&ann), "", true).await;
    assert_eq!(settled["status"], "done", "{settled}");
    assert!(db.conn().await.unwrap().query_opt("select 1 from public.notes where id = 3", &[]).await.unwrap().is_none());

    // a thread is deleted by its owner only
    assert_eq!(t.call(M::DELETE, &format!("/chat/v1/threads/{ta}?user_id={bob_id}"), None, None).await.0, 404);
    assert_eq!(t.call(M::DELETE, &format!("/chat/v1/threads/{ta}"), Some(&ann), None).await.0, 204);
    assert_eq!(t.call(M::GET, &format!("/chat/v1/threads/{ta}"), Some(&ann), None).await.0, 404);

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_on_chronos() {
    flow(DbMode::Chronos).await;
}
