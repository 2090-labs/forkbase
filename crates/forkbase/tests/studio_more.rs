//! The SQL editor's saved snippets, its assistant and the dashboard's reports (`/platform/v1`), end to end in both
//! database modes: snippets saved, listed, renamed, shared with a member, guarded from anyone but their owner; the
//! assistant asking a local OpenAI-compatible stand-in with the schema as context, whole and streamed, saying where
//! to add a connection when there is none; and each report after real traffic (REST, sign-ins, a file up and down,
//! a realtime socket).

use crate::common::*;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use fb_core::DbMode;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_tungstenite::tungstenite::Message;

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, key: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base));
        if let Some(k) = key {
            r = r.header("apikey", k).bearer_auth(k);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(m, path, Some(&self.service.clone()), body).await
    }
}

const ANSWER: &str = "Here it is:\n```sql\nselect count(*) from public.claims;\n```\nCounts the claims.";

/// An OpenAI-compatible stand-in: answers a stream (SSE) unless the question says `[json]`, a 500 when it says
/// `[fail]`; keeps every request body it was sent.
async fn model_server(seen: Arc<Mutex<Vec<Value>>>) -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |_h: HeaderMap, b: Bytes| {
            let seen = seen.clone();
            async move {
                let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
                seen.lock().unwrap().push(v.clone());
                let asked = v["messages"].to_string();
                if asked.contains("[fail]") {
                    return (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(json!({ "error": { "message": "the stand-in is down" } }))).into_response();
                }
                if asked.contains("[json]") {
                    return axum::Json(json!({ "model": v["model"], "choices": [{ "message": { "role": "assistant", "content": ANSWER } }] })).into_response();
                }
                let mut body = String::from("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n");
                for piece in ANSWER.split_inclusive('\n') {
                    body.push_str(&format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": piece } }] })));
                }
                body.push_str("data: [DONE]\n\n");
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body).into_response()
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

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
    let seen = Arc::new(Mutex::new(vec![]));
    let up = model_server(seen.clone()).await;
    let data = temp_dir("studio-more");
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[("FORKBASE_ASSISTANT_MODEL", "local/test-model")]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let anon = r.keys.anon.clone();
    let (s, q) = t
        .svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "create table public.claims (id text primary key, amount numeric not null); \
              insert into public.claims values ('c1', 10), ('c2', 20); grant select on public.claims to anon" })))
        .await;
    assert_eq!(s, 200, "{q}");

    // ---- snippets ----
    assert_eq!(t.call(M::GET, "/platform/v1/snippets", Some(&anon), None).await.0, 403);
    let (s, l) = t.svc(M::GET, "/platform/v1/snippets", None).await;
    assert_eq!((s, &l["snippets"]), (200, &json!([])), "{l}");
    let (s, a) = t.svc(M::POST, "/platform/v1/snippets", Some(json!({ "name": "Big claims", "sql": "select * from claims where amount > 15", "folder": "reports" }))).await;
    assert_eq!(s, 201, "{a}");
    let id = a["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("snp_"), "{a}");
    assert_eq!((&a["shared"], &a["mine"], &a["owner"]["kind"]), (&json!(false), &json!(true), &json!("service")), "{a}");
    assert_eq!(t.svc(M::POST, "/platform/v1/snippets", Some(json!({ "name": " ", "sql": "x" }))).await.0, 400);
    assert_eq!(t.svc(M::POST, "/platform/v1/snippets", Some(json!({ "name": "a", "sql": "x", "sharde": true }))).await.0, 400);
    let (s, b) = t.svc(M::POST, "/platform/v1/snippets", Some(json!({ "name": "Totals", "sql": "select sum(amount) from claims" }))).await;
    assert_eq!(s, 201, "{b}");
    let bid = b["id"].as_str().unwrap().to_string();
    let (_, l) = t.svc(M::GET, "/platform/v1/snippets", None).await;
    assert_eq!(l["snippets"][0]["id"], bid.as_str(), "newest first: {l}");
    assert_eq!(l["folders"], json!(["reports"]), "{l}");
    let (_, f) = t.svc(M::GET, "/platform/v1/snippets?folder=reports", None).await;
    assert_eq!(f["snippets"].as_array().unwrap().len(), 1, "{f}");
    let (_, f) = t.svc(M::GET, "/platform/v1/snippets?q=SUM(", None).await;
    assert_eq!(f["snippets"][0]["id"], bid.as_str(), "found by its text: {f}");
    let (s, c) = t.svc(M::PATCH, &format!("/platform/v1/snippets/{id}"), Some(json!({ "name": "Claims over 15", "folder": null, "shared": true }))).await;
    assert_eq!(s, 200, "{c}");
    assert_eq!((&c["name"], &c["folder"], &c["shared"], &c["sql"]), (&json!("Claims over 15"), &Value::Null, &json!(true), &a["sql"]), "{c}");
    assert!(c["updated_at"].as_i64() >= a["updated_at"].as_i64());

    // a member sees what is shared, not the rest, and changes only their own
    let (s, m) = t.svc(M::POST, "/platform/v1/members", Some(json!({ "email": "dana@example.com", "role": "admin" }))).await;
    assert_eq!(s, 201, "{m}");
    let dana = m["key"].as_str().unwrap().to_string();
    let (s, l) = t.call(M::GET, "/platform/v1/snippets", Some(&dana), None).await;
    assert_eq!(s, 200, "{l}");
    let ids: Vec<&str> = l["snippets"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [id.as_str()], "only the shared one: {l}");
    assert_eq!(l["snippets"][0]["mine"], false);
    assert_eq!(t.call(M::GET, &format!("/platform/v1/snippets/{bid}"), Some(&dana), None).await.0, 404);
    assert_eq!(t.call(M::PATCH, &format!("/platform/v1/snippets/{id}"), Some(&dana), Some(json!({ "name": "mine now" }))).await.0, 403);
    assert_eq!(t.call(M::DELETE, &format!("/platform/v1/snippets/{id}"), Some(&dana), None).await.0, 403);
    let (s, d) = t.call(M::POST, "/platform/v1/snippets", Some(&dana), Some(json!({ "name": "Dana's", "sql": "select 1" }))).await;
    assert_eq!(s, 201, "{d}");
    assert_eq!((&d["owner"]["kind"], &d["owner"]["email"]), (&json!("member"), &json!("dana@example.com")), "{d}");
    let (_, l) = t.svc(M::GET, "/platform/v1/snippets", None).await;
    assert!(!l["snippets"].as_array().unwrap().iter().any(|x| x["id"] == d["id"]), "a member's own snippet is theirs: {l}");
    // a viewer reads shared snippets and saves none
    let (_, v) = t.svc(M::POST, "/platform/v1/members", Some(json!({ "email": "vic@example.com", "role": "viewer" }))).await;
    let vic = v["key"].as_str().unwrap().to_string();
    assert_eq!(t.call(M::GET, "/platform/v1/snippets", Some(&vic), None).await.0, 200);
    assert_eq!(t.call(M::POST, "/platform/v1/snippets", Some(&vic), Some(json!({ "name": "v", "sql": "select 1" }))).await.0, 403);
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/snippets/{bid}"), None).await.0, 204);
    assert_eq!(t.svc(M::GET, &format!("/platform/v1/snippets/{bid}"), None).await.0, 404);

    // ---- the assistant ----
    let (s, rd) = t.svc(M::GET, "/platform/v1/sql/assist", None).await;
    assert_eq!((s, &rd["ready"], &rd["code"]), (200, &json!(false), &json!("no_model_connection")), "{rd}");
    let (s, e) = t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "prompt": "count the claims", "mode": "generate" }))).await;
    assert_eq!((s, &e["error"]), (400, &json!("no_model_connection")), "{e}");
    assert!(e["message"].as_str().unwrap().contains("Settings, Connections"), "says where to add one: {e}");
    let (s, cn) = t
        .svc(M::POST, "/gateway/v1/connections", Some(json!({ "name": "local", "kind": "openai_compatible", "meta": { "base_url": format!("{up}/v1"), "allow_private": true } })))
        .await;
    assert_eq!(s, 201, "{cn}");
    let (s, rd) = t.svc(M::GET, "/platform/v1/sql/assist", None).await;
    assert_eq!((s, &rd["ready"], &rd["model"]), (200, &json!(true), &json!("local/test-model")), "{rd}");
    assert_eq!(t.call(M::POST, "/platform/v1/sql/assist", Some(&vic), Some(json!({ "prompt": "x" }))).await.0, 403, "admins only");
    assert_eq!(t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "mode": "explain" }))).await.0, 400);
    assert_eq!(t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "mode": "fix", "sql": "selec 1" }))).await.0, 400);

    // whole: the provider's JSON answer, split into SQL and words
    let (s, a1) = t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "prompt": "count the claims [json]", "mode": "generate" }))).await;
    assert_eq!(s, 200, "{a1}");
    assert_eq!((&a1["sql"], &a1["explanation"], &a1["model"]), (&json!("select count(*) from public.claims;"), &json!("Here it is: Counts the claims."), &json!("local/test-model")), "{a1}");
    {
        let sent = seen.lock().unwrap();
        let last = sent.last().unwrap();
        assert_eq!(last["model"], "test-model", "{last}");
        let system = last["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("table public.claims (id text primary key, amount numeric not null)"), "the schema is the context: {system}");
    }
    // streamed: deltas as they come, then the whole answer
    let res = t
        .http
        .post(format!("{}/platform/v1/sql/assist", t.base))
        .header("apikey", &t.service)
        .bearer_auth(&t.service)
        .json(&json!({ "prompt": "count the claims", "stream": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let text = res.text().await.unwrap();
    assert!(text.contains("event: model") && text.matches("event: delta").count() >= 3, "{text}");
    let done = text.split("event: done\ndata: ").nth(1).and_then(|x| x.lines().next()).unwrap_or_else(|| panic!("{text}"));
    let done: Value = serde_json::from_str(done).unwrap();
    assert_eq!(done["sql"], "select count(*) from public.claims;", "{done}");
    // explain and fix send what they are about
    let (s, ex) = t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "mode": "explain", "sql": "select sum(amount) from claims" }))).await;
    assert_eq!(s, 200, "{ex}");
    let (s, fx) = t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "mode": "fix", "sql": "selec 1", "error": "syntax error at or near \"selec\"" }))).await;
    assert_eq!(s, 200, "{fx}");
    assert!(seen.lock().unwrap().last().unwrap()["messages"][1]["content"].as_str().unwrap().contains("syntax error at or near"));
    // a provider that fails: said so, nothing else
    let (s, bad) = t.svc(M::POST, "/platform/v1/sql/assist", Some(json!({ "prompt": "[fail]" }))).await;
    assert_eq!((s, &bad["error"]), (502, &json!("model_failed")), "{bad}");
    assert!(bad["message"].as_str().unwrap().contains("the stand-in is down"), "{bad}");
    // it never ran anything
    let (_, n) = t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "select count(*) from public.claims" }))).await;
    assert_eq!(n["results"][0]["rows"], json!([["2"]]), "{n}");

    // ---- reports ----
    // traffic: REST, a refusal, sign-up and sign-ins, a file up and down, a realtime socket
    for _ in 0..3 {
        assert_eq!(t.call(M::GET, "/rest/v1/claims?select=id", Some(&anon), None).await.0, 200);
    }
    assert_eq!(t.call(M::GET, "/rest/v1/nope", Some(&anon), None).await.0, 404);
    let (s, su) = t.call(M::POST, "/auth/v1/signup", Some(&anon), Some(json!({ "email": "rae@example.com", "password": "correct horse" }))).await;
    assert_eq!(s, 201, "{su}");
    assert_eq!(t.call(M::POST, "/auth/v1/token?grant_type=password", Some(&anon), Some(json!({ "email": "rae@example.com", "password": "correct horse" }))).await.0, 200);
    assert_eq!(t.call(M::POST, "/auth/v1/token?grant_type=password", Some(&anon), Some(json!({ "email": "rae@example.com", "password": "wrong horse" }))).await.0, 400);
    assert_eq!(t.svc(M::POST, "/storage/v1/bucket", Some(json!({ "id": "docs", "name": "docs" }))).await.0, 200);
    let res = t
        .http
        .post(format!("{}/storage/v1/object/docs/hello.txt", t.base))
        .header("apikey", &t.service)
        .bearer_auth(&t.service)
        .header("content-type", "text/plain")
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200, "{}", res.text().await.unwrap_or_default());
    let res = t.http.get(format!("{}/storage/v1/object/docs/hello.txt", t.base)).header("apikey", &t.service).bearer_auth(&t.service).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert_eq!(res.text().await.unwrap(), "hello");
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/realtime/v1/websocket?apikey={anon}&vsn=1.0.0", r.addr)).await.expect("websocket");
    ws.send(Message::Text(json!({ "topic": "phoenix", "event": "heartbeat", "payload": {}, "ref": "1" }).to_string().into())).await.unwrap();
    let reply = tokio::time::timeout(std::time::Duration::from_secs(10), ws.next()).await.expect("a heartbeat reply");
    assert!(matches!(reply, Some(Ok(Message::Text(_)))), "{reply:?}");

    assert_eq!(t.call(M::GET, "/platform/v1/reports/api", Some(&anon), None).await.0, 403);
    assert_eq!(t.svc(M::GET, "/platform/v1/reports/nope", None).await.0, 404);
    assert_eq!(t.svc(M::GET, "/platform/v1/reports/api?range=2d", None).await.0, 400);

    let (s, api) = t.svc(M::GET, "/platform/v1/reports/api?range=1h", None).await;
    assert_eq!(s, 200, "{api}");
    assert_eq!((&api["kind"], &api["range"], api["series"].as_array().map(Vec::len)), (&json!("api"), &json!("1h"), Some(60)), "{api}");
    let rest = api["groups"].as_array().unwrap().iter().find(|g| g["group"] == "rest").cloned().unwrap_or_else(|| panic!("{api}"));
    assert!(rest["requests"].as_u64().unwrap() >= 4, "{rest}");
    assert!(rest["refused"].as_u64().unwrap() >= 1, "{rest}");
    assert!(rest["latency"]["p99"].as_u64().is_some(), "{rest}");
    let st: Vec<u64> = rest["statuses"].as_array().unwrap().iter().map(|x| x["status"].as_u64().unwrap()).collect();
    assert!(st.contains(&200) && st.contains(&404), "{rest}");
    assert!(api["groups"].as_array().unwrap().iter().any(|g| g["group"] == "auth"), "{api}");
    assert!(api["total"]["p95"].as_u64().is_some(), "{api}");
    assert!(api["classes"]["4xx"].as_u64().unwrap() >= 1, "{api}");

    let (s, au) = t.svc(M::GET, "/platform/v1/reports/auth?range=1h", None).await;
    assert_eq!(s, 200, "{au}");
    assert!(au["total"]["signups"].as_u64().unwrap() >= 1, "{au}");
    assert!(au["total"]["signins"].as_u64().unwrap() >= 1, "{au}");
    assert!(au["total"]["failures"].as_u64().unwrap() >= 1, "{au}");
    assert_eq!(au["total"]["users"], 1, "{au}");
    let pw = au["providers"].as_array().unwrap().iter().find(|p| p["provider"] == "password").cloned().unwrap_or_else(|| panic!("{au}"));
    assert!(pw["failures"].as_u64().unwrap() >= 1 && pw["signups"].as_u64().unwrap() >= 1, "{pw}");
    assert!(au["failure_reasons"].as_array().unwrap().iter().any(|x| x["reason"] == "wrong password"), "{au}");

    let (s, so) = t.svc(M::GET, "/platform/v1/reports/storage?range=1h", None).await;
    assert_eq!(s, 200, "{so}");
    assert_eq!((&so["total"]["uploads"], &so["total"]["upload_bytes"], &so["total"]["downloads"]), (&json!(1), &json!(5), &json!(1)), "{so}");
    assert_eq!(so["stored"], json!({ "objects": 1, "bytes": 5 }), "{so}");
    assert_eq!(so["added"]["objects"], 1, "{so}");
    assert!(so["buckets"].as_array().unwrap().iter().any(|b| b["bucket"] == "docs" && b["bytes"] == 5), "{so}");

    let (s, rt) = t.svc(M::GET, "/platform/v1/reports/realtime?range=1h", None).await;
    assert_eq!(s, 200, "{rt}");
    assert_eq!(rt["now"]["open"], 1, "{rt}");
    assert!(rt["total"]["opened"].as_u64().unwrap() >= 1, "{rt}");
    assert!(rt["total"]["received"].as_u64().unwrap() >= 1, "{rt}");
    assert!(rt["total"]["peak"].as_u64().unwrap() >= 1, "{rt}");
    drop(ws);

    let (s, db) = t.svc(M::GET, "/platform/v1/reports/database", None).await;
    assert_eq!(s, 200, "{db}");
    assert_eq!(db["kind"], mode.as_str(), "{db}");
    assert!(db["pool"]["size"].as_u64().is_some(), "{db}");
    let notes = db["notes"].to_string();
    if mode == DbMode::Postgres {
        assert!(db["size_bytes"].as_i64().unwrap() > 0, "{db}");
        assert!(db["tables"].as_array().unwrap().iter().any(|x| x["name"] == "claims"), "{db}");
        assert!(db["connections"]["total"].as_i64().unwrap() >= 1, "{db}");
    }
    assert!(db["slow_queries"].is_array() || notes.contains("pg_stat_statements"), "the slowest queries, or why not: {db}");
    for part in ["size_bytes", "tables", "connections", "cache_hit_ratio"] {
        if db[part].is_null() && part != "cache_hit_ratio" {
            assert!(!db["notes"].as_array().unwrap().is_empty(), "{part} is missing and the notes say why: {db}");
        }
    }

    let (s, jb) = t.svc(M::GET, "/platform/v1/reports/jobs?range=24h", None).await;
    assert_eq!(s, 200, "{jb}");
    assert_eq!(jb["jobs"]["series"].as_array().map(Vec::len), Some(96), "{jb}");
    assert!(jb["jobs"]["total"]["attempts"].as_u64().is_some(), "{jb}");
    assert!(jb["agents"]["total"]["runs"].as_u64().is_some(), "agents are on: {jb}");

    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn studio_more_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn studio_more_on_chronos() {
    flow(DbMode::Chronos).await;
}
