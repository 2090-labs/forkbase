//! The LangGraph adapter (`forkbase.integrations.langgraph` in the Python SDK) end to end, in both database modes:
//! LangGraph's checkpointer on Forkbase threads, one run per thread (merged when the graph finishes, kept open across
//! an interrupt, discarded on an exception), time travel restoring the run's data, the store on Forkbase memory, and
//! the asyncio and streaming paths. Needs a Python with `langgraph` (`FORKBASE_LANGGRAPH_PYTHON`, else
//! `~/.cache/forkbase-fw/lg/bin/python`, else `python3`).

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

const FLOW: &str = include_str!("langgraph_flow.py");
const OPEN: &str = "max_rows = 100\n";

/// A Python that can import `langgraph`, or why there is none.
fn python() -> Option<String> {
    let mut tries = vec![];
    if let Ok(p) = std::env::var("FORKBASE_LANGGRAPH_PYTHON") {
        tries.push(p);
    }
    if let Some(home) = std::env::var_os("HOME") {
        tries.push(std::path::Path::new(&home).join(".cache/forkbase-fw/lg/bin/python").to_string_lossy().into_owned());
    }
    tries.push("python3".into());
    for p in tries {
        let ok = std::process::Command::new(&p).args(["-c", "import langgraph.graph, langgraph.checkpoint.base"]).output().is_ok_and(|o| o.status.success());
        if ok {
            return Some(p);
        }
    }
    skip("no Python with langgraph (set FORKBASE_LANGGRAPH_PYTHON)");
    None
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
        v["results"][0]["rows"].clone()
    }

    async fn run(&self, id: &str) -> Value {
        let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{id}"), None).await;
        assert_eq!(s, 200, "{v}");
        v
    }

    /// A run's ledger kinds once it shows `want` (entries are written in the background).
    async fn kinds(&self, run: &str, want: &[&str]) -> Vec<String> {
        let mut last = vec![];
        for _ in 0..50 {
            let (s, v) = self.svc(M::GET, &format!("/agents/v1/runs/{run}/ledger"), None).await;
            assert_eq!(s, 200, "{v}");
            last = v["entries"].as_array().into_iter().flatten().filter_map(|e| e["kind"].as_str().map(String::from)).collect();
            if want.iter().all(|k| last.iter().any(|x| x == k)) {
                return last;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("run {run}'s ledger never showed {want:?}: {last:?}");
    }
}

async fn flow(r: &forkbase::Running, py: &str) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    t.sql("create table closed (id int primary key)").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "graph", "policy": "open" }))).await;
    assert_eq!(s, 201, "{v}");
    let agent = v["token"].as_str().unwrap().to_string();
    let sdk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/python");

    let out = tokio::process::Command::new(py).args(["-c", FLOW]).env("PYTHONPATH", sdk).env("URL", &t.base).env("AGENT", &agent).output().await.unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "langgraph: {stdout}{}", String::from_utf8_lossy(&out.stderr));
    let ids: Value = serde_json::from_str(stdout.lines().last().unwrap_or("")).unwrap_or_else(|_| panic!("langgraph: {stdout}"));

    // main holds what the merged runs wrote, once each (the time-travel replay inserted ticket 3 twice in its run),
    // and nothing from the discarded run (ticket 4)
    let rows = t.sql("select id from closed order by id").await;
    assert_eq!(rows, json!([["1"], ["2"], ["3"], ["5"], ["6"], ["102"], ["103"]]), "{rows}");

    for (key, thread, status) in [("merged", "lg-merge", "merged"), ("hitl", "lg-hitl", "merged"), ("tt", "lg-tt", "merged"), ("discarded", "lg-fail", "discarded")] {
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
}

async fn start(mode: DbMode, name: &str) -> Option<(forkbase::Running, std::path::PathBuf, Option<PgDb>, String)> {
    let pg = match mode {
        DbMode::Postgres => Some(PgDb::make().await?),
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return None;
    }
    let py = python()?;
    let data = temp_dir(name);
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/open.toml"), OPEN).unwrap();
    let r = forkbase::start(config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()))).await.expect("started");
    Some((r, data, pg, py))
}

#[tokio::test]
async fn langgraph_on_postgres() {
    let Some((r, data, _pg, py)) = start(DbMode::Postgres, "langgraph-pg").await else { return };
    flow(&r, &py).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn langgraph_on_chronos() {
    let Some((r, data, _, py)) = start(DbMode::Chronos, "langgraph-chronos").await else { return };
    flow(&r, &py).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
