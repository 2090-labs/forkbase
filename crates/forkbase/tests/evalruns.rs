//! Eval suites kept and run on the server (`/evals/v1`), in both database modes: a suite saved (and a bad one
//! refused), run against the deployed code (one case passes, one fails as written), run again at new code that
//! breaks the first case, the two runs compared case by case (the broken case's outcome differs, on `status`), a run
//! at the old version passing again, a suite whose budget is spent skipping its cases, a stop, and a delete.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::time::Duration;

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
    async fn sql(&self, q: &str) {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        assert_eq!(s, 200, "{q}: {v}");
    }
    async fn deploy(&self, source: &str) {
        let (s, v) = self.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": "approver", "agent": "clerk", "source": source }))).await;
        assert!(s == 200 || s == 201, "{v}");
    }
    /// Starts a run of `suite` and waits for it to end.
    async fn run(&self, suite: &str, body: Value) -> Value {
        let (s, v) = self.svc(M::POST, &format!("/evals/v1/suites/{suite}/runs"), Some(body)).await;
        assert_eq!(s, 202, "{v}");
        assert_eq!(v["status"], "running", "{v}");
        self.ended(v["id"].as_str().unwrap()).await
    }
    async fn ended(&self, id: &str) -> Value {
        for _ in 0..600 {
            let (_, v) = self.svc(M::GET, &format!("/evals/v1/runs/{id}"), None).await;
            if !matches!(v["status"].as_str(), Some("running" | "stopping")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        panic!("eval run {id} didn't end");
    }
}

const APPROVER: &str = "import { sql } from \"forkbase\";\n\
    export default async (p) => {\n\
      await sql(\"update public.claims set status = 'approved' where id = $1\", [p.id]);\n\
      return { ok: true };\n\
    };\n";

const SUITE: &str = r#"function = "approver"

[[case]]
name = "approves a claim"
payload = { id = "c1" }

  [[case.expect]]
  changes = "claims"
  count = 1
  match = { status = "approved" }

[[case]]
name = "expects nothing to change"
payload = { id = "c2" }

  [[case.expect]]
  no_changes = "claims"

[[case]]
name = "stays a third case"
payload = { id = "c2" }

  [[case.expect]]
  status = "succeeded"
"#;

async fn flow(mode: DbMode) {
    let node = std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !node {
        skip("node is not installed");
        return;
    }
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
    let data = temp_dir("evalruns");
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), None, &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    t.sql("create table public.claims (id text primary key, status text not null)").await;
    t.sql("insert into public.claims values ('c1', 'new'), ('c2', 'new')").await;
    let (s, v) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "clerk" }))).await;
    assert_eq!(s, 201, "{v}");
    t.deploy(APPROVER).await;

    // a suite is checked when saved
    let (s, v) = t.svc(M::PUT, "/evals/v1/suites/triage", Some(json!({ "body": "function = \"approver\"\n" }))).await;
    assert_eq!(s, 400, "no cases: {v}");
    let (s, v) = t.svc(M::PUT, "/evals/v1/suites/bad%20name", Some(json!({ "body": SUITE }))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = t.svc(M::PUT, "/evals/v1/suites/triage", Some(json!({ "body": SUITE }))).await;
    assert_eq!((s, v["cases"].as_u64()), (201, Some(3)), "{v}");
    let (s, _) = t.svc(M::PUT, "/evals/v1/suites/triage", Some(json!({ "body": SUITE }))).await;
    assert_eq!(s, 200, "saved again");
    let (_, v) = t.svc(M::GET, "/evals/v1/suites/triage", None).await;
    assert_eq!((v["function"].as_str(), v["case_list"].as_array().map(Vec::len)), (Some("approver"), Some(3)), "{v}");

    // run 1, at the deployed code: the first and third pass, the second fails as written
    let a = t.run("triage", json!({})).await;
    assert_eq!((a["status"].as_str(), a["passed"].as_i64(), a["failed"].as_i64()), (Some("failed"), Some(2), Some(1)), "{a}");
    let res = a["results"].as_array().unwrap();
    assert_eq!(res.iter().map(|c| c["status"].as_str().unwrap()).collect::<Vec<_>>(), ["passed", "failed", "passed"], "{a}");
    assert!(res[1]["failures"][0].as_str().unwrap().contains("no_changes claims"), "{a}");
    assert_eq!(res[0]["runs"].as_array().unwrap().len(), 1, "its trial is kept: {a}");
    let (_, rows) = t.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": "select status from public.claims order by id" }))).await;
    assert_eq!(rows["results"][0]["rows"], json!([["new"], ["new"]]), "evals merge nothing");

    // run 2, at new code that denies: the first case breaks
    t.deploy(&APPROVER.replace("'approved'", "'denied'")).await;
    let b = t.run("triage", json!({})).await;
    assert_eq!((b["passed"].as_i64(), b["failed"].as_i64()), (Some(1), Some(2)), "{b}");

    // compared: one case broke, its outcome differs on status; the others kept their status
    let (s, c) = t.svc(M::GET, &format!("/evals/v1/compare?a={}&b={}", a["id"].as_str().unwrap(), b["id"].as_str().unwrap()), None).await;
    assert_eq!(s, 200, "{c}");
    assert_eq!((c["summary"]["broken"].as_i64(), c["summary"]["fixed"].as_i64(), c["summary"]["cases"].as_i64()), (Some(1), Some(0), Some(3)), "{c}");
    let first = &c["cases"][0];
    assert_eq!((first["name"].as_str(), first["same_status"].as_bool(), first["same_outcome"].as_bool()), (Some("approves a claim"), Some(false), Some(false)), "{c}");
    assert_eq!(first["outcome"]["rows"][0]["columns"], json!(["status"]), "{c}");
    assert_eq!(c["cases"][2]["same_status"], true, "{c}");

    // the old version still passes
    let old = t.run("triage", json!({ "version": 1 })).await;
    assert_eq!((old["version"].as_i64(), old["results"][0]["status"].as_str()), (Some(1), Some("passed")), "{old}");
    let (s, v) = t.svc(M::POST, "/evals/v1/suites/triage/runs", Some(json!({ "version": "two" }))).await;
    assert_eq!(s, 400, "{v}");

    // a spent budget skips every case
    let (s, _) = t.svc(M::PUT, "/evals/v1/suites/broke", Some(json!({ "body": SUITE.replacen("function = \"approver\"", "function = \"approver\"\nmax_cost_usd = 0", 1) }))).await;
    assert_eq!(s, 201);
    let z = t.run("broke", json!({})).await;
    assert_eq!((z["status"].as_str(), z["skipped"].as_i64()), (Some("stopped"), Some(3)), "{z}");
    assert!(z["error"].as_str().unwrap_or_default().contains("max_cost_usd"), "{z}");

    // a stop: no case after the one in progress
    let (s, v) = t.svc(M::POST, "/evals/v1/suites/triage/runs", Some(json!({}))).await;
    assert_eq!(s, 202, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let (s, v) = t.svc(M::POST, &format!("/evals/v1/runs/{id}/stop"), None).await;
    assert_eq!(s, 200, "{v}");
    let stopped = t.ended(&id).await;
    assert_eq!(stopped["status"], "stopped", "{stopped}");
    assert!(stopped["skipped"].as_i64().unwrap() >= 2, "{stopped}");
    let (s, _) = t.svc(M::POST, &format!("/evals/v1/runs/{id}/stop"), None).await;
    assert_eq!(s, 409, "a stopped run isn't stopped again");

    // the list, then a delete takes the runs with it
    let (_, l) = t.svc(M::GET, "/evals/v1/suites", None).await;
    let tri = l["suites"].as_array().unwrap().iter().find(|x| x["name"] == "triage").unwrap().clone();
    assert_eq!(tri["runs"].as_array().unwrap().len(), 4, "{tri}");
    assert_eq!(t.svc(M::DELETE, "/evals/v1/suites/triage", None).await.0, 204);
    let (s, _) = t.svc(M::GET, &format!("/evals/v1/runs/{}", a["id"].as_str().unwrap()), None).await;
    assert_eq!(s, 404);
    let (_, l) = t.svc(M::GET, "/evals/v1/runs?suite=triage", None).await;
    assert_eq!(l["runs"], json!([]));

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eval_runs_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eval_runs_on_chronos() {
    flow(DbMode::Chronos).await;
}
