//! The Mastra memory adapter (`forkbaseStore`, `ForkbaseVector` in `@chronosdb/forkbase/mastra`) end to end, in both
//! database modes, against the scripted provider of `adapters.rs`: Mastra's threads and messages in the conversation
//! store (`/agents/v1/conversations`), resource working memory staged in a run and applied at its merge, and the
//! vector API on a Forkbase collection. Also the conversation store's own rules: per agent, and checked input.
//!
//! Needs a folder with `@mastra/core`, `@mastra/memory`, `ai` and `@ai-sdk/openai` installed (`FORKBASE_AISDK_DIR`,
//! else `~/.cache/forkbase-fw/aisdk`).

use crate::adapters::{T, node_dir, provider, report};
use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::json;
use std::path::{Path, PathBuf};

const FLOW: &str = include_str!("mastra_memory_flow.mjs");
const OPEN: &str = "max_rows = 100\n";
const NODE: &[&str] = &["@mastra/core", "@mastra/memory", "ai", "@ai-sdk/openai"];

async fn flow(r: &forkbase::Running, node: &Path, tag: &str) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let up = provider().await;
    let body = json!({ "name": "openai", "kind": "openai", "secret": { "api_key": "sk-stub" }, "meta": { "base_url": up, "allow_private": true } });
    let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body)).await;
    assert_eq!(s, 201, "{v}");
    // a table, so runs can start in postgres mode
    t.sql("create table notes (id int primary key)").await;
    let mut tokens = vec![];
    for name in ["concierge", "other"] {
        let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": name, "policy": "open" }))).await;
        assert_eq!(s, 201, "{v}");
        tokens.push(v["token"].as_str().unwrap().to_string());
    }
    let agent = tokens[0].clone();

    // the conversation store: per agent, checked
    let as_ = |token: &str, m: M, path: &str, body: Option<serde_json::Value>| {
        let mut rq = t.http.request(m, format!("{}/agents/v1/conversations{path}", t.base)).bearer_auth(token);
        if let Some(b) = body {
            rq = rq.json(&b);
        }
        async move {
            let res = rq.send().await.unwrap();
            (res.status().as_u16(), res.json::<serde_json::Value>().await.unwrap_or(json!(null)))
        }
    };
    let (s, v) = as_(&agent, M::PUT, "/threads/c-1", Some(json!({ "resource_id": "kim", "title": "hello", "metadata": { "a": 1 } }))).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = as_(&agent, M::POST, "/messages", Some(json!({ "messages": [
        { "id": "m1", "thread_id": "c-1", "resource_id": "kim", "role": "user", "content": { "parts": [] }, "created_at": 1000 },
        { "id": "m2", "thread_id": "c-1", "resource_id": "kim", "role": "assistant", "content": "hi", "created_at": 2000 },
    ] }))).await;
    assert_eq!((s, &v["stored"]), (200, &json!(2)), "{v}");
    let (s, v) = as_(&agent, M::POST, "/messages", Some(json!({ "messages": [{ "id": "m3", "thread_id": "nope", "role": "user", "content": "x" }] }))).await;
    assert_eq!(s, 400, "a message needs its thread: {v}");
    let (s, v) = as_(&agent, M::POST, "/messages/query", Some(json!({ "threads": ["c-1"], "dir": "desc", "limit": 1 }))).await;
    assert_eq!((s, &v["messages"][0]["id"], &v["total"]), (200, &json!("m2"), &json!(2)), "{v}");
    let (s, v) = as_(&agent, M::POST, "/messages/query", Some(json!({ "threads": ["c-1"], "from": 1000, "from_exclusive": true }))).await;
    assert_eq!((s, v["messages"].as_array().map(Vec::len)), (200, Some(1)), "{v}");
    let (s, v) = as_(&agent, M::POST, "/messages/query", Some(json!({}))).await;
    assert_eq!(s, 400, "a query needs threads, resource_id or ids: {v}");
    // another agent sees none of it
    let (s, _) = as_(&tokens[1], M::GET, "/threads/c-1", None).await;
    assert_eq!(s, 404);
    let (s, v) = as_(&tokens[1], M::POST, "/messages/query", Some(json!({ "ids": ["m1", "m2"] }))).await;
    assert_eq!((s, &v["total"]), (200, &json!(0)), "{v}");
    let (s, v) = as_(&agent, M::GET, "/threads?resource_id=kim", None).await;
    assert_eq!((s, &v["total"], &v["threads"][0]["metadata"]), (200, &json!(1), &json!({ "a": 1 })), "{v}");
    let (s, v) = as_(&agent, M::DELETE, "/threads/c-1", None).await;
    assert_eq!((s, &v["messages"]), (200, &json!(2)), "{v}");

    // Mastra
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
    let dir = node.join(format!("fbsdk-b5b-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["index.mjs", "ai-sdk.mjs", "mastra.mjs"] {
        std::fs::copy(sdk.join("typescript").join(f), dir.join(f)).unwrap();
    }
    let file = |p: PathBuf| url::Url::from_file_path(p.canonicalize().unwrap()).unwrap().to_string();
    let out = tokio::process::Command::new("node")
        .args(["--input-type=module", "-e", FLOW])
        .current_dir(&dir)
        .env("INDEX", file(dir.join("index.mjs")))
        .env("MASTRA", file(dir.join("mastra.mjs")))
        .env("MASTRA_AGENT", file(node.join("node_modules/@mastra/core/dist/agent/index.js")))
        .env("MASTRA_MEMORY", file(node.join("node_modules/@mastra/memory/dist/index.js")))
        .env("URL", &t.base)
        .env("AGENT", &agent)
        .env("SERVICE", &t.service)
        .output()
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let ids = report(&out, "mastra memory");
    let first = ids["first"].as_str().unwrap();
    let run = t.run(first).await;
    assert_eq!(run["status"], "merged", "{run}");
    t.kinds(first, &["llm", "memory.add"]).await;
    let (s, mem) = t.svc(M::GET, "/memory/v1/memories?user_id=ana&kind=working_memory", None).await;
    assert_eq!(s, 200, "{mem}");
    assert_eq!(mem["memories"].as_array().map(Vec::len), Some(1), "one working memory for ana: {mem}");
    assert!(mem["memories"][0]["content"].as_str().unwrap_or("").contains("window seats"), "{mem}");
    assert!(ids["messages"].as_i64().unwrap_or(0) >= 4, "{ids}");
}

async fn start(mode: DbMode, name: &str) -> Option<(forkbase::Running, PathBuf, Option<PgDb>, PathBuf)> {
    let pg = match mode {
        DbMode::Postgres => Some(PgDb::make().await?),
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return None;
    }
    let node = node_dir(NODE)?;
    let data = temp_dir(name);
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/open.toml"), OPEN).unwrap();
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.expect("started");
    Some((r, data, pg, node))
}

#[tokio::test]
async fn mastra_memory_on_postgres() {
    let Some((r, data, _pg, node)) = start(DbMode::Postgres, "mastra-memory-pg").await else { return };
    flow(&r, &node, "pg").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn mastra_memory_on_chronos() {
    let Some((r, data, _, node)) = start(DbMode::Chronos, "mastra-memory-chronos").await else { return };
    flow(&r, &node, "chronos").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
