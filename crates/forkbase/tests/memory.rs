//! Memory (`/memory/v1`) end to end, in both database modes: settings with an embedding model, adding with dedup,
//! searching by words and meaning within a scope, correcting, forgetting, restoring, history and `as_of`, a person
//! reaching only their own memories, profiles, erasing a person, and the metric.

use crate::common::*;
use axum::body::Bytes;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

/// A provider speaking OpenAI's embeddings: each input's embedding counts its v's, f's and s's, then 1.
async fn provider() -> String {
    let app = axum::Router::new().route(
        "/emb/v1/embeddings",
        axum::routing::post(|b: Bytes| async move {
            let v: Value = serde_json::from_slice(&b).unwrap();
            let data: Vec<Value> = v["input"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let t = t.as_str().unwrap().to_lowercase();
                    let n = |c| t.chars().filter(|x| *x == c).count() as f64;
                    json!({ "object": "embedding", "index": i, "embedding": [n('v'), n('f'), n('s'), 1.0] })
                })
                .collect();
            axum::Json(json!({ "object": "list", "data": data, "model": v["model"] }))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}/emb/v1")
}

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
    anon: String,
}

impl T {
    async fn call(&self, m: M, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let tok = token.unwrap_or(&self.service);
        let key = if token.is_some() { &self.anon } else { &self.service };
        let mut r = self.http.request(m, format!("{}/memory/v1{path}", self.base)).header("apikey", key).bearer_auth(tok);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn add(&self, body: Value) -> Value {
        let (s, v) = self.call(M::POST, "/memories", None, Some(body)).await;
        assert_eq!(s, 201, "{v}");
        v
    }

    async fn search(&self, token: Option<&str>, body: Value) -> Vec<Value> {
        let (s, v) = self.call(M::POST, "/search", token, Some(body)).await;
        assert_eq!(s, 200, "{v}");
        v["memories"].as_array().unwrap().clone()
    }

    async fn person(&self, email: &str) -> (String, String) {
        let res = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({"email": email, "password": "correct horse"}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        let v: Value = res.json().await.unwrap();
        (v["access_token"].as_str().unwrap().to_string(), v["user"]["id"].as_str().unwrap().to_string())
    }
}

fn contents(ms: &[Value]) -> Vec<&str> {
    ms.iter().map(|m| m["content"].as_str().unwrap()).collect()
}

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone(), anon: r.keys.anon.clone() };

    // ---- nobody without a key; settings name the embedding model ----
    let res = t.http.post(format!("{}/memory/v1/search", t.base)).header("apikey", &t.anon).json(&json!({})).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 401);
    let up = provider().await;
    let res = t
        .http
        .post(format!("{}/gateway/v1/connections", t.base))
        .header("apikey", &t.service)
        .bearer_auth(&t.service)
        .json(&json!({ "name": "emb", "kind": "openai_compatible", "meta": { "base_url": up, "allow_private": true } }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 201, "{}", res.text().await.unwrap());
    let (s, v) = t.call(M::PUT, "/settings", None, Some(json!({ "model": "nope" }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = t.call(M::PUT, "/settings", None, Some(json!({ "model": "emb/fake-embed" }))).await;
    assert_eq!(s, 200, "{v}");
    let (_, v) = t.call(M::GET, "/settings", None, None).await;
    assert_eq!(v["model"], "emb/fake-embed", "{v}");

    // ---- an empty memory answers nothing ----
    assert!(t.search(None, json!({ "query": "vegetarian", "scope": { "user_id": "alice" } })).await.is_empty());

    // ---- add: checked, embedded through the model, near ones suggested ----
    let (s, v) = t.call(M::POST, "/memories", None, Some(json!({ "content": "no scope" }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = t.call(M::POST, "/memories", None, Some(json!({ "content": "x".repeat(2001), "scope": { "user_id": "alice" } }))).await;
    assert_eq!(s, 400, "{v}");
    let a = t
        .add(json!({
            "content": "Alice is vegetarian", "scope": { "user_id": "alice", "thread": "t1" }, "kind": "preference",
            "source": "chat 12", "tags": ["food"], "entities": ["Alice"], "importance": 0.8,
        }))
        .await;
    assert_eq!(a["written"], true, "{a}");
    assert_eq!(a["version"], 1, "{a}");
    let m = &a["memory"];
    let alice_veg = m["id"].as_str().unwrap().to_string();
    assert_eq!(m["scope"], json!({ "user_id": "alice", "thread": "t1" }), "{m}");
    assert_eq!((m["kind"].as_str(), m["status"].as_str()), (Some("preference"), Some("active")), "{m}");
    assert_eq!(m["tags"], json!(["food"]));
    assert_eq!(m["entities"], json!(["alice"]));
    let (_, v) = t.call(M::GET, "/settings", None, None).await;
    assert_eq!(v["dimension"], 4, "the first embedding sets the length: {v}");

    // the same words again: a duplicate, nothing written with dedup check or skip
    let d = t.add(json!({ "content": "alice is vegetarian.", "scope": { "user_id": "alice", "thread": "t1" }, "dedup": "check" })).await;
    assert_eq!(d["written"], false, "{d}");
    assert_eq!(d["suggestion"], format!("duplicate:{alice_veg}"), "{d}");
    let d = t.add(json!({ "content": "Alice is vegetarian", "scope": { "user_id": "alice", "thread": "t1" }, "dedup": "skip" })).await;
    assert_eq!(d["written"], false, "{d}");
    let (s, v) = t.call(M::POST, "/memories", None, Some(json!({ "content": "x", "scope": { "user_id": "a" }, "dedup": "maybe" }))).await;
    assert_eq!(s, 400, "{v}");

    t.add(json!({ "content": "Alice prefers window seats on flights", "scope": { "user_id": "alice" }, "tags": ["travel"], "importance": 0.4 })).await;
    t.add(json!({ "content": "Bob is vegetarian too", "scope": { "user_id": "bob" } })).await;
    let (s, v) = t.call(M::POST, "/memories", None, Some(json!({ "content": "x", "scope": { "user_id": "a" }, "embedding": [1, 2] }))).await;
    assert_eq!(s, 400, "an embedding of another length: {v}");

    // ---- search: words and meaning, only within the scope asked ----
    let hits = t.search(None, json!({ "query": "vegetarian", "scope": { "user_id": "alice" } })).await;
    assert_eq!(hits[0]["id"], alice_veg.as_str(), "{hits:?}");
    assert!(!contents(&hits).contains(&"Bob is vegetarian too"), "{hits:?}");
    assert!(hits[0]["score"].as_f64().unwrap() > 0.0 && hits[0]["signals"]["text_rank"] == 1, "{hits:?}");
    let hits = t.search(None, json!({ "query": "flights", "scope": { "user_id": "alice" }, "tags": ["travel"] })).await;
    assert_eq!(contents(&hits), vec!["Alice prefers window seats on flights"]);
    let hits = t.search(None, json!({ "query": "vegetarian", "scope": { "user_id": "alice", "thread": "t2" } })).await;
    assert!(hits.is_empty(), "another thread: {hits:?}");
    let (s, v) = t.call(M::POST, "/search", None, Some(json!({ "query": "x" }))).await;
    assert_eq!(s, 400, "a search needs a scope: {v}");

    // ---- correct it: a new version, history, and as_of ----
    let before = now_ms();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (s, v) = t.call(M::PATCH, &format!("/memories/{alice_veg}"), None, Some(json!({ "content": "Alice eats fish now", "importance": 0.9 }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["version"], 2, "{v}");
    assert_eq!(v["memory"]["content"], "Alice eats fish now");
    let (s, v) = t.call(M::PATCH, &format!("/memories/{alice_veg}"), None, Some(json!({ "scope": { "user_id": "bob" } }))).await;
    assert_eq!(s, 400, "the scope doesn't change: {v}");
    let (_, v) = t.call(M::GET, &format!("/memories/{alice_veg}?as_of={before}"), None, None).await;
    assert_eq!(v["content"], "Alice is vegetarian", "as it was: {v}");
    let (_, v) = t.call(M::GET, &format!("/memories/{alice_veg}"), None, None).await;
    assert_eq!(v["content"], "Alice eats fish now", "{v}");

    // ---- forget: gone from searches and lists, kept in history; restore an older version ----
    let (s, v) = t.call(M::POST, &format!("/memories/{alice_veg}/forget"), None, Some(json!({ "reason": "she told us it was wrong" }))).await;
    assert_eq!(s, 200, "{v}");
    let hits = t.search(None, json!({ "query": "fish", "scope": { "user_id": "alice" } })).await;
    assert!(hits.iter().all(|h| h["id"] != alice_veg.as_str()), "a forgotten memory isn't found: {hits:?}");
    let hits = t.search(None, json!({ "query": "fish", "scope": { "user_id": "alice" }, "include_forgotten": true })).await;
    assert_eq!(hits[0]["id"], alice_veg.as_str(), "unless asked for: {hits:?}");
    let (_, v) = t.call(M::GET, "/memories?user_id=alice", None, None).await;
    assert_eq!(v["memories"].as_array().unwrap().len(), 1, "{v}");
    let (_, v) = t.call(M::GET, "/memories?user_id=alice&include_forgotten=true", None, None).await;
    assert_eq!(v["memories"].as_array().unwrap().len(), 2, "{v}");
    let (_, v) = t.call(M::GET, &format!("/memories/{alice_veg}"), None, None).await;
    assert_eq!((v["status"].as_str(), v["reason"].as_str()), (Some("forgotten"), Some("she told us it was wrong")), "{v}");
    let (s, v) = t.call(M::POST, &format!("/memories/{alice_veg}/restore"), None, Some(json!({ "version": 1 }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["memory"]["content"].as_str(), v["memory"]["status"].as_str()), (Some("Alice is vegetarian"), Some("active")), "{v}");
    let hits = t.search(None, json!({ "query": "vegetarian", "scope": { "user_id": "alice" } })).await;
    assert_eq!(hits[0]["id"], alice_veg.as_str(), "{hits:?}");
    let (_, v) = t.call(M::GET, &format!("/memories/{alice_veg}/history"), None, None).await;
    let ops: Vec<&str> = v["versions"].as_array().unwrap().iter().map(|x| x["op"].as_str().unwrap()).collect();
    assert_eq!(ops, vec!["restored", "forgotten", "updated", "added"], "{v}");
    assert!(v["versions"][0]["actor"].is_string(), "{v}");

    // ---- profile: a scope's memories, most important first ----
    let (_, v) = t.call(M::GET, "/profile?user_id=alice", None, None).await;
    assert_eq!(contents(v["memories"].as_array().unwrap()), vec!["Alice is vegetarian", "Alice prefers window seats on flights"], "{v}");

    // ---- a person: their own memories only, searched, read and forgotten; never written ----
    let (carol_tok, carol) = t.person("carol@example.com").await;
    let c = t.add(json!({ "content": "Carol has a dog called Rex", "scope": { "user_id": carol, "agent": "pets" } })).await;
    let carol_m = c["memory"]["id"].as_str().unwrap().to_string();
    let hits = t.search(Some(&carol_tok), json!({ "query": "dog", "scope": { "agent": "pets" } })).await;
    assert_eq!(contents(&hits), vec!["Carol has a dog called Rex"]);
    let (s, _) = t.call(M::POST, "/search", Some(&carol_tok), Some(json!({ "query": "vegetarian", "user_id": "alice" }))).await;
    assert_eq!(s, 403, "another person's memories");
    let (s, _) = t.call(M::GET, &format!("/memories/{alice_veg}"), Some(&carol_tok), None).await;
    assert_eq!(s, 404, "another person's memory isn't there for her");
    let (s, _) = t.call(M::POST, "/memories", Some(&carol_tok), Some(json!({ "content": "x", "scope": { "agent": "pets" } }))).await;
    assert_eq!(s, 403, "a person doesn't write memories");
    let (s, _) = t.call(M::GET, "/settings", Some(&carol_tok), None).await;
    assert_eq!(s, 403);
    let (s, v) = t.call(M::GET, "/profile", Some(&carol_tok), None).await;
    assert_eq!((s, v["memories"].as_array().map(Vec::len)), (200, Some(1)), "{v}");
    let (s, v) = t.call(M::POST, &format!("/memories/{carol_m}/forget"), Some(&carol_tok), Some(json!({}))).await;
    assert_eq!(s, 200, "she forgets her own: {v}");
    let (_, v) = t.call(M::GET, &format!("/memories/{carol_m}/history"), None, None).await;
    assert_eq!(v["versions"][0]["actor"], format!("user:{carol}"), "{v}");

    // ---- hard delete: no restore ----
    let (s, v) = t.call(M::POST, &format!("/memories/{carol_m}/forget"), None, Some(json!({ "hard": true }))).await;
    assert_eq!((s, v["deleted"].as_bool()), (200, Some(true)), "{v}");
    let (s, v) = t.call(M::POST, &format!("/memories/{carol_m}/restore"), None, Some(json!({}))).await;
    assert_eq!(s, 409, "{v}");

    // ---- a run's SQL never reads memory: masked in chronos mode, not attached in postgres mode ----
    let run = |m: M, path: String, tok: Option<String>, body: Value| {
        let req = t.http.request(m, format!("{}/agents/v1{path}", t.base)).header("apikey", &t.service);
        let req = req.bearer_auth(tok.unwrap_or_else(|| t.service.clone())).json(&body);
        async move {
            let res = req.send().await.unwrap();
            let s = res.status().as_u16();
            (s, res.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    // a run needs a table of the app's to work on
    let res = t
        .http
        .post(format!("{}/platform/v1/sql", t.base))
        .header("apikey", &t.service)
        .bearer_auth(&t.service)
        .json(&json!({ "query": "create table notes (id int primary key, body text)" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200, "{}", res.text().await.unwrap());
    let (s, rv) = run(M::POST, "/runs".into(), None, json!({ "intent": "peek at memory" })).await;
    assert_eq!(s, 201, "{rv}");
    let (id, tok) = (rv["id"].as_str().unwrap().to_string(), rv["token"].as_str().unwrap().to_string());
    for q in [
        "select content, scope from memory.items",
        "select count(*) as n from memory.items where content like '%vegetarian%'",
        "select memory from memory.versions",
    ] {
        let (_, v) = run(M::POST, format!("/runs/{id}/sql"), Some(tok.clone()), json!({ "sql": q })).await;
        let text = v.to_string();
        assert!(!text.contains("vegetarian") && !text.contains("window seats"), "{q}: {text}");
        assert!(!text.contains("\"n\":1") && !text.contains("\"n\":2"), "{q}: {text}");
    }
    run(M::POST, format!("/runs/{id}/discard"), None, json!({})).await;

    // ---- erase a person: memories and history ----
    let (s, v) = t.call(M::DELETE, "/users/alice", None, None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["memories"], 2, "{v}");
    let (_, v) = t.call(M::GET, "/memories?user_id=alice&include_forgotten=true", None, None).await;
    assert!(v["memories"].as_array().unwrap().is_empty(), "{v}");
    let (s, _) = t.call(M::GET, &format!("/memories/{alice_veg}/history"), None, None).await;
    assert_eq!(s, 404);
    let bob = t.search(None, json!({ "query": "vegetarian", "scope": { "user_id": "bob" } })).await;
    assert_eq!(bob.len(), 1, "bob's stay: {bob:?}");

    // ---- the length can't change while memories hold embeddings ----
    let (s, v) = t.call(M::PUT, "/settings", None, Some(json!({ "model": "emb/fake-embed", "dimension": 8 }))).await;
    assert_eq!(s, 409, "{v}");

    // ---- metrics ----
    let m = t.http.get(format!("{}/metrics", t.base)).bearer_auth(&t.service).send().await.unwrap().text().await.unwrap();
    assert!(m.contains("forkbase_memory_ops_total{op=\"add\",result=\"ok\"}"), "{m}");
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

#[tokio::test]
async fn memory_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("memory-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn memory_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("memory-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
