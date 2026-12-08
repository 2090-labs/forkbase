//! What the framework adapters build on, end to end in both database modes: a run's own MCP endpoint (its `fbr_`
//! token on `/mcp`), ledger entries a client adds, runs in a thread with a parent, the checkpointer's threads, and a
//! run's checkpoints with restore.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    /// A call with `token` (the service key when None): (status, body).
    async fn call(&self, m: M, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let tok = token.unwrap_or(&self.service);
        let mut r = self.http.request(m, format!("{}{path}", self.base)).bearer_auth(tok);
        if !tok.starts_with("fb") {
            r = r.header("apikey", tok);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn rpc(&self, token: &str, method: &str, params: Value) -> (u16, Value) {
        self.call(M::POST, "/mcp", Some(token), Some(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))).await
    }

    /// A tool's result: (isError, structuredContent or the text).
    async fn tool(&self, token: &str, name: &str, args: Value) -> (bool, Value) {
        let (s, v) = self.rpc(token, "tools/call", json!({ "name": name, "arguments": args })).await;
        assert_eq!(s, 200, "{name}: {v}");
        let r = &v["result"];
        assert!(r.is_object(), "{name}: {v}");
        let err = r["isError"].as_bool().unwrap_or(false);
        let out = if r["structuredContent"].is_object() { r["structuredContent"].clone() } else { r["content"][0]["text"].clone() };
        (err, out)
    }

    async fn sql(&self, q: &str) {
        let (s, v) = self.call(M::POST, "/platform/v1/sql", None, Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
    }

    /// The results of `q` on main, as text.
    async fn main_text(&self, q: &str) -> String {
        let (s, v) = self.call(M::POST, "/platform/v1/sql", None, Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
        v["results"].to_string()
    }

    async fn ledger(&self, run: &str) -> Vec<Value> {
        // entries are written in the background: wait for them a little
        for _ in 0..50 {
            let (s, v) = self.call(M::GET, &format!("/agents/v1/runs/{run}/ledger"), None, None).await;
            assert_eq!(s, 200, "{v}");
            let list = v["entries"].as_array().cloned().unwrap_or_default();
            if list.iter().any(|e| e["kind"] == "restore") {
                return list;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the run's ledger never showed its restore");
    }
}

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    t.sql("create table tickets (id int primary key, status text)").await;
    t.sql("insert into tickets values (1, 'open'), (2, 'open')").await;
    let (s, v) = t.call(M::POST, "/agents/v1/agents", None, Some(json!({ "name": "helper" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent_tok = v["token"].as_str().unwrap().to_string();

    // ---- a run in a thread, with a parent ----
    let (s, v) = t.call(M::POST, "/agents/v1/runs", Some(&agent_tok), Some(json!({ "thread": "conv-1", "intent": "close tickets" }))).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["thread"], "conv-1", "{v}");
    let (run, tok) = (v["id"].as_str().unwrap().to_string(), v["token"].as_str().unwrap().to_string());
    let (s, v) = t.call(M::POST, "/agents/v1/runs", Some(&agent_tok), Some(json!({ "thread": "conv-1", "parent": run }))).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["parent"], run.as_str(), "{v}");
    let child = v["id"].as_str().unwrap().to_string();
    let (s, v) = t.call(M::GET, &format!("/agents/v1/runs/{child}"), None, None).await;
    assert_eq!((s, &v["thread"], &v["parent"]), (200, &json!("conv-1"), &json!(run)), "{v}");
    let (s, v) = t.call(M::POST, "/agents/v1/runs", Some(&agent_tok), Some(json!({ "parent": "run_nope" }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = t.call(M::POST, "/agents/v1/runs", Some(&agent_tok), Some(json!({ "thread": "x".repeat(201) }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, _) = t.call(M::POST, &format!("/agents/v1/runs/{child}/discard"), None, None).await;
    assert_eq!(s, 200);

    // ---- the run's own MCP endpoint ----
    let (s, v) = t.rpc(&tok, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } })).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.rpc(&tok, "tools/list", json!({})).await;
    assert_eq!(s, 200, "{v}");
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
    for want in ["describe_schema", "sql_query", "sql_execute", "run_changes", "get_run", "email_send", "slack_post", "http_request"] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert!(!names.contains(&"create_run"), "a run doesn't start runs: {names:?}");
    let (err, v) = t.tool(&tok, "describe_schema", json!({})).await;
    assert!(!err && v.to_string().contains("tickets"), "{v}");
    let (err, v) = t.tool(&tok, "sql_execute", json!({ "sql": "update tickets set status = 'closed' where id = 1" })).await;
    assert!(!err, "{v}");
    let (err, v) = t.tool(&tok, "sql_query", json!({ "sql": "select status from tickets where id = 1" })).await;
    assert!(!err && v.to_string().contains("closed"), "the run reads its own change: {v}");
    let (err, v) = t.tool(&tok, "sql_query", json!({ "sql": "delete from tickets" })).await;
    assert!(err, "sql_query reads only: {v}");
    let (err, v) = t.tool(&tok, "get_run", json!({})).await;
    assert!(!err && v.to_string().contains(&run), "{v}");
    let main = t.main_text("select status from tickets where id = 1").await;
    assert!(main.contains("open") && !main.contains("closed"), "main is untouched until the merge: {main}");
    // a run token isn't another run's
    let (s, v) = t.call(M::POST, "/agents/v1/runs", Some(&agent_tok), None).await;
    assert_eq!(s, 201, "{v}");
    let other = v["token"].as_str().unwrap().to_string();
    let (err, v) = t.tool(&other, "sql_query", json!({ "sql": "select status from tickets where id = 1" })).await;
    assert!(!err && v.to_string().contains("open") && !v.to_string().contains("closed"), "{v}");

    // ---- client ledger entries ----
    let (s, v) = t
        .call(
            M::POST,
            &format!("/agents/v1/runs/{run}/ledger"),
            Some(&tok),
            Some(json!({ "entries": [
                { "kind": "step", "summary": "planner", "duration_ms": 12, "detail": { "node": "planner" } },
                { "kind": "tool", "name": "lookup", "summary": "lookup(1)", "ok": false },
            ] })),
        )
        .await;
    assert_eq!((s, &v["recorded"]), (201, &json!(2)), "{v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/ledger"), Some(&tok), Some(json!({ "kind": "merge", "summary": "x" }))).await;
    assert_eq!(s, 400, "a client can't write the server's kinds: {v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/ledger"), Some(&other), Some(json!({ "kind": "note", "summary": "x" }))).await;
    assert_eq!(s, 404, "another run's token: {v}");

    // ---- the run's checkpoints and restore ----
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/checkpoints"), Some(&tok), Some(json!({ "name": "cp1" }))).await;
    assert_eq!(s, 201, "{v}");
    assert!(v["at"].as_i64().is_some(), "{v}");
    let (err, v) = t.tool(&tok, "sql_execute", json!({ "sql": "update tickets set status = 'closed' where id = 2" })).await;
    assert!(!err, "{v}");
    let (s, v) = t.call(M::GET, &format!("/agents/v1/runs/{run}/checkpoints"), Some(&tok), None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["checkpoints"][0]["name"], "cp1", "{v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/restore"), Some(&tok), Some(json!({ "checkpoint": "nope" }))).await;
    assert_eq!(s, 404, "{v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/restore"), Some(&tok), Some(json!({ "checkpoint": "cp1" }))).await;
    assert_eq!(s, 200, "{v}");
    let (err, v) = t.tool(&tok, "sql_query", json!({ "sql": "select id, status from tickets order by id" })).await;
    assert!(!err, "{v}");
    let text = v.to_string();
    assert!(text.contains("closed") && text.matches("closed").count() == 1, "ticket 1 stays closed, ticket 2 is back open: {v}");
    let ledger = t.ledger(&run).await;
    let kinds: Vec<&str> = ledger.iter().filter_map(|e| e["kind"].as_str()).collect();
    for want in ["step", "tool", "checkpoint", "restore"] {
        assert!(kinds.contains(&want), "{want} in {kinds:?}");
    }
    let step = ledger.iter().find(|e| e["kind"] == "step").unwrap();
    assert_eq!(step["detail"]["source"], "client", "{step}");

    // ---- the checkpointer: a thread's checkpoints, kept per owner ----
    let base = "/agents/v1/threads/conv-1/checkpoints";
    for (id, parent) in [("0001", None), ("0002", Some("0001"))] {
        let (s, v) = t
            .call(
                M::PUT,
                &format!("{base}/{id}"),
                Some(&tok),
                Some(json!({ "parent_id": parent, "checkpoint": { "v": 4, "channel_values": { "n": id } }, "metadata": { "step": id } })),
            )
            .await;
        assert_eq!(s, 200, "{v}");
    }
    let (s, v) = t
        .call(
            M::PUT,
            &format!("{base}/0002/writes"),
            Some(&tok),
            Some(json!({ "task_id": "t1", "writes": [{ "channel": "messages", "value": ["hi"] }, { "idx": -1, "channel": "__error__", "value": "boom" }] })),
        )
        .await;
    assert_eq!((s, &v["written"]), (200, &json!(2)), "{v}");
    let (s, v) = t.call(M::GET, &format!("{base}/latest"), Some(&agent_tok), None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((&v["id"], &v["parent_id"], &v["run"]), (&json!("0002"), &json!("0001"), &json!(run)), "the agent's own thread: {v}");
    assert_eq!(v["checkpoint"]["channel_values"]["n"], "0002", "{v}");
    assert_eq!(v["writes"].as_array().map(Vec::len), Some(2), "{v}");
    let (s, v) = t.call(M::GET, &format!("{base}/0001"), Some(&tok), None).await;
    assert_eq!((s, &v["metadata"]["step"]), (200, &json!("0001")), "{v}");
    let (s, v) = t.call(M::GET, &format!("{base}?limit=10"), Some(&tok), None).await;
    assert_eq!(s, 200, "{v}");
    let ids: Vec<&str> = v["checkpoints"].as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    assert_eq!(ids, vec!["0002", "0001"], "newest first");
    let (_, v) = t.call(M::GET, &format!("{base}?before=0002"), Some(&tok), None).await;
    assert_eq!(v["checkpoints"].as_array().map(Vec::len), Some(1), "{v}");
    // another namespace is its own
    let (_, v) = t.call(M::GET, &format!("{base}/latest?ns=sub"), Some(&tok), None).await;
    assert!(v.to_string().contains("no checkpoint"), "{v}");
    // the service key's threads are not the agent's
    let (s, _) = t.call(M::GET, &format!("{base}/latest"), None, None).await;
    assert_eq!(s, 404, "the service key has no thread conv-1 of its own");
    let (s, v) = t.call(M::PUT, &format!("{base}/0003"), Some(&tok), Some(json!({ "metadata": {} }))).await;
    assert_eq!(s, 400, "a checkpoint is required: {v}");
    let (s, v) = t.call(M::DELETE, "/agents/v1/threads/conv-1", Some(&agent_tok), None).await;
    assert_eq!((s, &v["deleted"]), (200, &json!(2)), "{v}");
    let (s, _) = t.call(M::GET, &format!("{base}/latest"), Some(&tok), None).await;
    assert_eq!(s, 404);

    // ---- a finished run can't be checkpointed or restored ----
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/discard"), None, None).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.call(M::POST, &format!("/agents/v1/runs/{run}/restore"), None, Some(json!({ "checkpoint": "cp1" }))).await;
    assert_eq!(s, 409, "{v}");
}

#[tokio::test]
async fn run_tools_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    if !engine_here() {
        return;
    }
    let data = temp_dir("run-tools-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn run_tools_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("run-tools-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
