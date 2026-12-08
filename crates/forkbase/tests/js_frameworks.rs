//! The LangGraph.js and OpenAI Agents JS adapters (`@chronosdb/forkbase/langgraph`, `@chronosdb/forkbase/openai-agents`)
//! end to end, in both database modes, against the scripted provider of `adapters.rs`. The same flows as the Python
//! adapters' tests (`langgraph.rs`, `adapters.rs`): LangGraph's checkpoints on Forkbase threads, one run per thread
//! (merged when the graph finishes, kept open across an interrupt, discarded on an exception), time travel restoring
//! the run's data, the store on Forkbase memory, and streaming; an OpenAI agent with a function tool, a handoff and the
//! run's tools, a discarded run, a refused tool call, and a run left open for a tool approval then resumed.
//!
//! Needs a folder with `@langchain/langgraph` and `@openai/agents` installed (`FORKBASE_AISDK_DIR`, else
//! `~/.cache/forkbase-fw/aisdk`).

use crate::adapters::{T, node_dir, provider, report};
use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::json;
use std::path::{Path, PathBuf};

const LANGGRAPH: &str = include_str!("langgraph_js_flow.mjs");
const OPENAI_AGENTS: &str = include_str!("openai_agents_js_flow.mjs");
const OPEN: &str = "max_rows = 100\n";
const NODE: &[&str] = &["@langchain/langgraph", "@langchain/langgraph-checkpoint", "@openai/agents"];

async fn flow(r: &forkbase::Running, node: &Path, tag: &str) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let up = provider().await;
    let body = json!({ "name": "openai", "kind": "openai", "secret": { "api_key": "sk-stub" }, "meta": { "base_url": up, "allow_private": true } });
    let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body)).await;
    assert_eq!(s, 201, "{v}");
    t.sql("create table closed (id int primary key)").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "js_frameworks", "policy": "open" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent = v["token"].as_str().unwrap().to_string();

    // the SDK's files beside the frameworks' node_modules
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/typescript");
    let dir = node.join(format!("fbsdk-b6-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["index.mjs", "langgraph.mjs", "openai-agents.mjs"] {
        std::fs::copy(sdk.join(f), dir.join(f)).unwrap();
    }
    let file = |p: PathBuf| url::Url::from_file_path(p.canonicalize().unwrap()).unwrap().to_string();
    let cmd = |script: &'static str| {
        let mut c = tokio::process::Command::new("node");
        c.args(["--input-type=module", "-e", script])
            .current_dir(&dir)
            .env("INDEX", file(dir.join("index.mjs")))
            .env("LANGGRAPH", file(dir.join("langgraph.mjs")))
            .env("OPENAI_AGENTS", file(dir.join("openai-agents.mjs")))
            .env("LG", file(node.join("node_modules/@langchain/langgraph/dist/index.js")))
            .env("AGENTS", file(node.join("node_modules/@openai/agents/dist/index.mjs")))
            .env("URL", &t.base)
            .env("AGENT", &agent);
        c
    };
    let lg = cmd(LANGGRAPH).output().await.unwrap();
    let oa = cmd(OPENAI_AGENTS).output().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    // LangGraph.js
    let ids = report(&lg, "langgraph.js");
    for (key, thread, status) in [("merged", "lgjs-merge", "merged"), ("hitl", "lgjs-hitl", "merged"), ("tt", "lgjs-tt", "merged"), ("discarded", "lgjs-fail", "discarded")] {
        let run = t.run(ids[key].as_str().unwrap()).await;
        assert_eq!((&run["thread"], &run["status"]), (&json!(thread), &json!(status)), "{key}: {run}");
    }
    // each LangGraph checkpoint named the run's data; the rewind restored one
    t.kinds(ids["merged"].as_str().unwrap(), &["sql", "checkpoint"]).await;
    t.kinds(ids["tt"].as_str().unwrap(), &["sql", "checkpoint", "restore"]).await;
    // the store's writes merged with their run: memory scoped to the namespace's person
    let (s, listed) = t.svc(M::GET, "/memory/v1/memories?user_id=dana", None).await;
    assert_eq!(s, 200, "{listed}");
    let contents: Vec<&str> = listed["memories"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_str()).collect();
    assert!(contents.contains(&"Dana likes short answers"), "{listed}");

    // OpenAI Agents JS
    let ids = report(&oa, "openai-agents js");
    let merged = ids["merged"].as_str().unwrap();
    let run = t.run(merged).await;
    assert_eq!((&run["thread"], &run["status"]), (&json!("oajs-1"), &json!("merged")), "{run}");
    let ledger = t.kinds(merged, &["llm", "tool", "handoff", "sql", "memory.add"]).await;
    let tool = ledger.iter().find(|e| e["kind"] == "tool").unwrap();
    assert_eq!((&tool["detail"]["source"], &tool["detail"]["agent"]), (&json!("client"), &json!("triage")), "{tool}");
    assert_eq!(ledger.iter().filter(|e| e["kind"] == "llm").count(), 5, "five model calls: {ledger:?}");
    let approved = t.run(ids["approved"].as_str().unwrap()).await;
    assert_eq!(approved["status"], "merged", "{approved}");
    let (s, mem) = t.svc(M::GET, "/memory/v1/memories?user_id=omar", None).await;
    assert_eq!(s, 200, "{mem}");
    assert_eq!(mem["memories"][0]["content"], "Omar wants refunds to his card", "{mem}");

    // main holds what the merged runs wrote, once each (the time-travel replay inserted ticket 3 twice in its run), and
    // nothing from the discarded runs (4, 202)
    let rows = t.sql("select id from closed order by id").await;
    assert_eq!(rows, json!([["1"], ["2"], ["3"], ["6"], ["102"], ["103"], ["201"], ["204"]]), "{rows}");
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
async fn js_frameworks_on_postgres() {
    let Some((r, data, _pg, node)) = start(DbMode::Postgres, "js-frameworks-pg").await else { return };
    flow(&r, &node, "pg").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn js_frameworks_on_chronos() {
    let Some((r, data, _, node)) = start(DbMode::Chronos, "js-frameworks-chronos").await else { return };
    flow(&r, &node, "chronos").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
