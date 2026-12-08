//! The Claude Agent SDK adapters (`@chronosdb/forkbase/claude-agent-sdk`, `forkbase.integrations.claude_agent_sdk`)
//! and the Mastra adapter (`@chronosdb/forkbase/mastra`) end to end, in both database modes, against the scripted
//! provider of `adapters.rs`: Claude Code's queries in a run whose MCP server is the run's own (a built-in tool the run
//! doesn't allow is refused, a memory written without a scope is scoped to the run's user and thread), and Mastra's
//! generate and stream, each in a run that merges.
//!
//! Needs a Python with `claude-agent-sdk` (`FORKBASE_FRAMEWORKS_PYTHON`, else `~/.cache/forkbase-fw/lg/bin/python`) and
//! a folder with `@anthropic-ai/claude-agent-sdk`, `@mastra/core`, `ai` and the AI SDK providers installed
//! (`FORKBASE_AISDK_DIR`, else `~/.cache/forkbase-fw/aisdk`). Claude Code keeps its state in a temporary folder.

use crate::adapters::{T, node_dir, provider, python_with, report};
use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::json;
use std::path::{Path, PathBuf};

const CLAUDE_TS: &str = include_str!("claude_agent_flow.mjs");
const CLAUDE_PY: &str = include_str!("claude_agent_flow.py");
const MASTRA: &str = include_str!("mastra_flow.mjs");
const OPEN: &str = "max_rows = 100\n";
const NODE: &[&str] = &["@anthropic-ai/claude-agent-sdk", "@mastra/core", "ai", "@ai-sdk/openai", "@ai-sdk/anthropic"];

async fn flow(r: &forkbase::Running, py: &str, node: &Path, data: &Path, tag: &str) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let up = provider().await;
    for kind in ["anthropic", "openai"] {
        let body = json!({ "name": kind, "kind": kind, "secret": { "api_key": "sk-stub" }, "meta": { "base_url": up, "allow_private": true } });
        let (s, v) = t.svc(M::POST, "/gateway/v1/connections", Some(body)).await;
        assert_eq!(s, 201, "{v}");
    }
    t.sql("create table closed (id int primary key)").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "agent_sdks", "policy": "open" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent = v["token"].as_str().unwrap().to_string();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
    // Claude Code's settings, sessions and transcripts stay in the test's folder
    let claude_home = data.join("claude");
    std::fs::create_dir_all(&claude_home).unwrap();

    // the SDK's files beside the frameworks' node_modules
    let dir = node.join(format!("fbsdk-b5-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["index.mjs", "ai-sdk.mjs", "claude-agent-sdk.mjs", "mastra.mjs"] {
        std::fs::copy(sdk.join("typescript").join(f), dir.join(f)).unwrap();
    }
    let file = |p: PathBuf| url::Url::from_file_path(p.canonicalize().unwrap()).unwrap().to_string();
    let node_run = |script: &'static str| {
        tokio::process::Command::new("node")
            .args(["--input-type=module", "-e", script])
            .current_dir(&dir)
            .env("INDEX", file(dir.join("index.mjs")))
            .env("CLAUDE", file(dir.join("claude-agent-sdk.mjs")))
            .env("MASTRA", file(dir.join("mastra.mjs")))
            .env("MASTRA_AGENT", file(node.join("node_modules/@mastra/core/dist/agent/index.js")))
            .env("CLAUDE_CONFIG_DIR", &claude_home)
            .env("URL", &t.base)
            .env("AGENT", &agent)
            .output()
    };

    // Claude Agent SDK, TypeScript
    let out = node_run(CLAUDE_TS).await.unwrap();
    let ids = report(&out, "claude-agent-sdk (ts)");
    let merged = ids["merged"].as_str().unwrap();
    let run = t.run(merged).await;
    assert_eq!((&run["thread"], &run["status"]), (&json!("cl-1"), &json!("merged")), "{run}");
    let ledger = t.kinds(merged, &["llm", "sql", "memory.add"]).await;
    assert!(!ledger.iter().any(|e| e["kind"] == "tool" && e["detail"]["tool"] == "Bash"), "Bash never ran: {ledger:?}");
    let (s, mem) = t.svc(M::GET, "/memory/v1/memories?user_id=kim&thread=cl-1", None).await;
    assert_eq!(s, 200, "{mem}");
    assert_eq!(mem["memories"][0]["content"], "Kim reads email on Mondays", "scoped to the run's user and thread: {mem}");

    // Mastra
    let out = node_run(MASTRA).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let ids = report(&out, "mastra");
    for (key, thread) in [("merged", "ma-1"), ("streamed", "ma-2")] {
        let run = t.run(ids[key].as_str().unwrap()).await;
        assert_eq!((&run["thread"], &run["status"]), (&json!(thread), &json!("merged")), "{key}: {run}");
        t.kinds(ids[key].as_str().unwrap(), &["llm", "sql"]).await;
    }

    // Claude Agent SDK, Python
    let out = tokio::process::Command::new(py)
        .args(["-c", CLAUDE_PY])
        .env("PYTHONPATH", sdk.join("python"))
        .env("CLAUDE_CONFIG_DIR", &claude_home)
        .env("URL", &t.base)
        .env("AGENT", &agent)
        .output()
        .await
        .unwrap();
    let ids = report(&out, "claude-agent-sdk (python)");
    let merged = ids["merged"].as_str().unwrap();
    let run = t.run(merged).await;
    assert_eq!((&run["thread"], &run["status"]), (&json!("clpy-1"), &json!("merged")), "{run}");
    t.kinds(merged, &["llm", "sql", "memory.add"]).await;
    let (s, mem) = t.svc(M::GET, "/memory/v1/memories?user_id=kim&thread=clpy-1", None).await;
    assert_eq!(s, 200, "{mem}");
    assert_eq!(mem["memories"][0]["content"], "Kim likes tea", "{mem}");

    let rows = t.sql("select id from closed order by id").await;
    assert_eq!(rows, json!([["501"], ["601"], ["701"], ["702"]]), "{rows}");
    assert!(!Path::new("/tmp/forkbase-should-not-exist").exists(), "Bash ran");
}

async fn start(mode: DbMode, name: &str) -> Option<(forkbase::Running, PathBuf, Option<PgDb>, String, PathBuf)> {
    let pg = match mode {
        DbMode::Postgres => Some(PgDb::make().await?),
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return None;
    }
    let py = python_with("claude_agent_sdk", "claude-agent-sdk")?;
    let node = node_dir(NODE)?;
    let data = temp_dir(name);
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/open.toml"), OPEN).unwrap();
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.expect("started");
    Some((r, data, pg, py, node))
}

#[tokio::test]
async fn agent_sdks_on_postgres() {
    let Some((r, data, _pg, py, node)) = start(DbMode::Postgres, "agent-sdks-pg").await else { return };
    flow(&r, &py, &node, &data, "pg").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn agent_sdks_on_chronos() {
    let Some((r, data, _, py, node)) = start(DbMode::Chronos, "agent-sdks-chronos").await else { return };
    flow(&r, &py, &node, &data, "chronos").await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
